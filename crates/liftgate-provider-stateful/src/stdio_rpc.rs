//! Cancel-safe JSON-RPC 2.0 stdio framing and request/notification multiplexer.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::Duration;

use bytes::Bytes;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use thiserror::Error;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    process::{Child, Command},
    sync::{mpsc, oneshot, watch},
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

    #[error("provider stdio process exited unexpectedly ({status_label})")]
    UnexpectedExit { status_label: String },

    #[error("failed to serialize or decode JSON-RPC payload")]
    Json(#[from] serde_json::Error),

    #[error("upstream rate limit reached ({code}): {message}")]
    RateLimited { code: i64, message: String },

    #[error("JSON-RPC error ({code}): {message}")]
    Rpc { code: i64, message: String },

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
            | Self::Timeout { .. } => false,
            Self::ChannelClosed | Self::UnexpectedExit { .. } => true,
        }
    }
}

/// Spawn parameters for a stateful stdio provider child process.
#[derive(Clone, Debug)]
pub struct StdioSpawnConfig {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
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
    error: Option<RawRpcError>,
}

#[derive(Debug, Deserialize)]
struct RawRpcError {
    code: i64,
    message: String,
}

/// Incoming server-initiated notification or request observed on stdout.
#[derive(Clone, Debug)]
pub struct RpcInboundMessage {
    pub id: Option<Value>,
    pub method: String,
    pub params: Value,
}

const MAX_STDERR_LINES: usize = 64;
const MAX_STDERR_LINE_BYTES: usize = 1_024;
const MAX_STDERR_FRAME_BYTES: usize = 64 * 1_024;
const MAX_STDERR_SUMMARY_BYTES: usize = 2_048;
const POST_EXIT_STDERR_GRACE: Duration = Duration::from_millis(25);

const _: () = assert!(
    MAX_STDERR_LINE_BYTES < MAX_STDERR_SUMMARY_BYTES,
    "summary budget must fit at least one truncated stderr line"
);

fn truncate_utf8_prefix(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let idx = s.floor_char_boundary(max_bytes);
    s.get(..idx).unwrap_or(s)
}

fn is_secret_env_pair(key: &str, value: &str) -> Option<String> {
    let upper = key.to_ascii_uppercase();
    let trimmed = value.trim();
    // Skip very short values (e.g. "1" or "auto") so common words in stderr aren't over-redacted.
    if trimmed.len() >= 8
        && (upper.contains("KEY")
            || upper.contains("TOKEN")
            || upper.contains("SECRET")
            || upper.contains("AUTH")
            || upper.contains("PASSWORD")
            || upper.contains("CREDENTIAL"))
    {
        Some(value.to_owned())
    } else {
        None
    }
}

fn collect_secret_env_values(env: &[(String, String)]) -> Vec<String> {
    let mut secrets: Vec<String> = env
        .iter()
        .filter_map(|(k, v)| is_secret_env_pair(k, v))
        .chain(std::env::vars().filter_map(|(k, v)| is_secret_env_pair(&k, &v)))
        .collect();
    secrets.sort_by_key(|v| std::cmp::Reverse(v.len()));
    secrets.dedup();
    secrets
}

fn redact_secrets<'a>(input: &'a str, secrets: &[String]) -> std::borrow::Cow<'a, str> {
    if secrets.is_empty() || !secrets.iter().any(|s| input.contains(s.as_str())) {
        return std::borrow::Cow::Borrowed(input);
    }
    let mut redacted = input.to_owned();
    for secret in secrets {
        if !secret.is_empty() && redacted.contains(secret.as_str()) {
            redacted = redacted.replace(secret.as_str(), "[REDACTED]");
        }
    }
    std::borrow::Cow::Owned(redacted)
}

fn sanitize_stderr_line(raw: &str, secrets: &[String]) -> Option<String> {
    let redacted = redact_secrets(raw.trim(), secrets);
    let mut cleaned = String::with_capacity(redacted.len().min(MAX_STDERR_LINE_BYTES));
    for ch in redacted.chars() {
        if ch.is_control() {
            cleaned.push(' ');
        } else {
            cleaned.push(ch);
        }
    }
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    let capped = truncate_utf8_prefix(trimmed, MAX_STDERR_LINE_BYTES).trim_end();
    (!capped.is_empty()).then(|| capped.to_owned())
}

fn push_stderr_line(ring: &Mutex<VecDeque<String>>, line: String) {
    let mut guard = match ring.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    if guard.len() >= MAX_STDERR_LINES {
        let _ = guard.pop_front();
    }
    guard.push_back(line);
}

/// Formats an OS exit status using only gateway-known fields (`exit code N` / termination signal).
#[must_use]
pub fn format_exit_status(status: ExitStatus) -> String {
    match status.code() {
        Some(code) => format!("exit code {code}"),
        None => format!("terminated ({status})"),
    }
}

fn format_diagnostic_summary(
    status: Option<ExitStatus>,
    lines: &VecDeque<String>,
) -> Option<String> {
    if status.is_none() && lines.is_empty() {
        return None;
    }
    let status_prefix = status.map(format_exit_status);
    let mut budget = MAX_STDERR_SUMMARY_BYTES;
    if let Some(ref prefix) = status_prefix {
        budget = budget.saturating_sub(prefix.len().saturating_add("; stderr: ".len()));
    } else {
        budget = budget.saturating_sub("stderr: ".len());
    }

    let mut tail_rev: Vec<&str> = Vec::new();
    let mut used = 0usize;
    for line in lines.iter().rev() {
        let sep = if tail_rev.is_empty() { 0 } else { 3 };
        let needed = line.len().saturating_add(sep);
        if used.saturating_add(needed) <= budget {
            tail_rev.push(line.as_str());
            used = used.saturating_add(needed);
        } else {
            if tail_rev.is_empty() && budget > 3 {
                let slice = truncate_utf8_prefix(line, budget.saturating_sub(3)).trim_end();
                if !slice.is_empty() {
                    tail_rev.push(slice);
                }
            }
            break;
        }
    }
    tail_rev.reverse();
    let stderr_joined = tail_rev.join(" | ");

    match (status_prefix, stderr_joined.is_empty()) {
        (Some(st), false) => Some(format!("{st}; stderr: {stderr_joined}")),
        (Some(st), true) => Some(st),
        (None, false) => Some(format!("stderr: {stderr_joined}")),
        (None, true) => None,
    }
}

/// Shareable handle for reading a spawned stdio child's bounded stderr ring buffer and exit status
/// without extending child stdin lifetime or preventing kill-on-drop cleanup.
#[derive(Clone, Debug)]
pub struct PeerDiagnostics {
    stderr_ring: Arc<Mutex<VecDeque<String>>>,
    exit_status: Arc<Mutex<Option<ExitStatus>>>,
    done_rx: watch::Receiver<bool>,
}

impl PeerDiagnostics {
    /// Returns a chronological snapshot of captured trailing stderr lines (at most 64 lines).
    #[must_use]
    pub fn recent_stderr(&self) -> Vec<String> {
        match self.stderr_ring.lock() {
            Ok(guard) => guard.iter().cloned().collect(),
            Err(poisoned) => poisoned.into_inner().iter().cloned().collect(),
        }
    }

    /// Returns the child process's exit status once the child has terminated.
    #[must_use]
    pub fn exit_status(&self) -> Option<ExitStatus> {
        match self.exit_status.lock() {
            Ok(guard) => *guard,
            Err(poisoned) => *poisoned.into_inner(),
        }
    }

    /// Formats a bounded failure summary from known exit status and recent stderr lines, if any.
    #[must_use]
    pub fn diagnostic_summary(&self) -> Option<String> {
        let status = self.exit_status();
        let guard = match self.stderr_ring.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        format_diagnostic_summary(status, &guard)
    }

    /// Waits briefly for child exit collection and trailing stderr pipe drainage, returning exit status if exited.
    pub async fn wait_for_exit_drain(&self, max_wait: Duration) -> Option<ExitStatus> {
        let mut rx = self.done_rx.clone();
        if !*rx.borrow() {
            let _ = tokio::time::timeout(max_wait, rx.wait_for(|&done| done)).await;
        }
        self.exit_status()
    }

    /// Waits briefly for trailing stderr pipe drainage and child exit collection before formatting.
    pub async fn flush_diagnostic_summary(&self, max_wait: Duration) -> Option<String> {
        let _ = self.wait_for_exit_drain(max_wait).await;
        self.diagnostic_summary()
    }
}

fn process_stderr_chunk(
    chunk: &[u8],
    line_buf: &mut Vec<u8>,
    skipping_oversized: &mut bool,
    ring_ref: &Mutex<VecDeque<String>>,
    secrets: &[String],
) {
    let mut rest = chunk;
    while !rest.is_empty() {
        if *skipping_oversized {
            if let Some(nl_pos) = rest.iter().position(|&b| b == b'\n') {
                *skipping_oversized = false;
                push_stderr_line(ring_ref, "[stderr line exceeded 64 KiB limit]".to_owned());
                rest = rest.get(nl_pos + 1..).unwrap_or(&[]);
            } else {
                break;
            }
            continue;
        }

        if let Some(nl_pos) = rest.iter().position(|&b| b == b'\n') {
            let seg = rest.get(..nl_pos).unwrap_or(&[]);
            if line_buf.len().saturating_add(seg.len()) > MAX_STDERR_FRAME_BYTES {
                line_buf.clear();
                push_stderr_line(ring_ref, "[stderr line exceeded 64 KiB limit]".to_owned());
            } else {
                line_buf.extend_from_slice(seg);
                let decoded = String::from_utf8_lossy(line_buf);
                if let Some(cleaned) = sanitize_stderr_line(&decoded, secrets) {
                    push_stderr_line(ring_ref, cleaned);
                }
                line_buf.clear();
            }
            rest = rest.get(nl_pos + 1..).unwrap_or(&[]);
        } else {
            if line_buf.len().saturating_add(rest.len()) > MAX_STDERR_FRAME_BYTES {
                line_buf.clear();
                *skipping_oversized = true;
            } else {
                line_buf.extend_from_slice(rest);
            }
            break;
        }
    }
}

type PendingMap = Mutex<HashMap<u64, oneshot::Sender<Result<Value, StatefulRpcError>>>>;

/// Active JSON-RPC 2.0 duplex session backed by either a child process or an async test stream.
pub struct StdioRpcPeer {
    next_id: AtomicU64,
    tx: mpsc::Sender<Bytes>,
    pending: Arc<PendingMap>,
    inbound_rx: tokio::sync::Mutex<mpsc::Receiver<RpcInboundMessage>>,
    diagnostics: PeerDiagnostics,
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
            .stderr(Stdio::piped())
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_PAGER", "cat");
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
        let stderr = child.stderr.take().ok_or(StatefulRpcError::ChannelClosed)?;

        let secret_values = collect_secret_env_values(&cfg.env);
        Ok(Self::from_io_parts(
            stdout,
            stdin,
            Some(stderr),
            cfg.max_line_bytes,
            Some(group_guard),
            Some(child),
            secret_values,
        ))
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
        Self::from_io_parts(
            reader,
            writer,
            None::<tokio::io::Empty>,
            max_line_bytes,
            group_guard,
            None,
            Vec::new(),
        )
    }

    /// Constructs a JSON-RPC peer over arbitrary async streams plus a captured stderr stream.
    #[must_use]
    pub fn from_io_with_stderr<R, W, E>(
        reader: R,
        writer: W,
        stderr: E,
        max_line_bytes: usize,
        group_guard: Option<ProcessGroupGuard>,
    ) -> Self
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
        E: AsyncRead + Unpin + Send + 'static,
    {
        Self::from_io_parts(
            reader,
            writer,
            Some(stderr),
            max_line_bytes,
            group_guard,
            None,
            Vec::new(),
        )
    }

    fn from_io_parts<R, W, E>(
        reader: R,
        mut writer: W,
        mut stderr: Option<E>,
        max_line_bytes: usize,
        group_guard: Option<ProcessGroupGuard>,
        mut child: Option<Child>,
        secret_values: Vec<String>,
    ) -> Self
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
        E: AsyncRead + Unpin + Send + 'static,
    {
        let (write_tx, mut write_rx) = mpsc::channel::<Bytes>(128);
        let (inbound_tx, inbound_rx) = mpsc::channel::<RpcInboundMessage>(256);
        let pending: Arc<PendingMap> = Arc::new(Mutex::new(HashMap::new()));
        let cancel = CancellationToken::new();
        let cancel_writer = cancel.clone();
        let cancel_reader = cancel.clone();
        let cancel_stderr = cancel.clone();
        let cancel_guard = cancel.drop_guard();

        let stderr_ring = Arc::new(Mutex::new(VecDeque::with_capacity(MAX_STDERR_LINES)));
        let exit_status = Arc::new(Mutex::new(None));
        let (done_tx, done_rx) = watch::channel(stderr.is_none() && child.is_none());
        let diagnostics = PeerDiagnostics {
            stderr_ring: Arc::clone(&stderr_ring),
            exit_status: Arc::clone(&exit_status),
            done_rx,
        };

        let mut tasks = JoinSet::new();
        if stderr.is_some() || child.is_some() {
            let ring_ref = Arc::clone(&stderr_ring);
            let status_ref = Arc::clone(&exit_status);
            tasks.spawn(async move {
                let mut child_done = child.is_none();
                let mut post_exit_deadline: Option<tokio::time::Instant> = None;
                let mut read_buf = [0u8; 4_096];
                let mut line_buf: Vec<u8> = Vec::with_capacity(1_024);
                let mut skipping_oversized = false;

                loop {
                    if stderr.is_none() && child_done {
                        break;
                    }
                    tokio::select! {
                        biased;
                        () = cancel_stderr.cancelled() => break,
                        res = async {
                            match child.as_mut() {
                                Some(proc_child) => proc_child.wait().await,
                                None => std::future::pending().await,
                            }
                        }, if !child_done => {
                            child_done = true;
                            if let Ok(st) = res {
                                let mut guard = match status_ref.lock() {
                                    Ok(g) => g,
                                    Err(poisoned) => poisoned.into_inner(),
                                };
                                *guard = Some(st);
                            }
                            if stderr.is_some() {
                                post_exit_deadline =
                                    Some(tokio::time::Instant::now() + POST_EXIT_STDERR_GRACE);
                            }
                        }
                        read_res = async {
                            match stderr.as_mut() {
                                Some(err_stream) => err_stream.read(&mut read_buf).await,
                                None => std::future::pending().await,
                            }
                        }, if stderr.is_some() => {
                            match read_res {
                                Ok(0) | Err(_) => {
                                    if !skipping_oversized && !line_buf.is_empty() {
                                        let decoded = String::from_utf8_lossy(&line_buf);
                                        if let Some(cleaned) = sanitize_stderr_line(&decoded, &secret_values) {
                                            push_stderr_line(&ring_ref, cleaned);
                                        }
                                    }
                                    line_buf.clear();
                                    stderr = None;
                                }
                                Ok(n) => {
                                    if let Some(chunk) = read_buf.get(..n) {
                                        process_stderr_chunk(
                                            chunk,
                                            &mut line_buf,
                                            &mut skipping_oversized,
                                            &ring_ref,
                                            &secret_values,
                                        );
                                    }
                                }
                            }
                        }
                        () = async {
                            match post_exit_deadline {
                                Some(dl) => tokio::time::sleep_until(dl).await,
                                None => std::future::pending().await,
                            }
                        }, if post_exit_deadline.is_some() => {
                            break;
                        }
                    }
                }
                let _ = done_tx.send(true);
            });
        }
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
                            let tx_opt = match pending_reader.lock() {
                                Ok(mut map) => map.remove(&id_num),
                                Err(poisoned) => poisoned.into_inner().remove(&id_num),
                            };
                            if let Some(waiter) = tx_opt {
                                let outcome = if let Some(err) = frame.error {
                                    let lower = err.message.to_ascii_lowercase();
                                    if err.code == 429
                                        || err.code == -32029
                                        || lower.contains("429")
                                        || lower.contains("rate limit")
                                        || lower.contains("quota")
                                    {
                                        Err(StatefulRpcError::RateLimited {
                                            code: err.code,
                                            message: err.message,
                                        })
                                    } else {
                                        Err(StatefulRpcError::Rpc {
                                            code: err.code,
                                            message: err.message,
                                        })
                                    }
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
            diagnostics,
            _tasks: tasks,
            _cancel_guard: cancel_guard,
            _group_guard: group_guard,
        }
    }

    /// Returns a cloneable diagnostics handle backed by this peer's bounded stderr ring buffer.
    #[must_use]
    pub fn diagnostics(&self) -> PeerDiagnostics {
        self.diagnostics.clone()
    }

    /// Returns a chronological snapshot of captured trailing stderr lines (at most 64 lines).
    #[must_use]
    pub fn recent_stderr(&self) -> Vec<String> {
        self.diagnostics.recent_stderr()
    }

    /// Returns the child process's exit status once the child has terminated.
    #[must_use]
    pub fn exit_status(&self) -> Option<ExitStatus> {
        self.diagnostics.exit_status()
    }

    /// Formats a bounded diagnostic summary of known exit status and trailing stderr lines.
    #[must_use]
    pub fn diagnostic_summary(&self) -> Option<String> {
        self.diagnostics.diagnostic_summary()
    }

    /// Waits briefly for trailing stderr pipe drainage before formatting diagnostics.
    pub async fn flush_diagnostic_summary(&self, max_wait: Duration) -> Option<String> {
        self.diagnostics.flush_diagnostic_summary(max_wait).await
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
}
