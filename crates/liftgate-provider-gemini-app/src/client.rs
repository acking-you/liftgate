//! The two requests a chat takes: the `/app` page with its tokens, and `StreamGenerate`.

use std::borrow::Cow;
use std::time::Duration;

use bytes::Bytes;
use liftgate_gemini_app_auth::ORIGIN;
use liftgate_gemini_app_proto::{Conversation, GenerateRequest, PAGE_PATH, PageTokens};
use liftgate_http_transport::{DefaultHttpTransport, HttpByteStream, HttpRequestSpec};
use tokio::sync::Mutex;
use tokio::time::{Instant, timeout_at};
use uuid::Uuid;

use crate::{config::GeminiAppInstanceConfig, error::GeminiAppRuntimeError};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const PAGE_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a message may wait for the first line of its answer, connecting included.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(60);
/// How far a transfer's own limit lies behind the turn's deadline: a turn that runs out of time
/// is ended by the turn, which says so, and not at random by the one or the other.
const BEHIND_DEADLINE: Duration = Duration::from_secs(5);
/// How long the page's tokens are used before the page is read again.
const PAGE_TTL: Duration = Duration::from_secs(30 * 60);
/// How long a complete answer waits for the context the service saves after it.
const CONTEXT_GRACE: Duration = Duration::from_secs(5);
/// The page is read the way a browser reads it. Google serves it to other clients too, but a
/// signed-in read has only been checked with this one.
const USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/145.0.0.0 Safari/537.36";

pub(crate) struct Client {
    cfg: GeminiAppInstanceConfig,
    /// [`ORIGIN`], except for the loopback peer of tests.
    origin: Cow<'static, str>,
    /// An upper-case UUID, as the web app gives each tab.
    client_id: String,
    page: Mutex<Option<Page>>,
}

/// The `/app` page as it was read last.
struct Page {
    tokens: PageTokens,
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
    ) -> Result<ReplyBody, GeminiAppRuntimeError> {
        let (tokens, cached) = self.tokens(None).await?;
        match self.send(prompt, conversation, &tokens, deadline).await {
            Err(err) if cached && err.may_be_stale_page() => {
                let (renewed, _) = self.tokens(Some(&tokens)).await?;
                self.send(prompt, conversation, &renewed, deadline).await
            }
            sent => sent,
        }
    }

    /// The page's tokens, other than the `stale` ones, and whether they were read earlier. Turns
    /// that need the page at once share one read of it.
    async fn tokens(
        &self,
        stale: Option<&PageTokens>,
    ) -> Result<(PageTokens, bool), GeminiAppRuntimeError> {
        let mut page = self.page.lock().await;
        if let Some(page) = page.as_ref()
            && page.read_at.elapsed() < PAGE_TTL
            && stale != Some(&page.tokens)
        {
            return Ok((page.tokens.clone(), true));
        }
        *page = None;
        let read = self.read_page().await?;
        let tokens = read.tokens.clone();
        *page = Some(read);
        Ok((tokens, false))
    }

    async fn read_page(&self) -> Result<Page, GeminiAppRuntimeError> {
        let headers = [
            ("Accept", "text/html,application/xhtml+xml"),
            ("User-Agent", USER_AGENT),
        ];
        let page = DefaultHttpTransport
            .send_bytes(HttpRequestSpec {
                connect_timeout: CONNECT_TIMEOUT,
                total_timeout: PAGE_TIMEOUT,
                ..self.request("GET", PAGE_PATH, headers, None)
            })
            .await
            .map_err(|source| GeminiAppRuntimeError::Transport { source })?;
        accepted(page.status, page.retry_after_ms)?;
        let tokens = PageTokens::parse(&String::from_utf8_lossy(&page.body)).ok_or(
            GeminiAppRuntimeError::SignedOut {
                status: page.status,
            },
        )?;
        Ok(Page {
            tokens,
            read_at: Instant::now(),
        })
    }

    async fn send(
        &self,
        prompt: &str,
        conversation: &Conversation,
        tokens: &PageTokens,
        deadline: Instant,
    ) -> Result<ReplyBody, GeminiAppRuntimeError> {
        let request_id = upper_uuid();
        let request = GenerateRequest {
            prompt,
            conversation,
            language: &self.cfg.language,
            model: self.cfg.model.as_ref(),
            request_id: &request_id,
            client_id: &self.client_id,
        };
        let mut headers = request.headers();
        headers.extend([
            ("Origin".to_owned(), ORIGIN.to_owned()),
            ("Referer".to_owned(), format!("{ORIGIN}/")),
        ]);
        let body = Bytes::from(request.form(tokens));
        let stream = DefaultHttpTransport
            .open_byte_stream(HttpRequestSpec {
                connect_timeout: ANSWER_TIMEOUT,
                total_timeout: deadline.saturating_duration_since(Instant::now()) + BEHIND_DEADLINE,
                ..self.request("POST", &request.target(tokens), headers, Some(body))
            })
            .await
            .map_err(|source| GeminiAppRuntimeError::Transport { source })?;
        accepted(stream.status, stream.retry_after_ms)?;
        Ok(ReplyBody {
            stream,
            grace: None,
        })
    }

    /// A request to this client's origin, signed in. Every request is made here, so the session
    /// cookie goes nowhere else.
    fn request<N: Into<String>, V: Into<String>>(
        &self,
        method: &'static str,
        target: &str,
        headers: impl IntoIterator<Item = (N, V)>,
        body: Option<Bytes>,
    ) -> HttpRequestSpec {
        HttpRequestSpec {
            method,
            url: format!("{}{target}", self.origin),
            headers: headers
                .into_iter()
                .map(|(name, value)| (name.into(), value.into()))
                .chain([("Cookie".to_owned(), self.cfg.cookie.header().to_owned())])
                .collect(),
            body,
            proxy: self.cfg.proxy.clone(),
            force_direct_proxy: self.cfg.force_direct_proxy,
            connect_timeout: CONNECT_TIMEOUT,
            total_timeout: CONNECT_TIMEOUT,
        }
    }
}

fn accepted(status: u16, retry_after_ms: Option<u64>) -> Result<(), GeminiAppRuntimeError> {
    if (200..300).contains(&status) {
        Ok(())
    } else {
        Err(GeminiAppRuntimeError::from_status(status, retry_after_ms))
    }
}

/// The body of a reply as it arrives. Dropping it closes the connection.
pub(crate) struct ReplyBody {
    stream: HttpByteStream,
    /// When a complete answer stops waiting.
    grace: Option<Instant>,
}

impl ReplyBody {
    /// The next bytes, or `None` at the end. After a `complete` answer only the saved context can
    /// follow: it is waited for a moment, and nothing that goes wrong takes the answer back.
    pub(crate) async fn next(
        &mut self,
        complete: bool,
    ) -> Result<Option<Bytes>, GeminiAppRuntimeError> {
        if !complete {
            return self
                .stream
                .chunks_rx
                .recv()
                .await
                .transpose()
                .map_err(|source| GeminiAppRuntimeError::Transport { source });
        }
        let grace = *self
            .grace
            .get_or_insert_with(|| Instant::now() + CONTEXT_GRACE);
        Ok(
            match timeout_at(grace, self.stream.chunks_rx.recv()).await {
                Ok(Some(Ok(chunk))) => Some(chunk),
                _ => None,
            },
        )
    }
}

fn upper_uuid() -> String {
    Uuid::new_v4()
        .hyphenated()
        .encode_upper(&mut Uuid::encode_buffer())
        .to_owned()
}
