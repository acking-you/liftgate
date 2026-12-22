//! HTTP client for Gemini App's `/app` bootstrap, `batchexecute` user status,
//! and `StreamGenerate` streaming endpoint.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use bytes::Bytes;
use liftgate_gemini_app_proto::error::AccountStatus;
use liftgate_gemini_app_proto::request::{
    BatchRequest, Bootstrap, GenerateRequest, generate_headers, parse_bootstrap,
};
use liftgate_gemini_app_proto::stream::{FrameReader, parse_user_status};
use liftgate_gemini_app_proto::{BATCH_EXEC_PATH, BOOTSTRAP_PATH, GENERATE_PATH};
use liftgate_http_transport::transport::{DefaultHttpTransport, HttpByteStream, HttpRequestSpec};
use tokio::time::Instant;
use uuid::Uuid;

use crate::config::GeminiAppInstanceConfig;
use crate::error::GeminiAppRuntimeError;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const BOOTSTRAP_TIMEOUT: Duration = Duration::from_secs(30);
const BOOTSTRAP_TTL: Duration = Duration::from_secs(30 * 60);
const USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/145.0.0.0 Safari/537.36";

pub(crate) struct GeminiAppClient {
    transport: DefaultHttpTransport,
    client_session_id: String,
    bootstrap_cache: Mutex<HashMap<String, (Bootstrap, Instant)>>,
}

impl GeminiAppClient {
    pub(crate) fn new() -> Self {
        Self {
            transport: DefaultHttpTransport,
            client_session_id: Uuid::new_v4().to_string().to_uppercase(),
            bootstrap_cache: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) async fn bootstrap(
        &self,
        cfg: &GeminiAppInstanceConfig,
        cookie: &str,
    ) -> Result<Bootstrap, GeminiAppRuntimeError> {
        cfg.check_endpoint()?;
        let cache_key = format!("{}|{}", cfg.endpoint, cfg.revision());
        {
            let guard = self
                .bootstrap_cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some((boot, fetched_at)) = guard.get(&cache_key)
                && fetched_at.elapsed() < BOOTSTRAP_TTL
            {
                return Ok(boot.clone());
            }
        }

        let url = format!("{}{BOOTSTRAP_PATH}", cfg.endpoint);
        let spec = HttpRequestSpec {
            method: "GET",
            url,
            headers: vec![
                ("Cookie".to_owned(), cookie.to_owned()),
                (
                    "Accept".to_owned(),
                    "text/html,application/xhtml+xml".to_owned(),
                ),
                ("User-Agent".to_owned(), USER_AGENT.to_owned()),
            ],
            body: None,
            proxy: cfg.proxy.clone(),
            force_direct_proxy: cfg.force_direct_proxy,
            connect_timeout: CONNECT_TIMEOUT,
            total_timeout: BOOTSTRAP_TIMEOUT,
        };

        let resp = self
            .transport
            .send_bytes(spec)
            .await
            .map_err(|source| GeminiAppRuntimeError::Transport { source })?;

        match resp.status {
            200..=299 => {
                let html = String::from_utf8_lossy(&resp.body);
                let boot = parse_bootstrap(&html).ok_or_else(|| GeminiAppRuntimeError::Auth {
                    detail: "bootstrap page has no access token".to_owned(),
                })?;
                let mut guard = self
                    .bootstrap_cache
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                guard.insert(cache_key, (boot.clone(), Instant::now()));
                Ok(boot)
            }
            401 | 403 => Err(GeminiAppRuntimeError::Auth {
                detail: format!("bootstrap returned HTTP {}", resp.status),
            }),
            status => Err(GeminiAppRuntimeError::Http {
                status,
                retry_after_ms: resp.retry_after_ms,
            }),
        }
    }

    pub(crate) async fn user_status(
        &self,
        cfg: &GeminiAppInstanceConfig,
        cookie: &str,
        boot: &Bootstrap,
    ) -> Result<AccountStatus, GeminiAppRuntimeError> {
        cfg.check_endpoint()?;
        let req_uuid = Uuid::new_v4().to_string().to_uppercase();
        let batch = BatchRequest::user_status(&cfg.language, req_uuid);
        let url = format!("{}{BATCH_EXEC_PATH}?{}", cfg.endpoint, batch.query(0, boot));
        let spec = HttpRequestSpec {
            method: "POST",
            url,
            headers: batch.headers(boot, cookie),
            body: Some(Bytes::from(batch.form_body(&boot.access_token))),
            proxy: cfg.proxy.clone(),
            force_direct_proxy: cfg.force_direct_proxy,
            connect_timeout: CONNECT_TIMEOUT,
            total_timeout: BOOTSTRAP_TIMEOUT,
        };

        let resp = self
            .transport
            .send_bytes(spec)
            .await
            .map_err(|source| GeminiAppRuntimeError::Transport { source })?;

        match resp.status {
            200..=299 => {
                let text = String::from_utf8_lossy(&resp.body);
                let mut reader = FrameReader::new();
                let mut parts = reader.feed(&text);
                parts.extend(reader.finish());
                parse_user_status(&parts).ok_or(GeminiAppRuntimeError::Incomplete {
                    rpc: "GetUserStatus",
                })
            }
            401 | 403 => Err(GeminiAppRuntimeError::Auth {
                detail: format!("GetUserStatus returned HTTP {}", resp.status),
            }),
            status => Err(GeminiAppRuntimeError::Http {
                status,
                retry_after_ms: resp.retry_after_ms,
            }),
        }
    }

    pub(crate) async fn open_generate(
        &self,
        cfg: &GeminiAppInstanceConfig,
        cookie: &str,
        boot: &Bootstrap,
        req: &GenerateRequest,
        deadline: Instant,
    ) -> Result<GenerateStream, GeminiAppRuntimeError> {
        cfg.check_endpoint()?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        let total_timeout = remaining.max(Duration::from_millis(1));
        let url = format!(
            "{}{GENERATE_PATH}?{}",
            cfg.endpoint,
            req.query(100_000, boot)
        );
        let headers = generate_headers(
            req,
            boot,
            cookie,
            cfg.model_selector.as_ref(),
            &self.client_session_id,
        );
        let spec = HttpRequestSpec {
            method: "POST",
            url,
            headers,
            body: Some(Bytes::from(req.form_body(&boot.access_token))),
            proxy: cfg.proxy.clone(),
            force_direct_proxy: cfg.force_direct_proxy,
            connect_timeout: CONNECT_TIMEOUT.min(total_timeout),
            total_timeout,
        };

        let stream = self
            .transport
            .open_byte_stream(spec)
            .await
            .map_err(|source| GeminiAppRuntimeError::Transport { source })?;

        match stream.status {
            200..=299 => Ok(GenerateStream { inner: stream }),
            401 | 403 => Err(GeminiAppRuntimeError::Auth {
                detail: format!("StreamGenerate returned HTTP {}", stream.status),
            }),
            status => Err(GeminiAppRuntimeError::Http {
                status,
                retry_after_ms: stream.retry_after_ms,
            }),
        }
    }
}

pub(crate) struct GenerateStream {
    inner: HttpByteStream,
}

impl GenerateStream {
    pub(crate) async fn next_text(
        &mut self,
        decoder: &mut Utf8Stream,
    ) -> Result<Option<String>, GeminiAppRuntimeError> {
        loop {
            match self.inner.chunks_rx.recv().await {
                Some(Ok(chunk)) => {
                    let text = decoder.push(&chunk);
                    if !text.is_empty() {
                        return Ok(Some(text));
                    }
                }
                Some(Err(source)) => {
                    return Err(GeminiAppRuntimeError::Transport { source });
                }
                None => {
                    let tail = decoder.finish();
                    if !tail.is_empty() {
                        return Ok(Some(tail));
                    }
                    return Ok(None);
                }
            }
        }
    }
}

/// Incremental UTF-8 decoder that carries incomplete multi-byte sequences across chunks.
#[derive(Default)]
pub(crate) struct Utf8Stream {
    pending: Vec<u8>,
}

impl Utf8Stream {
    pub(crate) fn push(&mut self, chunk: &[u8]) -> String {
        self.pending.extend_from_slice(chunk);
        let mut out = String::new();
        loop {
            match std::str::from_utf8(&self.pending) {
                Ok(valid) => {
                    out.push_str(valid);
                    self.pending.clear();
                    break;
                }
                Err(err) => {
                    let valid_up_to = err.valid_up_to();
                    if valid_up_to > 0 {
                        // `valid_up_to` is guaranteed to be valid UTF-8.
                        if let Ok(valid) = std::str::from_utf8(&self.pending[..valid_up_to]) {
                            out.push_str(valid);
                        }
                    }
                    match err.error_len() {
                        Some(invalid_len) => {
                            out.push(char::REPLACEMENT_CHARACTER);
                            self.pending.drain(..valid_up_to + invalid_len);
                        }
                        None => {
                            self.pending.drain(..valid_up_to);
                            break;
                        }
                    }
                }
            }
        }
        out
    }

    pub(crate) fn finish(&mut self) -> String {
        if self.pending.is_empty() {
            return String::new();
        }
        let out = String::from_utf8_lossy(&self.pending).into_owned();
        self.pending.clear();
        out
    }
}
