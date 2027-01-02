use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};

use bytes::Bytes;
use liftgate_pending_calls::{PendingCalls, Untaken};
use liftgate_resource_budget::{WorkerGate, WorkerPermit};
use liftgate_shared_processes::{Due, OpenSessions, Program, Shift};
use liftgate_types::{
    acp::{
        ACP_PROTOCOL_VERSION, AcpPromptBlock, AntigravityNewMeta, AvailableModel,
        ClientCapabilities, ClientInfo, FsCapabilities, IncomingRpcFrame, InitializeParams,
        InitializeResult, JsonRpcErrorPayload, JsonRpcNotification, JsonRpcRequest,
        JsonRpcResponseOut, McpServerConfig, PermissionOutcome, PromptTurnResult,
        RequestPermissionResult, SessionCancelParams, SessionCloseParams, SessionNewMeta,
        SessionNewParams, SessionNewResult, SessionPromptParams, SessionResumeParams,
        SessionSetModeParams, SessionSetModelParams, SessionUpdateNotification,
        SessionUpdatePayload, SystemPromptAppendMeta,
    },
    config::{AcpModeId, GatewayLimits, ModelId, ProxyUrl, SessionId},
    error::format_error_chain,
    quota::{QuotaFailure, QuotaFailureKind, QuotaSnapshot},
    telemetry::{AcpProcessTelemetry, StderrLogEntry},
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::value::RawValue;
use tokio::{
    io::AsyncWriteExt,
    process::Command,
    sync::{mpsc, oneshot, watch},
    task::JoinSet,
};
use tokio_stream::StreamExt;
use tokio_util::{
    codec::{FramedRead, LinesCodec},
    sync::CancellationToken,
    task::TaskTracker,
};

use crate::{
    error::AcpError,
    job::{ProcessGroupGuard, configure_command_group},
    platform::configure_acp_std_child_env,
    session_pool::SessionPool,
    telemetry::unix_timestamp_ms,
};

const MAX_STDERR_LINES: usize = 100;

/// What a request for an `agy` session answers when the CLI is not installed.
const AGY_NOT_INSTALLED: &str = "Antigravity CLI (`agy`) is not installed; run `lg agy install` or select another provider (`lg provider use <id>`, or `-P <id>` on a launcher)";

/// Use the same program, home and proxy for auxiliary CLI operations as for ACP.
#[derive(Clone, Debug)]
pub struct AgyLaunch {
    pub binary: PathBuf,
    pub proxy: Option<ProxyUrl>,
    pub home: Option<PathBuf>,
    pub folder: Option<liftgate_provider_instances::AgySessionFolder>,
}

/// Static-dispatch trait abstracting ACP agent operations so HTTP handlers & session pooling
/// run with zero `dyn` overhead and deterministic mockability in tests.
pub trait AcpBackend: liftgate_agy_instances::ManagedAgyBackend + Send + Sync + 'static {
    fn available_models(&self) -> Vec<AvailableModel>;

    /// The main agent determines the tool and permission surface of saved sessions.
    fn uses_client_workspace(&self) -> bool {
        false
    }

    /// A turn pins its worker before checkout, including the gap before its
    /// first session lease.
    fn worker_gate(&self) -> Option<&WorkerGate> {
        None
    }

    /// A cold or dead transport needs a worker slot.
    fn needs_worker(&self) -> bool {
        false
    }

    /// Whether a process of it runs.
    fn running(&self) -> bool {
        !self.needs_worker()
    }

    /// Whether its process should give way to a new one.
    fn is_worn(&self) -> bool {
        false
    }

    /// Lets go of an idle session that has to go on in another process, because its own has
    /// ended, belongs to another account or has to make room. `false` when it can stay. Closes it
    /// only in the process that it is open in, never one that has taken it over meanwhile.
    fn release_if_lost(&self, _session_id: &SessionId) -> bool {
        false
    }

    /// Someone signed in again. New sessions open in a process that starts after that.
    fn sign_in_changed(&self) {}

    /// The account was refused. New sessions open in another process, which also gets a sign-in
    /// that happened outside the gateway.
    fn sign_in_refused(&self) {}

    /// Releases an idle process while keeping the instance and its catalog.
    /// Run `on_park` after detaching it and before the first shutdown await,
    /// so cancellation cannot leave cached session IDs pointing to a dead process.
    fn park_if_idle(&self, _on_park: impl FnOnce() + Send) -> impl Future<Output = ()> + Send {
        async {}
    }

    /// Use a separate command session on the instance, never a conversation.
    fn read_plan_quota(
        &self,
        _permit: &liftgate_resource_budget::Permit,
    ) -> impl Future<Output = Result<QuotaSnapshot, QuotaFailure>> + Send {
        async { Err(quota::unsupported()) }
    }

    /// Discard the last account's catalog and any signed-out probe backoff.
    fn clear_login_catalog(&self) -> impl Future<Output = ()> + Send {
        async {}
    }

    /// How this backend starts `agy acp`, reused for `agy usage` quota reads.
    fn agy_launch(&self) -> Option<AgyLaunch> {
        None
    }

    /// Login probes must distinguish a missing catalog from a busy or offline worker.
    fn live_catalog(
        &self,
    ) -> impl Future<Output = Result<Vec<AvailableModel>, liftgate_route_graph::ErrorClass>> + Send
    {
        async { Ok(self.available_models()) }
    }

    /// Returns cached models or triggers a one-shot warm-up probe when empty (e.g. right after sign-in).
    fn refresh_models_if_empty(&self) -> impl Future<Output = Vec<AvailableModel>> + Send {
        async { self.live_catalog().await.unwrap_or_default() }
    }

    fn create_session(
        &self,
        system_append: &str,
    ) -> impl Future<Output = Result<SessionNewResult, AcpError>> + Send;

    /// Creates a new isolated ACP session wired to optional loopback MCP servers (`mcpServers`).
    fn create_session_with_mcp(
        &self,
        system_append: &str,
        mcp_servers: &[McpServerConfig],
    ) -> impl Future<Output = Result<SessionNewResult, AcpError>> + Send {
        let _ = mcp_servers;
        self.create_session(system_append)
    }

    /// Resumes an existing persisted ACP session via `session/resume`, rebinding fresh loopback
    /// MCP servers and reapplying `systemPrompt.append`.
    fn resume_session_with_mcp(
        &self,
        session_id: &SessionId,
        system_append: &str,
        mcp_servers: &[McpServerConfig],
    ) -> impl Future<Output = Result<SessionNewResult, AcpError>> + Send {
        let _ = (session_id, system_append, mcp_servers);
        async {
            Err(AcpError::Rpc {
                method: "session/resume",
                code: -32601,
                message: "ACP backend does not support session/resume".to_owned(),
            })
        }
    }

    fn set_session_model(
        &self,
        session_id: &SessionId,
        model_id: &ModelId,
    ) -> impl Future<Output = Result<(), AcpError>> + Send;

    fn set_session_mode(
        &self,
        session_id: &SessionId,
        mode_id: &AcpModeId,
    ) -> impl Future<Output = Result<(), AcpError>> + Send;

    fn start_prompt(
        &self,
        session_id: &SessionId,
        prompt: &[AcpPromptBlock],
        updates_tx: mpsc::Sender<SessionUpdatePayload>,
    ) -> impl Future<Output = Result<PromptTurnResult, AcpError>> + Send;

    /// The client workspace profile checks permission requests against the
    /// active prompt's own registration. Other backends need no extra state.
    fn start_prompt_with_tools(
        &self,
        session_id: &SessionId,
        prompt: &[AcpPromptBlock],
        updates_tx: mpsc::Sender<SessionUpdatePayload>,
        _tools: PromptTools,
    ) -> impl Future<Output = Result<PromptTurnResult, AcpError>> + Send {
        self.start_prompt(session_id, prompt, updates_tx)
    }

    /// Cancels only the currently running `session/prompt` turn on `session_id` without closing
    /// the session, used to immediately halt runaway post-tool hallucinations.
    fn cancel_prompt_nonblocking(&self, _session_id: &SessionId) {}

    /// Sends a non-destructive `session/cancel` (`CancelOnly`, without `session/close`) and
    /// returns `true` when the backend supports draining the cancelled `session/prompt` turn
    /// and returning the live warm session back to `SessionPool`.
    fn cancel_prompt_for_reuse(&self, _session_id: &SessionId) -> bool {
        false
    }

    /// Non-blocking synchronous cancellation & session teardown safe to call from `Drop`.
    fn abort_session_nonblocking(&self, session_id: &SessionId);

    fn close_session(
        &self,
        session_id: &SessionId,
    ) -> impl Future<Output = Result<(), AcpError>> + Send;

    /// Returns recent `agy acp` stderr lines emitted at or after `since_unix_ms`.
    fn recent_stderr_since(&self, _since_unix_ms: u64) -> Vec<String> {
        Vec::new()
    }

    /// Snapshot of ACP master process health and JSON-RPC statistics for the companion UI.
    fn process_telemetry(&self, default_model: &str, acp_mode: &str) -> AcpProcessTelemetry {
        AcpProcessTelemetry {
            connected: true,
            standby: false,
            pid: None,
            binary_path: "mock-acp".to_owned(),
            session_cwd: String::new(),
            os: Cow::Borrowed(std::env::consts::OS),
            arch: Cow::Borrowed(std::env::consts::ARCH),
            supervision_strategy: Cow::Borrowed(supervision_strategy_name()),
            protocol_version: ACP_PROTOCOL_VERSION,
            agent_name: Some("Mock ACP Agent".to_owned()),
            agent_version: Some("0.1.0".to_owned()),
            started_at_unix_ms: 0,
            uptime_secs: 0,
            default_model: default_model.to_owned(),
            acp_mode: acp_mode.to_owned(),
            rpc_requests_sent: 0,
            rpc_responses_received: 0,
            rpc_notifications_received: 0,
            rpc_pending_in_flight: 0,
            active_prompt_streams: 0,
            recent_stderr: Vec::new(),
            agy_proxy: None,
            auto_update_enabled: false,
            latest_known_version: None,
            last_update_check_unix_ms: None,
            last_auto_update_unix_ms: None,
            last_auto_updated_from: None,
            auto_update_note: None,
        }
    }
}

impl<T: AcpBackend> AcpBackend for Option<T> {
    fn uses_client_workspace(&self) -> bool {
        self.as_ref().is_some_and(AcpBackend::uses_client_workspace)
    }

    fn available_models(&self) -> Vec<AvailableModel> {
        self.as_ref()
            .map_or_else(Vec::new, AcpBackend::available_models)
    }

    fn needs_worker(&self) -> bool {
        self.as_ref().is_some_and(AcpBackend::needs_worker)
    }

    fn worker_gate(&self) -> Option<&WorkerGate> {
        self.as_ref().and_then(AcpBackend::worker_gate)
    }

    fn running(&self) -> bool {
        self.as_ref().is_some_and(AcpBackend::running)
    }

    fn is_worn(&self) -> bool {
        self.as_ref().is_some_and(AcpBackend::is_worn)
    }

    fn release_if_lost(&self, session_id: &SessionId) -> bool {
        self.as_ref().is_some_and(|b| b.release_if_lost(session_id))
    }

    fn sign_in_changed(&self) {
        if let Some(backend) = self {
            backend.sign_in_changed();
        }
    }

    fn sign_in_refused(&self) {
        if let Some(backend) = self {
            backend.sign_in_refused();
        }
    }

    async fn park_if_idle(&self, on_park: impl FnOnce() + Send) {
        if let Some(backend) = self {
            backend.park_if_idle(on_park).await;
        }
    }

    async fn clear_login_catalog(&self) {
        if let Some(backend) = self {
            backend.clear_login_catalog().await;
        }
    }

    async fn read_plan_quota(
        &self,
        permit: &liftgate_resource_budget::Permit,
    ) -> Result<QuotaSnapshot, QuotaFailure> {
        match self {
            Some(backend) => backend.read_plan_quota(permit).await,
            None => Err(QuotaFailure {
                kind: QuotaFailureKind::NotInstalled,
                message: AGY_NOT_INSTALLED.to_owned(),
            }),
        }
    }

    fn agy_launch(&self) -> Option<AgyLaunch> {
        self.as_ref().and_then(AcpBackend::agy_launch)
    }

    async fn live_catalog(&self) -> Result<Vec<AvailableModel>, liftgate_route_graph::ErrorClass> {
        match self {
            Some(backend) => backend.live_catalog().await,
            None => Err(liftgate_route_graph::ErrorClass::Connection),
        }
    }

    fn create_session(
        &self,
        system_append: &str,
    ) -> impl Future<Output = Result<SessionNewResult, AcpError>> + Send {
        let fut = self.as_ref().map(|b| b.create_session(system_append));
        async move {
            match fut {
                Some(f) => f.await,
                None => Err(AcpError::AgentNotInstalled {
                    method: "session/new",
                    message: AGY_NOT_INSTALLED,
                }),
            }
        }
    }

    fn create_session_with_mcp(
        &self,
        system_append: &str,
        mcp_servers: &[McpServerConfig],
    ) -> impl Future<Output = Result<SessionNewResult, AcpError>> + Send {
        let fut = self
            .as_ref()
            .map(|b| b.create_session_with_mcp(system_append, mcp_servers));
        async move {
            match fut {
                Some(f) => f.await,
                None => Err(AcpError::AgentNotInstalled {
                    method: "session/new",
                    message: AGY_NOT_INSTALLED,
                }),
            }
        }
    }

    fn resume_session_with_mcp(
        &self,
        session_id: &SessionId,
        system_append: &str,
        mcp_servers: &[McpServerConfig],
    ) -> impl Future<Output = Result<SessionNewResult, AcpError>> + Send {
        let fut = self
            .as_ref()
            .map(|b| b.resume_session_with_mcp(session_id, system_append, mcp_servers));
        async move {
            match fut {
                Some(f) => f.await,
                None => Err(AcpError::AgentNotInstalled {
                    method: "session/resume",
                    message: AGY_NOT_INSTALLED,
                }),
            }
        }
    }

    fn set_session_model(
        &self,
        session_id: &SessionId,
        model_id: &ModelId,
    ) -> impl Future<Output = Result<(), AcpError>> + Send {
        let fut = self
            .as_ref()
            .map(|b| b.set_session_model(session_id, model_id));
        async move {
            match fut {
                Some(f) => f.await,
                None => Ok(()),
            }
        }
    }

    fn set_session_mode(
        &self,
        session_id: &SessionId,
        mode_id: &AcpModeId,
    ) -> impl Future<Output = Result<(), AcpError>> + Send {
        let fut = self
            .as_ref()
            .map(|b| b.set_session_mode(session_id, mode_id));
        async move {
            match fut {
                Some(f) => f.await,
                None => Ok(()),
            }
        }
    }

    fn start_prompt(
        &self,
        session_id: &SessionId,
        prompt: &[AcpPromptBlock],
        updates_tx: mpsc::Sender<SessionUpdatePayload>,
    ) -> impl Future<Output = Result<PromptTurnResult, AcpError>> + Send {
        self.start_prompt_with_tools(session_id, prompt, updates_tx, PromptTools::default())
    }

    fn start_prompt_with_tools(
        &self,
        session_id: &SessionId,
        prompt: &[AcpPromptBlock],
        updates_tx: mpsc::Sender<SessionUpdatePayload>,
        tools: PromptTools,
    ) -> impl Future<Output = Result<PromptTurnResult, AcpError>> + Send {
        let fut = self
            .as_ref()
            .map(|b| b.start_prompt_with_tools(session_id, prompt, updates_tx, tools));
        async move {
            match fut {
                Some(f) => f.await,
                None => Err(AcpError::AgentNotInstalled {
                    method: "session/prompt",
                    message: "Antigravity CLI (`agy`) is not installed",
                }),
            }
        }
    }

    fn cancel_prompt_nonblocking(&self, session_id: &SessionId) {
        if let Some(b) = self.as_ref() {
            b.cancel_prompt_nonblocking(session_id);
        }
    }

    fn cancel_prompt_for_reuse(&self, session_id: &SessionId) -> bool {
        self.as_ref()
            .is_some_and(|b| b.cancel_prompt_for_reuse(session_id))
    }

    fn abort_session_nonblocking(&self, session_id: &SessionId) {
        if let Some(b) = self.as_ref() {
            b.abort_session_nonblocking(session_id);
        }
    }

    fn close_session(
        &self,
        session_id: &SessionId,
    ) -> impl Future<Output = Result<(), AcpError>> + Send {
        let fut = self.as_ref().map(|b| b.close_session(session_id));
        async move {
            match fut {
                Some(f) => f.await,
                None => Ok(()),
            }
        }
    }

    fn recent_stderr_since(&self, since_unix_ms: u64) -> Vec<String> {
        self.as_ref()
            .map_or_else(Vec::new, |b| b.recent_stderr_since(since_unix_ms))
    }

    fn process_telemetry(&self, default_model: &str, acp_mode: &str) -> AcpProcessTelemetry {
        match self.as_ref() {
            Some(b) => b.process_telemetry(default_model, acp_mode),
            None => AcpProcessTelemetry {
                connected: false,
                standby: false,
                pid: None,
                binary_path: "not installed".to_owned(),
                session_cwd: String::new(),
                os: Cow::Borrowed(std::env::consts::OS),
                arch: Cow::Borrowed(std::env::consts::ARCH),
                supervision_strategy: Cow::Borrowed(supervision_strategy_name()),
                protocol_version: ACP_PROTOCOL_VERSION,
                agent_name: None,
                agent_version: None,
                started_at_unix_ms: 0,
                uptime_secs: 0,
                default_model: default_model.to_owned(),
                acp_mode: acp_mode.to_owned(),
                rpc_requests_sent: 0,
                rpc_responses_received: 0,
                rpc_notifications_received: 0,
                rpc_pending_in_flight: 0,
                active_prompt_streams: 0,
                recent_stderr: Vec::new(),
                agy_proxy: None,
                auto_update_enabled: false,
                latest_known_version: None,
                last_update_check_unix_ms: None,
                last_auto_update_unix_ms: None,
                last_auto_updated_from: None,
                auto_update_note: None,
            },
        }
    }
}

#[derive(Default)]
struct RpcCounters {
    requests_sent: AtomicU64,
    responses_received: AtomicU64,
    notifications_received: AtomicU64,
}

type RpcReply = Result<Box<RawValue>, JsonRpcErrorPayload>;

#[derive(Default)]
pub struct PromptTools {
    pub(crate) deny_all: bool,
    pub(crate) mcp: Option<Arc<crate::mcp_bridge::McpSessionHandle>>,
    pub(crate) web: liftgate_types::session_key::WebToolBridgeConfig,
}

struct ActivePrompt {
    updates: mpsc::Sender<SessionUpdatePayload>,
    tools: PromptTools,
}

struct SessionStreamMap {
    prompts: Mutex<HashMap<SessionId, ActivePrompt>>,
    // Commands can arrive in the same read as session/new, before a caller
    // has the session ID. A subscriber listens only while opening its probe.
    commands: tokio::sync::broadcast::Sender<(SessionId, bool)>,
}

/// Configuration for launching the `agy acp` subprocess.
#[derive(Clone, Debug)]
pub struct LiveAcpConfig {
    pub binary_path: PathBuf,
    pub extra_args: Vec<String>,
    /// Use the client agent of `folder` instead of the general one. Neither has file and shell
    /// tools of the host.
    pub client_workspace: bool,
    pub session_cwd: PathBuf,
    pub spill_dir: Option<PathBuf>,
    pub limits: GatewayLimits,
    pub agy_proxy: Option<ProxyUrl>,
    pub auto_update_enabled: bool,
    /// The home an isolated instance runs in, with its own sign-in: made ready before every
    /// (re)start and set as `HOME`. `None` keeps the user's own `agy` state.
    pub home: Option<liftgate_provider_instances::AgyHome>,
    /// The Gemini folder of the gateway's own, also made ready before every (re)start. `None` for
    /// a sign-in check, which runs no turn.
    pub folder: Option<liftgate_provider_instances::AgySessionFolder>,
}

#[derive(Clone, Debug, Default)]
struct AutoUpdateTelemetryState {
    latest_known_version: Option<String>,
    last_update_check_unix_ms: Option<u64>,
    last_auto_update_unix_ms: Option<u64>,
    last_auto_updated_from: Option<String>,
    auto_update_note: Option<String>,
}

/// Synchronous rollback guard for an in-place `agy` executable swap.
///
/// If dropped before [`Self::commit`], synchronously restores `backup_path` back to `target_path`.
pub struct BinarySwapGuard {
    target_path: PathBuf,
    backup_path: Option<PathBuf>,
    committed: bool,
}

impl BinarySwapGuard {
    #[must_use]
    pub fn new(target_path: PathBuf, backup_path: Option<PathBuf>) -> Self {
        Self {
            target_path,
            backup_path,
            committed: false,
        }
    }

    /// Disarms rollback and cleans up the temporary backup file on a best-effort basis.
    pub fn commit(mut self) {
        self.committed = true;
        if let Some(bak) = &self.backup_path {
            let _ = std::fs::remove_file(bak);
        }
    }
}

impl Drop for BinarySwapGuard {
    fn drop(&mut self) {
        if !self.committed
            && let Some(bak) = &self.backup_path
            && bak.exists()
        {
            for attempt in 0..15u8 {
                if self.target_path.exists() {
                    let _ = std::fs::remove_file(&self.target_path);
                }
                if std::fs::rename(bak, &self.target_path).is_ok() || !bak.exists() {
                    break;
                }
                if attempt < 14 {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            }
        }
    }
}

/// Supervised `agy acp` client. Small hosts start the process on first use.
pub struct LiveAcpClient {
    cfg: LiveAcpConfig,
    /// Both main agents must release the same executable for an idle update.
    workspace_peer: Option<Arc<Self>>,
    auto_update_enabled: std::sync::atomic::AtomicBool,
    next_gen_id: AtomicU64,
    workers: Mutex<Workers>,
    leaving: Leaving,
    worker_gate: WorkerGate,
    catalog_probe: tokio::sync::Mutex<Option<CatalogBackoff>>,
    stopped: std::sync::atomic::AtomicBool,
    respawn_lock: tokio::sync::Mutex<()>,
    models_tx: watch::Sender<Arc<[AvailableModel]>>,
    models_rx: watch::Receiver<Arc<[AvailableModel]>>,
    auto_update_state: Mutex<AutoUpdateTelemetryState>,
}

struct CatalogBackoff {
    until: tokio::time::Instant,
    class: liftgate_route_graph::ErrorClass,
    reason: Box<str>,
}

/// The processes of an instance. One takes the new sessions. Earlier ones go on until their last
/// session has ended.
struct Workers {
    state: WorkerState,
    open: OpenSessions<SessionId, LiveAcpGeneration>,
}

/// The processes that nothing uses any more, until each has exited.
#[derive(Clone)]
struct Leaving {
    tasks: TaskTracker,
    /// Changes when someone waits for them: they do not finish closing their sessions then.
    hurry: Arc<watch::Sender<()>>,
}

impl Default for Leaving {
    fn default() -> Self {
        let tasks = TaskTracker::new();
        // Only what `wait` needs. A closed tracker still takes tasks.
        tasks.close();
        Self {
            tasks,
            hurry: Arc::new(watch::channel(()).0),
        }
    }
}

impl Leaving {
    async fn all_gone(&self) {
        self.hurry.send_replace(());
        self.tasks.wait().await;
    }
}

#[derive(Clone)]
enum WorkerState {
    Standby,
    Offline,
    Running(Arc<LiveAcpGeneration>),
}

impl WorkerState {
    fn active(self) -> Option<Arc<LiveAcpGeneration>> {
        match self {
            Self::Running(worker) => Some(worker),
            Self::Offline | Self::Standby => None,
        }
    }
}

/// A process. It ends when nothing holds it any more.
struct LiveAcpGeneration {
    id: u64,
    shift: Shift,
    inner: Arc<LiveAcpInner>,
    tasks: Mutex<JoinSet<()>>,
    cancel: CancellationToken,
    leaving: Leaving,
}

struct LiveAcpInner {
    closed: CancellationToken,
    next_id: AtomicU64,
    stdin_tx: mpsc::Sender<Bytes>,
    abort_tx: mpsc::Sender<AbortCommand>,
    pending: Arc<PendingCalls<RpcReply>>,
    session_streams: Arc<SessionStreamMap>,
    child_pid: Option<u32>,
    binary_path: Arc<str>,
    session_cwd: Arc<str>,
    started_at_unix_ms: u64,
    agent_meta: Mutex<(u32, Option<String>, Option<String>)>,
    rpc_stats: Arc<RpcCounters>,
    stderr_log: Arc<Mutex<VecDeque<StderrLogEntry>>>,
    _job_guard: ProcessGroupGuard,
}

enum AbortCommand {
    CancelOnly(SessionId),
    CancelAndClose(SessionId),
    /// Answers once everything before it is done.
    Done(oneshot::Sender<()>),
}

struct StreamSlotGuard {
    map: Arc<SessionStreamMap>,
    session_id: SessionId,
}

impl Drop for StreamSlotGuard {
    fn drop(&mut self) {
        match self.map.prompts.lock() {
            Ok(mut guard) => {
                let _ = guard.remove(&self.session_id);
            }
            Err(poisoned) => {
                let _ = poisoned.into_inner().remove(&self.session_id);
            }
        }
    }
}

mod generation;

mod lifecycle;
mod quota;
pub(crate) use quota::acp_failure as acp_quota_failure;

mod stdio;
use stdio::*;
