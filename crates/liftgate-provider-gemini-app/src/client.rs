//! The two requests a chat takes: the `/app` page with its tokens, and `StreamGenerate`.

use std::borrow::Cow;
use std::time::Duration;

use bytes::Bytes;
use liftgate_gemini_app_proto::{
    BOOTSTRAP_PATH, Bootstrap, Conversation, GENERATE_PATH, GenerateRequest,
};
use liftgate_http_transport::transport::{DefaultHttpTransport, HttpByteStream, HttpRequestSpec};
use tokio::sync::Mutex;
use tokio::time::Instant;
use uuid::Uuid;

use crate::{config::GeminiAppInstanceConfig, error::GeminiAppRuntimeError};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const PAGE_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a message may wait for the first line of its answer, connecting included.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(60);
/// How long the page's tokens are used before the page is read again.
const PAGE_TTL: Duration = Duration::from_secs(30 * 60);
/// The page is read the way a browser reads it. Google serves it to other clients too, but a
/// signed-in read has only been checked with this one.
const USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/145.0.0.0 Safari/537.36";

pub(crate) struct Client {
    cfg: GeminiAppInstanceConfig,
    /// `gemini.google.com`, except for the loopback peer of tests.
    origin: Cow<'static, str>,
    client_id: String,
    page: Mutex<Option<Page>>,
}

/// The tokens of an `/app` page.
#[derive(Clone)]
struct Page {
    bootstrap: Bootstrap,
    read_at: Instant,
}

impl Client {
    pub(crate) fn new(cfg: GeminiAppInstanceConfig, origin: Cow<'static, str>) -> Self {
        Self {
            cfg,
            origin,
            client_id: upper_uuid(),
            page: Mutex::new(None),
        }
    }

    pub(crate) const fn cfg(&self) -> &GeminiAppInstanceConfig {
        &self.cfg
    }

    /// Checks the sign-in by reading the page anew.
    pub(crate) async fn check_sign_in(&self) -> Result<(), GeminiAppRuntimeError> {
        let mut page = self.page.lock().await;
        *page = None;
        *page = Some(self.read_page().await?);
        Ok(())
    }

    /// Drops the page's tokens, so that the next message reads it anew. A turn holding the lock
    /// is doing that already.
    pub(crate) fn forget_page(&self) {
        if let Ok(mut page) = self.page.try_lock() {
            *page = None;
        }
    }

    /// Sends `prompt` as the next message of `conversation` and opens its reply.
    pub(crate) async fn generate(
        &self,
        prompt: &str,
        conversation: &Conversation,
        deadline: Instant,
    ) -> Result<HttpByteStream, GeminiAppRuntimeError> {
        let (bootstrap, cached) = self.bootstrap(None).await?;
        match self.send(prompt, conversation, &bootstrap, deadline).await {
            Err(err) if cached && err.may_be_stale_page() => {
                let (renewed, _) = self.bootstrap(Some(&bootstrap)).await?;
                self.send(prompt, conversation, &renewed, deadline).await
            }
            sent => sent,
        }
    }

    /// The page's tokens, other than the `stale` ones, and whether they were read earlier.
    /// Turns that need the page at once share one read of it.
    async fn bootstrap(
        &self,
        stale: Option<&Bootstrap>,
    ) -> Result<(Bootstrap, bool), GeminiAppRuntimeError> {
        let mut page = self.page.lock().await;
        if let Some(page) = page.as_ref()
            && page.read_at.elapsed() < PAGE_TTL
            && stale != Some(&page.bootstrap)
        {
            return Ok((page.bootstrap.clone(), true));
        }
        *page = None;
        let read = self.read_page().await?;
        let bootstrap = read.bootstrap.clone();
        *page = Some(read);
        Ok((bootstrap, false))
    }

    async fn read_page(&self) -> Result<Page, GeminiAppRuntimeError> {
        let page = DefaultHttpTransport
            .send_bytes(HttpRequestSpec {
                method: "GET",
                url: format!("{}{BOOTSTRAP_PATH}", self.origin),
                headers: vec![
                    ("Cookie".to_owned(), self.cfg.cookie.header().to_owned()),
                    (
                        "Accept".to_owned(),
                        "text/html,application/xhtml+xml".to_owned(),
                    ),
                    ("User-Agent".to_owned(), USER_AGENT.to_owned()),
                ],
                body: None,
                proxy: self.cfg.proxy.clone(),
                force_direct_proxy: self.cfg.force_direct_proxy,
                connect_timeout: CONNECT_TIMEOUT,
                total_timeout: PAGE_TIMEOUT,
            })
            .await
            .map_err(|source| GeminiAppRuntimeError::Transport { source })?;
        if !(200..300).contains(&page.status) {
            return Err(GeminiAppRuntimeError::from_status(
                page.status,
                page.retry_after_ms,
            ));
        }
        let bootstrap = Bootstrap::parse(&String::from_utf8_lossy(&page.body)).ok_or(
            GeminiAppRuntimeError::SignedOut {
                status: page.status,
            },
        )?;
        Ok(Page {
            bootstrap,
            read_at: Instant::now(),
        })
    }

    async fn send(
        &self,
        prompt: &str,
        conversation: &Conversation,
        bootstrap: &Bootstrap,
        deadline: Instant,
    ) -> Result<HttpByteStream, GeminiAppRuntimeError> {
        let request_id = upper_uuid();
        let request = GenerateRequest {
            prompt,
            conversation,
            language: &self.cfg.language,
            request_id: &request_id,
        };
        let remaining = deadline.saturating_duration_since(Instant::now());
        let reply = DefaultHttpTransport
            .open_byte_stream(HttpRequestSpec {
                method: "POST",
                url: format!(
                    "{}{GENERATE_PATH}?{}",
                    self.origin,
                    request.query(bootstrap)
                ),
                headers: request.headers(
                    &self.cfg.cookie,
                    self.cfg.model.as_ref(),
                    &self.client_id,
                ),
                body: Some(Bytes::from(request.form(bootstrap))),
                proxy: self.cfg.proxy.clone(),
                force_direct_proxy: self.cfg.force_direct_proxy,
                connect_timeout: ANSWER_TIMEOUT.min(remaining),
                total_timeout: remaining,
            })
            .await
            .map_err(|source| GeminiAppRuntimeError::Transport { source })?;
        if (200..300).contains(&reply.status) {
            Ok(reply)
        } else {
            Err(GeminiAppRuntimeError::from_status(
                reply.status,
                reply.retry_after_ms,
            ))
        }
    }
}

fn upper_uuid() -> String {
    Uuid::new_v4()
        .hyphenated()
        .encode_upper(&mut Uuid::encode_buffer())
        .to_owned()
}
