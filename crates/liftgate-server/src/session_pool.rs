use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use liftgate_types::{
    acp::{AcpUsage, compute_cache_hit_bps},
    canonical::{
        CanonicalMessage, CanonicalToolSpec, NormalizedTurnRequest, ProtocolDeveloperSlot,
    },
    config::{GatewayLimits, ModelId, SessionId},
    openai::ResponseObject,
    session_key::{CodexWait, ConversationHash, SessionRoutingPlan},
    telemetry::{
        PromptCacheWarmth, SessionMcpSummary, SessionPoolTelemetry, SessionSlotState,
        SessionSummary,
    },
};
use tokio::sync::{oneshot, watch};

use crate::{
    acp_client::AcpBackend,
    agy_instances::AgyBackendPool,
    codex_rollover::RolloverLedger,
    mcp_bridge::{McpSessionHandle, McpToolCallReply},
    telemetry::unix_timestamp_ms,
};

const MAX_IDLE_RETAINED_CAP_BYTES: usize = 192 * 1024 * 1024;
const MAX_STORED_RESPONSES_CAP_BYTES: usize = 64 * 1024 * 1024;

/// Default maximum idle age (`45 minutes`) before an untouched `--process-per-session` ACP
/// worker is closed by the background reaper to reclaim resident child memory once upstream
/// prompt caches have long expired.
pub const DEFAULT_MAX_IDLE_SESSION_AGE_MS: u64 = 45 * 60 * 1_000;

/// Cached metadata for an idle ACP session awaiting a multi-turn continuation.
#[derive(Clone, Debug)]
pub struct IdleSessionEntry {
    pub(crate) pi_replay: Option<liftgate_pi_replay::Replay>,
    pub session_id: SessionId,
    pub provider_id: String,
    pub tool_nonce: Arc<str>,
    pub system_append: Arc<str>,
    pub resumable_config: ResumableSessionConfig,
    pub model_id: ModelId,
    pub mcp_handle: Option<Arc<McpSessionHandle>>,
    pub post_turn_hash: ConversationHash,
    pub alt_post_turn_hash: Option<ConversationHash>,
    pub post_turn_dialogue_hash: ConversationHash,
    pub declared_tools: Vec<CanonicalToolSpec>,
    pub last_context_used: u64,
    pub total_prompt_tokens: u64,
    pub total_cached_read_tokens: u64,
    pub last_response_id: Option<String>,
    pub accumulated_messages: Vec<CanonicalMessage>,
    pub accumulated_developer_slots: Vec<ProtocolDeveloperSlot>,
    pub message_count: usize,
    pub turn_count: u64,
    pub created_at_unix_ms: u64,
    pub last_active_unix_ms: u64,
    pub(crate) retained_bytes: usize,
}

impl IdleSessionEntry {
    /// Estimates total heap + structural bytes retained while cached in `SessionPool`.
    #[must_use]
    pub fn estimated_retained_bytes(&self) -> usize {
        let tool_bytes = self.declared_tools.iter().fold(0usize, |acc, t| {
            acc.saturating_add(t.estimated_heap_bytes())
        });
        let msg_bytes = self.accumulated_messages.iter().fold(0usize, |acc, m| {
            acc.saturating_add(m.estimated_heap_bytes())
        });
        let slot_bytes = self
            .accumulated_developer_slots
            .iter()
            .fold(0usize, |acc, s| {
                acc.saturating_add(s.estimated_heap_bytes())
            });
        let mcp_bytes = self
            .mcp_handle
            .as_deref()
            .map_or(0, McpSessionHandle::estimated_retained_bytes);

        std::mem::size_of::<Self>()
            .saturating_add(self.session_id.as_str().len())
            .saturating_add(self.provider_id.len())
            .saturating_add(self.tool_nonce.len())
            .saturating_add(self.system_append.len())
            .saturating_add(self.model_id.as_str().len())
            .saturating_add(self.last_response_id.as_deref().map_or(0, str::len))
            .saturating_add(tool_bytes)
            .saturating_add(
                self.pi_replay
                    .as_ref()
                    .map_or(0, liftgate_pi_replay::Replay::retained_bytes),
            )
            .saturating_add(msg_bytes)
            .saturating_add(slot_bytes)
            .saturating_add(mcp_bytes)
    }
}

/// Metadata for a single pending client tool call parked inside a suspended MCP `session/prompt`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingMcpCallInfo {
    /// Unprefixed call suffix matched against `call_<suffix>` or `toolu_<suffix>`.
    pub nonce_suffix: String,
    /// Canonical `call_<suffix>` identifier recorded in `CanonicalPart::ToolCall`.
    pub call_id: String,
    /// Caller-declared tool name (e.g. `"exec"`, `"wait"`, `"Bash"`).
    pub client_name: String,
    /// Capture the runtime at dispatch. A resumed call may see different tools.
    pub is_script: bool,
    /// Present only for structured batches with a search or numbered read.
    pub listings: Option<liftgate_types::canonical::CodexListings>,
}

/// Resumed HTTP step input handed from `execute_normalized_turn` into the parked MCP session driver.
pub(crate) struct McpResumedStepInput {
    pub protocol: liftgate_types::telemetry::TaskProtocol,
    pub raw_lease: RawSessionLease,
    pub task_guard: crate::telemetry::ActiveTaskGuard,
    pub req: liftgate_types::canonical::NormalizedTurnRequest,
    pub web_cfg: liftgate_types::session_key::WebToolBridgeConfig,
    pub full_messages: Vec<CanonicalMessage>,
    pub route_meta: crate::turn_runner::TurnRoutingMetadata,
    pub outbound_diag_blocks: Arc<[liftgate_types::acp::AcpPromptBlock]>,
    pub response_id: String,
    pub tool_replies: Vec<(String, McpToolCallReply)>,
    pub events_tx: tokio::sync::mpsc::Sender<crate::turn_runner::TurnEvent>,
    pub step_cancel: tokio_util::sync::CancellationToken,
    pub spill_store: Option<crate::spill_store::SpillStore>,
    pub optimization: liftgate_types::provider::OptimizationPolicy,
    pub retire_after_turn: bool,
    pub deadline: tokio::time::Instant,
    pub timeout_secs: u64,
}

/// Outcome delivered when a parked `McpSessionDriver` finishes unwinding via `session/cancel`.
pub(crate) type McpUnwindOutcome = Result<(u64, AcpUsage, Arc<McpSessionHandle>), ()>;

/// Control message sent to a parked `McpSessionDriver` waiting for client tool execution.
pub(crate) enum McpDriverCommand {
    ResumeStep(Box<McpResumedStepInput>),
    CancelForUnwind {
        done_tx: oneshot::Sender<McpUnwindOutcome>,
    },
}

/// Parked ACP session whose `session/prompt` is actively suspended inside a loopback MCP `tools/call`.
pub struct SuspendedMcpEntry {
    pub(crate) pi_replay: Option<liftgate_pi_replay::Replay>,
    pub session_id: SessionId,
    pub provider_id: String,
    pub tool_nonce: Arc<str>,
    pub system_append: Arc<str>,
    pub resumable_config: ResumableSessionConfig,
    pub model_id: ModelId,
    pub mcp_handle: Arc<McpSessionHandle>,
    pub pending_calls: Vec<PendingMcpCallInfo>,
    pub(crate) codex_wait: Option<CodexWait>,
    pub(crate) codex_thread: Option<Arc<str>>,
    pub(crate) cmd_tx: oneshot::Sender<McpDriverCommand>,
    pub post_turn_hash: ConversationHash,
    pub post_turn_dialogue_hash: ConversationHash,
    pub pre_step_hash: ConversationHash,
    pub pre_step_dialogue_hash: ConversationHash,
    pub alt_pre_user_hash: Option<ConversationHash>,
    pub declared_tools: Vec<CanonicalToolSpec>,
    pub last_context_used: u64,
    pub total_prompt_tokens: u64,
    pub total_cached_read_tokens: u64,
    pub last_response_id: Option<String>,
    pub accumulated_messages: Vec<CanonicalMessage>,
    pub accumulated_developer_slots: Vec<ProtocolDeveloperSlot>,
    pub message_count: usize,
    pub pre_step_message_count: usize,
    pub turn_count: u64,
    pub created_at_unix_ms: u64,
    pub last_active_unix_ms: u64,
    retained_bytes: usize,
}

impl std::fmt::Debug for SuspendedMcpEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SuspendedMcpEntry")
            .field("session_id", &self.session_id)
            .field("model_id", &self.model_id)
            .field("pending_calls", &self.pending_calls)
            .field("turn_count", &self.turn_count)
            .finish_non_exhaustive()
    }
}

impl SuspendedMcpEntry {
    #[must_use]
    pub fn estimated_retained_bytes(&self) -> usize {
        let tool_bytes = self.declared_tools.iter().fold(0usize, |acc, t| {
            acc.saturating_add(t.estimated_heap_bytes())
        });
        let msg_bytes = self.accumulated_messages.iter().fold(0usize, |acc, m| {
            acc.saturating_add(m.estimated_heap_bytes())
        });
        let slot_bytes = self
            .accumulated_developer_slots
            .iter()
            .fold(0usize, |acc, s| {
                acc.saturating_add(s.estimated_heap_bytes())
            });
        let pending_bytes = self.pending_calls.iter().fold(0usize, |acc, p| {
            acc.saturating_add(p.nonce_suffix.len() + p.call_id.len() + p.client_name.len())
        });

        std::mem::size_of::<Self>()
            .saturating_add(self.session_id.as_str().len())
            .saturating_add(self.provider_id.len())
            .saturating_add(self.tool_nonce.len())
            .saturating_add(self.system_append.len())
            .saturating_add(self.model_id.as_str().len())
            .saturating_add(self.last_response_id.as_deref().map_or(0, str::len))
            .saturating_add(tool_bytes)
            .saturating_add(
                self.pi_replay
                    .as_ref()
                    .map_or(0, liftgate_pi_replay::Replay::retained_bytes),
            )
            .saturating_add(msg_bytes)
            .saturating_add(slot_bytes)
            .saturating_add(pending_bytes)
            .saturating_add(self.mcp_handle.estimated_retained_bytes())
    }
}

/// State extracted when promoting a [`SuspendedCheckoutGuard`] into a live continuation step.
pub(crate) struct PromotedMcpSession {
    pub cmd_tx: oneshot::Sender<McpDriverCommand>,
    pub pending_calls: Vec<PendingMcpCallInfo>,
    pub declared_tools: Vec<CanonicalToolSpec>,
    pub accumulated_messages: Vec<CanonicalMessage>,
    pub accumulated_developer_slots: Vec<ProtocolDeveloperSlot>,
    pub last_context_used: u64,
    pub post_turn_hash: ConversationHash,
}

/// Payload passed to [`SessionLeaseGuard::suspend_on_mcp`] when parking an active step on MCP.
pub(crate) struct SuspendedMcpTurn {
    pub(crate) pi_replay: Option<liftgate_pi_replay::Replay>,
    pub mcp_handle: Arc<McpSessionHandle>,
    pub pending_calls: Vec<PendingMcpCallInfo>,
    pub codex_wait: Option<CodexWait>,
    pub codex_thread: Option<Arc<str>>,
    pub cmd_tx: oneshot::Sender<McpDriverCommand>,
    pub post_turn_hash: ConversationHash,
    pub post_turn_dialogue_hash: ConversationHash,
    pub pre_step_hash: ConversationHash,
    pub pre_step_dialogue_hash: ConversationHash,
    pub alt_pre_user_hash: Option<ConversationHash>,
    pub declared_tools: Vec<CanonicalToolSpec>,
    pub last_context_used: u64,
    pub step_prompt_tokens: u64,
    pub step_cached_read_tokens: u64,
    pub message_count: usize,
    pub pre_step_message_count: usize,
    pub last_response_id: Option<String>,
    pub accumulated_messages: Vec<CanonicalMessage>,
    pub accumulated_developer_slots: Vec<ProtocolDeveloperSlot>,
}

#[derive(Clone, Debug)]
struct ActiveLeaseMeta {
    provider_id: String,
    client_workspace: bool,
    model_id: ModelId,
    in_flight_hashes: Vec<ConversationHash>,
    turn_count: u64,
    message_count: usize,
    last_context_used: u64,
    total_prompt_tokens: u64,
    total_cached_read_tokens: u64,
    created_at_unix_ms: u64,
    last_active_unix_ms: u64,
    last_response_id: Option<String>,
    mcp_summary: Option<SessionMcpSummary>,
    mcp_handle: Option<Arc<McpSessionHandle>>,
}

/// The agent of `agy` that a conversation runs on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Owner {
    pub(crate) client_agent: bool,
    /// A call of the conversation waits there for its result.
    pub(crate) waiting: bool,
}

/// A repaired XML reply can be replayed but the original ACP worker
/// cannot be reused. Keep the canonical turn only with its stored response.
pub struct AcpReplayHistory {
    pub(crate) provider_id: String,
    pub(crate) client_workspace: bool,
    pub(crate) messages: Vec<CanonicalMessage>,
    pub(crate) developer_slots: Vec<ProtocolDeveloperSlot>,
    pub(crate) harness: Option<liftgate_types::harness_prompt::DetectedHarness>,
}

impl std::fmt::Debug for AcpReplayHistory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AcpReplayHistory")
            .field("messages", &self.messages.len())
            .finish_non_exhaustive()
    }
}

impl AcpReplayHistory {
    fn retained_bytes(&self) -> usize {
        self.messages
            .iter()
            .map(CanonicalMessage::estimated_heap_bytes)
            .chain(
                self.developer_slots
                    .iter()
                    .map(ProtocolDeveloperSlot::estimated_heap_bytes),
            )
            .fold(
                std::mem::size_of::<Self>() + self.provider_id.len(),
                usize::saturating_add,
            )
    }
}

struct StoredResponseEntry {
    id: String,
    replay: Option<Arc<AcpReplayHistory>>,
    retained_bytes: usize,
    raw_json: Bytes,
}

/// Bounded LRU pool of idle ACP sessions, active leases, and recent OpenAI `ResponseObject` records.
pub struct SessionPool {
    limits: GatewayLimits,
    max_idle_retained_bytes: usize,
    max_stored_response_bytes: usize,
    lifecycle_seq: watch::Sender<u64>,
    inner: Mutex<PoolInner>,
    codex_rollovers: RolloverLedger,
    resumable_enabled: bool,
    resumable_flusher: Arc<ResumableFlusher>,
}

/// Worker ownership must survive removal from the LRU. A provider ID alone
/// cannot distinguish two live main agents on the built-in instance.
struct RetiredSession {
    provider_id: String,
    client_workspace: bool,
    id: SessionId,
}

impl RetiredSession {
    fn abort<B: AcpBackend>(self, backends: &AgyBackendPool<B>) {
        if let Some(backend) = backends.cached_backend(&self.provider_id) {
            if backend.uses_client_workspace() == self.client_workspace {
                backend.abort_session_nonblocking(&self.id);
            } else if let Some(peer) = backends.client_workspace_for(&backend) {
                peer.abort_session_nonblocking(&self.id);
            }
        }
    }
}

struct PoolInner {
    active_leases: BTreeMap<String, ActiveLeaseMeta>,
    suspended_sessions: VecDeque<SuspendedMcpEntry>,
    idle_sessions: VecDeque<IdleSessionEntry>,
    pending_checkins: Vec<(u64, Vec<ConversationHash>)>,
    next_pending_id: u64,
    retained_idle_bytes: usize,
    stored_responses: VecDeque<StoredResponseEntry>,
    retained_response_bytes: usize,
    mcp_continuations: u64,
    total_sessions_created: u64,
    total_sessions_reused: u64,
    total_sessions_closed_or_evicted: u64,
    last_activity_unix_ms: u64,
    resumable_ledger: ResumableSessionLedger,
    resumable_persist_seq: u64,
    pending_snapshot: crate::scheduler::PendingSnapshot,
    pi_branches: pi::StoredBranches,
    /// When a provider last lost its records, for example to a new sign-in.
    records_cleared_at: BTreeMap<String, u64>,
}

impl PoolInner {
    fn replay(&self, provider: &str, id: &str) -> Option<&Arc<AcpReplayHistory>> {
        self.stored_responses
            .iter()
            .rev()
            .find(|entry| entry.id == id)?
            .replay
            .as_ref()
            .filter(|history| history.provider_id == provider)
    }

    fn record_completion(
        &mut self,
        flusher: &ResumableFlusher,
        record: Option<ResumableSessionRecord>,
        pi_replay: Option<liftgate_pi_replay::Replay>,
    ) -> bool {
        // A turn can outlive a sign-in. Its session belongs to the old account.
        let Some(record) = record.filter(|r| {
            self.records_cleared_at
                .get(&r.provider_id)
                .is_none_or(|&cleared| r.created_at_unix_ms > cleared)
        }) else {
            return false;
        };
        // A notice belongs to a single in-memory branch. Do not export
        // that session into the general restart/prefix index.
        if let Some(proof) = pi_replay {
            self.pi_branches.remember(record, proof);
            return false;
        }
        if !self.resumable_ledger.record_completion(record) || self.pending_snapshot.defer() {
            return false;
        }
        self.stage_resumable_snapshot(flusher, self.resumable_ledger.snapshot())
    }

    fn stage_resumable_snapshot(
        &mut self,
        flusher: &ResumableFlusher,
        snapshot: Option<PreparedResumableSnapshot>,
    ) -> bool {
        let Some(snapshot) = snapshot else {
            return false;
        };
        // An immediate invalidation includes every earlier completion. Never let
        // a queued snapshot reintroduce a session that's now busy or forgotten.
        self.pending_snapshot.take();
        self.resumable_persist_seq = self.resumable_persist_seq.saturating_add(1);
        flusher.enqueue(self.resumable_persist_seq, snapshot)
    }

    fn purge_closed_suspended(&mut self) {
        let mut kept = VecDeque::with_capacity(self.suspended_sessions.len());
        while let Some(entry) = self.suspended_sessions.pop_front() {
            if entry.cmd_tx.is_closed() {
                self.retained_idle_bytes = self
                    .retained_idle_bytes
                    .saturating_sub(entry.retained_bytes);
                self.total_sessions_closed_or_evicted += 1;
            } else {
                kept.push_back(entry);
            }
        }
        self.suspended_sessions = kept;
    }

    fn cached_slot_count(&self) -> usize {
        self.idle_sessions
            .len()
            .saturating_add(self.suspended_sessions.len())
    }

    fn evict_oldest_cached_slot(&mut self) -> Option<RetiredSession> {
        let evict_idle = match (self.idle_sessions.front(), self.suspended_sessions.front()) {
            (Some(idle), Some(susp)) => idle.last_active_unix_ms <= susp.last_active_unix_ms,
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => return None,
        };
        if evict_idle {
            let old = self.idle_sessions.pop_front()?;
            self.retained_idle_bytes = self.retained_idle_bytes.saturating_sub(old.retained_bytes);
            self.total_sessions_closed_or_evicted += 1;
            Some(RetiredSession {
                provider_id: old.provider_id,
                client_workspace: old.resumable_config.client_workspace,
                id: old.session_id,
            })
        } else {
            let old = self.suspended_sessions.pop_front()?;
            self.retained_idle_bytes = self.retained_idle_bytes.saturating_sub(old.retained_bytes);
            self.total_sessions_closed_or_evicted += 1;
            Some(RetiredSession {
                provider_id: old.provider_id,
                client_workspace: old.resumable_config.client_workspace,
                id: old.session_id,
            })
        }
    }
}

mod pi;
mod pool;
pub(crate) use pi::PiCheckout;

mod resumable;
pub use liftgate_resumable_sessions::{
    MAX_FILE_BYTES as MAX_RESUMABLE_FILE_BYTES, MAX_RECORD_BYTES as MAX_RESUMABLE_RECORD_BYTES,
    MAX_RESUMABLE_SESSIONS, MAX_RETAINED_BYTES as MAX_RESUMABLE_RETAINED_BYTES,
    ResumableSessionConfig, ResumableSessionRecord,
};
use liftgate_resumable_sessions::{PreparedResumableSnapshot, ResumableSessionLedger};
use resumable::ResumableFlusher;

mod leases;
pub use leases::*;
