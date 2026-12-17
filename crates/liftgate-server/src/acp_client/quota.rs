//! Read the official /usage command in a fresh, tool-free ACP session. Route
//! updates, close and cancellation through the exact generation that opened it.

use super::*;
use std::time::Duration;
use tokio::sync::broadcast;

pub(super) fn unsupported() -> QuotaFailure {
    QuotaFailure {
        kind: QuotaFailureKind::Unsupported,
        message: "This Antigravity session did not advertise /usage".to_owned(),
    }
}

fn upstream() -> QuotaFailure {
    QuotaFailure {
        kind: QuotaFailureKind::Upstream,
        message: "Antigravity could not refresh the plan quota".to_owned(),
    }
}

pub(crate) fn acp_failure(error: &AcpError) -> QuotaFailure {
    use liftgate_route_graph::ErrorClass;
    match crate::error::acp_error_class(error) {
        Some(ErrorClass::AuthFailed) => QuotaFailure {
            kind: QuotaFailureKind::SignedOut,
            message: "Sign in to this Antigravity instance to read its plan quota".to_owned(),
        },
        _ if matches!(error, AcpError::AgentNotInstalled { .. }) => QuotaFailure {
            kind: QuotaFailureKind::NotInstalled,
            message: AGY_NOT_INSTALLED.to_owned(),
        },
        _ => upstream(),
    }
}

struct Probe<'a> {
    inner: &'a LiveAcpInner,
    session: &'a SessionId,
    closed: bool,
}

impl Drop for Probe<'_> {
    fn drop(&mut self) {
        if !self.closed {
            let _ = self
                .inner
                .abort_tx
                .try_send(AbortCommand::CancelAndClose(self.session.clone()));
        }
    }
}

impl LiveAcpClient {
    pub(super) async fn quota_session(&self) -> Result<QuotaSnapshot, QuotaFailure> {
        let _permit = liftgate_resource_budget::Permit::try_turn().ok_or_else(|| QuotaFailure {
            kind: QuotaFailureKind::Upstream,
            message: "A turn is in progress. Refresh the quota after it finishes.".to_owned(),
        })?;
        let mut backoff = self.catalog_probe.lock().await;
        let active = self
            .ensure_generation()
            .await
            .map_err(|err| acp_failure(&err))?;
        let inner = &active.inner;
        let mut commands = inner.session_streams.commands.subscribe();
        let session = active
            .create_session_once("", &[], &self.models_tx)
            .await
            .map_err(|err| acp_failure(&err))?;
        *backoff = None;
        drop(backoff);
        let mut probe = Probe {
            inner,
            session: &session.session_id,
            closed: false,
        };
        let answer = probe
            .read(&mut commands, session.tier_name.as_deref())
            .await;
        if answer.is_ok() || matches!(&answer, Err(e) if e.kind == QuotaFailureKind::Unsupported) {
            probe.closed = inner.close(probe.session).await.is_ok();
        }
        answer
    }
}

impl Probe<'_> {
    async fn read(
        &self,
        commands: &mut broadcast::Receiver<(SessionId, bool)>,
        plan: Option<&str>,
    ) -> Result<QuotaSnapshot, QuotaFailure> {
        let advertised = async {
            while let Ok((id, usage)) = commands.recv().await {
                if &id == self.session {
                    return usage;
                }
            }
            false
        };
        // An ordinary prompt can consume quota. Never send the string unless
        // the instance explicitly lists it as a slash command for this session.
        if !matches!(
            tokio::time::timeout(Duration::from_secs(3), advertised).await,
            Ok(true)
        ) {
            return Err(unsupported());
        }
        let (tx, mut rx) = mpsc::channel(liftgate_resource_budget::limits().channel_capacity);
        let blocks = [AcpPromptBlock::Text {
            text: "/usage".to_owned(),
        }];
        let turn = async {
            let result = self
                .inner
                .prompt(self.session, &blocks, tx)
                .await
                .map_err(|err| acp_failure(&err))?;
            if result.error.is_some()
                || result.usage != Default::default()
                || result.stop_reason != "end_turn"
            {
                return Err(upstream());
            }
            Ok(())
        };
        let collect = async {
            let mut text = String::new();
            while let Some(event) = rx.recv().await {
                match event {
                    SessionUpdatePayload::AgentMessageChunk { content }
                        if text.len().saturating_add(content.text.len()) <= 64 * 1024 =>
                    {
                        text.push_str(&content.text)
                    }
                    SessionUpdatePayload::UsageUpdate { .. } | SessionUpdatePayload::Unknown => {}
                    _ => return Err(upstream()),
                }
            }
            Ok(text)
        };
        let ((), text) = tokio::try_join!(turn, collect)?;
        liftgate_provider_quota::parse_acp_quota(plan, &text).map_err(|err| err.to_failure())
    }
}
