//! Authenticated requests to the selected gateway. No client-provided URLs,
//! redirect following, fallback to ordinary chat or transparent retries.
use std::time::Duration;

use liftgate_core::{client::DEFAULT_TIMEOUT, error::CliError};
use liftgate_translation::{Catalog, Event, MAX_OUTPUT, Turn};
use liftgate_types::provider::ProviderId;
use serde::Deserialize;
use thiserror::Error;

use crate::{SidebarConfig, SidebarError, target::displayed_target};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Destination {
    target_override: Option<String>,
    expected_base_url: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Submission {
    destination: Destination,
    provider: ProviderId,
    pub turn: Turn,
}

#[derive(Debug, Error)]
pub enum Failure {
    #[error("stale")]
    Stale,
    #[error("offline")]
    Connection(#[from] CliError),
    #[error("target")]
    Target(#[from] SidebarError),
    #[error("unsupported")]
    Unsupported,
    #[error("protocol")]
    Protocol(#[from] serde_json::Error),
    #[error("incomplete")]
    Incomplete,
    #[error("timeout")]
    Timeout,
    #[error("busy")]
    Busy,
    #[error("unauthorized")]
    Unauthorized,
}

impl Failure {
    fn status(code: u16) -> Self {
        match code {
            401 | 403 => Self::Unauthorized,
            404 | 405 => Self::Unsupported,
            409 => Self::Stale,
            429 => Self::Busy,
            _ => Self::Incomplete,
        }
    }
}

impl Destination {
    fn client(
        &self,
        config: &SidebarConfig,
    ) -> Result<liftgate_core::client::GatewayClient, Failure> {
        let (_, target) = displayed_target(
            config,
            self.target_override.as_deref(),
            &self.expected_base_url,
        )?;
        Ok(target.client)
    }

    pub async fn reset(
        &self,
        config: &SidebarConfig,
        id: liftgate_translation::Uuid,
    ) -> Result<(), Failure> {
        let body = serde_json::to_vec(&id)?;
        let (status, _) = self
            .client(config)?
            .request(
                "POST",
                "/api/translation/reset",
                &[],
                Some(&body),
                DEFAULT_TIMEOUT,
            )
            .await?;
        if status == 204 {
            Ok(())
        } else {
            Err(Failure::status(status))
        }
    }
    pub async fn catalog(&self, config: &SidebarConfig, refresh: bool) -> Result<Catalog, Failure> {
        catalog(&self.client(config)?, refresh).await
    }
}
async fn catalog(
    client: &liftgate_core::client::GatewayClient,
    refresh: bool,
) -> Result<Catalog, Failure> {
    let (status, body) = client
        .request(
            if refresh { "POST" } else { "GET" },
            "/api/translation",
            &[],
            None,
            DEFAULT_TIMEOUT,
        )
        .await?;
    if status != 200 {
        return Err(Failure::status(status));
    }
    serde_json::from_slice(&body).map_err(|_| Failure::Unsupported)
}

impl Submission {
    pub async fn run(
        self,
        config: &SidebarConfig,
        tx: &tokio::sync::mpsc::Sender<Event>,
    ) -> Result<Event, Failure> {
        let client = self.destination.client(config)?;
        if !self.turn.valid()
            || !catalog(&client, false)
                .await?
                .translation_v1
                .iter()
                .any(|choice| {
                    choice.provider == self.provider
                        && choice.revision == self.turn.revision
                        && choice.models.contains(&self.turn.model)
                })
        {
            return Err(Failure::Stale);
        }
        let path = format!("/p/{}/v1/translate", self.provider);
        let body = serde_json::to_vec(&self.turn)?;
        tokio::time::timeout(Duration::from_secs(120), async {
            let mut stream = client.post_events(&path, &body).await?;
            let mut bytes = 0usize;
            while let Some(frames) = stream.next_frames().await.map_err(|e| match e {
                CliError::GatewayHttpStatus { status, .. } => Failure::status(status),
                other => Failure::Connection(other),
            })? {
                for frame in frames {
                    match frame
                        .parse::<Event>("translation")
                        .ok_or(Failure::Incomplete)?
                    {
                        Event::Delta { text } => {
                            bytes = bytes.saturating_add(text.len());
                            if bytes > MAX_OUTPUT || tx.send(Event::Delta { text }).await.is_err() {
                                return Err(Failure::Incomplete);
                            }
                        }
                        done @ Event::Completed { .. } if bytes > 0 => return Ok(done),
                        failed @ Event::Failed { .. } => return Ok(failed),
                        Event::Completed { .. } | Event::Unknown => {
                            return Err(Failure::Incomplete);
                        }
                    }
                }
            }
            Err(Failure::Incomplete)
        })
        .await
        .map_err(|_| Failure::Timeout)?
    }
}
