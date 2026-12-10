//! Cancel-safe JSON-RPC 2.0 stdio framing and request/notification multiplexer.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};

use bytes::Bytes;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use thiserror::Error;
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt},
    process::Command,
    sync::{mpsc, oneshot},
    task::JoinSet,
};
use tokio_stream::StreamExt;
use tokio_util::{
    codec::{FramedRead, LinesCodec},
    sync::{CancellationToken, DropGuard},
};

use crate::job::{ProcessGroupError, ProcessGroupGuard, configure_command_group};

/// Typed errors produced by a stateful JSON-RPC stdio session.
#[derive(Debug, Error)]
pub enum StatefulRpcError {
    #[error("failed to spawn stateful provider executable `{program}`")]
    Spawn {
        program: String,
        #[source]
        source: std::io::Error,
    },

    #[error("failed to attach child process group")]
    ProcessGroup(#[from] ProcessGroupError),

    #[error("provider stdio channel closed unexpectedly")]
    ChannelClosed,

    #[error("failed to serialize or decode JSON-RPC payload")]
    Json(#[from] serde_json::Error),

    #[error("upstream rate limit reached ({code}): {message}")]
    RateLimited { code: i64, message: String },

    #[error("JSON-RPC error ({code}): {message}")]
    Rpc { code: i64, message: String },

    /// The upstream failed the turn and said why in a typed field (Codex `codexErrorInfo`, the
    /// ACP `auth_required` error code, a CodeBuddy quota refusal).
    #[error("upstream failed the turn ({kind:?}): {message}")]
    Upstream {
        kind: UpstreamFailure,
        message: String,
        /// What a CodeBuddy quota refusal said about the quota and when it resets.
        refusal: Option<Box<crate::codebuddy::QuotaRefusal>>,
    },

    #[error("stateful provider turn timed out after {elapsed_ms} ms")]
    Timeout { elapsed_ms: u64 },
}

impl StatefulRpcError {
    /// Classifies whether an error can be retried idempotently (never retries 429 / capacity).
    #[must_use]
    pub const fn is_retryable(&self) -> bool {
        match self {
            Self::RateLimited { .. }
            | Self::Spawn { .. }
            | Self::ProcessGroup(_)
            | Self::Json(_)
            | Self::Rpc { .. }
            | Self::Upstream { .. }
            | Self::Timeout { .. } => false,
            Self::ChannelClosed => true,
        }
    }
}

/// Why an upstream failed a turn, as its typed error says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpstreamFailure {
    QuotaExhausted,
    /// Too many requests (HTTP 429), after the CLI's own retries.
    RateLimited,
    ContextOverflow,
    /// Signed out, or the sign-in expired.
    AuthRequired,
    /// The upstream rejected the request itself.
    InvalidRequest,
    /// The upstream's servers failed or are overloaded.
    Unavailable,
    /// The connection to the upstream failed or dropped.
    Connection,
}

/// The ACP error code for "authentication required".
pub const ACP_AUTH_REQUIRED: i64 = -32000;

impl UpstreamFailure {
    /// Codex's `codexErrorInfo` (a string, or an object keyed by the variant), by its tag only.
    #[must_use]
    pub fn from_codex_error_info(info: &serde_json::Value) -> Option<Self> {
        let (tag, detail) = match info {
            serde_json::Value::String(tag) => (tag.as_str(), None),
            serde_json::Value::Object(map) if map.len() == 1 => {
                let (tag, detail) = map.iter().next()?;
                (tag.as_str(), Some(detail))
            }
            _ => return None,
        };
        // The upstream's HTTP status, when Codex gives one, says more than the tag: Codex gives
        // up with `responseTooManyFailedAttempts` after retrying a 429, for instance.
        let status = detail
            .and_then(|d| {
                d.get("http_status_code")
                    .or_else(|| d.get("httpStatusCode"))
            })
            .and_then(serde_json::Value::as_u64);
        match status {
            Some(429) => return Some(Self::RateLimited),
            Some(401 | 403) => return Some(Self::AuthRequired),
            Some(500..=599) => return Some(Self::Unavailable),
            _ => {}
        }
        let tag: String = tag
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .map(|c| c.to_ascii_lowercase())
            .collect();
        Some(match tag.as_str() {
            "usagelimitexceeded" => Self::QuotaExhausted,
            "contextwindowexceeded" => Self::ContextOverflow,
            "unauthorized" => Self::AuthRequired,
            "badrequest" => Self::InvalidRequest,
            "internalservererror" | "serveroverloaded" => Self::Unavailable,
            "httpconnectionfailed"
            | "responsestreamconnectionfailed"
            | "responsestreamdisconnected"
            | "responsetoomanyfailedattempts" => Self::Connection,
            _ => return None,
        })
    }
}

/// Spawn parameters for a stateful stdio provider child process.
#[derive(Clone, Debug)]
pub struct StdioSpawnConfig {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    /// Inherited variables the child must not see.
    pub env_remove: Vec<String>,
    pub max_line_bytes: usize,
}

#[derive(Debug, Deserialize)]
struct RawRpcFrame {
    #[serde(default)]
    id: Option<Value>,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    params: Option<Value>,
    #[serde(default)]
    result: Option<Value>,
    #[serde(default)]
    error: Option<Value>,
}

/// The typed error of a JSON-RPC error object.
fn rpc_error(error: &Value) -> StatefulRpcError {
    let code = error.get("code").and_then(Value::as_i64).unwrap_or(-32603);
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    if let Some((kind, refusal)) =
        crate::codebuddy::classify_codebuddy_error(code, error.get("data"), error)
    {
        return StatefulRpcError::Upstream {
            kind,
            message,
            refusal: refusal.map(Box::new),
        };
    }
    let lower = message.to_ascii_lowercase();
    if code == 429
        || code == -32029
        || lower.contains("429")
        || lower.contains("rate limit")
        || lower.contains("quota")
    {
        StatefulRpcError::RateLimited { code, message }
    } else {
        StatefulRpcError::Rpc { code, message }
    }
}

/// Incoming server-initiated notification or request observed on stdout.
#[derive(Clone, Debug)]
pub struct RpcInboundMessage {
    pub id: Option<Value>,
    pub method: String,
    pub params: Value,
}

type PendingMap = Mutex<HashMap<u64, oneshot::Sender<Result<Value, StatefulRpcError>>>>;

/// Active JSON-RPC 2.0 duplex session backed by either a child process or an async test stream.
pub struct StdioRpcPeer {
    next_id: AtomicU64,
    tx: mpsc::Sender<Bytes>,
    pending: Arc<PendingMap>,
    inbound_rx: tokio::sync::Mutex<mpsc::Receiver<RpcInboundMessage>>,
    _tasks: JoinSet<()>,
    _cancel_guard: DropGuard,
    _group_guard: Option<ProcessGroupGuard>,
}

impl StdioRpcPeer {
    /// Spawns a supervised child process in its own OS process group and starts framing tasks.
    pub fn spawn(cfg: &StdioSpawnConfig) -> Result<Self, StatefulRpcError> {
        let mut cmd = Command::new(&cfg.program);
        cmd.args(&cfg.args)
            .current_dir(&cfg.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_PAGER", "cat");
        for k in &cfg.env_remove {
            cmd.env_remove(k);
        }
        for (k, v) in &cfg.env {
            cmd.env(k, v);
        }
        configure_command_group(&mut cmd);

        let mut child = cmd.spawn().map_err(|source| StatefulRpcError::Spawn {
            program: cfg.program.display().to_string(),
            source,
        })?;
        let group_guard = ProcessGroupGuard::attach(&child)?;
        let stdin = child.stdin.take().ok_or(StatefulRpcError::ChannelClosed)?;
        let stdout = child.stdout.take().ok_or(StatefulRpcError::ChannelClosed)?;

        let mut peer = Self::from_io(stdout, stdin, cfg.max_line_bytes, Some(group_guard));
        peer._tasks.spawn(async move {
            let _ = child.wait().await;
        });
        Ok(peer)
    }

    /// Constructs a JSON-RPC peer over arbitrary async reader and writer streams.
    #[must_use]
    pub fn from_io<R, W>(
        reader: R,
        mut writer: W,
        max_line_bytes: usize,
        group_guard: Option<ProcessGroupGuard>,
    ) -> Self
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (write_tx, mut write_rx) = mpsc::channel::<Bytes>(128);
        let (inbound_tx, inbound_rx) = mpsc::channel::<RpcInboundMessage>(256);
        let pending: Arc<PendingMap> = Arc::new(Mutex::new(HashMap::new()));
        let cancel = CancellationToken::new();
        let cancel_writer = cancel.clone();
        let cancel_reader = cancel.clone();
        let cancel_guard = cancel.drop_guard();

        let mut tasks = JoinSet::new();
        tasks.spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    () = cancel_writer.cancelled() => break,
                    maybe_frame = write_rx.recv() => {
                        let Some(frame) = maybe_frame else { break; };
                        if writer.write_all(&frame).await.is_err() {
                            break;
                        }
                        if writer.flush().await.is_err() {
                            break;
                        }
                    }
                }
            }
        });

        let pending_reader = Arc::clone(&pending);
        tasks.spawn(async move {
            let mut lines =
                FramedRead::new(reader, LinesCodec::new_with_max_length(max_line_bytes));
            loop {
                tokio::select! {
                    biased;
                    () = cancel_reader.cancelled() => break,
                    maybe_line = lines.next() => {
                        let Some(Ok(line)) = maybe_line else { break; };
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let Ok(raw_val) = serde_json::from_str::<Value>(trimmed) else {
                            continue;
                        };
                        if let Some(record_type) = raw_val.get("type").and_then(Value::as_str) {
                            match record_type {
                                "response" => {
                                    let id_num = raw_val.get("id").and_then(|v| {
                                        v.as_u64()
                                            .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                                    });
                                    if let Some(id_num) = id_num {
                                        let tx_opt = match pending_reader.lock() {
                                            Ok(mut map) => map.remove(&id_num),
                                            Err(poisoned) => poisoned.into_inner().remove(&id_num),
                                        };
                                        if let Some(waiter) = tx_opt {
                                            let ok = raw_val
                                                .get("success")
                                                .and_then(Value::as_bool)
                                                .unwrap_or(false);
                                            let outcome = if ok {
                                                Ok(raw_val
                                                    .get("data")
                                                    .cloned()
                                                    .unwrap_or(Value::Null))
                                            } else {
                                                let err_msg = raw_val
                                                    .get("error")
                                                    .and_then(Value::as_str)
                                                    .unwrap_or("pi RPC command failed");
                                                Err(classify_pi_error_text(err_msg))
                                            };
                                            let _ = waiter.send(outcome);
                                        }
                                    }
                                }
                                "extension_ui_request" => {
                                    let msg = RpcInboundMessage {
                                        id: raw_val.get("id").cloned(),
                                        method: "extension_ui_request".to_owned(),
                                        params: raw_val,
                                    };
                                    if inbound_tx.send(msg).await.is_err() {
                                        break;
                                    }
                                }
                                other_type => {
                                    let msg = RpcInboundMessage {
                                        id: None,
                                        method: other_type.to_owned(),
                                        params: raw_val,
                                    };
                                    if inbound_tx.send(msg).await.is_err() {
                                        break;
                                    }
                                }
                            }
                            continue;
                        }
                        let Ok(frame) = serde_json::from_value::<RawRpcFrame>(raw_val) else {
                            continue;
                        };
                        if let Some(method) = frame.method {
                            let msg = RpcInboundMessage {
                                id: frame.id,
                                method,
                                params: frame.params.unwrap_or(Value::Null),
                            };
                            if inbound_tx.send(msg).await.is_err() {
                                break;
                            }
                        } else if let Some(id_val) = frame.id
                            && let Some(id_num) = id_val.as_u64()
                        {
                            let tx_opt = match pending_reader.lock() {
                                Ok(mut map) => map.remove(&id_num),
                                Err(poisoned) => poisoned.into_inner().remove(&id_num),
                            };
                            if let Some(waiter) = tx_opt {
                                let outcome = if let Some(err) = frame.error {
                                    Err(rpc_error(&err))
                                } else {
                                    Ok(frame.result.unwrap_or(Value::Null))
                                };
                                let _ = waiter.send(outcome);
                            }
                        }
                    }
                }
            }
            let waiters: Vec<oneshot::Sender<Result<Value, StatefulRpcError>>> =
                match pending_reader.lock() {
                    Ok(mut map) => map.drain().map(|(_, w)| w).collect(),
                    Err(poisoned) => poisoned.into_inner().drain().map(|(_, w)| w).collect(),
                };
            for w in waiters {
                let _ = w.send(Err(StatefulRpcError::ChannelClosed));
            }
        });

        Self {
            next_id: AtomicU64::new(1),
            tx: write_tx,
            pending,
            inbound_rx: tokio::sync::Mutex::new(inbound_rx),
            _tasks: tasks,
            _cancel_guard: cancel_guard,
            _group_guard: group_guard,
        }
    }

    /// Returns `true` when the underlying child stdin channel has closed.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.tx.is_closed()
    }

    /// Dispatches a JSON-RPC 2.0 request and returns a `'static` response receiver so callers
    /// can suspend an in-flight request (such as `session/prompt`) across HTTP turns.
    pub async fn start_request<P: Serialize>(
        &self,
        method: &str,
        params: &P,
    ) -> Result<oneshot::Receiver<Result<Value, StatefulRpcError>>, StatefulRpcError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        match self.pending.lock() {
            Ok(mut map) => {
                map.insert(id, tx);
            }
            Err(poisoned) => {
                poisoned.into_inner().insert(id, tx);
            }
        }

        let payload = serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let mut encoded = serde_json::to_vec(&payload)?;
        encoded.push(b'\n');
        if self.tx.send(Bytes::from(encoded)).await.is_err() {
            match self.pending.lock() {
                Ok(mut map) => {
                    map.remove(&id);
                }
                Err(poisoned) => {
                    poisoned.into_inner().remove(&id);
                }
            }
            return Err(StatefulRpcError::ChannelClosed);
        }
        Ok(rx)
    }

    /// Sends a JSON-RPC 2.0 request and awaits the correlated response.
    pub async fn request<P: Serialize, R: DeserializeOwned>(
        &self,
        method: &str,
        params: &P,
    ) -> Result<R, StatefulRpcError> {
        let rx = self.start_request(method, params).await?;
        let raw_val = rx.await.map_err(|_| StatefulRpcError::ChannelClosed)??;
        serde_json::from_value(raw_val).map_err(StatefulRpcError::Json)
    }

    /// Sends a JSON-RPC 2.0 notification (no id).
    pub async fn notify<P: Serialize>(
        &self,
        method: &str,
        params: &P,
    ) -> Result<(), StatefulRpcError> {
        let payload = serde_json::json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        let mut encoded = serde_json::to_vec(&payload)?;
        encoded.push(b'\n');
        self.tx
            .send(Bytes::from(encoded))
            .await
            .map_err(|_| StatefulRpcError::ChannelClosed)
    }

    /// Sends a JSON-RPC 2.0 response to a server-initiated request (such as permission approval).
    pub async fn respond<R: Serialize>(
        &self,
        id: Value,
        result: &R,
    ) -> Result<(), StatefulRpcError> {
        let payload = serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result,
        });
        let mut encoded = serde_json::to_vec(&payload)?;
        encoded.push(b'\n');
        self.tx
            .send(Bytes::from(encoded))
            .await
            .map_err(|_| StatefulRpcError::ChannelClosed)
    }

    /// Receives the next inbound notification or server-initiated request.
    pub async fn next_inbound(&self) -> Option<RpcInboundMessage> {
        let mut guard = self.inbound_rx.lock().await;
        guard.recv().await
    }

    /// Non-blocking drain of any already-buffered inbound notifications before closing a turn.
    pub async fn try_next_inbound(&self) -> Option<RpcInboundMessage> {
        let mut guard = self.inbound_rx.lock().await;
        guard.try_recv().ok()
    }

    /// Sends a Pi `--mode rpc` JSONL command (`{"id": "<n>", "type": command_type, ...fields}`)
    /// and awaits its matching `"response"` record.
    pub async fn pi_command(
        &self,
        command_type: &str,
        fields: &Value,
    ) -> Result<Value, StatefulRpcError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        match self.pending.lock() {
            Ok(mut map) => {
                map.insert(id, tx);
            }
            Err(poisoned) => {
                poisoned.into_inner().insert(id, tx);
            }
        }

        let mut obj = serde_json::Map::new();
        obj.insert("id".to_owned(), Value::String(id.to_string()));
        obj.insert("type".to_owned(), Value::String(command_type.to_owned()));
        if let Some(extra) = fields.as_object() {
            for (k, v) in extra {
                if k != "id" && k != "type" {
                    obj.insert(k.clone(), v.clone());
                }
            }
        }

        let mut encoded = serde_json::to_vec(&Value::Object(obj))?;
        encoded.push(b'\n');
        if self.tx.send(Bytes::from(encoded)).await.is_err() {
            match self.pending.lock() {
                Ok(mut map) => {
                    map.remove(&id);
                }
                Err(poisoned) => {
                    poisoned.into_inner().remove(&id);
                }
            }
            return Err(StatefulRpcError::ChannelClosed);
        }
        rx.await.map_err(|_| StatefulRpcError::ChannelClosed)?
    }

    /// Sends a Pi `--mode rpc` `extension_ui_response` record for an open dialog / tool-bridge request.
    pub async fn send_pi_ui_response(
        &self,
        ui_req_id: &str,
        value: Option<&str>,
        cancelled: bool,
    ) -> Result<(), StatefulRpcError> {
        let payload = if cancelled {
            serde_json::json!({
                "type": "extension_ui_response",
                "id": ui_req_id,
                "cancelled": true,
            })
        } else {
            serde_json::json!({
                "type": "extension_ui_response",
                "id": ui_req_id,
                "value": value.unwrap_or(""),
            })
        };
        let mut encoded = serde_json::to_vec(&payload)?;
        encoded.push(b'\n');
        self.tx
            .send(Bytes::from(encoded))
            .await
            .map_err(|_| StatefulRpcError::ChannelClosed)
    }
}

/// Maps a Pi provider / command error message into a typed [`StatefulRpcError`].
#[must_use]
pub fn classify_pi_error_text(raw: &str) -> StatefulRpcError {
    let message = raw.trim().to_owned();
    let lower = message.to_ascii_lowercase();
    if lower.contains("context_length_exceeded")
        || lower.contains("prompt is too long")
        || lower.contains("maximum context length")
        || lower.contains("context window")
        || lower.contains("token limit exceeded")
    {
        return StatefulRpcError::Upstream {
            kind: UpstreamFailure::ContextOverflow,
            message,
            refusal: None,
        };
    }
    if lower.contains("monthly allowance")
        || lower.contains("quota exceeded")
        || lower.contains("billing")
        || lower.contains("insufficient_quota")
    {
        return StatefulRpcError::Upstream {
            kind: UpstreamFailure::QuotaExhausted,
            message,
            refusal: None,
        };
    }
    if lower.contains("429")
        || lower.contains("rate limit")
        || lower.contains("rate_limit")
        || lower.contains("resource_exhausted")
        || lower.contains("too many requests")
    {
        return StatefulRpcError::RateLimited { code: 429, message };
    }
    if lower.contains("401")
        || lower.contains("403")
        || lower.contains("no longer valid")
        || lower.contains("run /login")
        || lower.contains("invalid_grant")
        || lower.contains("unauthorized")
        || lower.contains("authentication")
        || lower.contains("no api key")
        || lower.contains("credentials")
    {
        return StatefulRpcError::Upstream {
            kind: UpstreamFailure::AuthRequired,
            message,
            refusal: None,
        };
    }
    if lower.contains("overloaded")
        || lower.contains("502")
        || lower.contains("503")
        || lower.contains("504")
        || lower.contains("service unavailable")
    {
        return StatefulRpcError::Upstream {
            kind: UpstreamFailure::Unavailable,
            message,
            refusal: None,
        };
    }
    StatefulRpcError::Rpc {
        code: -32000,
        message,
    }
}
