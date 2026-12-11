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
    /// How the child frames its records on stdout.
    pub framing: RpcFraming,
}

/// How a stdio child frames the records it writes, one JSON object per line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RpcFraming {
    /// JSON-RPC 2.0 (`codex app-server`, ACP agents).
    #[default]
    JsonRpc,
    /// Pi's RPC mode: `{"type": "response", "id", "success", "data" | "error"}` answers its
    /// commands, and every other record (session events, extension UI requests) arrives as an
    /// inbound message named by its `type`, the whole record as its params.
    PiJsonl,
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

type Waiter = oneshot::Sender<Result<Value, StatefulRpcError>>;

/// The requests waiting on a response, and whether the reader has stopped: once it has, no
/// response will come, so a new request fails at once instead of waiting forever.
#[derive(Default)]
struct Pending {
    reader_gone: bool,
    waiters: HashMap<u64, Waiter>,
}

type PendingMap = Mutex<Pending>;

fn lock_pending(pending: &PendingMap) -> std::sync::MutexGuard<'_, Pending> {
    pending
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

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

        let mut peer = Self::from_io_with_framing(
            stdout,
            stdin,
            cfg.max_line_bytes,
            Some(group_guard),
            cfg.framing,
        );
        peer._tasks.spawn(async move {
            let _ = child.wait().await;
        });
        Ok(peer)
    }

    /// Constructs a JSON-RPC peer over arbitrary async reader and writer streams.
    #[must_use]
    pub fn from_io<R, W>(
        reader: R,
        writer: W,
        max_line_bytes: usize,
        group_guard: Option<ProcessGroupGuard>,
    ) -> Self
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        Self::from_io_with_framing(
            reader,
            writer,
            max_line_bytes,
            group_guard,
            RpcFraming::JsonRpc,
        )
    }

    /// Constructs a peer over arbitrary async reader and writer streams, reading `framing`.
    #[must_use]
    pub fn from_io_with_framing<R, W>(
        reader: R,
        mut writer: W,
        max_line_bytes: usize,
        group_guard: Option<ProcessGroupGuard>,
        framing: RpcFraming,
    ) -> Self
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (write_tx, mut write_rx) = mpsc::channel::<Bytes>(128);
        let (inbound_tx, inbound_rx) = mpsc::channel::<RpcInboundMessage>(256);
        let pending: Arc<PendingMap> = Arc::new(Mutex::new(Pending::default()));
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
                        if framing == RpcFraming::PiJsonl {
                            match pi_record(trimmed) {
                                PiRecord::Response { id, outcome } => {
                                    let waiter = lock_pending(&pending_reader).waiters.remove(&id);
                                    if let Some(waiter) = waiter {
                                        let _ = waiter.send(outcome);
                                    }
                                }
                                PiRecord::Inbound(msg) => {
                                    if inbound_tx.send(msg).await.is_err() {
                                        break;
                                    }
                                }
                                PiRecord::Ignored => {}
                            }
                            continue;
                        }
                        let Ok(frame) = serde_json::from_str::<RawRpcFrame>(trimmed) else {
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
                            let tx_opt = lock_pending(&pending_reader).waiters.remove(&id_num);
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
            let waiters: Vec<Waiter> = {
                let mut pending = lock_pending(&pending_reader);
                pending.reader_gone = true;
                pending.waiters.drain().map(|(_, w)| w).collect()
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

    /// Returns `true` once the child can no longer answer: its stdin channel has closed, or its
    /// output has ended (it exited, or its output broke).
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.tx.is_closed() || lock_pending(&self.pending).reader_gone
    }

    /// Registers request `id`'s waiter, unless the reader has stopped.
    fn register(
        &self,
        id: u64,
    ) -> Result<oneshot::Receiver<Result<Value, StatefulRpcError>>, StatefulRpcError> {
        let (tx, rx) = oneshot::channel();
        let mut pending = lock_pending(&self.pending);
        if pending.reader_gone {
            return Err(StatefulRpcError::ChannelClosed);
        }
        pending.waiters.insert(id, tx);
        Ok(rx)
    }

    fn unregister(&self, id: u64) {
        lock_pending(&self.pending).waiters.remove(&id);
    }

    /// Dispatches a JSON-RPC 2.0 request and returns a `'static` response receiver so callers
    /// can suspend an in-flight request (such as `session/prompt`) across HTTP turns.
    pub async fn start_request<P: Serialize>(
        &self,
        method: &str,
        params: &P,
    ) -> Result<oneshot::Receiver<Result<Value, StatefulRpcError>>, StatefulRpcError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let rx = self.register(id)?;

        let payload = serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let mut encoded = serde_json::to_vec(&payload)?;
        encoded.push(b'\n');
        if self.tx.send(Bytes::from(encoded)).await.is_err() {
            self.unregister(id);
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

    /// Sends a Pi / OMP RPC command (`{"id", "type": command, ...fields}`) and awaits its
    /// `response`, returning both the sent string `id` and `data`.
    pub async fn pi_command_with_id(
        &self,
        command: &str,
        fields: &Value,
    ) -> Result<(String, Value), StatefulRpcError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let id_str = id.to_string();
        let mut record = fields.as_object().cloned().unwrap_or_default();
        record.insert("id".to_owned(), Value::String(id_str.clone()));
        record.insert("type".to_owned(), Value::String(command.to_owned()));
        let mut encoded = serde_json::to_vec(&Value::Object(record))?;
        encoded.push(b'\n');

        let rx = self.register(id)?;
        if self.tx.send(Bytes::from(encoded)).await.is_err() {
            self.unregister(id);
            return Err(StatefulRpcError::ChannelClosed);
        }
        let val = rx.await.map_err(|_| StatefulRpcError::ChannelClosed)??;
        Ok((id_str, val))
    }

    /// Sends a Pi / OMP RPC command (`{"id", "type": command, ...fields}`) and awaits its
    /// `response`: its `data`, or its `error` as a typed failure.
    pub async fn pi_command(
        &self,
        command: &str,
        fields: &Value,
    ) -> Result<Value, StatefulRpcError> {
        self.pi_command_with_id(command, fields)
            .await
            .map(|(_, val)| val)
    }

    /// Answers Pi's extension dialog `ui_id`: with `value`, or cancelled when `None`.
    pub async fn send_pi_ui_response(
        &self,
        ui_id: &str,
        value: Option<&str>,
    ) -> Result<(), StatefulRpcError> {
        let record = match value {
            Some(value) => {
                serde_json::json!({ "type": "extension_ui_response", "id": ui_id, "value": value })
            }
            None => {
                serde_json::json!({ "type": "extension_ui_response", "id": ui_id, "cancelled": true })
            }
        };
        let mut encoded = serde_json::to_vec(&record)?;
        encoded.push(b'\n');
        self.tx
            .send(Bytes::from(encoded))
            .await
            .map_err(|_| StatefulRpcError::ChannelClosed)
    }

    /// Completes a suspended `omp --mode rpc` native `host_tool_call` (`host_tool_result`).
    pub async fn send_omp_host_tool_result(
        &self,
        host_req_id: &str,
        content: Vec<Value>,
        is_error: bool,
    ) -> Result<(), StatefulRpcError> {
        let record = serde_json::json!({
            "type": "host_tool_result",
            "id": host_req_id,
            "result": {
                "content": content,
                "details": {},
            },
            "isError": is_error,
        });
        let mut encoded = serde_json::to_vec(&record)?;
        encoded.push(b'\n');
        self.tx
            .send(Bytes::from(encoded))
            .await
            .map_err(|_| StatefulRpcError::ChannelClosed)
    }
}

/// One line of Pi's RPC output.
enum PiRecord {
    /// The answer to command `id`.
    Response {
        id: u64,
        outcome: Result<Value, StatefulRpcError>,
    },
    Inbound(RpcInboundMessage),
    /// Not a record (or an answer to no command of ours).
    Ignored,
}

fn pi_record(line: &str) -> PiRecord {
    let Ok(record) = serde_json::from_str::<Value>(line) else {
        return PiRecord::Ignored;
    };
    let Some(kind) = record
        .get("type")
        .and_then(Value::as_str)
        .map(str::to_owned)
    else {
        return PiRecord::Ignored;
    };
    if kind != "response" {
        return PiRecord::Inbound(RpcInboundMessage {
            id: record.get("id").cloned(),
            method: kind,
            params: record,
        });
    }
    // The gateway's command ids are numbers sent as strings; a parse failure answers no command.
    let Some(id) = record
        .get("id")
        .and_then(Value::as_str)
        .and_then(|id| id.parse().ok())
    else {
        return PiRecord::Ignored;
    };
    let outcome = if record.get("success").and_then(Value::as_bool) == Some(true) {
        Ok(record.get("data").cloned().unwrap_or(Value::Null))
    } else {
        let text = record
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("pi refused the command");
        Err(crate::pi::classify_pi_error(text))
    };
    PiRecord::Response { id, outcome }
}
