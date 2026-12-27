//! Cancel-safe JSON-RPC 2.0 stdio framing and request/notification multiplexer.

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{
    Arc, Mutex, MutexGuard, OnceLock, PoisonError,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::Duration;

use bytes::Bytes;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use thiserror::Error;
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt},
    process::Command,
    sync::{Semaphore, mpsc, oneshot},
    task::JoinSet,
};
use tokio_stream::StreamExt;
use tokio_util::{
    codec::{FramedRead, LinesCodec},
    sync::{CancellationToken, DropGuard},
};

use crate::job::{ProcessGroupError, ProcessGroupGuard, configure_command_group};
use crate::sessions::{
    Delivery, Inbox, Listener, MAX_UNREAD_BYTES, Opening, Outcome, Requests, Routes, SessionKind,
};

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

    #[error("CodeBuddy MCP bridge failed because {reason}")]
    CodeBuddyMcp { reason: &'static str },

    /// One answer of the CLI is larger than the gateway reads. A chunked record over the limit
    /// names no request until it is whole, so it stops the reader and fails every waiter.
    #[error("the provider CLI sent an answer over the {limit}-byte limit")]
    OutputTooLarge { limit: usize },
}

impl StatefulRpcError {
    pub(crate) fn timeout(limit: Duration) -> Self {
        Self::Timeout {
            elapsed_ms: u64::try_from(limit.as_millis()).unwrap_or(u64::MAX),
        }
    }

    /// Whether the next conversation should get another process than the one that failed so: it
    /// may be broken, or still hold a sign-in that was replaced meanwhile.
    #[must_use]
    pub const fn discredits_process(&self) -> bool {
        match self {
            Self::ChannelClosed
            | Self::Timeout { .. }
            | Self::OutputTooLarge { .. }
            | Self::RateLimited { .. }
            | Self::Upstream {
                kind:
                    UpstreamFailure::QuotaExhausted
                    | UpstreamFailure::RateLimited
                    | UpstreamFailure::AuthRequired,
                ..
            } => true,
            Self::Spawn { .. }
            | Self::ProcessGroup(_)
            | Self::Json(_)
            | Self::Rpc { .. }
            | Self::CodeBuddyMcp { .. }
            | Self::Upstream { .. } => false,
        }
    }

    /// Whether the process runs but may hang, or hold a sign-in that was replaced meanwhile. The
    /// same request can then do in a new one.
    #[must_use]
    pub const fn shows_stale_process(&self) -> bool {
        matches!(
            self,
            Self::Timeout { .. }
                | Self::Upstream {
                    kind: UpstreamFailure::AuthRequired,
                    ..
                }
        )
    }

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
            | Self::Timeout { .. }
            | Self::CodeBuddyMcp { .. }
            | Self::OutputTooLarge { .. } => false,
            Self::ChannelClosed => true,
        }
    }
}

/// Why an upstream failed a turn, as its typed error says.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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
    /// The model asked for by name is not one the CLI's sign-ins serve.
    ModelUnavailable,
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
#[derive(Clone, Debug, PartialEq, Eq)]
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

impl StdioSpawnConfig {
    /// The program with everything but its arguments.
    pub(crate) fn command(&self) -> Command {
        let mut cmd = Command::new(&self.program);
        cmd.current_dir(&self.cwd)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_PAGER", "cat");
        for k in &self.env_remove {
            cmd.env_remove(k);
        }
        for (k, v) in &self.env {
            cmd.env(k, v);
        }
        configure_command_group(&mut cmd);
        cmd
    }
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

/// How long a process that others use too may take to open a session or to accept a turn.
pub(crate) const START_ANSWER_TIMEOUT: Duration = Duration::from_secs(60);

/// What goes to the child, one JSON object per line.
struct Outbox {
    next_id: AtomicU64,
    tx: mpsc::Sender<Bytes>,
}

impl Outbox {
    fn next_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    fn line(value: &Value) -> Result<Bytes, StatefulRpcError> {
        let mut line = serde_json::to_vec(value)?;
        line.push(b'\n');
        Ok(Bytes::from(line))
    }

    async fn send(&self, value: &Value) -> Result<(), StatefulRpcError> {
        self.tx
            .send(Self::line(value)?)
            .await
            .map_err(|_| StatefulRpcError::ChannelClosed)
    }

    /// Sends from where nothing can wait: a full queue is waited for in the background.
    fn push(&self, value: &Value) {
        let Ok(line) = Self::line(value) else { return };
        if let Err(mpsc::error::TrySendError::Full(line)) = self.tx.try_send(line)
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let tx = self.tx.clone();
            runtime.spawn(async move {
                let _ = tx.send(line).await;
            });
        }
    }

    /// Sends requests whose answers nobody needs.
    fn push_requests(&self, requests: Requests) {
        for (method, params) in requests {
            self.push(&request(self.next_id(), method, &params));
        }
    }
}

fn request<P: Serialize>(id: u64, method: &str, params: &P) -> Value {
    serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params,
    })
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A connection with a child process or an async test stream. It ends with its last peer.
struct Connection {
    out: Arc<Outbox>,
    routes: Arc<Mutex<Routes>>,
    /// Set when no further session should open here.
    retired: AtomicBool,
    /// Set when the sessions it has should not go on here either.
    broken: AtomicBool,
    _tasks: JoinSet<()>,
    _cancel_guard: DropGuard,
    _group_guard: Option<ProcessGroupGuard>,
}

/// The end of a JSON-RPC 2.0 connection that one session talks through: all of a process of its
/// own, or its share of one that serves several sessions.
pub struct StdioRpcPeer {
    connection: Arc<Connection>,
    /// Set once messages can come: for a shared process with the peer's session.
    inbox: OnceLock<Arc<Inbox>>,
    /// What the connection knows this peer by, if it shares its process.
    shares_as: Option<u64>,
}

impl Drop for StdioRpcPeer {
    fn drop(&mut self) {
        if let Some(peer) = self.shares_as {
            let end = lock(&self.connection.routes).leave(peer);
            self.connection.out.push_requests(end);
        }
    }
}

impl StdioRpcPeer {
    /// Spawns a supervised child process in its own OS process group and starts framing tasks.
    pub fn spawn(cfg: &StdioSpawnConfig) -> Result<Self, StatefulRpcError> {
        let mut cmd = cfg.command();
        cmd.args(&cfg.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());

        let mut child = crate::job::spawn_group(cmd).map_err(|source| StatefulRpcError::Spawn {
            program: cfg.program.display().to_string(),
            source,
        })?;
        let group_guard = ProcessGroupGuard::attach(&child)?;
        let stdin = child.stdin.take().ok_or(StatefulRpcError::ChannelClosed)?;
        let stdout = child.stdout.take().ok_or(StatefulRpcError::ChannelClosed)?;

        let mut tasks = JoinSet::new();
        tasks.spawn(async move {
            let _ = child.wait().await;
        });
        Ok(Self::connect(
            tasks,
            stdout,
            stdin,
            cfg.max_line_bytes,
            Some(group_guard),
            cfg.framing,
        ))
    }

    /// Spawns a process whose sessions each talk through a peer of their own ([`Self::share`]).
    pub(crate) fn spawn_shared(
        cfg: &StdioSpawnConfig,
        kind: SessionKind,
    ) -> Result<Self, StatefulRpcError> {
        Ok(Self::spawn(cfg)?.serve(kind, MAX_UNREAD_BYTES))
    }

    /// Lets sessions share this connection. Each may leave `max_unread` bytes unread.
    pub(crate) fn serve(self, kind: SessionKind, max_unread: usize) -> Self {
        lock(&self.connection.routes).share(kind, max_unread);
        self
    }

    /// A peer for another session of this process. It gets nothing until [`Self::open_session`]
    /// names the session, and ends that session when it is dropped.
    #[must_use]
    pub(crate) fn share(&self) -> Self {
        Self {
            connection: Arc::clone(&self.connection),
            inbox: OnceLock::new(),
            shares_as: Some(self.connection.out.next_id()),
        }
    }

    /// Whether this is the only peer left of its process.
    #[must_use]
    pub(crate) fn is_alone(&self) -> bool {
        Arc::strong_count(&self.connection) == 1
    }

    /// Whether both peers talk to one process.
    #[must_use]
    pub(crate) fn is_with(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.connection, &other.connection)
    }

    /// Lets the sessions of this process finish, and no other open in it.
    pub(crate) fn retire(&self) {
        self.connection.retired.store(true, Ordering::Relaxed);
    }

    /// Takes note of a failure: no other session opens in a process that may be its cause, and one
    /// that hangs or is signed out counts as closed.
    pub fn blame(&self, err: &StatefulRpcError) {
        if err.discredits_process() {
            self.retire();
        }
        if err.shows_stale_process() {
            self.connection.broken.store(true, Ordering::Relaxed);
        }
    }

    /// Whether another session may open in this process.
    #[must_use]
    pub(crate) fn takes_sessions(&self) -> bool {
        !self.connection.retired.load(Ordering::Relaxed)
            && !self.is_closed()
            && !lock(&self.connection.routes).is_slow_to_open()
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
        writer: W,
        max_line_bytes: usize,
        group_guard: Option<ProcessGroupGuard>,
        framing: RpcFraming,
    ) -> Self
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        Self::connect(
            JoinSet::new(),
            reader,
            writer,
            max_line_bytes,
            group_guard,
            framing,
        )
    }

    pub(crate) fn connect<R, W>(
        mut tasks: JoinSet<()>,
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
        let (inbound_tx, inbox) = Inbox::new(256);
        let routes = Arc::new(Mutex::new(Routes::default()));
        let out = Arc::new(Outbox {
            next_id: AtomicU64::new(1),
            tx: write_tx,
        });
        let cancel = CancellationToken::new();
        let cancel_writer = cancel.clone();
        let cancel_reader = cancel.clone();
        let cancel_guard = cancel.drop_guard();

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

        let answers = Arc::clone(&routes);
        let out_reader = Arc::clone(&out);
        tasks.spawn(async move {
            let mut lines =
                FramedRead::new(reader, LinesCodec::new_with_max_length(max_line_bytes));
            let mut chunks = PiChunks::default();
            let mut too_large = false;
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
                            let mut record = pi_record(trimmed);
                            if let PiRecord::Chunk(chunk) = &record {
                                record = match chunks.push(chunk) {
                                    Ok(Some(whole)) => pi_record(&whole),
                                    Ok(None) => PiRecord::Ignored,
                                    // What it answers is not known until it is whole: the
                                    // reader stops, as after any broken frame.
                                    Err(fault) => {
                                        too_large = fault == ChunkFault::TooLarge;
                                        break;
                                    }
                                };
                            } else if !chunks.bytes.is_empty() {
                                // Its chunks come uninterrupted: anything between two of them
                                // breaks the record.
                                break;
                            }
                            match record {
                                PiRecord::Response { id, outcome } => {
                                    lock(&answers).answer(id, outcome);
                                }
                                PiRecord::Inbound(msg) => {
                                    if inbound_tx.send((0, msg)).await.is_err() {
                                        break;
                                    }
                                }
                                PiRecord::Ignored | PiRecord::Chunk(_) => {}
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
                            let delivery = lock(&answers).deliver(msg, trimmed.len());
                            match delivery {
                                Delivery::Done => {}
                                Delivery::Peer(msg) => {
                                    if inbound_tx.send((0, msg)).await.is_err() {
                                        break;
                                    }
                                }
                                Delivery::Overrun(end) => out_reader.push_requests(end),
                                // The CLI may wait for this answer before it goes on.
                                Delivery::Unanswered(id) => out_reader.push(&serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "error": { "code": -32601, "message": "No session takes this request." },
                                })),
                            }
                        } else if let Some(id_val) = frame.id
                            && let Some(id_num) = id_val.as_u64()
                        {
                            let outcome = match frame.error {
                                Some(err) => Err(rpc_error(&err)),
                                None => Ok(frame.result.unwrap_or(Value::Null)),
                            };
                            let unwanted = lock(&answers).answer(id_num, outcome);
                            out_reader.push_requests(unwanted);
                        }
                    }
                }
            }
            lock(&answers).close(|| {
                if too_large {
                    StatefulRpcError::OutputTooLarge {
                        limit: PI_MAX_CHUNKED_RECORD_BYTES,
                    }
                } else {
                    StatefulRpcError::ChannelClosed
                }
            });
        });

        Self {
            connection: Arc::new(Connection {
                out,
                routes,
                retired: AtomicBool::new(false),
                broken: AtomicBool::new(false),
                _tasks: tasks,
                _cancel_guard: cancel_guard,
                _group_guard: group_guard,
            }),
            inbox: OnceLock::from(inbox),
            shares_as: None,
        }
    }

    /// Returns `true` once the child can no longer answer: its stdin channel has closed, its
    /// output has ended (it exited, or its output broke), this peer's session has, or it was
    /// [blamed](Self::blame) for a hang or a lost sign-in.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.connection.broken.load(Ordering::Relaxed)
            || self.connection.out.tx.is_closed()
            || lock(&self.connection.routes).reader_gone
            || self.inbox.get().is_some_and(|inbox| inbox.has_ended())
    }

    /// Sends `message` as request `id`.
    async fn send_request(
        &self,
        id: u64,
        message: &Value,
        opening: Opening,
    ) -> Result<oneshot::Receiver<Outcome>, StatefulRpcError> {
        let line = Outbox::line(message)?;
        let Connection { out, routes, .. } = &*self.connection;
        // Nothing waits for an answer before its request is certain to go out.
        let room = out.tx.reserve().await;
        let room = room.map_err(|_| StatefulRpcError::ChannelClosed)?;
        let answer = lock(routes).wait(id, opening);
        let answer = answer.ok_or(StatefulRpcError::ChannelClosed)?;
        room.send(line);
        Ok(answer)
    }

    async fn start_rpc<P: Serialize>(
        &self,
        method: &str,
        params: &P,
        opening: Opening,
    ) -> Result<oneshot::Receiver<Outcome>, StatefulRpcError> {
        let id = self.connection.out.next_id();
        self.send_request(id, &request(id, method, params), opening)
            .await
    }

    /// The answer to a request that belongs to the opening of a session. A CLI that takes too long
    /// for it may hang.
    async fn opening_request<P: Serialize>(
        &self,
        method: &str,
        params: &P,
        opening: Opening,
    ) -> Result<Value, StatefulRpcError> {
        let answered = async {
            let answer = self.start_rpc(method, params, opening).await?;
            answer.await.map_err(|_| StatefulRpcError::ChannelClosed)?
        };
        tokio::time::timeout(START_ANSWER_TIMEOUT, answered)
            .await
            .map_err(|_| StatefulRpcError::timeout(START_ANSWER_TIMEOUT))?
    }

    /// Asks for what has to be known before [`Self::open_session`].
    pub(crate) async fn ask_before_opening<P: Serialize>(
        &self,
        method: &str,
        params: &P,
    ) -> Result<Value, StatefulRpcError> {
        self.opening_request(method, params, Opening::Prepares)
            .await
    }

    /// Sends the request that opens this peer's session and returns the CLI's answer. In a shared
    /// process, the messages of that session come to this peer from then on.
    pub async fn open_session<P: Serialize>(
        &self,
        method: &str,
        params: &P,
    ) -> Result<Value, StatefulRpcError> {
        let Some(peer) = self.shares_as else {
            return self.request(method, params).await;
        };
        // Only the bytes are limited.
        let (sender, inbox) = Inbox::new(Semaphore::MAX_PERMITS);
        self.inbox
            .set(Arc::clone(&inbox))
            .map_err(|_| StatefulRpcError::ChannelClosed)?;
        let listener = Listener {
            peer,
            sender,
            inbox,
        };
        self.opening_request(method, params, Opening::For(listener))
            .await
    }

    /// Dispatches a JSON-RPC 2.0 request and returns a `'static` response receiver so callers
    /// can suspend an in-flight request (such as `session/prompt`) across HTTP turns.
    pub async fn start_request<P: Serialize>(
        &self,
        method: &str,
        params: &P,
    ) -> Result<oneshot::Receiver<Outcome>, StatefulRpcError> {
        self.start_rpc(method, params, Opening::No).await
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
        let message = serde_json::json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        self.connection.out.send(&message).await
    }

    /// Sends a JSON-RPC 2.0 response to a server-initiated request (such as permission approval).
    pub async fn respond<R: Serialize>(
        &self,
        id: Value,
        result: &R,
    ) -> Result<(), StatefulRpcError> {
        let message = serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result,
        });
        self.connection.out.send(&message).await
    }

    /// Receives the next inbound notification or server-initiated request.
    pub async fn next_inbound(&self) -> Option<RpcInboundMessage> {
        self.inbox.get()?.next().await
    }

    /// Fails when messages were freed because this peer left too many unread. Its session is over
    /// then, and what it got is not the whole answer.
    pub(crate) fn ensure_nothing_lost(&self) -> Result<(), StatefulRpcError> {
        if self.inbox.get().is_some_and(|inbox| inbox.was_cut()) {
            return Err(StatefulRpcError::Rpc {
                code: -32603,
                message: "the client fell too far behind the provider's output".to_owned(),
            });
        }
        Ok(())
    }

    /// Non-blocking drain of any already-buffered inbound notifications before closing a turn.
    pub fn try_next_inbound(&self) -> Option<RpcInboundMessage> {
        self.inbox.get()?.try_next()
    }

    /// Sends a Pi RPC command (`{"id", "type": command, ...fields}`) and awaits its `response`:
    /// the id it was sent with (Oh My Pi names it again when a `prompt` is done), and its `data`
    /// or its `error` as a typed failure.
    pub async fn pi_command_with_id(
        &self,
        command: &str,
        fields: &Value,
    ) -> Result<(String, Value), StatefulRpcError> {
        let id = self.connection.out.next_id();
        let sent_id = id.to_string();
        let mut record = fields.as_object().cloned().unwrap_or_default();
        record.insert("id".to_owned(), Value::String(sent_id.clone()));
        record.insert("type".to_owned(), Value::String(command.to_owned()));
        let rx = self
            .send_request(id, &Value::Object(record), Opening::No)
            .await?;
        let data = rx.await.map_err(|_| StatefulRpcError::ChannelClosed)??;
        Ok((sent_id, data))
    }

    /// [`Self::pi_command_with_id`], for a command whose id nothing names again.
    pub async fn pi_command(
        &self,
        command: &str,
        fields: &Value,
    ) -> Result<Value, StatefulRpcError> {
        let (_, data) = self.pi_command_with_id(command, fields).await?;
        Ok(data)
    }

    /// Sends a Pi RPC record the CLI does not answer (a dialog's or a host tool call's result).
    pub async fn send_pi_record(&self, record: &Value) -> Result<(), StatefulRpcError> {
        self.connection.out.send(record).await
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
        self.send_pi_record(&record).await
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
    /// One `rpc_chunk` of a record Oh My Pi split (see [`PiChunks`]).
    Chunk(Value),
    /// Not a record (or an answer to no command of ours).
    Ignored,
}

/// The largest record put back together from `rpc_chunk`s (Oh My Pi's own limit is 64 MiB).
const PI_MAX_CHUNKED_RECORD_BYTES: usize = 16 * 1024 * 1024;

/// A record Oh My Pi sends in pieces, being put back together. Once `negotiate_protocol` chose
/// its protocol 2, a record over 1 MiB (the models of an instance signed in to an aggregator)
/// arrives as an uninterrupted run of `rpc_chunk` records, each `{chunkId, index, count,
/// byteLength, data}` with `data` a base64 piece of the record's JSON, instead of failing.
#[derive(Default)]
struct PiChunks {
    id: String,
    count: u64,
    next: u64,
    len: usize,
    bytes: Vec<u8>,
}

/// Why a chunked record cannot be put back together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChunkFault {
    /// Over [`PI_MAX_CHUNKED_RECORD_BYTES`].
    TooLarge,
    /// A chunk that is not the next one of its record, or not a chunk at all.
    Broken,
}

impl PiChunks {
    /// Takes the next chunk: the whole record with its last one, `None` while more are to come.
    fn push(&mut self, chunk: &Value) -> Result<Option<String>, ChunkFault> {
        use base64::Engine as _;
        let number = |key| chunk.get(key).and_then(Value::as_u64);
        let text = |key| chunk.get(key).and_then(Value::as_str);
        let fields = || {
            let len = usize::try_from(number("byteLength")?).ok()?;
            let piece = base64::engine::general_purpose::STANDARD
                .decode(text("data")?)
                .ok()?;
            Some((
                text("chunkId")?,
                number("index")?,
                number("count")?,
                len,
                piece,
            ))
        };
        let (id, index, count, len, piece) = fields().ok_or(ChunkFault::Broken)?;
        if len > PI_MAX_CHUNKED_RECORD_BYTES {
            return Err(ChunkFault::TooLarge);
        }
        if index == 0 {
            *self = Self {
                id: id.to_owned(),
                count,
                next: 0,
                len,
                bytes: Vec::new(),
            };
        }
        let expected =
            id == self.id && index == self.next && count == self.count && len == self.len;
        if !expected || self.bytes.len().saturating_add(piece.len()) > len {
            return Err(ChunkFault::Broken);
        }
        self.bytes.extend_from_slice(&piece);
        self.next = self.next.saturating_add(1);
        if self.next < count {
            return Ok(None);
        }
        let whole = std::mem::take(self).bytes;
        (whole.len() == len)
            .then(|| String::from_utf8(whole).ok())
            .flatten()
            .map(Some)
            .ok_or(ChunkFault::Broken)
    }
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
    if kind == "rpc_chunk" {
        return PiRecord::Chunk(record);
    }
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
