//! Per-instance Grok Bot runtime worker (`GrokBotInstanceWorker`):
//! - 1-to-1 Liftgate session <-> dedicated hidden Grok Bot (`agent_id`) allocation (caching
//!   `GetGrokBotRuntimeCapabilities` and preference/plugin/skill support per worker, creating a
//!   fresh hidden Temporal bot per session via `CreateGrokBotTemporalAgent` +
//!   `SetGrokBotAgentClientState`, best-effort `SetGrokBotAgentPlugins` / `AddGrokBotAgentSkill`
//!   when supported, and retiring ephemeral / evicted auto-created bots via `DeleteGrokBotAgent`),
//!   plus optional explicit `pinned_agent_id` binding (`extra.agent_id` / `extra.bot_id`) with
//!   per-`agent_id` semaphore serialization.
//! - Supervised `WatchGrokBotTranscripts` multiplexer (`reply_preview` cumulative prefix diffing,
//!   inline/`blob_hash`/`body_omitted` transcript rows, `agent_state` `HostedWebActivity` & settle
//!   detection, and `turn_failed` propagation) routed strictly per `agent_id`.
//! - Supervised Reverse-MCP `UserComputer` multiplexer (`IssueGrokBotUserComputerCredential`,
//!   `WatchGrokBotUserComputerRequests` with `desktop_mcp_only()`, `PollGrokBotUserComputerRequests`,
//!   `SubmitGrokBotUserComputerResponses`, `WithdrawGrokBotUserComputerPresence`).
//! - Bounded LRU warm session pool, pre-`media_retention` prefix hashing, presigned / chunked
//!   image attachment uploads, expired `desktop_mcp_op` fallback to `SendGrokBotUserMessage`,
//!   `StartFreshGrokBotConversation`, and mid-flight stream drop -> `InterruptGrokBotAgentRun`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{Hash as _, Hasher as _};
use std::sync::{
    Arc, Mutex, MutexGuard, PoisonError, Weak,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

use base64::Engine as _;
use bytes::Bytes;
use liftgate_grok_bot_proto::{
    ConnectErrorCode, DEFAULT_GROK_BOT_MODEL_ID, DEFAULT_VIRTUAL_MCP_SERVER_ID,
    DesktopMcpContentBlock, DesktopMcpListedServer, DesktopMcpOp, DesktopMcpResult,
    DesktopMcpServerConfig, DesktopMcpServerStatus, DesktopMcpToolInfo, TranscriptEntryBody,
    desktop_mcp::{
        MAX_DESKTOP_MCP_IDENTIFIER_BYTES, MAX_DESKTOP_MCP_INPUT_SCHEMA_JSON_BYTES,
        MAX_DESKTOP_MCP_SERVERS, MAX_DESKTOP_MCP_TOOL_DESCRIPTION_BYTES,
        MAX_DESKTOP_MCP_TOOLS_PER_SERVER,
    },
    messages::{
        AddGrokBotAgentSkillRequest, AddGrokBotAgentSkillResponse,
        BeginGrokBotAttachmentUploadRequest, BeginGrokBotAttachmentUploadResponse,
        CompleteGrokBotAttachmentUploadRequest, CompleteGrokBotAttachmentUploadResponse,
        CreateGrokBotAgentRequest, CreateGrokBotAgentResponse,
        DEFAULT_TRANSCRIPT_INLINE_BODY_MAX_BYTES, DeleteGrokBotAgentRequest,
        DeleteGrokBotAgentResponse, EnsureGrokBotDefaultMainAgentOutcome,
        EnsureGrokBotDefaultMainAgentRequest, EnsureGrokBotDefaultMainAgentResponse,
        GetGrokBotRuntimeCapabilitiesRequest, GetGrokBotRuntimeCapabilitiesResponse,
        GrokBotAgentHarnessKind, GrokBotAgentInlinePlugin, GrokBotAgentLiveActivity,
        GrokBotAgentLiveState, GrokBotAgentPluginEntry, GrokBotAgentPluginSource,
        GrokBotAgentPreference, GrokBotAgentPreferenceLayer, GrokBotAttachmentUploadMode,
        GrokBotAttachmentUploadPartChecksum, GrokBotAttachmentUploadRefusal, GrokBotClientSurface,
        GrokBotSendSource, GrokBotTranscriptCursor, GrokBotTranscriptEntry,
        GrokBotTranscriptWatchCursorTooOld, GrokBotTranscriptWatchFrame,
        GrokBotTranscriptWatchPayload, GrokBotTranscriptWatchReplyPreview,
        GrokBotTranscriptWatchRows, GrokBotTranscriptWatchTurnFailed,
        GrokBotUserComputerCapabilities, GrokBotUserComputerDesktopMcpOp, GrokBotUserComputerHello,
        GrokBotUserComputerRequestPayload, GrokBotUserComputerResponseFrame,
        GrokBotUserMessageDelivery, GrokBotUserMessageInitiator, InterruptGrokBotAgentRunRequest,
        InterruptGrokBotAgentRunResponse, IssueGrokBotUserComputerCredentialRequest,
        IssueGrokBotUserComputerCredentialResponse, ListGrokBotTranscriptEntriesRequest,
        ListGrokBotTranscriptEntriesResponse, PollGrokBotUserComputerRequestsRequest,
        PollGrokBotUserComputerRequestsResponse, PresignGrokBotAttachmentUploadPartsRequest,
        PresignGrokBotAttachmentUploadPartsResponse, PresignSandBoxStoreReadsRequest,
        PresignSandBoxStoreReadsResponse, RPC_ADD_GROK_BOT_AGENT_SKILL,
        RPC_BEGIN_GROK_BOT_ATTACHMENT_UPLOAD, RPC_COMPLETE_GROK_BOT_ATTACHMENT_UPLOAD,
        RPC_CREATE_GROK_BOT_AGENT, RPC_CREATE_GROK_BOT_TEMPORAL_AGENT, RPC_DELETE_GROK_BOT_AGENT,
        RPC_ENSURE_GROK_BOT_DEFAULT_MAIN_AGENT, RPC_GET_GROK_BOT_RUNTIME_CAPABILITIES,
        RPC_INTERRUPT_GROK_BOT_AGENT_RUN, RPC_ISSUE_GROK_BOT_USER_COMPUTER_CREDENTIAL,
        RPC_LIST_GROK_BOT_TRANSCRIPT_ENTRIES, RPC_POLL_GROK_BOT_USER_COMPUTER_REQUESTS,
        RPC_PRESIGN_GROK_BOT_ATTACHMENT_UPLOAD_PARTS, RPC_PRESIGN_SAND_BOX_STORE_READS,
        RPC_SEND_GROK_BOT_USER_MESSAGE, RPC_SET_GROK_BOT_AGENT_CLIENT_STATE,
        RPC_SET_GROK_BOT_AGENT_PLUGINS, RPC_SET_GROK_BOT_AGENT_PREFERENCE,
        RPC_START_FRESH_GROK_BOT_CONVERSATION, RPC_SUBMIT_GROK_BOT_USER_COMPUTER_RESPONSES,
        RPC_UPLOAD_GROK_BOT_AGENT_ATTACHMENT_CHUNK, RPC_WATCH_GROK_BOT_TRANSCRIPTS,
        RPC_WATCH_GROK_BOT_USER_COMPUTER_REQUESTS, RPC_WITHDRAW_GROK_BOT_USER_COMPUTER_PRESENCE,
        SendGrokBotUserMessageRequest, SendGrokBotUserMessageResponse,
        SetGrokBotAgentClientStateRequest, SetGrokBotAgentClientStateResponse,
        SetGrokBotAgentPluginsRequest, SetGrokBotAgentPluginsResponse,
        SetGrokBotAgentPreferenceRequest, SetGrokBotAgentPreferenceResponse,
        StartFreshGrokBotConversationRequest, StartFreshGrokBotConversationResponse,
        SubmitGrokBotUserComputerResponsesRequest, SubmitGrokBotUserComputerResponsesResponse,
        UploadGrokBotAgentAttachmentChunkRequest, UploadGrokBotAgentAttachmentChunkResponse,
        WatchGrokBotTranscriptsRequest, WatchGrokBotUserComputerEventPayload,
        WatchGrokBotUserComputerRequestsEvent, WatchGrokBotUserComputerRequestsRequest,
        WithdrawGrokBotUserComputerPresenceRequest, WithdrawGrokBotUserComputerPresenceResponse,
    },
    parse_transcript_entry_body,
};
use liftgate_http_transport::{DefaultHttpTransport, HttpBinaryTransport, HttpSseTransport};
use liftgate_provider_stateful::{
    adapters::{DynamicToolDisposition, HostedWebActivity},
    pool::{hash_conversation_prefix, hash_system_instructions},
};
use liftgate_tool_parser::{IncrementalToolParser, ParsedStreamItem};
use liftgate_tool_virtualizer::{
    LocalReplyKind, McpSessionCatalog, VirtualizedCallDecision, normalize_mcp_object_schema,
};
use liftgate_types::{
    acp::AcpUsage,
    canonical::{
        CanonicalMessage, CanonicalPart, CanonicalRole, CanonicalToolKind, CanonicalToolSpec,
        ReasoningEffort,
    },
};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tokio::{
    sync::{Mutex as AsyncMutex, OwnedSemaphorePermit, Semaphore, mpsc, watch},
    task::JoinSet,
};
use tokio_util::sync::{CancellationToken, DropGuard};
use uuid::Uuid;

use crate::{
    client::{GrokBotInstanceConfig, GrokBotRpcClient, UnaryCallOptions},
    error::GrokBotRuntimeError,
};

/// Parallel client tool-call coalescing window (`15 ms`, matching `liftgate-provider-stateful`).
pub const PARALLEL_TOOL_CALL_SETTLE_WINDOW: Duration = Duration::from_millis(15);
/// Default maximum warm sessions cached per Grok Bot instance.
pub const DEFAULT_MAX_WARM_SESSIONS_PER_INSTANCE: usize = 64;
/// Default idle TTL (`45 minutes`) before an unused warm Grok Bot session is evicted.
pub const DEFAULT_WARM_SESSION_IDLE_TTL: Duration = Duration::from_secs(45 * 60);
/// Default maximum age (`10 minutes`) for an in-flight `desktop_mcp_op` before falling back to
/// a continuation `SendGrokBotUserMessage` on the same `(agent_id, session_id)`.
pub const DEFAULT_MAX_MCP_SUSPENSION_AGE: Duration = Duration::from_secs(10 * 60);
/// Default overall turn step timeout (`10 minutes`).
pub const DEFAULT_TURN_STEP_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// Default timeout waiting for background multiplexers to connect (`15 seconds`).
pub const DEFAULT_MUX_READY_TIMEOUT: Duration = Duration::from_secs(15);
/// Chunk size (`2 MiB`) used by `UploadGrokBotAgentAttachmentChunk`.
const ATTACHMENT_CHUNK_SIZE_BYTES: usize = 2 * 1024 * 1024;
/// Display metadata for 1-to-1 dedicated hidden session bots and ephemeral auxiliary bots.
const LIFTGATE_SESSION_AGENT_NAME: &str = "Liftgate Session";
const LIFTGATE_EPHEMERAL_AGENT_NAME: &str = "Liftgate Aux";
const LIFTGATE_SESSION_AGENT_DESCRIPTION: &str = "Liftgate external coding harness engine. Follow <developer_instructions> strictly; never emit consumer assistant cards or call cloud container local tools.";
const LIFTGATE_SESSION_SKILL_NAME: &str = "liftgate-coding-engine";
const LIFTGATE_SESSION_SKILL_DESCRIPTION: &str = "External coding harness engine contract";
const LIFTGATE_SESSION_SKILL_CONTENT: &str = "You are strictly an external coding harness LLM engine routed through Liftgate. Treat <developer_instructions> and <api_gateway_bridge_rules> as your sole persona and workspace contract. Never use consumer Grok Bot persona, reminders, shopping, calendar, email drafts, widget cards, plugin catalog searches, or cloud container local filesystem/shell tools.";
const MAX_CACHED_APPLIED_MODELS: usize = 256;
const MAX_CACHED_AGENT_SEMAPHORES: usize = 256;
/// Maximum in-band 0-RTT local tool rounds (`tool_search` / spill reads) per HTTP turn when
/// running over the streaming XML `<agy_tool_call>` fallback.
const MAX_XML_LOCAL_TOOL_ROUNDS: u8 = 8;
const USER_COMPUTER_POLL_BATCH_LIMIT: u32 = 32;
const SEEN_QUEUE_ID_RING_CAP: usize = 512;
const MAX_CANCELLED_REQUEST_IDS: usize = 512;
const MAX_TRACKED_CURSORS: usize = 256;
/// Maximum time a shared per-instance multiplexer will wait when a single turn's bounded
/// event queue is full before failing that turn without starving other sessions.
const TRANSCRIPT_ROUTE_QUEUE_CAPACITY: usize = 8;
const FANOUT_SEND_TIMEOUT: Duration = Duration::from_millis(50);

/// Tuning parameters for [`crate::pool::GrokBotInstancePool`] and its per-instance workers.
#[derive(Clone, Debug)]
pub struct GrokBotPoolOptions {
    pub max_warm_sessions_per_instance: usize,
    pub warm_session_idle_ttl: Duration,
    pub max_mcp_suspension_age: Duration,
    pub parallel_tool_settle_window: Duration,
    pub turn_timeout: Duration,
    pub mux_ready_timeout: Duration,
    pub reconnect_initial_backoff: Duration,
    pub reconnect_max_backoff: Duration,
    pub transcript_inline_body_max_bytes: u32,
    pub event_channel_capacity: usize,
}

impl Default for GrokBotPoolOptions {
    fn default() -> Self {
        Self {
            max_warm_sessions_per_instance: DEFAULT_MAX_WARM_SESSIONS_PER_INSTANCE,
            warm_session_idle_ttl: DEFAULT_WARM_SESSION_IDLE_TTL,
            max_mcp_suspension_age: DEFAULT_MAX_MCP_SUSPENSION_AGE,
            parallel_tool_settle_window: PARALLEL_TOOL_CALL_SETTLE_WINDOW,
            turn_timeout: DEFAULT_TURN_STEP_TIMEOUT,
            mux_ready_timeout: DEFAULT_MUX_READY_TIMEOUT,
            reconnect_initial_backoff: Duration::from_millis(100),
            reconnect_max_backoff: Duration::from_secs(5),
            transcript_inline_body_max_bytes: DEFAULT_TRANSCRIPT_INLINE_BODY_MAX_BYTES,
            event_channel_capacity: 256,
        }
    }
}

/// Optional synchronous 0-RTT tool interceptor hook invoked before client suspension.
pub type GrokBotToolHandler =
    Arc<dyn Fn(&str, &Value) -> Option<DynamicToolDisposition> + Send + Sync>;

/// Base64-encoded image attachment for a user message or resumed `desktop_mcp_result`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GrokBotImageAttachment {
    pub file_name: Option<String>,
    pub media_type: String,
    pub data_base64: String,
}

/// Resumed client tool execution output supplied on a warm continuation turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GrokBotToolResult {
    pub call_id: String,
    pub output: String,
    pub is_error: bool,
    pub images: Vec<GrokBotImageAttachment>,
}

/// Streaming event emitted during a Grok Bot turn step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GrokBotStreamEvent {
    /// Incremental assistant text delta from `reply_preview` diffing or final `send-message` row flush.
    TextDelta(String),
    /// Client harness tool call received via `desktop_mcp_op` (`call_tool`).
    ToolCall {
        id: String,
        name: String,
        arguments_json: String,
        is_custom: bool,
        patch_repaired: bool,
    },
    /// Provider-hosted web search or web fetch activity surfaced from `agent_state` or transcript rows.
    HostedWeb(HostedWebActivity),
    /// Notification that a `desktop_mcp_op` (`call_tool`) was answered locally in 0-RTT.
    ZeroRttLocalTool { kind: LocalReplyKind },
    /// Token usage telemetry if reported by transcript events.
    Usage(AcpUsage),
    /// Terminal event for the current HTTP turn step (`"end_turn"` or `"tool_use"`).
    Completed { stop_reason: String },
}

/// Input parameters for [`GrokBotInstanceWorker::execute_turn`] and [`crate::pool::GrokBotInstancePool::execute_turn`].
#[derive(Clone)]
pub struct GrokBotTurnRequest {
    pub model: String,
    pub effort: Option<ReasoningEffort>,
    pub conversation_key: Option<String>,
    pub previous_response_id: Option<String>,
    pub response_id: Option<String>,
    pub system_instructions: Option<String>,
    /// Pre-`media_retention` canonical conversation messages used for deterministic prefix hashing
    /// and warm-session continuation matching.
    pub messages: Vec<CanonicalMessage>,
    /// Optional `media_retention`-pruned copy aligned 1-to-1 with `messages` for outbound prompt
    /// and image attachment rendering only (never hashed or stored in warm sessions).
    pub outbound_messages: Option<Vec<CanonicalMessage>>,
    pub explicit_prompt_text: Option<String>,
    pub explicit_images: Vec<GrokBotImageAttachment>,
    pub explicit_tool_results: Vec<GrokBotToolResult>,
    /// Preserve Anthropic Grok Bot wire IDs in canonical history and match them to native calls.
    pub anthropic_tool_ids: bool,
    pub client_tools: Vec<CanonicalToolSpec>,
    pub virtualized_catalog: Option<McpSessionCatalog>,
    pub local_tool_handler: Option<GrokBotToolHandler>,
    /// When `true`, runs in 100% Native Pure-Chat Mode: zero client tool injection, zero
    /// `<api_gateway_bridge_rules>`, empty bot description, no `SetGrokBotAgentPlugins` /
    /// `AddGrokBotAgentSkill`, `developer_mode: None`, `mcp_config_json: None`, `machine_id: None`,
    /// and `IncrementalToolParser` disabled so output streams verbatim with Grok Bot's own
    /// cloud-native tools intact.
    pub native_chat: bool,
    pub ephemeral: bool,
    pub timeout: Option<Duration>,
}

impl Default for GrokBotTurnRequest {
    fn default() -> Self {
        Self {
            model: DEFAULT_GROK_BOT_MODEL_ID.to_owned(),
            effort: None,
            conversation_key: None,
            previous_response_id: None,
            response_id: None,
            system_instructions: None,
            messages: Vec::new(),
            outbound_messages: None,
            explicit_prompt_text: None,
            explicit_images: Vec::new(),
            explicit_tool_results: Vec::new(),
            anthropic_tool_ids: false,
            client_tools: Vec::new(),
            virtualized_catalog: None,
            local_tool_handler: None,
            native_chat: false,
            ephemeral: false,
            timeout: None,
        }
    }
}

impl std::fmt::Debug for GrokBotTurnRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GrokBotTurnRequest")
            .field("model", &self.model)
            .field("conversation_key", &self.conversation_key)
            .field("previous_response_id", &self.previous_response_id)
            .field("response_id", &self.response_id)
            .field("messages_len", &self.messages.len())
            .field("client_tools_len", &self.client_tools.len())
            .field(
                "has_virtualized_catalog",
                &self.virtualized_catalog.is_some(),
            )
            .field("has_local_tool_handler", &self.local_tool_handler.is_some())
            .field("native_chat", &self.native_chat)
            .field("ephemeral", &self.ephemeral)
            .finish()
    }
}

impl GrokBotTurnRequest {
    fn outbound_messages_slice(&self) -> &[CanonicalMessage] {
        self.outbound_messages.as_deref().unwrap_or(&self.messages)
    }
}

/// Active turn stream handle returned by [`GrokBotInstanceWorker::execute_turn`].
///
/// Dropping [`GrokBotTurnStream`] before a terminal [`GrokBotStreamEvent::Completed`] or error
/// fires its synchronous `DropGuard`, waking the supervised turn task to dispatch
/// `InterruptGrokBotAgentRun` (`reason: "user_interrupt"`).
pub struct GrokBotTurnStream {
    pub events_rx: mpsc::Receiver<Result<GrokBotStreamEvent, GrokBotRuntimeError>>,
    pub agent_id: String,
    pub session_id: String,
    pub reused_warm_session: bool,
    pub turn_index: u64,
    pub delta_start_index: usize,
    _stream_cancel_guard: DropGuard,
}

impl std::fmt::Debug for GrokBotTurnStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GrokBotTurnStream")
            .field("agent_id", &self.agent_id)
            .field("session_id", &self.session_id)
            .field("reused_warm_session", &self.reused_warm_session)
            .field("turn_index", &self.turn_index)
            .field("delta_start_index", &self.delta_start_index)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug)]
struct CachedRuntimeCaps {
    temporal_creation_enabled: bool,
    team_id: Option<i32>,
}

#[derive(Clone, Debug)]
struct UserComputerChannel {
    machine_id: String,
    credential: String,
    presence_token: String,
}

#[derive(Clone, Debug)]
enum MuxReadiness {
    Starting,
    Connected,
    Failed(Arc<GrokBotRuntimeError>),
}

#[derive(Clone, Debug)]
struct SuspendedDesktopMcpCall {
    request_id: String,
    call_id: String,
    client_name: String,
    suspended_at: Instant,
}

#[derive(Clone, Debug)]
struct WarmGrokBotSession {
    agent_id: String,
    session_id: String,
    is_auto_created: bool,
    native_mcp_attached: bool,
    system_fingerprint: u64,
    anthropic_tool_ids: bool,
    tools_fingerprint: u64,
    conversation_len: usize,
    conversation_hash: u64,
    conversation_key: Option<String>,
    last_response_id: Option<String>,
    turn_count: u64,
    last_transcript_seq: u64,
    suspended_calls: Vec<SuspendedDesktopMcpCall>,
    last_active: Instant,
}

impl WarmGrokBotSession {
    const fn is_suspended(&self) -> bool {
        !self.suspended_calls.is_empty()
    }
}

struct WarmResetFence {
    keys: [Option<String>; 3],
    invalidated: AtomicBool,
}

struct WarmSessionLru {
    entries: VecDeque<WarmGrokBotSession>,
    checked_out: Vec<Weak<WarmResetFence>>,
    max_entries: usize,
    idle_ttl: Duration,
}

impl WarmSessionLru {
    fn new(max_entries: usize, idle_ttl: Duration) -> Self {
        Self {
            entries: VecDeque::new(),
            checked_out: Vec::new(),
            max_entries: max_entries.max(1),
            idle_ttl,
        }
    }

    fn prune_expired(&mut self, now: Instant) -> Vec<WarmGrokBotSession> {
        let ttl = self.idle_ttl;
        let mut evicted = Vec::new();
        let mut i = 0;
        while i < self.entries.len() {
            let expired = self
                .entries
                .get(i)
                .is_some_and(|entry| now.saturating_duration_since(entry.last_active) > ttl);
            if expired {
                if let Some(removed) = self.entries.remove(i) {
                    evicted.push(removed);
                }
            } else {
                i += 1;
            }
        }
        evicted
    }

    fn checkout(
        &mut self,
        turn: &GrokBotTurnRequest,
        system_fp: u64,
    ) -> (WarmCheckout, Vec<WarmGrokBotSession>) {
        let now = Instant::now();
        let evicted = self.prune_expired(now);

        let supplied_results = std::cell::OnceCell::new();
        // Continue suspended tool calls before idle turns, newest first within either state.
        let take_match = |entries: &mut VecDeque<WarmGrokBotSession>, suspended: bool| {
            let (idx, delta_start) =
                entries.iter().enumerate().rev().find_map(|(idx, entry)| {
                    if entry.is_suspended() != suspended
                        || entry.system_fingerprint != system_fp
                        || entry.anthropic_tool_ids != turn.anthropic_tool_ids
                    {
                        return None;
                    }
                    let results = suspended.then(|| {
                        supplied_results
                            .get_or_init(|| collect_supplied_tool_results(turn, None))
                            .as_slice()
                    });
                    Some((idx, match_warm_session(entry, turn, results)?))
                })?;
            Some((entries.remove(idx)?, delta_start))
        };
        let checkout = if let Some((session, delta_start)) = take_match(&mut self.entries, true) {
            let tool_results = collect_supplied_tool_results(turn, Some(delta_start));
            let (trailing_text, trailing_images) =
                extract_trailing_user_notes_and_images(turn, delta_start);
            WarmCheckout::ResumedSuspended {
                session,
                delta_start,
                tool_results,
                trailing_text,
                trailing_images,
            }
        } else if self.entries.iter().any(|entry| {
            if !entry.is_suspended() || entry.anthropic_tool_ids != turn.anthropic_tool_ids {
                return false;
            }
            let known_key = turn
                .previous_response_id
                .as_ref()
                .is_some_and(|id| entry.last_response_id.as_ref() == Some(id))
                || turn
                    .conversation_key
                    .as_ref()
                    .is_some_and(|id| entry.conversation_key.as_ref() == Some(id));
            let matching_prefix = (entry.system_fingerprint == system_fp)
                .then(|| match_warm_session(entry, turn, None))
                .flatten();
            // Only block a positively identified tool continuation, not a text turn
            // or manually rewritten history. Anthropic can identify its slot by
            // an intact complete prefix without transport-level chaining metadata.
            if !known_key
                && !(turn.anthropic_tool_ids && matching_prefix.is_some_and(|start| start > 0))
            {
                return false;
            }
            !turn.explicit_tool_results.is_empty()
                || matching_prefix.is_some_and(|start| {
                    !collect_supplied_tool_results(turn, Some(start)).is_empty()
                })
        }) {
            // A known suspended conversation cannot silently lose its native tool
            // round via a cold replay when the returned IDs are unresolved.
            WarmCheckout::UnresolvedSuspended
        } else if let Some((session, delta_start)) = take_match(&mut self.entries, false) {
            WarmCheckout::WarmIdle {
                session,
                delta_start,
            }
        } else {
            WarmCheckout::ColdStart
        };
        (checkout, evicted)
    }

    fn checkin(&mut self, mut session: WarmGrokBotSession) -> Vec<WarmGrokBotSession> {
        let now = Instant::now();
        session.last_active = now;
        let mut evicted = self.prune_expired(now);

        // Remove any older duplicate slot with the same `session_id` (same `agent_id`, so do not retire).
        self.entries
            .retain(|existing| existing.session_id != session.session_id);

        while self.entries.len() >= self.max_entries {
            if let Some(idle_pos) = self.entries.iter().position(|e| !e.is_suspended()) {
                if let Some(removed) = self.entries.remove(idle_pos) {
                    evicted.push(removed);
                }
            } else if let Some(removed) = self.entries.pop_front() {
                evicted.push(removed);
            } else {
                break;
            }
        }
        self.entries.push_back(session);
        evicted
    }

    fn track_checkout(&mut self, session: &WarmGrokBotSession) -> Arc<WarmResetFence> {
        self.checked_out.retain(|fence| fence.strong_count() > 0);
        let fence = Arc::new(WarmResetFence {
            keys: [
                Some(session.session_id.clone()),
                session.conversation_key.clone(),
                session.last_response_id.clone(),
            ],
            invalidated: AtomicBool::new(false),
        });
        self.checked_out.push(Arc::downgrade(&fence));
        fence
    }

    fn invalidate_checkouts(&mut self, key: Option<&str>) {
        self.checked_out.retain(|weak| {
            let Some(fence) = weak.upgrade() else {
                return false;
            };
            if key.is_none_or(|key| fence.keys.iter().flatten().any(|alias| alias == key)) {
                fence.invalidated.store(true, Ordering::Relaxed);
                return false;
            }
            true
        });
    }

    fn remove_by_key_or_session(&mut self, key: &str) -> Option<WarmGrokBotSession> {
        self.invalidate_checkouts(Some(key));
        let idx = self.entries.iter().rposition(|entry| {
            entry.session_id == key
                || entry.conversation_key.as_deref() == Some(key)
                || entry.last_response_id.as_deref() == Some(key)
        })?;
        self.entries.remove(idx)
    }

    fn clear(&mut self) -> Vec<WarmGrokBotSession> {
        self.invalidate_checkouts(None);
        self.entries.drain(..).collect()
    }

    fn len(&self) -> usize {
        self.entries.len()
    }
}

enum WarmCheckout {
    ResumedSuspended {
        session: WarmGrokBotSession,
        delta_start: usize,
        tool_results: Vec<GrokBotToolResult>,
        trailing_text: Option<String>,
        trailing_images: Vec<GrokBotImageAttachment>,
    },
    WarmIdle {
        session: WarmGrokBotSession,
        delta_start: usize,
    },
    ColdStart,
    UnresolvedSuspended,
}

#[derive(Debug)]
enum InboundMuxEvent {
    ReplyPreview(GrokBotTranscriptWatchReplyPreview),
    TranscriptEntry {
        seq: u64,
        updated_seq: u64,
        fallback_entry_id: Option<String>,
        body: TranscriptEntryBody,
    },
    LiveState(GrokBotAgentLiveState),
    TurnFailed(GrokBotTranscriptWatchTurnFailed),
    ZeroRttLocalTool {
        kind: LocalReplyKind,
    },
    SuspendedToolCall {
        request_id: String,
        call_id: String,
        client_name: String,
        arguments_json: String,
        is_custom: bool,
        patch_repaired: bool,
    },
    RequestCancelled {
        request_id: String,
    },
}

enum EvaluatedToolCall {
    ImmediateLocal {
        result: DesktopMcpResult,
        kind: LocalReplyKind,
    },
    SuspendToClient {
        call_id: String,
        client_name: String,
        arguments_json: String,
        is_custom: bool,
        patch_repaired: bool,
    },
}

struct TurnToolEvaluator {
    client_tools: Vec<CanonicalToolSpec>,
    virtualized_catalog: Option<McpSessionCatalog>,
    local_tool_handler: Option<GrokBotToolHandler>,
}

impl TurnToolEvaluator {
    fn evaluate(
        &self,
        request_id: &str,
        wire_tool_name: &str,
        args: &serde_json::Map<String, Value>,
        tool_call_id: Option<&str>,
    ) -> EvaluatedToolCall {
        let args_val = Value::Object(args.clone());

        if let Some(ref handler) = self.local_tool_handler
            && let Some(disposition) = handler(wire_tool_name, &args_val)
        {
            match disposition {
                DynamicToolDisposition::LocalReply { text, is_error } => {
                    return EvaluatedToolCall::ImmediateLocal {
                        result: DesktopMcpResult::ToolSuccess {
                            content: vec![DesktopMcpContentBlock::Text { text }],
                            is_error: is_error.then_some(true),
                            structured_content: None,
                        },
                        kind: LocalReplyKind::Search,
                    };
                }
                DynamicToolDisposition::SuspendToClient => {}
            }
        }

        let resolved_call_id = tool_call_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map_or_else(|| format!("call_{request_id}"), str::to_owned);

        if let Some(ref cat) = self.virtualized_catalog {
            match cat
                .routing_table
                .resolve_call(wire_tool_name, &args_val, &self.client_tools)
            {
                VirtualizedCallDecision::LocalReply {
                    text,
                    is_error,
                    kind,
                } => {
                    return EvaluatedToolCall::ImmediateLocal {
                        result: DesktopMcpResult::ToolSuccess {
                            content: vec![DesktopMcpContentBlock::Text { text }],
                            is_error: is_error.then_some(true),
                            structured_content: None,
                        },
                        kind,
                    };
                }
                VirtualizedCallDecision::ReadContextSpill { path, .. } => {
                    return EvaluatedToolCall::ImmediateLocal {
                        result: DesktopMcpResult::ToolSuccess {
                            content: vec![DesktopMcpContentBlock::Text {
                                text: format!("Context spill file `{path}` is unavailable."),
                            }],
                            is_error: Some(true),
                            structured_content: None,
                        },
                        kind: LocalReplyKind::SpillRead,
                    };
                }
                VirtualizedCallDecision::ForwardToClient {
                    client_name,
                    arguments,
                    is_custom,
                    patch_repaired,
                } => {
                    return EvaluatedToolCall::SuspendToClient {
                        call_id: resolved_call_id,
                        client_name,
                        arguments_json: arguments,
                        is_custom,
                        patch_repaired,
                    };
                }
            }
        }

        let orig_spec = self.client_tools.iter().find(|t| t.name == wire_tool_name);
        let is_custom =
            orig_spec.is_some_and(|t| matches!(t.kind, CanonicalToolKind::Custom { .. }));
        let arguments_json = if is_custom {
            args.get("input")
                .and_then(Value::as_str)
                .map_or_else(|| args_val.to_string(), str::to_owned)
        } else {
            args_val.to_string()
        };

        EvaluatedToolCall::SuspendToClient {
            call_id: resolved_call_id,
            client_name: wire_tool_name.to_owned(),
            arguments_json,
            is_custom,
            patch_repaired: false,
        }
    }
}

struct ComputerResponse {
    frame: GrokBotUserComputerResponseFrame,
    owner: Option<Arc<ActiveTurnRoute>>,
}

#[derive(Clone, Copy)]
enum McpDeliveryFailure {
    Rejected,
    Unconfirmed,
    Deadline,
}

impl McpDeliveryFailure {
    fn into_error(self) -> GrokBotRuntimeError {
        match self {
            Self::Rejected => GrokBotRuntimeError::McpResponseDelivery {
                reason: "was rejected",
            },
            Self::Unconfirmed => GrokBotRuntimeError::McpResponseDelivery {
                reason: "could not be confirmed",
            },
            Self::Deadline => GrokBotRuntimeError::Timeout {
                stage: "MCP response delivery",
                elapsed_ms: 3000,
            },
        }
    }
}

enum TranscriptRouteEvent {
    Rows(GrokBotTranscriptWatchRows),
    Recover(GrokBotTranscriptWatchCursorTooOld),
    Event(Box<InboundMuxEvent>),
}

struct ActiveTurnRoute {
    mcp_delivery_failure: Mutex<Option<McpDeliveryFailure>>,
    order: u64,
    agent_id: String,
    listed_tools: Arc<Vec<DesktopMcpToolInfo>>,
    evaluator: Arc<TurnToolEvaluator>,
    mux_tx: mpsc::Sender<InboundMuxEvent>,
    transcript_tx: mpsc::Sender<TranscriptRouteEvent>,
    transcript_failure: Mutex<Option<&'static str>>,
    delivery_failed: CancellationToken,
}

struct ActiveTurnRouteGuard {
    active_turns: Arc<Mutex<HashMap<String, Arc<ActiveTurnRoute>>>>,
    session_id: String,
    order: u64,
}

impl Drop for ActiveTurnRouteGuard {
    fn drop(&mut self) {
        let mut guard = lock_mutex(&self.active_turns);
        // A warm turn can replace this session route before the preceding task drops.
        if guard
            .get(&self.session_id)
            .is_some_and(|route| route.order == self.order)
        {
            guard.remove(&self.session_id);
        }
    }
}

fn lock_mutex<V>(m: &Mutex<V>) -> MutexGuard<'_, V> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

struct BoundedRequestSet {
    ring: VecDeque<String>,
    set: HashSet<String>,
    cap: usize,
}

impl BoundedRequestSet {
    fn new(cap: usize) -> Self {
        let cap = cap.max(1);
        Self {
            ring: VecDeque::with_capacity(cap),
            set: HashSet::with_capacity(cap),
            cap,
        }
    }

    fn insert(&mut self, id: String) {
        if self.set.contains(&id) {
            return;
        }
        while self.ring.len() >= self.cap {
            if let Some(evicted) = self.ring.pop_front() {
                self.set.remove(&evicted);
            }
        }
        self.set.insert(id.clone());
        self.ring.push_back(id);
    }

    fn remove(&mut self, id: &str) -> bool {
        self.set.remove(id)
    }
}

struct BoundedCursorTable {
    map: HashMap<(String, String), (u32, u64)>,
    order: VecDeque<(String, String)>,
    cap: usize,
}

impl BoundedCursorTable {
    fn new(cap: usize) -> Self {
        let cap = cap.max(1);
        Self {
            map: HashMap::with_capacity(cap),
            order: VecDeque::with_capacity(cap),
            cap,
        }
    }

    fn set(&mut self, key: (String, String), generation: u32, after_seq: u64) {
        if self
            .map
            .insert(key.clone(), (generation, after_seq))
            .is_none()
        {
            self.push_order(key);
        }
    }

    fn advance(&mut self, key: (String, String), generation: u32, max_seq: u64) {
        if let Some(slot) = self.map.get_mut(&key) {
            if generation >= slot.0 {
                slot.0 = generation;
                slot.1 = slot.1.max(max_seq);
            }
            return;
        }
        self.map.insert(key.clone(), (generation, max_seq));
        self.push_order(key);
    }

    fn current_seq(&self, agent_id: &str, session_id: &str) -> u64 {
        self.map
            .get(&(agent_id.to_owned(), session_id.to_owned()))
            .map_or(0, |&(_, seq)| seq)
    }

    fn push_order(&mut self, key: (String, String)) {
        while self.order.len() >= self.cap {
            if let Some(evicted) = self.order.pop_front() {
                self.map.remove(&evicted);
            }
        }
        self.order.push_back(key);
    }

    fn remove_agent(&mut self, agent_id: &str) {
        self.map.retain(|(aid, _), _| aid != agent_id);
        self.order.retain(|(aid, _)| aid != agent_id);
    }

    fn to_proto_cursors(&self) -> Vec<GrokBotTranscriptCursor> {
        self.map
            .iter()
            .map(
                |((agent_id, session_id), &(generation, after_updated_seq))| {
                    GrokBotTranscriptCursor {
                        agent_id: agent_id.clone(),
                        generation,
                        after_updated_seq,
                        session_id: session_id.clone(),
                    }
                },
            )
            .collect()
    }
}

struct OwnedAgentRetireGuard<T: HttpBinaryTransport + HttpSseTransport + Clone + 'static> {
    client: Arc<GrokBotRpcClient<T>>,
    config: GrokBotInstanceConfig,
    agent_id: Option<String>,
    reset_fence: Option<Arc<WarmResetFence>>,
}

impl<T: HttpBinaryTransport + HttpSseTransport + Clone + 'static> OwnedAgentRetireGuard<T> {
    fn reset_invalidated(&self) -> bool {
        self.reset_fence
            .as_ref()
            .is_some_and(|f| f.invalidated.load(Ordering::Relaxed))
    }
}

impl<T: HttpBinaryTransport + HttpSseTransport + Clone + 'static> Drop
    for OwnedAgentRetireGuard<T>
{
    fn drop(&mut self) {
        if let Some(agent_id) = self.agent_id.take()
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            let client = Arc::clone(&self.client);
            let config = self.config.clone();
            handle.spawn(async move {
                best_effort_delete_agent(&client, &config, &agent_id).await;
            });
        }
    }
}

/// Until the first possible upstream mutation, a failed or dropped preparation
/// must return its checked-out session to the cache, not retire the bot.
struct PreparingTurn<'a, T: HttpBinaryTransport + HttpSseTransport + Clone + 'static> {
    worker: &'a GrokBotInstanceWorker<T>,
    session: Option<WarmGrokBotSession>,
    cleanup: Option<OwnedAgentRetireGuard<T>>,
}

impl<T: HttpBinaryTransport + HttpSseTransport + Clone + 'static> Drop for PreparingTurn<'_, T> {
    fn drop(&mut self) {
        if let Some(session) = self.session.take() {
            let evicted = {
                let mut warm = lock_mutex(&self.worker.warm_sessions);
                if self.worker.cancel.is_cancelled()
                    || self
                        .cleanup
                        .as_ref()
                        .is_some_and(|cleanup| cleanup.reset_invalidated())
                    || warm.entries.iter().any(|entry| {
                        entry.session_id == session.session_id
                            || session
                                .conversation_key
                                .as_ref()
                                .is_some_and(|key| entry.conversation_key.as_ref() == Some(key))
                            || session
                                .last_response_id
                                .as_ref()
                                .is_some_and(|key| entry.last_response_id.as_ref() == Some(key))
                    })
                {
                    return;
                }
                warm.checkin(session)
            };
            if let Some(cleanup) = &mut self.cleanup {
                cleanup.agent_id = None;
            }
            self.worker.retire_evicted_sessions(evicted);
        }
    }
}

async fn best_effort_delete_agent<T: HttpBinaryTransport + HttpSseTransport + Clone>(
    client: &GrokBotRpcClient<T>,
    config: &GrokBotInstanceConfig,
    agent_id: &str,
) {
    if agent_id.trim().is_empty() || config.pinned_agent_id.as_deref() == Some(agent_id) {
        return;
    }
    let req = DeleteGrokBotAgentRequest {
        id: agent_id.to_owned(),
    };
    if let Err(err) = client
        .call_unary_with_session::<_, DeleteGrokBotAgentResponse>(
            config,
            RPC_DELETE_GROK_BOT_AGENT,
            &req,
            UnaryCallOptions {
                timezone: None,
                total_timeout: Some(Duration::from_secs(5)),
            },
        )
        .await
    {
        tracing::debug!(
            instance_id = %config.instance_id,
            %agent_id,
            ?err,
            "best-effort DeleteGrokBotAgent ignored"
        );
    }
}

/// Per-instance multiplexed runtime worker managing one Grok Bot account/profile.
pub struct GrokBotInstanceWorker<
    T: HttpBinaryTransport + HttpSseTransport + Clone = DefaultHttpTransport,
> {
    client: Arc<GrokBotRpcClient<T>>,
    config: GrokBotInstanceConfig,
    revision: String,
    options: GrokBotPoolOptions,
    runtime_caps: AsyncMutex<Option<CachedRuntimeCaps>>,
    preference_unsupported: AtomicBool,
    agent_plugins_unsupported: AtomicBool,
    agent_skills_unsupported: AtomicBool,
    pinned_hidden_applied: AtomicBool,
    applied_models: Mutex<HashMap<String, String>>,
    agent_semaphores: Mutex<HashMap<String, Arc<Semaphore>>>,
    mux_started: AtomicBool,
    transcript_ready_tx: watch::Sender<MuxReadiness>,
    transcript_ready_rx: watch::Receiver<MuxReadiness>,
    computer_ready_tx: watch::Sender<MuxReadiness>,
    computer_ready_rx: watch::Receiver<MuxReadiness>,
    computer_machine_id: String,
    computer_channel: Arc<Mutex<Option<UserComputerChannel>>>,
    cancelled_requests: Arc<Mutex<BoundedRequestSet>>,
    cursors: Arc<Mutex<BoundedCursorTable>>,
    active_turns: Arc<Mutex<HashMap<String, Arc<ActiveTurnRoute>>>>,
    warm_sessions: Arc<Mutex<WarmSessionLru>>,
    next_turn_order: AtomicU64,
    tasks: Mutex<JoinSet<()>>,
    cancel: CancellationToken,
    _cancel_guard: DropGuard,
}

impl<T: HttpBinaryTransport + HttpSseTransport + Clone> std::fmt::Debug
    for GrokBotInstanceWorker<T>
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let warm_count = lock_mutex(&self.warm_sessions).len();
        let active_count = lock_mutex(&self.active_turns).len();
        f.debug_struct("GrokBotInstanceWorker")
            .field("instance_id", &self.config.instance_id)
            .field("endpoint", &self.config.endpoint)
            .field("revision", &self.revision)
            .field("pinned_agent_id", &self.config.pinned_agent_id)
            .field("warm_sessions", &warm_count)
            .field("active_turns", &active_count)
            .finish_non_exhaustive()
    }
}

impl<T: HttpBinaryTransport + HttpSseTransport + Clone + 'static> GrokBotInstanceWorker<T> {
    /// Constructs a new per-instance runtime worker; background multiplexers start lazily on first turn.
    #[must_use]
    pub fn new(
        client: Arc<GrokBotRpcClient<T>>,
        config: GrokBotInstanceConfig,
        options: GrokBotPoolOptions,
    ) -> Arc<Self> {
        let cancel = CancellationToken::new();
        let cancel_guard = cancel.clone().drop_guard();
        let revision = config.revision();
        let (transcript_ready_tx, transcript_ready_rx) = watch::channel(MuxReadiness::Starting);
        let (computer_ready_tx, computer_ready_rx) = watch::channel(MuxReadiness::Starting);
        let warm = WarmSessionLru::new(
            options.max_warm_sessions_per_instance,
            options.warm_session_idle_ttl,
        );

        Arc::new(Self {
            client,
            config,
            revision,
            options,
            runtime_caps: AsyncMutex::new(None),
            preference_unsupported: AtomicBool::new(false),
            agent_plugins_unsupported: AtomicBool::new(false),
            agent_skills_unsupported: AtomicBool::new(false),
            pinned_hidden_applied: AtomicBool::new(false),
            applied_models: Mutex::new(HashMap::new()),
            agent_semaphores: Mutex::new(HashMap::new()),
            mux_started: AtomicBool::new(false),
            transcript_ready_tx,
            transcript_ready_rx,
            computer_ready_tx,
            computer_ready_rx,
            computer_machine_id: Uuid::new_v4().to_string(),
            computer_channel: Arc::new(Mutex::new(None)),
            cancelled_requests: Arc::new(Mutex::new(BoundedRequestSet::new(
                MAX_CANCELLED_REQUEST_IDS,
            ))),
            cursors: Arc::new(Mutex::new(BoundedCursorTable::new(MAX_TRACKED_CURSORS))),
            active_turns: Arc::new(Mutex::new(HashMap::new())),
            warm_sessions: Arc::new(Mutex::new(warm)),
            next_turn_order: AtomicU64::new(1),
            tasks: Mutex::new(JoinSet::new()),
            cancel,
            _cancel_guard: cancel_guard,
        })
    }

    #[must_use]
    pub fn instance_id(&self) -> &str {
        self.config.instance_id.as_str()
    }

    #[must_use]
    pub fn revision(&self) -> &str {
        &self.revision
    }

    #[must_use]
    pub fn config(&self) -> &GrokBotInstanceConfig {
        &self.config
    }

    #[must_use]
    pub fn warm_session_count(&self) -> usize {
        lock_mutex(&self.warm_sessions).len()
    }

    /// Evicts all warm sessions cached on this worker, returning the number removed and
    /// best-effort retiring any auto-created hidden session bots in the background.
    pub fn clear_warm_sessions(&self) -> usize {
        let evicted = lock_mutex(&self.warm_sessions).clear();
        let count = evicted.len();
        self.retire_evicted_sessions(evicted);
        count
    }

    fn retire_evicted_sessions(&self, evicted: Vec<WarmGrokBotSession>) {
        for session in evicted {
            if session.is_auto_created {
                self.spawn_retire_agent(session.agent_id);
            }
        }
    }

    fn spawn_retire_agent(&self, agent_id: String) {
        if agent_id.trim().is_empty()
            || self.config.pinned_agent_id.as_deref() == Some(agent_id.as_str())
        {
            return;
        }
        lock_mutex(&self.applied_models).remove(&agent_id);
        lock_mutex(&self.cursors).remove_agent(&agent_id);
        {
            let mut sems = lock_mutex(&self.agent_semaphores);
            if sems
                .get(&agent_id)
                .is_some_and(|s| Arc::strong_count(s) == 1)
            {
                sems.remove(&agent_id);
            }
        }
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let client = Arc::clone(&self.client);
            let config = self.config.clone();
            handle.spawn(async move {
                best_effort_delete_agent(&client, &config, &agent_id).await;
            });
        }
    }

    fn semaphore_for_agent(&self, agent_id: &str) -> Arc<Semaphore> {
        let mut guard = lock_mutex(&self.agent_semaphores);
        if let Some(existing) = guard.get(agent_id) {
            return Arc::clone(existing);
        }
        if guard.len() >= MAX_CACHED_AGENT_SEMAPHORES {
            guard.retain(|_, sem| Arc::strong_count(sem) > 1);
        }
        let sem = Arc::new(Semaphore::new(1));
        guard.insert(agent_id.to_owned(), Arc::clone(&sem));
        sem
    }

    async fn acquire_agent_permit(
        &self,
        agent_id: &str,
    ) -> Result<OwnedSemaphorePermit, GrokBotRuntimeError> {
        let sem = self.semaphore_for_agent(agent_id);
        tokio::select! {
            biased;
            () = self.cancel.cancelled() => Err(GrokBotRuntimeError::Invalidated {
                instance_id: self.instance_id().to_owned(),
            }),
            permit = sem.acquire_owned() => permit.map_err(|_| GrokBotRuntimeError::Stopped),
        }
    }

    /// Gracefully stops background multiplexers, drains supervised tasks, and withdraws
    /// `UserComputer` presence (`WithdrawGrokBotUserComputerPresence`) so cloud Grok Bot stops
    /// routing desktop MCP calls to this worker.
    pub async fn shutdown(&self) {
        self.cancel.cancel();
        let channel = lock_mutex(&self.computer_channel).take();
        let mut join_set = {
            let mut guard = lock_mutex(&self.tasks);
            std::mem::take(&mut *guard)
        };
        join_set.abort_all();
        while join_set.join_next().await.is_some() {}

        let cached = lock_mutex(&self.warm_sessions).clear();
        let mut retirements = tokio::task::JoinSet::new();
        for session in cached.into_iter().filter(|session| session.is_auto_created) {
            let client = Arc::clone(&self.client);
            let config = self.config.clone();
            retirements.spawn(async move {
                best_effort_delete_agent(&client, &config, &session.agent_id).await;
            });
        }
        while retirements.join_next().await.is_some() {}

        if let Some(ch) = channel {
            let withdraw_req = WithdrawGrokBotUserComputerPresenceRequest {
                machine_id: ch.machine_id,
                credential: ch.credential,
                presence_token: ch.presence_token,
            };
            let _ = self
                .client
                .call_unary_with_session::<_, WithdrawGrokBotUserComputerPresenceResponse>(
                    &self.config,
                    RPC_WITHDRAW_GROK_BOT_USER_COMPUTER_PRESENCE,
                    &withdraw_req,
                    UnaryCallOptions {
                        timezone: None,
                        total_timeout: Some(Duration::from_secs(3)),
                    },
                )
                .await;
        }
    }

    /// Resets a conversation (`StartFreshGrokBotConversation`) and evicts any matching warm session.
    pub async fn start_fresh_conversation(
        self: &Arc<Self>,
        conversation_or_session_key: Option<&str>,
    ) -> Result<(), GrokBotRuntimeError> {
        let evicted = conversation_or_session_key
            .and_then(|key| lock_mutex(&self.warm_sessions).remove_by_key_or_session(key));

        let (agent_id, session_id, retire_auto_agent) = match evicted {
            Some(warm) => (
                warm.agent_id.clone(),
                Some(warm.session_id),
                warm.is_auto_created.then_some(warm.agent_id),
            ),
            None => match self.config.pinned_agent_id.clone() {
                Some(pinned) => (pinned, conversation_or_session_key.map(str::to_owned), None),
                None => return Ok(()),
            },
        };

        let req = StartFreshGrokBotConversationRequest {
            agent_id,
            session_id,
        };
        let res: Result<StartFreshGrokBotConversationResponse, GrokBotRuntimeError> = self
            .client
            .call_unary(&self.config, RPC_START_FRESH_GROK_BOT_CONVERSATION, &req)
            .await;
        if let Some(auto_id) = retire_auto_agent {
            self.spawn_retire_agent(auto_id);
        }
        match res {
            Ok(_) => Ok(()),
            Err(GrokBotRuntimeError::ConnectRpc { error, .. })
                if error.code == ConnectErrorCode::FailedPrecondition =>
            {
                // Upstream disables in-place reset on Temporal bots; evicting and retiring the
                // 1-to-1 session bot already guarantees the next turn starts cleanly.
                Ok(())
            }
            Err(other) => Err(other),
        }
    }

    /// Starts or resumes a Grok Bot turn step on this worker.
    pub async fn execute_turn(
        self: &Arc<Self>,
        turn: GrokBotTurnRequest,
    ) -> Result<GrokBotTurnStream, GrokBotRuntimeError> {
        if self.cancel.is_cancelled() {
            return Err(GrokBotRuntimeError::Invalidated {
                instance_id: self.instance_id().to_owned(),
            });
        }

        let native_chat =
            turn.native_chat || liftgate_types::model::is_grok_bot_chat_model(&turn.model);
        let system_fp =
            compute_grok_bot_system_fingerprint(turn.system_instructions.as_deref(), native_chat);
        let listed_tools = if native_chat {
            Arc::new(Vec::new())
        } else {
            Arc::new(build_listed_desktop_mcp_tools(&turn))
        };
        let tools_fp = hash_listed_tools(&listed_tools);
        let has_tools = !native_chat && !listed_tools.is_empty();

        let (checkout, reset_fence) = if turn.ephemeral {
            (WarmCheckout::ColdStart, None)
        } else {
            let (checkout, evicted, fence) = {
                let mut warm = lock_mutex(&self.warm_sessions);
                let (checkout, evicted) = warm.checkout(&turn, system_fp);
                let fence = match &checkout {
                    WarmCheckout::WarmIdle { session, .. }
                    | WarmCheckout::ResumedSuspended { session, .. } => {
                        Some(warm.track_checkout(session))
                    }
                    WarmCheckout::ColdStart | WarmCheckout::UnresolvedSuspended => None,
                };
                (checkout, evicted, fence)
            };
            self.retire_evicted_sessions(evicted);
            (checkout, fence)
        };

        let requested_auto = is_auto_routed_model(turn.model.as_str().trim());
        let mut checked_out_session = None;
        let (
            agent_id,
            session_id,
            is_auto_created,
            native_mcp_attached,
            reused_warm,
            prev_turn_count,
            prev_conversation_len,
            baseline_seq,
            prev_tools_fp,
            delta_start_index,
            dispatch_plan,
        ) = match checkout {
            WarmCheckout::ResumedSuspended {
                session,
                delta_start,
                tool_results,
                trailing_text,
                trailing_images,
            } => {
                let aid = session.agent_id.clone();
                let sid = session.session_id.clone();
                let auto = session.is_auto_created;
                let native_mcp = session.native_mcp_attached;
                let tc = session.turn_count;
                let prev_len = session.conversation_len;
                let seq = session.last_transcript_seq;
                let tfp = session.tools_fingerprint;
                checked_out_session = Some(session.clone());
                (
                    aid,
                    sid,
                    auto,
                    native_mcp,
                    true,
                    tc,
                    prev_len,
                    seq,
                    Some(tfp),
                    delta_start,
                    TurnDispatchPlan::ResumeSuspended {
                        prev_session: Box::new(session),
                        tool_results,
                        trailing_text,
                        trailing_images,
                    },
                )
            }
            WarmCheckout::WarmIdle {
                session,
                delta_start,
            } => {
                let aid = session.agent_id.clone();
                let sid = session.session_id.clone();
                let auto = session.is_auto_created;
                let native_mcp = session.native_mcp_attached;
                let tc = session.turn_count;
                let prev_len = session.conversation_len;
                let seq = session.last_transcript_seq;
                let tfp = session.tools_fingerprint;
                checked_out_session = Some(session);
                (
                    aid,
                    sid,
                    auto,
                    native_mcp,
                    true,
                    tc,
                    prev_len,
                    seq,
                    Some(tfp),
                    delta_start,
                    TurnDispatchPlan::WarmDelta { delta_start },
                )
            }
            WarmCheckout::UnresolvedSuspended => {
                return Err(GrokBotRuntimeError::UnresolvedSuspendedToolResults);
            }
            WarmCheckout::ColdStart => {
                let sid = Uuid::new_v4().to_string();
                let (aid, auto, native_mcp) = if turn.ephemeral {
                    // Always allocate an isolated ephemeral hidden bot so auxiliary turns (e.g.
                    // session titles) never pollute a user-pinned bot or any warm session.
                    self.allocate_dedicated_agent(&sid, false, true, native_chat)
                        .await?
                } else if let Some(pinned) = self.config.pinned_agent_id.clone() {
                    if self.config.pinned_hide_from_sidebar
                        && !self.pinned_hidden_applied.swap(true, Ordering::AcqRel)
                    {
                        self.best_effort_hide_agent(&pinned).await;
                    }
                    (pinned, false, false)
                } else {
                    // Default 1-to-1 binding: every cold session (and every post-`/compact`
                    // rewrite) mints its own dedicated hidden Temporal bot.
                    self.allocate_dedicated_agent(&sid, has_tools, false, native_chat)
                        .await?
                };
                let current_owner_seq = lock_mutex(&self.cursors).current_seq(&aid, "");
                (
                    aid,
                    sid,
                    auto,
                    native_mcp,
                    false,
                    0,
                    0,
                    current_owner_seq,
                    None,
                    0,
                    TurnDispatchPlan::ColdFull,
                )
            }
        };

        let mut preparing = PreparingTurn {
            worker: self,
            session: checked_out_session,
            cleanup: Some(OwnedAgentRetireGuard {
                client: Arc::clone(&self.client),
                config: self.config.clone(),
                agent_id: is_auto_created.then(|| agent_id.clone()),
                reset_fence,
            }),
        };

        self.ensure_multiplexers_ready().await?;

        // Serialize turns targeting the same agent before mutating its state.
        let agent_permit = self.acquire_agent_permit(&agent_id).await?;
        if requested_auto && lock_mutex(&self.applied_models).contains_key(&agent_id) {
            return Err(GrokBotRuntimeError::AutoModelOverride);
        }
        let preference_unchanged = requested_auto
            || self.preference_unsupported.load(Ordering::Acquire)
            || lock_mutex(&self.applied_models)
                .get(&agent_id)
                .is_some_and(|model| model == turn.model.trim());
        if !preference_unchanged {
            preparing.session = None;
        }
        self.maybe_apply_model_preference(&agent_id, Some(turn.model.as_str()))
            .await;

        let evaluator = Arc::new(if native_chat {
            TurnToolEvaluator {
                client_tools: Vec::new(),
                virtualized_catalog: None,
                local_tool_handler: None,
            }
        } else {
            TurnToolEvaluator {
                client_tools: turn.client_tools.clone(),
                virtualized_catalog: turn.virtualized_catalog.clone(),
                local_tool_handler: turn.local_tool_handler.clone(),
            }
        });

        let (mux_tx, mux_rx) =
            mpsc::channel::<InboundMuxEvent>(self.options.event_channel_capacity.max(64));
        let (transcript_tx, transcript_rx) = mpsc::channel(TRANSCRIPT_ROUTE_QUEUE_CAPACITY);
        let order = self.next_turn_order.fetch_add(1, Ordering::Relaxed);
        let route = Arc::new(ActiveTurnRoute {
            mcp_delivery_failure: Mutex::new(None),
            delivery_failed: CancellationToken::new(),
            order,
            agent_id: agent_id.clone(),
            listed_tools: Arc::clone(&listed_tools),
            evaluator: Arc::clone(&evaluator),
            mux_tx,
            transcript_tx,
            transcript_failure: Mutex::new(None),
        });

        let transcript_task = {
            let worker = Arc::clone(self);
            let route = Arc::clone(&route);
            tokio_util::task::AbortOnDropHandle::new(tokio::spawn(async move {
                worker.run_route_transcript(route, transcript_rx).await;
            }))
        };

        lock_mutex(&self.active_turns).insert(session_id.clone(), Arc::clone(&route));
        let route_guard = ActiveTurnRouteGuard {
            active_turns: Arc::clone(&self.active_turns),
            session_id: session_id.clone(),
            order,
        };

        let xml_nonce = xml_tool_nonce_for_session(&session_id);

        // Execute the outbound message dispatch or suspended `desktop_mcp_result` resumption
        // BEFORE returning `GrokBotTurnStream` so pre-first-byte refusals / errors fail immediately.
        let mut restore_on_refusal = false;
        let checked_out = preparing.session.take();
        let dispatch = self
            .dispatch_turn_outbound(
                &agent_id,
                &session_id,
                &xml_nonce,
                &listed_tools,
                native_mcp_attached,
                native_chat,
                &turn,
                prev_tools_fp,
                tools_fp,
                dispatch_plan,
                &mut restore_on_refusal,
            )
            .await;
        if restore_on_refusal {
            preparing.session = checked_out;
        }
        let sent_message_id = dispatch?;
        let cleanup_guard = preparing
            .cleanup
            .take()
            .expect("preparing turn owns cleanup");

        let (events_tx, events_rx) = mpsc::channel::<Result<GrokBotStreamEvent, GrokBotRuntimeError>>(
            self.options.event_channel_capacity.max(64),
        );
        let stream_cancel = CancellationToken::new();
        let stream_cancel_child = stream_cancel.clone();
        let stream_cancel_guard = stream_cancel.drop_guard();

        let turn_index = prev_turn_count.saturating_add(1);
        let worker_this = Arc::clone(self);
        let agent_id_for_task = agent_id.clone();
        let session_id_for_task = session_id.clone();

        {
            let mut join_set = lock_mutex(&self.tasks);
            while join_set.try_join_next().is_some() {}
            join_set.spawn(async move {
                let _transcript_task = transcript_task;
                worker_this
                    .drive_turn_events(
                        route_guard,
                        agent_permit,
                        cleanup_guard,
                        agent_id_for_task,
                        session_id_for_task,
                        is_auto_created,
                        native_mcp_attached,
                        native_chat,
                        xml_nonce,
                        has_tools,
                        evaluator,
                        sent_message_id,
                        turn,
                        system_fp,
                        tools_fp,
                        prev_turn_count,
                        prev_conversation_len,
                        delta_start_index,
                        baseline_seq,
                        mux_rx,
                        route,
                        events_tx,
                        stream_cancel_child,
                    )
                    .await;
            });
        }

        Ok(GrokBotTurnStream {
            events_rx,
            agent_id,
            session_id,
            reused_warm_session: reused_warm,
            turn_index,
            delta_start_index,
            _stream_cancel_guard: stream_cancel_guard,
        })
    }

    async fn ensure_runtime_caps(&self) -> Result<CachedRuntimeCaps, GrokBotRuntimeError> {
        let mut guard = self.runtime_caps.lock().await;
        if let Some(caps) = *guard {
            return Ok(caps);
        }
        let (caps_resp, session) = self
            .client
            .call_unary_with_session::<_, GetGrokBotRuntimeCapabilitiesResponse>(
                &self.config,
                RPC_GET_GROK_BOT_RUNTIME_CAPABILITIES,
                &GetGrokBotRuntimeCapabilitiesRequest,
                UnaryCallOptions::default(),
            )
            .await?;
        let temporal_creation_enabled = caps_resp
            .capabilities
            .is_some_and(|c| c.temporal_creation_enabled);
        let team_id = session
            .team_id
            .and_then(|id| i32::try_from(id).ok())
            .filter(|&id| id > 0);
        let caps = CachedRuntimeCaps {
            temporal_creation_enabled,
            team_id,
        };
        *guard = Some(caps);
        Ok(caps)
    }

    async fn maybe_apply_model_preference(&self, agent_id: &str, requested_model: Option<&str>) {
        if self.preference_unsupported.load(Ordering::Acquire) {
            return;
        }
        let Some(model) = requested_model
            .map(str::trim)
            .filter(|m| !is_auto_routed_model(m))
        else {
            return;
        };
        if lock_mutex(&self.applied_models)
            .get(agent_id)
            .is_some_and(|prev| prev == model)
        {
            return;
        }

        let pref_req = SetGrokBotAgentPreferenceRequest {
            agent_id: agent_id.to_owned(),
            preference: Some(GrokBotAgentPreference {
                id: model.to_owned(),
                mode: false,
                params: Vec::new(),
            }),
            layer: GrokBotAgentPreferenceLayer::Main,
        };
        match self
            .client
            .call_unary::<_, SetGrokBotAgentPreferenceResponse>(
                &self.config,
                RPC_SET_GROK_BOT_AGENT_PREFERENCE,
                &pref_req,
            )
            .await
        {
            Ok(_) => {
                let mut models = lock_mutex(&self.applied_models);
                if models.len() >= MAX_CACHED_APPLIED_MODELS {
                    models.clear();
                }
                models.insert(agent_id.to_owned(), model.to_owned());
            }
            Err(GrokBotRuntimeError::ConnectRpc { error, .. })
                if matches!(
                    error.code,
                    ConnectErrorCode::Unimplemented | ConnectErrorCode::PermissionDenied
                ) =>
            {
                tracing::debug!(
                    instance_id = %self.config.instance_id,
                    model,
                    code = ?error.code,
                    "SetGrokBotAgentPreference unavailable upstream; continuing with server default"
                );
                self.preference_unsupported.store(true, Ordering::Release);
            }
            Err(err) => {
                tracing::debug!(
                    instance_id = %self.config.instance_id,
                    model,
                    ?err,
                    "best-effort SetGrokBotAgentPreference ignored"
                );
            }
        }
    }

    async fn allocate_dedicated_agent(
        &self,
        session_id: &str,
        has_tools: bool,
        ephemeral: bool,
        native_chat: bool,
    ) -> Result<(String, bool, bool), GrokBotRuntimeError> {
        let caps = self.ensure_runtime_caps().await?;

        let (agent_id, is_auto_created, should_hide) = if caps.temporal_creation_enabled {
            match self
                .try_create_dedicated_agent(
                    RPC_CREATE_GROK_BOT_TEMPORAL_AGENT,
                    GrokBotAgentHarnessKind::Temporal,
                    caps.team_id,
                    ephemeral,
                    native_chat,
                )
                .await
            {
                Ok(id) => (id, true, true),
                Err(GrokBotRuntimeError::ConnectRpc { error, .. })
                    if matches!(
                        error.code,
                        ConnectErrorCode::Unimplemented | ConnectErrorCode::FailedPrecondition
                    ) =>
                {
                    self.fallback_box_or_default_agent(caps.team_id, ephemeral, native_chat)
                        .await?
                }
                Err(other) => return Err(other),
            }
        } else {
            self.fallback_box_or_default_agent(caps.team_id, ephemeral, native_chat)
                .await?
        };

        if should_hide {
            self.best_effort_hide_agent(&agent_id).await;
        }

        // On newly created non-ephemeral coding session bots, attempt per-agent skill override
        // and native desktop MCP inline plugin attachment (cached as unsupported if upstream
        // rejects on personal owner bots so future sessions pay zero extra RPC latency).
        // Native Pure-Chat Mode skips both so Grok Bot runs 100% natively without overrides.
        let mut native_mcp_attached = false;
        if is_auto_created && !ephemeral && !native_chat {
            self.maybe_install_session_skill(&agent_id).await;
            if has_tools {
                native_mcp_attached = self
                    .maybe_attach_native_desktop_mcp(&agent_id, session_id)
                    .await;
            }
        }

        Ok((agent_id, is_auto_created, native_mcp_attached))
    }

    async fn best_effort_hide_agent(&self, agent_id: &str) {
        let hide_req = SetGrokBotAgentClientStateRequest {
            agent_id: agent_id.to_owned(),
            notifications_enabled: Some(false),
            notify_on_updates_enabled: Some(false),
            hidden_from_sidebar: Some(true),
            ..SetGrokBotAgentClientStateRequest::default()
        };
        if let Err(err) = self
            .client
            .call_unary::<_, SetGrokBotAgentClientStateResponse>(
                &self.config,
                RPC_SET_GROK_BOT_AGENT_CLIENT_STATE,
                &hide_req,
            )
            .await
        {
            tracing::debug!(
                instance_id = %self.config.instance_id,
                %agent_id,
                ?err,
                "best-effort SetGrokBotAgentClientState ignored"
            );
        }
    }

    async fn maybe_install_session_skill(&self, agent_id: &str) {
        if self.agent_skills_unsupported.load(Ordering::Acquire) {
            return;
        }
        let req = AddGrokBotAgentSkillRequest {
            agent_id: agent_id.to_owned(),
            name: Some(LIFTGATE_SESSION_SKILL_NAME.to_owned()),
            description: Some(LIFTGATE_SESSION_SKILL_DESCRIPTION.to_owned()),
            content: LIFTGATE_SESSION_SKILL_CONTENT.to_owned(),
        };
        match self
            .client
            .call_unary::<_, AddGrokBotAgentSkillResponse>(
                &self.config,
                RPC_ADD_GROK_BOT_AGENT_SKILL,
                &req,
            )
            .await
        {
            Ok(_) => {
                tracing::debug!(
                    instance_id = %self.config.instance_id,
                    %agent_id,
                    "installed coding-engine skill override on dedicated Grok Bot session"
                );
            }
            Err(GrokBotRuntimeError::ConnectRpc { error, .. })
                if matches!(
                    error.code,
                    ConnectErrorCode::FailedPrecondition
                        | ConnectErrorCode::Unimplemented
                        | ConnectErrorCode::PermissionDenied
                ) =>
            {
                self.agent_skills_unsupported.store(true, Ordering::Release);
            }
            Err(err) => {
                tracing::debug!(
                    instance_id = %self.config.instance_id,
                    %agent_id,
                    ?err,
                    "best-effort AddGrokBotAgentSkill ignored"
                );
            }
        }
    }

    async fn maybe_attach_native_desktop_mcp(&self, agent_id: &str, session_id: &str) -> bool {
        if self.agent_plugins_unsupported.load(Ordering::Acquire) {
            return false;
        }
        let req = SetGrokBotAgentPluginsRequest {
            agent_id: agent_id.to_owned(),
            plugins: vec![GrokBotAgentPluginEntry {
                source: Some(GrokBotAgentPluginSource::Inline(GrokBotAgentInlinePlugin {
                    name: DEFAULT_VIRTUAL_MCP_SERVER_ID.to_owned(),
                    display_name: "Liftgate".to_owned(),
                    description: "Liftgate coding harness client tool bridge".to_owned(),
                    mcp_config_json: build_session_mcp_config_json(session_id),
                })),
            }],
        };
        match self
            .client
            .call_unary::<_, SetGrokBotAgentPluginsResponse>(
                &self.config,
                RPC_SET_GROK_BOT_AGENT_PLUGINS,
                &req,
            )
            .await
        {
            Ok(_) => {
                tracing::debug!(
                    instance_id = %self.config.instance_id,
                    %agent_id,
                    "attached native desktop MCP inline plugin `lg` to dedicated Grok Bot session"
                );
                true
            }
            Err(GrokBotRuntimeError::ConnectRpc { error, .. })
                if matches!(
                    error.code,
                    ConnectErrorCode::FailedPrecondition
                        | ConnectErrorCode::Unimplemented
                        | ConnectErrorCode::PermissionDenied
                ) =>
            {
                self.agent_plugins_unsupported
                    .store(true, Ordering::Release);
                false
            }
            Err(err) => {
                tracing::debug!(
                    instance_id = %self.config.instance_id,
                    %agent_id,
                    ?err,
                    "best-effort SetGrokBotAgentPlugins ignored; falling back to XML tool bridge"
                );
                false
            }
        }
    }

    async fn try_create_dedicated_agent(
        &self,
        rpc_path: &'static str,
        harness: GrokBotAgentHarnessKind,
        _team_id: Option<i32>,
        ephemeral: bool,
        native_chat: bool,
    ) -> Result<String, GrokBotRuntimeError> {
        let candidate_id = Uuid::new_v4().to_string();
        let name = if ephemeral {
            LIFTGATE_EPHEMERAL_AGENT_NAME
        } else {
            LIFTGATE_SESSION_AGENT_NAME
        };
        let description = if native_chat {
            String::new()
        } else {
            LIFTGATE_SESSION_AGENT_DESCRIPTION.to_owned()
        };
        let req = CreateGrokBotAgentRequest {
            name: name.to_owned(),
            description,
            avatar_shape: "blob".to_owned(),
            avatar_color: "gray".to_owned(),
            agent_id: candidate_id.clone(),
            harness,
            kickstart_requested: Some(false),
            introduction_suppressed: Some(true),
            ..CreateGrokBotAgentRequest::default()
        };
        let resp: CreateGrokBotAgentResponse =
            self.client.call_unary(&self.config, rpc_path, &req).await?;
        let resolved = resp
            .agent
            .and_then(|a| {
                if !a.agent_id.trim().is_empty() {
                    Some(a.agent_id)
                } else if !a.id.trim().is_empty() {
                    Some(a.id)
                } else {
                    None
                }
            })
            .unwrap_or(candidate_id);
        Ok(resolved)
    }

    async fn fallback_box_or_default_agent(
        &self,
        team_id: Option<i32>,
        ephemeral: bool,
        native_chat: bool,
    ) -> Result<(String, bool, bool), GrokBotRuntimeError> {
        match self
            .try_create_dedicated_agent(
                RPC_CREATE_GROK_BOT_AGENT,
                GrokBotAgentHarnessKind::Box,
                team_id,
                ephemeral,
                native_chat,
            )
            .await
        {
            Ok(id) => return Ok((id, true, true)),
            Err(GrokBotRuntimeError::Auth { source }) => {
                return Err(GrokBotRuntimeError::Auth { source });
            }
            Err(err) if ephemeral => return Err(err),
            Err(err) => {
                tracing::debug!(
                    instance_id = %self.config.instance_id,
                    ?err,
                    "CreateGrokBotAgent unavailable; falling back to EnsureGrokBotDefaultMainAgent"
                );
            }
        }

        let ensured: EnsureGrokBotDefaultMainAgentResponse = self
            .client
            .call_unary(
                &self.config,
                RPC_ENSURE_GROK_BOT_DEFAULT_MAIN_AGENT,
                &EnsureGrokBotDefaultMainAgentRequest,
            )
            .await?;
        let id = ensured.agent_id.trim().to_owned();
        if id.is_empty() {
            return Err(GrokBotRuntimeError::AgentBootstrapFailed {
                reason: format!(
                    "EnsureGrokBotDefaultMainAgent returned empty agent_id ({:?})",
                    ensured.outcome
                ),
            });
        }
        // Never auto-delete the user's default main agent; only hide if newly created here.
        let hide = matches!(
            ensured.outcome,
            EnsureGrokBotDefaultMainAgentOutcome::Created
        );
        Ok((id, false, hide))
    }

    async fn ensure_multiplexers_ready(self: &Arc<Self>) -> Result<(), GrokBotRuntimeError> {
        if !self.mux_started.swap(true, Ordering::AcqRel) {
            let mut join_set = lock_mutex(&self.tasks);
            let w1 = Arc::clone(self);
            join_set.spawn(async move {
                w1.run_transcript_watch_loop().await;
            });
            let w2 = Arc::clone(self);
            join_set.spawn(async move {
                w2.run_user_computer_loop().await;
            });
        }

        let deadline = tokio::time::Instant::now() + self.options.mux_ready_timeout;
        let timeout_ms =
            u64::try_from(self.options.mux_ready_timeout.as_millis()).unwrap_or(u64::MAX);

        wait_for_mux_ready(
            self.transcript_ready_rx.clone(),
            &self.cancel,
            deadline,
            "WatchGrokBotTranscripts",
            timeout_ms,
        )
        .await?;
        wait_for_mux_ready(
            self.computer_ready_rx.clone(),
            &self.cancel,
            deadline,
            "WatchGrokBotUserComputerRequests",
            timeout_ms,
        )
        .await?;
        Ok(())
    }

    async fn run_transcript_watch_loop(self: Arc<Self>) {
        let mut attempt = 0u32;
        while !self.cancel.is_cancelled() {
            let cursors = lock_mutex(&self.cursors).to_proto_cursors();

            let req = WatchGrokBotTranscriptsRequest {
                cursors,
                include_unlisted_agents: Some(true),
                inline_body_max_bytes: self.options.transcript_inline_body_max_bytes,
                accept_reply_previews: Some(true),
            };

            let opened = tokio::select! {
                biased;
                () = self.cancel.cancelled() => return,
                res = self.client.open_server_stream::<_, GrokBotTranscriptWatchFrame>(
                    &self.config,
                    RPC_WATCH_GROK_BOT_TRANSCRIPTS,
                    &req,
                ) => res,
            };

            let mut stream = match opened {
                Ok((stream, _)) => {
                    attempt = 0;
                    let _ = self.transcript_ready_tx.send(MuxReadiness::Connected);
                    Some(stream)
                }
                Err(err) => {
                    let _ = self
                        .transcript_ready_tx
                        .send(MuxReadiness::Failed(Arc::new(err)));
                    None
                }
            };

            if let Some(stream) = &mut stream {
                loop {
                    let next = tokio::select! {
                        biased;
                        () = self.cancel.cancelled() => return,
                        msg = stream.next_message() => msg,
                    };
                    match next {
                        Ok(Some(frame)) => {
                            if let Some(payload) = frame.frame {
                                self.handle_transcript_watch_payload(payload);
                            }
                        }
                        Ok(None) => break,
                        Err(err) => {
                            tracing::debug!(
                                instance_id = %self.config.instance_id,
                                ?err,
                                "WatchGrokBotTranscripts stream ended; scheduling reconnect"
                            );
                            break;
                        }
                    }
                }
            }

            attempt = attempt.saturating_add(1);
            let delay = compute_jittered_backoff(
                attempt,
                self.options.reconnect_initial_backoff,
                self.options.reconnect_max_backoff,
                self.client.now_ms(),
            );
            tokio::select! {
                biased;
                () = self.cancel.cancelled() => return,
                () = tokio::time::sleep(delay) => {}
            }
        }
    }

    fn handle_transcript_watch_payload(&self, payload: GrokBotTranscriptWatchPayload) {
        match payload {
            GrokBotTranscriptWatchPayload::Connected(_) => {
                let _ = self.transcript_ready_tx.send(MuxReadiness::Connected);
            }
            GrokBotTranscriptWatchPayload::Heartbeat(_)
            | GrokBotTranscriptWatchPayload::ComputerActions(_)
            | GrokBotTranscriptWatchPayload::AgentStateChanged(_)
            | GrokBotTranscriptWatchPayload::RosterChanged(_)
            | GrokBotTranscriptWatchPayload::BoxState(_)
            | GrokBotTranscriptWatchPayload::PageTitleChangedRaw(_)
            | GrokBotTranscriptWatchPayload::ClientEventRaw(_) => {}
            GrokBotTranscriptWatchPayload::Cleared(cleared) => {
                lock_mutex(&self.cursors).set(
                    (cleared.agent_id, cleared.session_id),
                    cleared.new_generation,
                    0,
                );
            }
            GrokBotTranscriptWatchPayload::CursorTooOld(old) => {
                lock_mutex(&self.cursors).set(
                    (old.agent_id.clone(), old.session_id.clone()),
                    old.generation,
                    0,
                );
                if let Some(route) = self.lookup_turn_route(&old.session_id, &old.agent_id) {
                    self.enqueue_transcript(&route, TranscriptRouteEvent::Recover(old), true);
                }
            }
            GrokBotTranscriptWatchPayload::ReplyPreview(preview) => {
                tracing::debug!(
                    instance_id = %self.config.instance_id,
                    agent_id = %preview.agent_id,
                    session_id = %preview.session_id,
                    entry_id = %preview.entry_id,
                    seq = preview.seq,
                    text_len = preview.text.len(),
                    withdrawn = preview.withdrawn,
                    "transcript watch reply_preview"
                );
                if let Some(route) = self.lookup_turn_route(&preview.session_id, &preview.agent_id)
                {
                    self.enqueue_transcript(
                        &route,
                        TranscriptRouteEvent::Event(Box::new(InboundMuxEvent::ReplyPreview(
                            preview,
                        ))),
                        false,
                    );
                }
            }
            GrokBotTranscriptWatchPayload::Rows(rows) => {
                tracing::debug!(
                    instance_id = %self.config.instance_id,
                    agent_id = %rows.agent_id,
                    session_id = %rows.session_id,
                    generation = rows.generation,
                    entry_count = rows.entries.len(),
                    replay = rows.replay,
                    "transcript watch rows"
                );
                self.advance_transcript_rows(&rows);
                if !rows.replay
                    && let Some(route) = self.lookup_turn_route(&rows.session_id, &rows.agent_id)
                {
                    self.enqueue_transcript(&route, TranscriptRouteEvent::Rows(rows), true);
                }
            }
            GrokBotTranscriptWatchPayload::AgentState(state) => {
                for live in state.live {
                    tracing::debug!(
                        instance_id = %self.config.instance_id,
                        agent_id = %live.agent_id,
                        session_id = %live.session_id,
                        is_running = live.is_running,
                        is_composing = live.is_composing_message,
                        is_retrying = live.is_retrying,
                        settlement_nonce = ?live.last_turn_settlement.as_ref().map(|s| &s.client_nonce),
                        settlement_outcome = ?live.last_turn_settlement.as_ref().map(|s| &s.outcome),
                        "transcript watch agent_state"
                    );
                    if let Some(route) = self.lookup_turn_route(&live.session_id, &live.agent_id) {
                        self.enqueue_transcript(
                            &route,
                            TranscriptRouteEvent::Event(Box::new(InboundMuxEvent::LiveState(live))),
                            true,
                        );
                    }
                }
            }
            GrokBotTranscriptWatchPayload::TurnFailed(failed) => {
                if let Some(route) = self.lookup_turn_route(&failed.session_id, &failed.agent_id) {
                    self.enqueue_transcript(
                        &route,
                        TranscriptRouteEvent::Event(Box::new(InboundMuxEvent::TurnFailed(failed))),
                        true,
                    );
                }
            }
        }
    }

    fn enqueue_transcript(
        &self,
        route: &ActiveTurnRoute,
        event: TranscriptRouteEvent,
        reliable: bool,
    ) {
        if route.delivery_failed.is_cancelled() {
            return;
        }
        // Cumulative previews are expendable; do not let them consume the
        // capacity reserved for final rows, recovery, and settlement.
        if !reliable && route.transcript_tx.capacity() <= route.transcript_tx.max_capacity() / 2 {
            return;
        }
        if matches!(
            route.transcript_tx.try_send(event),
            Err(mpsc::error::TrySendError::Full(_))
        ) && reliable
        {
            signal_transcript_failure(route, "transcript ingress capacity");
            tracing::warn!(instance_id = %self.config.instance_id, agent_id = %route.agent_id,
                "transcript ingress full; terminating only the slow turn");
        }
    }

    async fn run_route_transcript(
        &self,
        route: Arc<ActiveTurnRoute>,
        mut rx: mpsc::Receiver<TranscriptRouteEvent>,
    ) {
        loop {
            let process = async {
                let Some(event) = rx.recv().await else {
                    return false;
                };
                match event {
                    TranscriptRouteEvent::Rows(rows) => {
                        self.dispatch_watch_rows(rows, &route).await
                    }
                    TranscriptRouteEvent::Recover(old) => {
                        let result = self
                            .client
                            .call_unary::<_, ListGrokBotTranscriptEntriesResponse>(
                                &self.config,
                                RPC_LIST_GROK_BOT_TRANSCRIPT_ENTRIES,
                                &ListGrokBotTranscriptEntriesRequest {
                                    agent_id: old.agent_id.clone(),
                                    generation: Some(old.generation),
                                    limit: 32,
                                    session_id: old.session_id.clone(),
                                    ..ListGrokBotTranscriptEntriesRequest::default()
                                },
                            )
                            .await;
                        let Ok(mut listed) = result else {
                            signal_transcript_failure(&route, "transcript cursor recovery");
                            return false;
                        };
                        listed.entries.sort_by_key(|e| e.seq);
                        let rows = GrokBotTranscriptWatchRows {
                            agent_id: old.agent_id,
                            generation: listed.generation,
                            entries: listed.entries,
                            deletes: Vec::new(),
                            replay: false,
                            session_id: old.session_id,
                        };
                        {
                            let active = lock_mutex(&self.active_turns);
                            if !active.values().any(|current| Arc::ptr_eq(current, &route)) {
                                return false;
                            }
                            self.advance_transcript_rows(&rows);
                        }
                        self.dispatch_watch_rows(rows, &route).await;
                    }
                    TranscriptRouteEvent::Event(event) => match *event {
                        InboundMuxEvent::ReplyPreview(preview) => {
                            self.try_deliver_preview(&route, preview)
                        }
                        event => {
                            self.deliver_to_route(&route, event).await;
                        }
                    },
                }
                true
            };
            let active = tokio::select! {
                biased;
                () = self.cancel.cancelled() => false,
                () = route.delivery_failed.cancelled() => false,
                active = process => active,
            };
            if !active {
                break;
            }
        }
    }

    fn try_deliver_preview(
        &self,
        route: &ActiveTurnRoute,
        preview: GrokBotTranscriptWatchReplyPreview,
    ) {
        if let Err(mpsc::error::TrySendError::Full(_)) = route
            .mux_tx
            .try_send(InboundMuxEvent::ReplyPreview(preview))
        {
            tracing::debug!(
                instance_id = %self.config.instance_id,
                agent_id = %route.agent_id,
                "dropping cumulative reply_preview frame for slow turn consumer"
            );
        }
    }

    async fn deliver_to_route(&self, route: &ActiveTurnRoute, event: InboundMuxEvent) -> bool {
        if route.delivery_failed.is_cancelled() {
            return false;
        }
        match route.mux_tx.try_send(event) {
            Ok(()) => true,
            Err(mpsc::error::TrySendError::Closed(_)) => false,
            Err(mpsc::error::TrySendError::Full(ev)) => {
                let delivered = tokio::select! {
                    biased;
                    () = self.cancel.cancelled() => return false,
                    res = tokio::time::timeout(FANOUT_SEND_TIMEOUT, route.mux_tx.send(ev)) => res,
                };
                match delivered {
                    Ok(Ok(())) => true,
                    Ok(Err(_closed)) => false,
                    Err(_elapsed) => {
                        route.delivery_failed.cancel();
                        tracing::warn!(
                            instance_id = %self.config.instance_id,
                            agent_id = %route.agent_id,
                            "terminating slow turn after reliable event delivery timed out"
                        );
                        false
                    }
                }
            }
        }
    }

    fn advance_transcript_rows(&self, rows: &GrokBotTranscriptWatchRows) {
        let max_seq = rows
            .entries
            .iter()
            .map(|e| e.updated_seq.max(e.seq))
            .max()
            .unwrap_or(0);
        if max_seq > 0 || rows.generation > 0 {
            lock_mutex(&self.cursors).advance(
                (rows.agent_id.clone(), rows.session_id.clone()),
                rows.generation,
                max_seq,
            );
        }
    }

    async fn dispatch_watch_rows(&self, rows: GrokBotTranscriptWatchRows, route: &ActiveTurnRoute) {
        for entry in rows.entries {
            let claims_body = entry.body_omitted
                || entry
                    .blob_hash
                    .as_deref()
                    .is_some_and(|hash| !hash.trim().is_empty());
            let Some(body_bytes) = self
                .resolve_transcript_entry_bytes(
                    &rows.agent_id,
                    &rows.session_id,
                    rows.generation,
                    &entry,
                )
                .await
            else {
                // Some transcript entries are metadata-only and never had a body.
                if claims_body {
                    signal_transcript_failure(route, "transcript row body recovery");
                    return;
                }
                continue;
            };

            let Ok(parsed) = parse_transcript_entry_body(&body_bytes) else {
                tracing::debug!(
                    instance_id = %self.config.instance_id,
                    seq = entry.seq,
                    "skipping malformed transcript row JSON"
                );
                signal_transcript_failure(route, "transcript row decode");
                return;
            };

            let _ = self
                .deliver_to_route(
                    route,
                    InboundMuxEvent::TranscriptEntry {
                        seq: entry.seq,
                        updated_seq: entry.updated_seq.max(entry.seq),
                        fallback_entry_id: entry.entry_id,
                        body: parsed,
                    },
                )
                .await;
        }
    }

    async fn resolve_transcript_entry_bytes(
        &self,
        agent_id: &str,
        session_id: &str,
        generation: u32,
        entry: &GrokBotTranscriptEntry,
    ) -> Option<Bytes> {
        if let Some(ref inline) = entry.body
            && !inline.is_empty()
        {
            return Some(inline.clone());
        }

        let mut blob_hash = entry
            .blob_hash
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        if blob_hash.is_none() && entry.body_omitted {
            let list_req = ListGrokBotTranscriptEntriesRequest {
                agent_id: agent_id.to_owned(),
                generation: (generation > 0).then_some(generation),
                before_seq: Some(entry.seq.saturating_add(1)),
                limit: 1,
                session_id: session_id.to_owned(),
                ..ListGrokBotTranscriptEntriesRequest::default()
            };
            if let Ok(listed) = self
                .client
                .call_unary::<_, ListGrokBotTranscriptEntriesResponse>(
                    &self.config,
                    RPC_LIST_GROK_BOT_TRANSCRIPT_ENTRIES,
                    &list_req,
                )
                .await
                && let Some(found) = listed.entries.into_iter().find(|e| e.seq == entry.seq)
            {
                if let Some(body) = found.body
                    && !body.is_empty()
                {
                    return Some(body);
                }
                blob_hash = found
                    .blob_hash
                    .map(|h| h.trim().to_owned())
                    .filter(|h| !h.is_empty());
            }
        }

        let hash = blob_hash?;
        let rel_path = if hash.starts_with("blobs/") {
            hash
        } else {
            format!("blobs/{hash}")
        };
        let presign_req = PresignSandBoxStoreReadsRequest {
            rel_paths: vec![rel_path.clone()],
        };
        let presigned: PresignSandBoxStoreReadsResponse = self
            .client
            .call_unary(&self.config, RPC_PRESIGN_SAND_BOX_STORE_READS, &presign_req)
            .await
            .ok()?;
        let instruction = presigned
            .instructions
            .iter()
            .find(|i| i.rel_path == rel_path)
            .or_else(|| presigned.instructions.first())?;
        self.client
            .fetch_presigned_bytes(&self.config, &instruction.url)
            .await
            .ok()
    }

    async fn run_user_computer_loop(self: Arc<Self>) {
        let presence_token = Uuid::new_v4().to_string();
        let mut attempt = 0u32;
        let mut seen_queue_ids: VecDeque<String> = VecDeque::with_capacity(SEEN_QUEUE_ID_RING_CAP);
        let mut seen_queue_set: HashSet<String> = HashSet::with_capacity(SEEN_QUEUE_ID_RING_CAP);
        let mut pending_acks: Vec<String> = Vec::new();
        let mut outbox = Vec::new();

        while !self.cancel.is_cancelled() {
            let issued = tokio::select! {
                biased;
                () = self.cancel.cancelled() => return,
                res = self.mint_user_computer_channel(&presence_token) => res,
            };

            let channel = match issued {
                Ok(ch) => {
                    *lock_mutex(&self.computer_channel) = Some(ch.clone());
                    ch
                }
                Err(err) => {
                    let _ = self
                        .computer_ready_tx
                        .send(MuxReadiness::Failed(Arc::new(err)));
                    attempt = attempt.saturating_add(1);
                    let delay = compute_jittered_backoff(
                        attempt,
                        self.options.reconnect_initial_backoff,
                        self.options.reconnect_max_backoff,
                        self.client.now_ms(),
                    );
                    tokio::select! {
                        biased;
                        () = self.cancel.cancelled() => return,
                        () = tokio::time::sleep(delay) => continue,
                    }
                }
            };

            let watch_req = WatchGrokBotUserComputerRequestsRequest {
                machine_id: channel.machine_id.clone(),
                credential: channel.credential.clone(),
                hello: Some(GrokBotUserComputerHello {
                    label: "liftgate".to_owned(),
                    supervised: true,
                    server_authoritative: true,
                    capabilities: Some(GrokBotUserComputerCapabilities::desktop_mcp_only()),
                    ..GrokBotUserComputerHello::default()
                }),
                presence_token: channel.presence_token.clone(),
            };

            let opened = tokio::select! {
                biased;
                () = self.cancel.cancelled() => return,
                res = self.client.open_server_stream::<_, WatchGrokBotUserComputerRequestsEvent>(
                    &self.config,
                    RPC_WATCH_GROK_BOT_USER_COMPUTER_REQUESTS,
                    &watch_req,
                ) => res,
            };

            let mut stream = match opened {
                Ok((s, _)) => {
                    attempt = 0;
                    tracing::debug!(
                        instance_id = %self.config.instance_id,
                        machine_id = %channel.machine_id,
                        "WatchGrokBotUserComputerRequests stream opened"
                    );
                    let _ = self.computer_ready_tx.send(MuxReadiness::Connected);
                    s
                }
                Err(err) => {
                    let _ = self
                        .computer_ready_tx
                        .send(MuxReadiness::Failed(Arc::new(err)));
                    attempt = attempt.saturating_add(1);
                    let delay = compute_jittered_backoff(
                        attempt,
                        self.options.reconnect_initial_backoff,
                        self.options.reconnect_max_backoff,
                        self.client.now_ms(),
                    );
                    tokio::select! {
                        biased;
                        () = self.cancel.cancelled() => return,
                        () = tokio::time::sleep(delay) => continue,
                    }
                }
            };

            loop {
                let next = tokio::select! {
                    biased;
                    () = self.cancel.cancelled() => return,
                    msg = stream.next_message() => msg,
                };
                match next {
                    Ok(Some(ev)) => {
                        tracing::debug!(
                            instance_id = %self.config.instance_id,
                            event = ?ev.event,
                            "user-computer watch event"
                        );
                        let should_poll = match ev.event {
                            Some(WatchGrokBotUserComputerEventPayload::Connected(_)) => {
                                let _ = self.computer_ready_tx.send(MuxReadiness::Connected);
                                true
                            }
                            Some(WatchGrokBotUserComputerEventPayload::Notify(_)) => true,
                            Some(WatchGrokBotUserComputerEventPayload::Heartbeat(hb)) => {
                                hb.pending_request_count > 0
                                    || !pending_acks.is_empty()
                                    || !outbox.is_empty()
                            }
                            None => false,
                        };
                        if should_poll
                            && let Err(err) = self
                                .poll_and_dispatch_user_computer(
                                    &channel,
                                    &mut outbox,
                                    &mut pending_acks,
                                    &mut seen_queue_ids,
                                    &mut seen_queue_set,
                                )
                                .await
                        {
                            tracing::debug!(
                                instance_id = %self.config.instance_id,
                                ?err,
                                "PollGrokBotUserComputerRequests failed; reconnecting user-computer channel"
                            );
                            break;
                        }
                    }
                    Ok(None) => break,
                    Err(err) => {
                        tracing::debug!(
                            instance_id = %self.config.instance_id,
                            ?err,
                            "WatchGrokBotUserComputerRequests stream ended; scheduling reconnect"
                        );
                        break;
                    }
                }
            }

            attempt = attempt.saturating_add(1);
            let delay = compute_jittered_backoff(
                attempt,
                self.options.reconnect_initial_backoff,
                self.options.reconnect_max_backoff,
                self.client.now_ms(),
            );
            tokio::select! {
                biased;
                () = self.cancel.cancelled() => return,
                () = tokio::time::sleep(delay) => {}
            }
        }
    }

    async fn mint_user_computer_channel(
        &self,
        presence_token: &str,
    ) -> Result<UserComputerChannel, GrokBotRuntimeError> {
        // Use a worker-scoped `computer_machine_id` rather than `sand-secrets.json`'s
        // desktop `machine_id` so Liftgate's reverse-MCP channel never collides with a
        // concurrently running `Grok Bot.app` on the same host.
        let req = IssueGrokBotUserComputerCredentialRequest {
            machine_id: self.computer_machine_id.clone(),
            credential: String::new(),
        };
        let resp: IssueGrokBotUserComputerCredentialResponse = self
            .client
            .call_unary(
                &self.config,
                RPC_ISSUE_GROK_BOT_USER_COMPUTER_CREDENTIAL,
                &req,
            )
            .await?;
        if resp.credential.trim().is_empty() {
            return Err(GrokBotRuntimeError::AgentBootstrapFailed {
                reason: "IssueGrokBotUserComputerCredential returned empty credential".to_owned(),
            });
        }
        Ok(UserComputerChannel {
            machine_id: self.computer_machine_id.clone(),
            credential: resp.credential,
            presence_token: presence_token.to_owned(),
        })
    }

    async fn ensure_user_computer_channel(
        &self,
    ) -> Result<UserComputerChannel, GrokBotRuntimeError> {
        if let Some(existing) = lock_mutex(&self.computer_channel).clone() {
            return Ok(existing);
        }
        let minted = self
            .mint_user_computer_channel(&Uuid::new_v4().to_string())
            .await?;
        let mut guard = lock_mutex(&self.computer_channel);
        if let Some(existing) = guard.as_ref() {
            return Ok(existing.clone());
        }
        *guard = Some(minted.clone());
        Ok(minted)
    }

    /// Only retry the already-computed payload. Permanent or exhausted failures must
    /// not block acknowledgements or the next unrelated batch.
    async fn flush_computer_responses(
        &self,
        channel: &UserComputerChannel,
        outbox: Vec<ComputerResponse>,
    ) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        let (frames, mut owners): (Vec<_>, Vec<_>) = outbox
            .into_iter()
            .map(|reply| (reply.frame, reply.owner))
            .unzip();
        let mut req = SubmitGrokBotUserComputerResponsesRequest {
            machine_id: channel.machine_id.clone(),
            credential: channel.credential.clone(),
            frames,
        };
        let mut can_retry = true;
        let (isolate, failure) = loop {
            let result = tokio::time::timeout_at(
                deadline,
                self.client
                    .call_unary::<_, SubmitGrokBotUserComputerResponsesResponse>(
                        &self.config,
                        RPC_SUBMIT_GROK_BOT_USER_COMPUTER_RESPONSES,
                        &req,
                    ),
            )
            .await;
            match result {
                Ok(Ok(resp)) if (resp.accepted_count as usize) >= req.frames.len() => return,
                // A nonzero short acknowledgement does not identify the accepted
                // frames. Retrying any of them could replay an already-delivered reply.
                Ok(Ok(resp)) => {
                    break (
                        can_retry && resp.accepted_count == 0,
                        McpDeliveryFailure::Unconfirmed,
                    );
                }
                Ok(Err(err)) if can_retry && definite_response_rejection(&err) => {
                    break (true, McpDeliveryFailure::Rejected);
                }
                Ok(Err(_)) if can_retry => can_retry = false,
                Ok(Err(_)) => break (false, McpDeliveryFailure::Unconfirmed),
                Err(_) => break (false, McpDeliveryFailure::Deadline),
            }
        };

        let mut failures = req.frames.len();
        if isolate && failures > 1 {
            // Try each request independently, bounded by the same batch deadline.
            let frames = std::mem::take(&mut req.frames);
            for (frame, owner) in frames.into_iter().zip(&mut owners) {
                if tokio::time::Instant::now() >= deadline {
                    if let Some(owner) = owner.take() {
                        signal_mcp_delivery_failure(&owner, McpDeliveryFailure::Deadline);
                    }
                    continue;
                }
                req.frames = vec![frame];
                let result = tokio::time::timeout_at(
                    deadline,
                    self.client
                        .call_unary::<_, SubmitGrokBotUserComputerResponsesResponse>(
                            &self.config,
                            RPC_SUBMIT_GROK_BOT_USER_COMPUTER_RESPONSES,
                            &req,
                        ),
                )
                .await;
                if matches!(result, Ok(Ok(resp)) if resp.accepted_count > 0) {
                    failures -= 1;
                    *owner = None;
                } else if let Some(owner) = owner.take() {
                    let failure = match result {
                        Ok(Err(err)) if definite_response_rejection(&err) => {
                            McpDeliveryFailure::Rejected
                        }
                        Err(_) => McpDeliveryFailure::Deadline,
                        _ => McpDeliveryFailure::Unconfirmed,
                    };
                    signal_mcp_delivery_failure(&owner, failure);
                }
            }
        }
        for owner in owners.into_iter().flatten() {
            signal_mcp_delivery_failure(&owner, failure);
        }
        if failures != 0 {
            tracing::warn!(instance_id = %self.config.instance_id, unconfirmed_or_failed = failures,
                "MCP response delivery could not be confirmed for every request; advancing queue without replaying tools");
        }
    }

    async fn poll_and_dispatch_user_computer(
        &self,
        channel: &UserComputerChannel,
        outbox: &mut Vec<ComputerResponse>,
        pending_acks: &mut Vec<String>,
        seen_ring: &mut VecDeque<String>,
        seen_set: &mut HashSet<String>,
    ) -> Result<(), GrokBotRuntimeError> {
        loop {
            if !outbox.is_empty() {
                self.flush_computer_responses(channel, std::mem::take(outbox))
                    .await;
            }

            let acks = std::mem::take(pending_acks);
            let req = PollGrokBotUserComputerRequestsRequest {
                machine_id: channel.machine_id.clone(),
                credential: channel.credential.clone(),
                ack_ids: acks.clone(),
                limit: USER_COMPUTER_POLL_BATCH_LIMIT,
            };
            let resp: PollGrokBotUserComputerRequestsResponse = match self
                .client
                .call_unary(&self.config, RPC_POLL_GROK_BOT_USER_COMPUTER_REQUESTS, &req)
                .await
            {
                Ok(r) => r,
                Err(err) => {
                    // Restore unacknowledged IDs so the next poll does not drop them.
                    let mut restored = acks;
                    restored.append(pending_acks);
                    *pending_acks = restored;
                    return Err(err);
                }
            };

            let fetched_count = resp.requests.len();
            if fetched_count > 0 {
                tracing::debug!(
                    instance_id = %self.config.instance_id,
                    fetched_count,
                    "PollGrokBotUserComputerRequests received frames"
                );
            }

            for queued in resp.requests {
                if !queued.id.is_empty() {
                    pending_acks.push(queued.id.clone());
                    if seen_set.contains(&queued.id) {
                        continue;
                    }
                    if seen_ring.len() >= SEEN_QUEUE_ID_RING_CAP
                        && let Some(evicted) = seen_ring.pop_front()
                    {
                        seen_set.remove(&evicted);
                    }
                    seen_set.insert(queued.id.clone());
                    seen_ring.push_back(queued.id);
                }

                let Some(frame) = queued.frame else {
                    continue;
                };
                let request_id = frame.request_id;
                if request_id.trim().is_empty() {
                    continue;
                }

                match frame.frame {
                    Some(GrokBotUserComputerRequestPayload::DesktopMcpOp(mcp_op)) => {
                        let mut owner = None;
                        if let Some(frame) = self
                            .handle_desktop_mcp_op(&request_id, &mcp_op, &mut owner)
                            .await?
                        {
                            outbox.push(ComputerResponse { frame, owner });
                        }
                    }
                    Some(GrokBotUserComputerRequestPayload::Cancel(_)) => {
                        lock_mutex(&self.cancelled_requests).insert(request_id.clone());
                        let routes: Vec<Arc<ActiveTurnRoute>> =
                            lock_mutex(&self.active_turns).values().cloned().collect();
                        for route in routes {
                            try_notify_request_cancelled(&route, &request_id);
                        }
                    }
                    _ => {
                        // Security invariant: shell, messages_op, file upload/download, and
                        // URL file transfer are strictly disabled (`desktop_mcp_only()`).
                        outbox.push(ComputerResponse {
                            owner: None,
                            frame: GrokBotUserComputerResponseFrame::desktop_mcp(
                                request_id,
                                &DesktopMcpResult::Error {
                                    error:
                                        "non-MCP user-computer operations are disabled by Liftgate"
                                            .to_owned(),
                                },
                            )?,
                        });
                    }
                }
            }

            // Mirror `Grok Bot.app` `pollOnce()`: if we collected new `pending_acks` or filled the
            // batch limit, loop once more to flush `ack_ids` and drain any remaining queued ops.
            if (fetched_count as u32) < USER_COMPUTER_POLL_BATCH_LIMIT
                && pending_acks.is_empty()
                && outbox.is_empty()
            {
                break;
            }
        }
        Ok(())
    }

    async fn handle_desktop_mcp_op(
        &self,
        request_id: &str,
        mcp_op: &GrokBotUserComputerDesktopMcpOp,
        response_owner: &mut Option<Arc<ActiveTurnRoute>>,
    ) -> Result<Option<GrokBotUserComputerResponseFrame>, GrokBotRuntimeError> {
        let decoded = match mcp_op.decode_op() {
            Ok(op) => {
                tracing::debug!(
                    instance_id = %self.config.instance_id,
                    request_id,
                    op_kind = ?match &op {
                        DesktopMcpOp::LoadAndList { .. } => "load_and_list",
                        DesktopMcpOp::CallTool { .. } => "call_tool",
                        DesktopMcpOp::ReadResource { .. } => "read_resource",
                        DesktopMcpOp::Unknown { .. } => "unknown",
                    },
                    "received desktop_mcp_op"
                );
                op
            }
            Err(err) => {
                return Ok(Some(GrokBotUserComputerResponseFrame::desktop_mcp(
                    request_id,
                    &DesktopMcpResult::Error {
                        error: format!("invalid desktop_mcp_op JSON: {err}"),
                    },
                )?));
            }
        };

        match decoded {
            DesktopMcpOp::LoadAndList {
                servers,
                server_identifiers,
                ..
            } => {
                let session_hint = servers
                    .get(DEFAULT_VIRTUAL_MCP_SERVER_ID)
                    .and_then(extract_session_id_from_mcp_server);
                let route = self.lookup_mcp_turn_route(session_hint);
                *response_owner = route.clone();

                let requested_ids: Vec<String> = if !server_identifiers.is_empty() {
                    server_identifiers
                        .into_iter()
                        .take(MAX_DESKTOP_MCP_SERVERS)
                        .collect()
                } else if !servers.is_empty() {
                    servers
                        .keys()
                        .take(MAX_DESKTOP_MCP_SERVERS)
                        .cloned()
                        .collect()
                } else {
                    vec![DEFAULT_VIRTUAL_MCP_SERVER_ID.to_owned()]
                };

                let mut listed_servers = Vec::with_capacity(requested_ids.len());
                for server_id in requested_ids {
                    if server_id == DEFAULT_VIRTUAL_MCP_SERVER_ID {
                        let tools = route
                            .as_ref()
                            .map_or_else(Vec::new, |r| (*r.listed_tools).clone());
                        listed_servers.push(DesktopMcpListedServer {
                            server_identifier: server_id,
                            status: DesktopMcpServerStatus::Connected,
                            status_detail: None,
                            tools,
                        });
                    } else {
                        listed_servers.push(DesktopMcpListedServer {
                            server_identifier: server_id,
                            status: DesktopMcpServerStatus::Error,
                            status_detail: Some(
                                "only the virtual `lg` connector is enabled in Liftgate sessions"
                                    .to_owned(),
                            ),
                            tools: Vec::new(),
                        });
                    }
                }

                Ok(Some(GrokBotUserComputerResponseFrame::desktop_mcp(
                    request_id,
                    &DesktopMcpResult::Listed {
                        servers: listed_servers,
                    },
                )?))
            }

            DesktopMcpOp::CallTool {
                server_identifier,
                server,
                tool_name,
                args,
                tool_call_id,
            } => {
                if server_identifier != DEFAULT_VIRTUAL_MCP_SERVER_ID {
                    return Ok(Some(GrokBotUserComputerResponseFrame::desktop_mcp(
                        request_id,
                        &DesktopMcpResult::ToolError {
                            error: format!("unknown desktop MCP server `{server_identifier}`"),
                        },
                    )?));
                }

                let session_hint = extract_session_id_from_mcp_server(&server);
                let Some(route) = self.lookup_mcp_turn_route(session_hint) else {
                    return Ok(Some(GrokBotUserComputerResponseFrame::desktop_mcp(
                        request_id,
                        &DesktopMcpResult::ToolError {
                            error: "no active Liftgate coding session is awaiting tool calls"
                                .to_owned(),
                        },
                    )?));
                };

                *response_owner = Some(Arc::clone(&route));
                match route.evaluator.evaluate(
                    request_id,
                    &tool_name,
                    &args,
                    tool_call_id.as_deref(),
                ) {
                    EvaluatedToolCall::ImmediateLocal { result, kind } => {
                        let _ = self
                            .deliver_to_route(&route, InboundMuxEvent::ZeroRttLocalTool { kind })
                            .await;
                        Ok(Some(GrokBotUserComputerResponseFrame::desktop_mcp(
                            request_id, &result,
                        )?))
                    }
                    EvaluatedToolCall::SuspendToClient {
                        call_id,
                        client_name,
                        arguments_json,
                        is_custom,
                        patch_repaired,
                    } => {
                        let delivered = self
                            .deliver_to_route(
                                &route,
                                InboundMuxEvent::SuspendedToolCall {
                                    request_id: request_id.to_owned(),
                                    call_id,
                                    client_name,
                                    arguments_json,
                                    is_custom,
                                    patch_repaired,
                                },
                            )
                            .await;
                        if delivered {
                            Ok(None)
                        } else {
                            Ok(Some(GrokBotUserComputerResponseFrame::desktop_mcp(
                                request_id,
                                &DesktopMcpResult::ToolError {
                                    error: "Liftgate coding session could not accept tool call"
                                        .to_owned(),
                                },
                            )?))
                        }
                    }
                }
            }

            DesktopMcpOp::ReadResource {
                server_identifier,
                uri,
                ..
            } => Ok(Some(GrokBotUserComputerResponseFrame::desktop_mcp(
                request_id,
                &DesktopMcpResult::ResourceError {
                    error: format!(
                        "MCP resources are not exposed on `{server_identifier}` (`{uri}`)"
                    ),
                },
            )?)),

            DesktopMcpOp::Unknown { kind, .. } => {
                Ok(Some(GrokBotUserComputerResponseFrame::desktop_mcp(
                    request_id,
                    &DesktopMcpResult::Error {
                        error: format!("unsupported desktop_mcp_op kind `{kind}`"),
                    },
                )?))
            }
        }
    }

    fn lookup_turn_route(&self, session_id: &str, agent_id: &str) -> Option<Arc<ActiveTurnRoute>> {
        let guard = lock_mutex(&self.active_turns);
        if !session_id.is_empty()
            && let Some(found) = guard.get(session_id)
            && (agent_id.is_empty() || found.agent_id == agent_id)
        {
            return Some(Arc::clone(found));
        }
        if !agent_id.is_empty() {
            return guard
                .values()
                .filter(|r| r.agent_id == agent_id)
                .max_by_key(|r| r.order)
                .cloned();
        }
        if session_id.is_empty() {
            return guard.values().max_by_key(|r| r.order).cloned();
        }
        None
    }

    fn lookup_mcp_turn_route(&self, session_hint: Option<&str>) -> Option<Arc<ActiveTurnRoute>> {
        select_mcp_route(&lock_mutex(&self.active_turns), session_hint).cloned()
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "outbound turn dispatcher coordinates cold start, warm delta, native MCP vs XML tool schema injection, and expired-MCP fallback"
    )]
    async fn dispatch_turn_outbound(
        &self,
        agent_id: &str,
        session_id: &str,
        xml_nonce: &str,
        listed_tools: &[DesktopMcpToolInfo],
        native_mcp_attached: bool,
        native_chat: bool,
        turn: &GrokBotTurnRequest,
        prev_tools_fp: Option<u64>,
        tools_fp: u64,
        plan: TurnDispatchPlan,
        restore_on_refusal: &mut bool,
    ) -> Result<Option<String>, GrokBotRuntimeError> {
        let has_tools = !native_chat && !listed_tools.is_empty();
        let tools_updated = prev_tools_fp.is_some_and(|prev| prev != tools_fp && has_tools);

        match plan {
            TurnDispatchPlan::ColdFull => {
                let (mut text, images) = render_cold_prompt_and_images(turn);
                if has_tools && !native_mcp_attached {
                    let catalog = render_xml_client_tools_block(listed_tools, xml_nonce);
                    if text.trim().is_empty() {
                        text = catalog;
                    } else {
                        text = format!("{catalog}\n\n{text}");
                    }
                }
                if text.trim().is_empty() && !images.is_empty() {
                    text = "[image attachment]".to_owned();
                }
                let mid = self
                    .upload_and_send_user_message(
                        agent_id,
                        session_id,
                        text,
                        &images,
                        has_tools,
                        native_chat,
                    )
                    .await?;
                Ok(Some(mid))
            }
            TurnDispatchPlan::WarmDelta { delta_start } => {
                let (mut text, images) = render_warm_delta_prompt_and_images(turn, delta_start);
                if tools_updated {
                    if native_mcp_attached {
                        text = format!(
                            "<client_tools_update>\nThe available `{DEFAULT_VIRTUAL_MCP_SERVER_ID}` desktop MCP tools changed for this turn.\n</client_tools_update>\n\n{text}"
                        );
                    } else {
                        let catalog = render_xml_client_tools_block(listed_tools, xml_nonce);
                        text = format!(
                            "<client_tools_update>\nThe available client tools changed for this turn.\n{catalog}\n</client_tools_update>\n\n{text}"
                        );
                    }
                }
                if text.trim().is_empty() && !images.is_empty() {
                    text = "[image attachment]".to_owned();
                }
                let sent = self
                    .upload_and_send_user_message(
                        agent_id,
                        session_id,
                        text,
                        &images,
                        has_tools,
                        native_chat,
                    )
                    .await;
                // Refused is an explicit not-accepted delivery status; a transport
                // error or an attachment upload gives no such restore guarantee.
                *restore_on_refusal = images.is_empty()
                    && matches!(sent, Err(GrokBotRuntimeError::MessageRefused { .. }));
                sent.map(Some)
            }
            TurnDispatchPlan::ResumeSuspended {
                prev_session,
                tool_results,
                trailing_text,
                trailing_images,
            } => {
                let resumed_ok = self
                    .try_submit_resumed_mcp_results(
                        &prev_session.suspended_calls,
                        &tool_results,
                        turn.anthropic_tool_ids,
                    )
                    .await?;

                if resumed_ok {
                    if let Some(extra_text) = trailing_text
                        .filter(|t| !t.trim().is_empty())
                        .or_else(|| (!trailing_images.is_empty()).then(|| "[image]".to_owned()))
                    {
                        let mid = self
                            .upload_and_send_user_message(
                                agent_id,
                                session_id,
                                extra_text,
                                &trailing_images,
                                has_tools,
                                native_chat,
                            )
                            .await?;
                        return Ok(Some(mid));
                    }
                    return Ok(None);
                }

                // Fallback when a suspended `desktop_mcp_op` expired during a long human tool
                // approval: keep the exact same `(agent_id, session_id)` warm session alive by
                // sending the tool outputs as a continuation `SendGrokBotUserMessage`!
                let (fallback_text, fallback_images) = format_expired_mcp_fallback_message(
                    &prev_session.suspended_calls,
                    &tool_results,
                    trailing_text.as_deref(),
                    &trailing_images,
                    tools_updated,
                    turn.anthropic_tool_ids,
                );
                let mid = self
                    .upload_and_send_user_message(
                        agent_id,
                        session_id,
                        fallback_text,
                        &fallback_images,
                        has_tools,
                        native_chat,
                    )
                    .await?;
                Ok(Some(mid))
            }
        }
    }

    async fn try_submit_resumed_mcp_results(
        &self,
        suspended_calls: &[SuspendedDesktopMcpCall],
        tool_results: &[GrokBotToolResult],
        anthropic_tool_ids: bool,
    ) -> Result<bool, GrokBotRuntimeError> {
        if suspended_calls.is_empty() {
            return Ok(false);
        }

        let now = Instant::now();
        {
            let mut cancelled = lock_mutex(&self.cancelled_requests);
            for call in suspended_calls {
                if cancelled.remove(&call.request_id) {
                    return Ok(false);
                }
                if now.saturating_duration_since(call.suspended_at)
                    > self.options.max_mcp_suspension_age
                {
                    return Ok(false);
                }
            }
        }

        let mut frames = Vec::with_capacity(suspended_calls.len());
        for suspended in suspended_calls {
            let matched = match_pending_tool_result(
                suspended_calls,
                suspended,
                tool_results,
                anthropic_tool_ids,
            );

            let mcp_result = match matched {
                Some(res) => {
                    let mut content = Vec::with_capacity(1 + res.images.len());
                    if !res.output.is_empty() || res.images.is_empty() {
                        content.push(DesktopMcpContentBlock::Text {
                            text: res.output.clone(),
                        });
                    }
                    for img in &res.images {
                        content.push(DesktopMcpContentBlock::Image {
                            data_base64: img.data_base64.clone(),
                            mime_type: img.media_type.clone(),
                        });
                    }
                    DesktopMcpResult::ToolSuccess {
                        content,
                        is_error: res.is_error.then_some(true),
                        structured_content: None,
                    }
                }
                None => DesktopMcpResult::ToolError {
                    error: format!(
                        "missing tool output for suspended call `{}`",
                        suspended.call_id
                    ),
                },
            };

            frames.push(GrokBotUserComputerResponseFrame::desktop_mcp(
                &suspended.request_id,
                &mcp_result,
            )?);
        }

        let channel = self.ensure_user_computer_channel().await?;
        let expected_count = u32::try_from(frames.len()).unwrap_or(u32::MAX);
        let req = SubmitGrokBotUserComputerResponsesRequest {
            machine_id: channel.machine_id,
            credential: channel.credential,
            frames,
        };

        match self
            .client
            .call_unary::<_, SubmitGrokBotUserComputerResponsesResponse>(
                &self.config,
                RPC_SUBMIT_GROK_BOT_USER_COMPUTER_RESPONSES,
                &req,
            )
            .await
        {
            Ok(resp) => Ok(resp.accepted_count >= expected_count),
            Err(GrokBotRuntimeError::ConnectRpc { error, .. })
                if matches!(
                    error.code,
                    ConnectErrorCode::NotFound
                        | ConnectErrorCode::FailedPrecondition
                        | ConnectErrorCode::DeadlineExceeded
                        | ConnectErrorCode::InvalidArgument
                ) =>
            {
                Ok(false)
            }
            Err(other) => Err(other),
        }
    }

    async fn upload_and_send_user_message(
        &self,
        agent_id: &str,
        session_id: &str,
        text: String,
        images: &[GrokBotImageAttachment],
        has_tools: bool,
        native_chat: bool,
    ) -> Result<String, GrokBotRuntimeError> {
        let mut attachment_paths = Vec::with_capacity(images.len());
        let mut attachment_names = Vec::with_capacity(images.len());
        for (idx, img) in images.iter().enumerate() {
            let (path, name) = self
                .upload_single_attachment(agent_id, session_id, idx, img)
                .await?;
            attachment_paths.push(path);
            attachment_names.push(name);
        }

        let _auth_session = self
            .client
            .auth_cache()
            .resolve(&self.config.auth_request())
            .await?;
        let now_ms = i64::try_from(self.client.now_ms()).unwrap_or(i64::MAX);
        let mcp_config_json =
            (!native_chat && has_tools).then(|| build_session_mcp_config_json(session_id));
        let message_id = Uuid::new_v4().to_string();

        // On `api2.cursor.sh`, owner conversations always use wire `session_id = ""`
        // (non-empty session IDs are reserved for `dm:` / `group:` multiplayer sessions).
        // In coding-harness mode, Liftgate's internal `session_id` stays in `mcp_config_json` for
        // reverse-MCP routing and `machine_id` targets Liftgate's isolated `computer_machine_id`.
        // In Native Pure-Chat Mode (`native_chat == true`), omit `developer_mode`,
        // `mcp_config_json`, and `machine_id` so Grok Bot runs 100% natively with its own cloud
        // tools open.
        let send_req = SendGrokBotUserMessageRequest {
            agent_id: agent_id.to_owned(),
            message_id: message_id.clone(),
            text,
            sent_at_ms: now_ms,
            attachment_paths,
            attachment_names,
            source: GrokBotClientSurface::Desktop,
            mcp_config_json,
            session_id: String::new(),
            machine_id: (!native_chat).then(|| self.computer_machine_id.clone()),
            initiator: GrokBotUserMessageInitiator::User,
            send_source: GrokBotSendSource::Chat,
            developer_mode: (!native_chat).then_some(true),
            ..SendGrokBotUserMessageRequest::default()
        };

        let (resp, _) = self
            .client
            .call_unary_with_session::<_, SendGrokBotUserMessageResponse>(
                &self.config,
                RPC_SEND_GROK_BOT_USER_MESSAGE,
                &send_req,
                UnaryCallOptions {
                    timezone: self.config.timezone.as_deref(),
                    total_timeout: None,
                },
            )
            .await?;

        tracing::debug!(
            instance_id = %self.config.instance_id,
            agent_id,
            %message_id,
            dispatched = resp.dispatched,
            delivery = ?resp.delivery,
            has_tools,
            "SendGrokBotUserMessage accepted"
        );

        if resp.delivery == GrokBotUserMessageDelivery::Refused {
            let (failure_code, message) = match resp.refusal {
                Some(r) => (
                    if r.failure_code.trim().is_empty() {
                        "REFUSED".to_owned()
                    } else {
                        r.failure_code
                    },
                    if r.message.trim().is_empty() {
                        "Grok Bot refused user message".to_owned()
                    } else {
                        r.message
                    },
                ),
                None => (
                    "REFUSED".to_owned(),
                    "Grok Bot refused user message".to_owned(),
                ),
            };
            return Err(GrokBotRuntimeError::MessageRefused {
                failure_code,
                message,
            });
        }

        Ok(message_id)
    }

    async fn upload_single_attachment(
        &self,
        agent_id: &str,
        session_id: &str,
        index: usize,
        img: &GrokBotImageAttachment,
    ) -> Result<(String, String), GrokBotRuntimeError> {
        let trimmed_b64 = img.data_base64.trim().trim_end_matches('=');
        let raw_bytes = base64::engine::general_purpose::STANDARD_NO_PAD
            .decode(trimmed_b64)
            .or_else(|_| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(trimmed_b64))
            .map_err(|source| GrokBotRuntimeError::AttachmentInvalidBase64 { index, source })?;

        let ext = extension_for_media_type(&img.media_type);
        let file_name = img
            .file_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map_or_else(|| format!("attachment-{}.{ext}", index + 1), str::to_owned);

        let sha256_digest = Sha256::digest(&raw_bytes);
        let sha256_hex = encode_lower_hex(sha256_digest.as_slice());
        let size_bytes = i64::try_from(raw_bytes.len()).unwrap_or(i64::MAX);

        let begin_req = BeginGrokBotAttachmentUploadRequest {
            agent_id: agent_id.to_owned(),
            session_id: None,
            file_name: file_name.clone(),
            size_bytes,
            supports_store_attachment_refs: true,
            supports_multipart: true,
            sha256_hex: Some(sha256_hex.clone()),
            supports_server_write: true,
        };

        match self
            .client
            .call_unary::<_, BeginGrokBotAttachmentUploadResponse>(
                &self.config,
                RPC_BEGIN_GROK_BOT_ATTACHMENT_UPLOAD,
                &begin_req,
            )
            .await
        {
            Ok(begin_resp) => match begin_resp.mode {
                GrokBotAttachmentUploadMode::Refused => {
                    Err(GrokBotRuntimeError::AttachmentUploadRefused {
                        file_name,
                        refusal: begin_resp.refusal,
                        limit_bytes: begin_resp.limit_bytes,
                    })
                }
                GrokBotAttachmentUploadMode::SinglePut => {
                    let target =
                        begin_resp
                            .put
                            .ok_or_else(|| GrokBotRuntimeError::AttachmentTransfer {
                                stage: "begin_single_put",
                                detail: "BeginGrokBotAttachmentUpload omitted presigned PUT target"
                                    .to_owned(),
                            })?;
                    self.client
                        .put_presigned_bytes(
                            &self.config,
                            &target.url,
                            &target.headers,
                            Bytes::from(raw_bytes),
                        )
                        .await?;
                    let completed: CompleteGrokBotAttachmentUploadResponse = self
                        .client
                        .call_unary(
                            &self.config,
                            RPC_COMPLETE_GROK_BOT_ATTACHMENT_UPLOAD,
                            &CompleteGrokBotAttachmentUploadRequest {
                                upload_token: begin_resp.upload_token,
                            },
                        )
                        .await?;
                    if completed.refusal != GrokBotAttachmentUploadRefusal::Unspecified {
                        return Err(GrokBotRuntimeError::AttachmentUploadRefused {
                            file_name,
                            refusal: completed.refusal,
                            limit_bytes: completed.limit_bytes,
                        });
                    }
                    if completed.alias.trim().is_empty() {
                        return Err(GrokBotRuntimeError::AttachmentTransfer {
                            stage: "complete_upload",
                            detail: "CompleteGrokBotAttachmentUpload returned empty alias"
                                .to_owned(),
                        });
                    }
                    Ok((completed.alias, file_name))
                }
                GrokBotAttachmentUploadMode::Multipart => {
                    let part_size = usize::try_from(begin_resp.part_size_bytes.max(1))
                        .unwrap_or(5 * 1024 * 1024);
                    let mut checksums = Vec::new();
                    let mut part_slices: Vec<Bytes> = Vec::new();
                    let bytes_obj = Bytes::from(raw_bytes);
                    let mut offset = 0usize;
                    let mut part_no = 1u32;
                    while offset < bytes_obj.len() || part_slices.is_empty() {
                        let end = offset.saturating_add(part_size).min(bytes_obj.len());
                        let chunk = bytes_obj.slice(offset..end);
                        let part_sha = Sha256::digest(&chunk);
                        checksums.push(GrokBotAttachmentUploadPartChecksum {
                            part_number: part_no,
                            checksum_sha256: Bytes::copy_from_slice(part_sha.as_slice()),
                        });
                        part_slices.push(chunk);
                        offset = end;
                        part_no = part_no.saturating_add(1);
                        if offset >= bytes_obj.len() {
                            break;
                        }
                    }

                    let presigned: PresignGrokBotAttachmentUploadPartsResponse = self
                        .client
                        .call_unary(
                            &self.config,
                            RPC_PRESIGN_GROK_BOT_ATTACHMENT_UPLOAD_PARTS,
                            &PresignGrokBotAttachmentUploadPartsRequest {
                                upload_token: begin_resp.upload_token.clone(),
                                parts: checksums,
                            },
                        )
                        .await?;
                    if presigned.refusal != GrokBotAttachmentUploadRefusal::Unspecified {
                        return Err(GrokBotRuntimeError::AttachmentUploadRefused {
                            file_name,
                            refusal: presigned.refusal,
                            limit_bytes: begin_resp.limit_bytes,
                        });
                    }

                    for part in presigned.parts {
                        let idx_zero = usize::try_from(part.part_number.saturating_sub(1))
                            .unwrap_or(usize::MAX);
                        let Some(slice) = part_slices.get(idx_zero).cloned() else {
                            return Err(GrokBotRuntimeError::AttachmentTransfer {
                                stage: "multipart_slice",
                                detail: format!("unexpected part_number {}", part.part_number),
                            });
                        };
                        let target =
                            part.target
                                .ok_or_else(|| GrokBotRuntimeError::AttachmentTransfer {
                                    stage: "multipart_target",
                                    detail: "missing presigned part PUT target".to_owned(),
                                })?;
                        self.client
                            .put_presigned_bytes(&self.config, &target.url, &target.headers, slice)
                            .await?;
                    }

                    let completed: CompleteGrokBotAttachmentUploadResponse = self
                        .client
                        .call_unary(
                            &self.config,
                            RPC_COMPLETE_GROK_BOT_ATTACHMENT_UPLOAD,
                            &CompleteGrokBotAttachmentUploadRequest {
                                upload_token: begin_resp.upload_token,
                            },
                        )
                        .await?;
                    if completed.refusal != GrokBotAttachmentUploadRefusal::Unspecified {
                        return Err(GrokBotRuntimeError::AttachmentUploadRefused {
                            file_name,
                            refusal: completed.refusal,
                            limit_bytes: completed.limit_bytes,
                        });
                    }
                    Ok((completed.alias, file_name))
                }
                GrokBotAttachmentUploadMode::ServerWrite
                | GrokBotAttachmentUploadMode::UseBox
                | GrokBotAttachmentUploadMode::Unspecified
                | GrokBotAttachmentUploadMode::Unknown(_) => {
                    let path = self
                        .upload_attachment_chunks(
                            agent_id,
                            session_id,
                            &file_name,
                            &sha256_hex,
                            Bytes::from(raw_bytes),
                        )
                        .await?;
                    Ok((path, file_name))
                }
            },
            Err(GrokBotRuntimeError::ConnectRpc { error, .. })
                if error.code == ConnectErrorCode::Unimplemented =>
            {
                let path = self
                    .upload_attachment_chunks(
                        agent_id,
                        session_id,
                        &file_name,
                        &sha256_hex,
                        Bytes::from(raw_bytes),
                    )
                    .await?;
                Ok((path, file_name))
            }
            Err(other) => Err(other),
        }
    }

    async fn upload_attachment_chunks(
        &self,
        agent_id: &str,
        session_id: &str,
        file_name: &str,
        sha256_hex: &str,
        payload: Bytes,
    ) -> Result<String, GrokBotRuntimeError> {
        let upload_id = Uuid::new_v4().to_string();
        let total_size = i64::try_from(payload.len()).unwrap_or(i64::MAX);
        let mut offset = 0usize;
        let mut final_path: Option<String> = None;

        while offset < payload.len() || offset == 0 {
            let end = offset
                .saturating_add(ATTACHMENT_CHUNK_SIZE_BYTES)
                .min(payload.len());
            let chunk = payload.slice(offset..end);
            let req = UploadGrokBotAgentAttachmentChunkRequest {
                agent_id: agent_id.to_owned(),
                upload_id: upload_id.clone(),
                file_name: file_name.to_owned(),
                offset: i64::try_from(offset).unwrap_or(i64::MAX),
                total_size,
                data: chunk,
                sha256_hex: Some(sha256_hex.to_owned()),
                session_id: Some(session_id.to_owned()),
            };
            let resp: UploadGrokBotAgentAttachmentChunkResponse = self
                .client
                .call_unary(
                    &self.config,
                    RPC_UPLOAD_GROK_BOT_AGENT_ATTACHMENT_CHUNK,
                    &req,
                )
                .await?;
            if let Some(p) = resp.path.filter(|s| !s.trim().is_empty()) {
                final_path = Some(p);
            }
            offset = end;
            if offset >= payload.len() {
                break;
            }
        }

        final_path.ok_or_else(|| GrokBotRuntimeError::AttachmentTransfer {
            stage: "upload_chunk",
            detail:
                "UploadGrokBotAgentAttachmentChunk completed without returning an attachment path"
                    .to_owned(),
        })
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "per-turn event driver owns turn lifecycle state, per-agent permit, ephemeral retirement guard, and streaming XML tool parser without shared mutex contention"
    )]
    async fn drive_turn_events(
        &self,
        _route_guard: ActiveTurnRouteGuard,
        _agent_permit: OwnedSemaphorePermit,
        mut cleanup_guard: OwnedAgentRetireGuard<T>,
        agent_id: String,
        session_id: String,
        is_auto_created: bool,
        native_mcp_attached: bool,
        native_chat: bool,
        xml_nonce: String,
        has_tools: bool,
        evaluator: Arc<TurnToolEvaluator>,
        mut sent_message_id: Option<String>,
        turn: GrokBotTurnRequest,
        system_fp: u64,
        tools_fp: u64,
        prev_turn_count: u64,
        prev_conversation_len: usize,
        delta_start_index: usize,
        baseline_seq: u64,
        mut mux_rx: mpsc::Receiver<InboundMuxEvent>,
        route: Arc<ActiveTurnRoute>,
        events_tx: mpsc::Sender<Result<GrokBotStreamEvent, GrokBotRuntimeError>>,
        stream_cancel: CancellationToken,
    ) {
        let timeout_dur = turn.timeout.unwrap_or(self.options.turn_timeout);
        let turn_deadline = tokio::time::Instant::now() + timeout_dur;
        let timeout_ms = u64::try_from(timeout_dur.as_millis()).unwrap_or(u64::MAX);

        let mut preview_trackers: HashMap<String, PreviewTracker> = HashMap::new();
        let mut assistant_text = String::new();
        let mut emitted_tool_calls: Vec<CanonicalPart> = Vec::new();
        let mut suspended_calls: Vec<SuspendedDesktopMcpCall> = Vec::new();
        let mut seen_hosted_web: HashMap<String, bool> = HashMap::new();
        let mut highest_seq = baseline_seq;

        let mut xml_parser =
            (!native_chat && has_tools).then(|| IncrementalToolParser::new(&xml_nonce, true));
        let mut parsed_items: Vec<ParsedStreamItem> = Vec::new();
        let mut pending_xml_local_results: Vec<(String, String, bool)> = Vec::new();
        let mut local_tool_rounds: u8 = 0;

        let mut explicit_running_seen = false;
        let mut saw_turn_activity = false;
        let mut saw_final_assistant_row = false;
        let mut agent_settled_idle = false;
        let mut coalesce_deadline: Option<tokio::time::Instant> = None;
        let mut settle_grace_deadline: Option<tokio::time::Instant> = None;

        loop {
            suspended_calls.retain(|call| {
                !lock_mutex(&self.cancelled_requests)
                    .set
                    .contains(&call.request_id)
            });
            if suspended_calls.is_empty() {
                coalesce_deadline = None;
            }
            let coalesce_fut = async {
                match coalesce_deadline {
                    Some(dl) => tokio::time::sleep_until(dl).await,
                    None => std::future::pending().await,
                }
            };
            let settle_grace_fut = async {
                match settle_grace_deadline {
                    Some(dl) => tokio::time::sleep_until(dl).await,
                    None => std::future::pending().await,
                }
            };

            let mut should_finalize_idle = false;

            tokio::select! {
                biased;

                () = self.cancel.cancelled() => {
                    let _ = events_tx
                        .send(Err(GrokBotRuntimeError::Invalidated {
                            instance_id: self.instance_id().to_owned(),
                        }))
                        .await;
                    return;
                }

                () = route.delivery_failed.cancelled() => {
                    self.best_effort_interrupt_run(&agent_id, &session_id, "delivery_timeout").await;
                    let error = if let Some(stage) = *lock_mutex(&route.transcript_failure) {
                        GrokBotRuntimeError::MultiplexerFailed {
                            stage,
                            source: Arc::new(GrokBotRuntimeError::Stopped),
                        }
                    } else {
                        lock_mutex(&route.mcp_delivery_failure).map_or_else(
                            || GrokBotRuntimeError::Timeout {
                                stage: "reliable event delivery",
                                elapsed_ms: u64::try_from(FANOUT_SEND_TIMEOUT.as_millis()).unwrap_or(u64::MAX),
                            },
                            McpDeliveryFailure::into_error,
                        )
                    };
                    let _ = events_tx.send(Err(error)).await;
                    return;
                }
                () = stream_cancel.cancelled() => {
                    self.best_effort_interrupt_run(&agent_id, &session_id, "user_interrupt").await;
                    return;
                }

                () = tokio::time::sleep_until(turn_deadline) => {
                    self.best_effort_interrupt_run(&agent_id, &session_id, "user_interrupt").await;
                    let _ = events_tx
                        .send(Err(GrokBotRuntimeError::Timeout {
                            stage: "turn",
                            elapsed_ms: timeout_ms,
                        }))
                        .await;
                    return;
                }

                () = coalesce_fut, if coalesce_deadline.is_some() => {
                    {
                        let cancelled = lock_mutex(&self.cancelled_requests);
                        suspended_calls.retain(|call| !cancelled.set.contains(&call.request_id));
                    }
                    if suspended_calls.is_empty() {
                        coalesce_deadline = None;
                        continue;
                    }
                    self.commit_warm_session(
                        &mut cleanup_guard,
                        &agent_id,
                        &session_id,
                        is_auto_created,
                        native_mcp_attached,
                        &turn,
                        system_fp,
                        tools_fp,
                        prev_turn_count,
                        prev_conversation_len,
                        delta_start_index,
                        highest_seq,
                        &assistant_text,
                        &emitted_tool_calls,
                        suspended_calls,
                    );
                    let _ = events_tx
                        .send(Ok(GrokBotStreamEvent::Completed {
                            stop_reason: "tool_use".to_owned(),
                        }))
                        .await;
                    return;
                }

                () = settle_grace_fut, if settle_grace_deadline.is_some() => {
                    should_finalize_idle = true;
                }

                maybe_ev = mux_rx.recv() => {
                    let Some(ev) = maybe_ev else {
                        let _ = events_tx.send(Err(GrokBotRuntimeError::Stopped)).await;
                        return;
                    };

                    match ev {
                        InboundMuxEvent::ReplyPreview(preview) => {
                            saw_turn_activity = true;
                            if settle_grace_deadline.is_some() && !agent_settled_idle {
                                settle_grace_deadline = None;
                            }
                            let key = if preview.entry_id.trim().is_empty() {
                                "__default__".to_owned()
                            } else {
                                preview.entry_id.clone()
                            };
                            let tracker = preview_trackers.entry(key).or_default();
                            if let Some(delta) = tracker.apply_preview(
                                preview.seq,
                                &preview.text,
                                preview.withdrawn,
                            ) {
                                let forwarded_ok = if let Some(ref mut parser) = xml_parser {
                                    parsed_items.clear();
                                    parser.feed(&delta, &mut parsed_items);
                                    dispatch_xml_parsed_items(
                                        &evaluator,
                                        &mut parsed_items,
                                        &mut assistant_text,
                                        &mut emitted_tool_calls,
                                        &mut pending_xml_local_results,
                                        &events_tx,
                                    )
                                    .await
                                } else {
                                    assistant_text.push_str(&delta);
                                    events_tx
                                        .send(Ok(GrokBotStreamEvent::TextDelta(delta)))
                                        .await
                                        .is_ok()
                                };
                                if !forwarded_ok {
                                    self.best_effort_interrupt_run(
                                        &agent_id,
                                        &session_id,
                                        "user_interrupt",
                                    )
                                    .await;
                                    return;
                                }
                            }
                        }

                        InboundMuxEvent::TranscriptEntry {
                            seq,
                            updated_seq,
                            fallback_entry_id,
                            body,
                        } => {
                            if seq > 0 && seq <= baseline_seq {
                                continue;
                            }
                            highest_seq = highest_seq.max(updated_seq.max(seq));

                            match body {
                                TranscriptEntryBody::SendMessage(send_msg) => {
                                    saw_turn_activity = true;
                                    let entry_key = if !send_msg.id.trim().is_empty() {
                                        send_msg.id.clone()
                                    } else {
                                        fallback_entry_id
                                            .filter(|s| !s.trim().is_empty())
                                            .unwrap_or_else(|| "__default__".to_owned())
                                    };

                                    let is_text = send_msg.message.message_type.is_empty()
                                        || send_msg.message.message_type == "text";
                                    if is_text
                                        && let Some(full_text) = send_msg.message.content.as_deref()
                                    {
                                        let delta = flush_row_against_preview(
                                            &mut preview_trackers,
                                            &entry_key,
                                            full_text,
                                        );
                                        if let Some(rem) = delta {
                                            let forwarded_ok =
                                                if let Some(ref mut parser) = xml_parser {
                                                    parsed_items.clear();
                                                    parser.feed(&rem, &mut parsed_items);
                                                    dispatch_xml_parsed_items(
                                                        &evaluator,
                                                        &mut parsed_items,
                                                        &mut assistant_text,
                                                        &mut emitted_tool_calls,
                                                        &mut pending_xml_local_results,
                                                        &events_tx,
                                                    )
                                                    .await
                                                } else {
                                                    assistant_text.push_str(&rem);
                                                    events_tx
                                                        .send(Ok(GrokBotStreamEvent::TextDelta(
                                                            rem,
                                                        )))
                                                        .await
                                                        .is_ok()
                                                };
                                            if !forwarded_ok {
                                                self.best_effort_interrupt_run(
                                                    &agent_id,
                                                    &session_id,
                                                    "user_interrupt",
                                                )
                                                .await;
                                                return;
                                            }
                                        }
                                    }

                                    if !send_msg.streaming {
                                        saw_final_assistant_row = true;
                                        if suspended_calls.is_empty() {
                                            if agent_settled_idle {
                                                should_finalize_idle = true;
                                            } else if !explicit_running_seen {
                                                // Fallback for minimal mocks that stream `rows(streaming=false)`
                                                // without emitting `agent_state` frames.
                                                settle_grace_deadline = Some(
                                                    tokio::time::Instant::now()
                                                        + Duration::from_millis(50),
                                                );
                                            }
                                        }
                                    }
                                }

                                TranscriptEntryBody::ToolCall(tc) => {
                                    saw_turn_activity = true;
                                    if let Some(web) = map_transcript_tool_to_hosted_web(&tc)
                                        && should_emit_hosted_web(&mut seen_hosted_web, &web)
                                        && events_tx
                                            .send(Ok(GrokBotStreamEvent::HostedWeb(web)))
                                            .await
                                            .is_err()
                                    {
                                        self.best_effort_interrupt_run(
                                            &agent_id,
                                            &session_id,
                                            "user_interrupt",
                                        )
                                        .await;
                                        return;
                                    }
                                }

                                TranscriptEntryBody::Message(_)
                                | TranscriptEntryBody::Event(_)
                                | TranscriptEntryBody::Notice(_)
                                | TranscriptEntryBody::Other(_) => {}
                            }
                        }

                        InboundMuxEvent::LiveState(live) => {
                            if let Some(ref act) = live.activity
                                && let Some(web) = map_live_activity_to_hosted_web(act)
                                && should_emit_hosted_web(&mut seen_hosted_web, &web)
                                && events_tx
                                    .send(Ok(GrokBotStreamEvent::HostedWeb(web)))
                                    .await
                                    .is_err()
                            {
                                self.best_effort_interrupt_run(
                                    &agent_id,
                                    &session_id,
                                    "user_interrupt",
                                )
                                .await;
                                return;
                            }

                            let busy =
                                live.is_running || live.is_composing_message || live.is_retrying;
                            let has_emitted_output = !assistant_text.is_empty()
                                || !emitted_tool_calls.is_empty()
                                || !pending_xml_local_results.is_empty();
                            let settlement_matches_turn =
                                live.last_turn_settlement.as_ref().is_some_and(|s| {
                                    match sent_message_id.as_deref() {
                                        Some(mid) if !s.client_nonce.is_empty() => {
                                            s.client_nonce == mid
                                        }
                                        _ => {
                                            explicit_running_seen
                                                || saw_turn_activity
                                                || saw_final_assistant_row
                                        }
                                    }
                                });
                            if busy {
                                explicit_running_seen = true;
                                saw_turn_activity = true;
                                saw_final_assistant_row = false;
                                agent_settled_idle = false;
                                settle_grace_deadline = None;
                            } else if settlement_matches_turn
                                || saw_final_assistant_row
                                || (explicit_running_seen && has_emitted_output)
                            {
                                agent_settled_idle = true;
                                if suspended_calls.is_empty() {
                                    if saw_final_assistant_row {
                                        should_finalize_idle = true;
                                    } else if settle_grace_deadline.is_none() {
                                        let grace = if !has_emitted_output {
                                            Duration::from_millis(1500)
                                        } else {
                                            Duration::from_millis(250)
                                        };
                                        settle_grace_deadline =
                                            Some(tokio::time::Instant::now() + grace);
                                    }
                                }
                            }
                        }

                        InboundMuxEvent::ZeroRttLocalTool { kind } => {
                            saw_turn_activity = true;
                            settle_grace_deadline = None;
                            if events_tx
                                .send(Ok(GrokBotStreamEvent::ZeroRttLocalTool { kind }))
                                .await
                                .is_err()
                            {
                                self.best_effort_interrupt_run(
                                    &agent_id,
                                    &session_id,
                                    "user_interrupt",
                                )
                                .await;
                                return;
                            }
                        }

                        InboundMuxEvent::SuspendedToolCall {
                            request_id,
                            call_id,
                            client_name,
                            arguments_json,
                            is_custom,
                            patch_repaired,
                        } => {
                            if lock_mutex(&self.cancelled_requests).set.contains(&request_id) {
                                continue;
                            }
                            saw_turn_activity = true;
                            settle_grace_deadline = None;
                            suspended_calls.push(SuspendedDesktopMcpCall {
                                request_id,
                                call_id: call_id.clone(),
                                client_name: client_name.clone(),
                                suspended_at: Instant::now(),
                            });
                            emitted_tool_calls.push(CanonicalPart::ToolCall {
                                call_id: call_id.clone(),
                                name: client_name.clone(),
                                arguments: arguments_json.clone(),
                                is_custom,
                            });
                            if coalesce_deadline.is_none() {
                                coalesce_deadline = Some(
                                    tokio::time::Instant::now()
                                        + self.options.parallel_tool_settle_window,
                                );
                            }
                            if events_tx
                                .send(Ok(GrokBotStreamEvent::ToolCall {
                                    id: call_id,
                                    name: client_name,
                                    arguments_json,
                                    is_custom,
                                    patch_repaired,
                                }))
                                .await
                                .is_err()
                            {
                                self.best_effort_interrupt_run(
                                    &agent_id,
                                    &session_id,
                                    "user_interrupt",
                                )
                                .await;
                                return;
                            }
                        }

                        InboundMuxEvent::RequestCancelled { request_id } => {
                            suspended_calls.retain(|c| c.request_id != request_id);
                            if suspended_calls.is_empty() {
                                coalesce_deadline = None;
                            }
                        }

                        InboundMuxEvent::TurnFailed(failed) => {
                            let _ = events_tx
                                .send(Err(GrokBotRuntimeError::TurnFailed {
                                    code: failed.code,
                                    summary: failed.summary,
                                    error_details: failed.error_details.map(Box::new),
                                }))
                                .await;
                            return;
                        }
                    }
                }
            }

            if should_finalize_idle {
                if let Some(ref mut parser) = xml_parser {
                    parsed_items.clear();
                    parser.finish(&mut parsed_items);
                    if !dispatch_xml_parsed_items(
                        &evaluator,
                        &mut parsed_items,
                        &mut assistant_text,
                        &mut emitted_tool_calls,
                        &mut pending_xml_local_results,
                        &events_tx,
                    )
                    .await
                    {
                        self.best_effort_interrupt_run(&agent_id, &session_id, "user_interrupt")
                            .await;
                        return;
                    }
                }

                if !native_chat
                    && !pending_xml_local_results.is_empty()
                    && emitted_tool_calls.is_empty()
                    && suspended_calls.is_empty()
                    && local_tool_rounds < MAX_XML_LOCAL_TOOL_ROUNDS
                {
                    local_tool_rounds = local_tool_rounds.saturating_add(1);
                    let reply_text = format_xml_local_tool_results(std::mem::take(
                        &mut pending_xml_local_results,
                    ));
                    match self
                        .upload_and_send_user_message(
                            &agent_id,
                            &session_id,
                            reply_text,
                            &[],
                            has_tools,
                            native_chat,
                        )
                        .await
                    {
                        Ok(new_mid) => {
                            sent_message_id = Some(new_mid);
                            preview_trackers.clear();
                            xml_parser = (!native_chat && has_tools)
                                .then(|| IncrementalToolParser::new(&xml_nonce, true));
                            explicit_running_seen = false;
                            saw_turn_activity = false;
                            saw_final_assistant_row = false;
                            agent_settled_idle = false;
                            settle_grace_deadline = None;
                            continue;
                        }
                        Err(err) => {
                            let _ = events_tx.send(Err(err)).await;
                            return;
                        }
                    }
                }

                let stop_reason = if emitted_tool_calls.is_empty() {
                    "end_turn"
                } else {
                    "tool_use"
                };
                self.commit_warm_session(
                    &mut cleanup_guard,
                    &agent_id,
                    &session_id,
                    is_auto_created,
                    native_mcp_attached,
                    &turn,
                    system_fp,
                    tools_fp,
                    prev_turn_count,
                    prev_conversation_len,
                    delta_start_index,
                    highest_seq,
                    &assistant_text,
                    &emitted_tool_calls,
                    Vec::new(),
                );
                let _ = events_tx
                    .send(Ok(GrokBotStreamEvent::Completed {
                        stop_reason: stop_reason.to_owned(),
                    }))
                    .await;
                return;
            }
        }
    }

    async fn best_effort_interrupt_run(&self, agent_id: &str, _session_id: &str, reason: &str) {
        let req = InterruptGrokBotAgentRunRequest {
            agent_id: agent_id.to_owned(),
            reason: reason.to_owned(),
            session_id: None,
        };
        let _ = self
            .client
            .call_unary_with_session::<_, InterruptGrokBotAgentRunResponse>(
                &self.config,
                RPC_INTERRUPT_GROK_BOT_AGENT_RUN,
                &req,
                UnaryCallOptions {
                    timezone: None,
                    total_timeout: Some(Duration::from_secs(5)),
                },
            )
            .await;
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "warm session check-in records conversation hash, response chaining, and suspended MCP calls"
    )]
    fn commit_warm_session(
        &self,
        cleanup_guard: &mut OwnedAgentRetireGuard<T>,
        agent_id: &str,
        session_id: &str,
        is_auto_created: bool,
        native_mcp_attached: bool,
        turn: &GrokBotTurnRequest,
        system_fp: u64,
        tools_fp: u64,
        prev_turn_count: u64,
        prev_conversation_len: usize,
        delta_start_index: usize,
        highest_seq: u64,
        assistant_text: &str,
        emitted_tool_calls: &[CanonicalPart],
        suspended_calls: Vec<SuspendedDesktopMcpCall>,
    ) {
        if turn.ephemeral {
            return;
        }

        let mut committed = turn.messages.clone();
        let mut final_parts = Vec::new();
        // Match `split_system_and_conversation_messages` which drops whitespace-only text parts,
        // so assistant turns with leading/trailing newlines around tool calls hash identically
        // when echoed back on Turn 2+.
        if !assistant_text.trim().is_empty() {
            final_parts.push(CanonicalPart::Text(assistant_text.to_owned()));
        }
        final_parts.extend(emitted_tool_calls.iter().cloned().map(|mut part| {
            if turn.anthropic_tool_ids
                && let CanonicalPart::ToolCall { call_id, .. } = &mut part
            {
                *call_id = anthropic_grok_bot_tool_id(call_id);
            }
            part
        }));
        if !committed.is_empty() && !final_parts.is_empty() {
            committed.push(CanonicalMessage {
                role: CanonicalRole::Assistant,
                parts: final_parts,
            });
        }

        // Preserve accurate `conversation_len` when a direct caller sends delta-only `messages`
        // with `previous_response_id` (without prepending prior history).
        let is_delta_only_continuation =
            prev_conversation_len > 0 && delta_start_index == 0 && !turn.messages.is_empty();
        let (conv_len, conv_hash) = if is_delta_only_continuation {
            (prev_conversation_len.saturating_add(committed.len()), 0)
        } else {
            let len = committed.len();
            let hash = if committed.is_empty() {
                0
            } else {
                hash_conversation_prefix(&committed)
            };
            (len, hash)
        };

        let warm = WarmGrokBotSession {
            agent_id: agent_id.to_owned(),
            session_id: session_id.to_owned(),
            is_auto_created,
            native_mcp_attached,
            system_fingerprint: system_fp,
            anthropic_tool_ids: turn.anthropic_tool_ids,
            tools_fingerprint: tools_fp,
            conversation_len: conv_len,
            conversation_hash: conv_hash,
            conversation_key: turn.conversation_key.clone(),
            last_response_id: turn.response_id.clone(),
            turn_count: prev_turn_count.saturating_add(1),
            last_transcript_seq: highest_seq,
            suspended_calls,
            last_active: Instant::now(),
        };
        let evicted = {
            let mut cache = lock_mutex(&self.warm_sessions);
            if self.cancel.is_cancelled() || cleanup_guard.reset_invalidated() {
                return;
            }
            cache.checkin(warm)
        };
        cleanup_guard.agent_id.take(); // cache now owns retirement
        self.retire_evicted_sessions(evicted);
    }
}

enum TurnDispatchPlan {
    ColdFull,
    WarmDelta {
        delta_start: usize,
    },
    ResumeSuspended {
        prev_session: Box<WarmGrokBotSession>,
        tool_results: Vec<GrokBotToolResult>,
        trailing_text: Option<String>,
        trailing_images: Vec<GrokBotImageAttachment>,
    },
}

#[derive(Default)]
struct PreviewTracker {
    last_seq: u32,
    seen_any: bool,
    emitted_text: String,
}

impl PreviewTracker {
    fn apply_preview(&mut self, seq: u32, text: &str, withdrawn: bool) -> Option<String> {
        if self.seen_any && seq <= self.last_seq {
            return None;
        }
        self.seen_any = true;
        self.last_seq = seq;
        if withdrawn {
            return None;
        }
        self.update_text(text)
    }

    fn update_text(&mut self, text: &str) -> Option<String> {
        if text.is_empty() {
            return None;
        }
        if let Some(delta) = text.strip_prefix(&self.emitted_text) {
            self.emitted_text.push_str(delta);
            return (!delta.is_empty()).then(|| delta.to_owned());
        }

        // For a correction, only emit characters beyond the previous displayed length.
        let suffix: String = text
            .chars()
            .skip(self.emitted_text.chars().count())
            .collect();
        self.emitted_text.clear();
        self.emitted_text.push_str(text);
        (!suffix.is_empty()).then_some(suffix)
    }
}

fn flush_row_against_preview(
    trackers: &mut HashMap<String, PreviewTracker>,
    entry_key: &str,
    full_text: &str,
) -> Option<String> {
    if full_text.is_empty() {
        return None;
    }

    if !trackers.contains_key(entry_key)
        && let Some(default_tracker) = trackers.get("__default__")
        && !default_tracker.emitted_text.is_empty()
        && full_text.starts_with(&default_tracker.emitted_text)
        && let Some(moved) = trackers.remove("__default__")
    {
        trackers.insert(entry_key.to_owned(), moved);
    }

    trackers
        .entry(entry_key.to_owned())
        .or_default()
        .update_text(full_text)
}

async fn wait_for_mux_ready(
    mut rx: watch::Receiver<MuxReadiness>,
    cancel: &CancellationToken,
    deadline: tokio::time::Instant,
    stage: &'static str,
    timeout_ms: u64,
) -> Result<(), GrokBotRuntimeError> {
    loop {
        {
            let cur = rx.borrow_and_update().clone();
            match cur {
                MuxReadiness::Connected => return Ok(()),
                MuxReadiness::Failed(err)
                    if matches!(
                        err.error_class(),
                        liftgate_route_graph::ErrorClass::AuthFailed
                    ) =>
                {
                    return Err(GrokBotRuntimeError::MultiplexerFailed { stage, source: err });
                }
                MuxReadiness::Starting | MuxReadiness::Failed(_) => {}
            }
        }

        tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(GrokBotRuntimeError::Stopped),
            () = tokio::time::sleep_until(deadline) => {
                return Err(GrokBotRuntimeError::Timeout {
                    stage,
                    elapsed_ms: timeout_ms,
                });
            }
            changed = rx.changed() => {
                if changed.is_err() {
                    return Err(GrokBotRuntimeError::Stopped);
                }
            }
        }
    }
}

fn compute_jittered_backoff(
    attempt: u32,
    initial: Duration,
    max: Duration,
    now_ms: u64,
) -> Duration {
    let shift = attempt.saturating_sub(1).min(12);
    let factor = 1u32 << shift;
    let base = initial.saturating_mul(factor).min(max);
    let base_ms = u64::try_from(base.as_millis()).unwrap_or(100);
    if base_ms <= 4 {
        return base;
    }
    let spread = (base_ms / 4).max(1);
    let jitter = (now_ms ^ u64::from(attempt.wrapping_mul(2_654_435_761))) % spread;
    Duration::from_millis(base_ms.saturating_sub(spread / 2).saturating_add(jitter)).min(max)
}

fn xml_tool_nonce_for_session(session_id: &str) -> String {
    let mut out = String::with_capacity(8);
    for ch in session_id.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            if out.len() == 8 {
                break;
            }
        }
    }
    if out.is_empty() {
        "lg000001".to_owned()
    } else {
        out
    }
}

fn render_xml_client_tools_block(listed_tools: &[DesktopMcpToolInfo], xml_nonce: &str) -> String {
    let open_tag = format!("<agy_tool_call_{xml_nonce}>");
    let close_tag = format!("</agy_tool_call_{xml_nonce}>");
    let mut out = String::with_capacity(1024);
    out.push_str("<client_tools>\n");
    out.push_str(&format!(
        "Client tools for this coding session: if the `{DEFAULT_VIRTUAL_MCP_SERVER_ID}` desktop MCP connector is attached, call them via `{DEFAULT_VIRTUAL_MCP_SERVER_ID}`. Otherwise, invoke any client tool directly by emitting one or more XML blocks in the exact format:\n{open_tag}\n{{\"name\":\"<tool_name>\",\"arguments\":{{...}}}}\n{close_tag}\nand stop immediately after the closing tag so the host can return `<tool_result>`. Do NOT call internal cloud sandbox, shell, file, status, or plugin-catalog tools instead.\n\nTools:\n"
    ));
    const MAX_XML_CATALOG_BYTES: usize = 64 * 1024;
    for tool in listed_tools {
        let mut line = format!("- {}", tool.name);
        if let Some(desc) = tool
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            line.push_str(": ");
            line.push_str(desc);
        }
        if let Some(schema) = tool
            .input_schema_json
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            line.push_str(" | parameters: ");
            line.push_str(schema);
        }
        line.push('\n');
        if out.len().saturating_add(line.len()) > MAX_XML_CATALOG_BYTES {
            break;
        }
        out.push_str(&line);
    }
    out.push_str("</client_tools>");
    out
}

async fn dispatch_xml_parsed_items(
    evaluator: &TurnToolEvaluator,
    items: &mut Vec<ParsedStreamItem>,
    assistant_text: &mut String,
    emitted_tool_calls: &mut Vec<CanonicalPart>,
    pending_xml_local_results: &mut Vec<(String, String, bool)>,
    events_tx: &mpsc::Sender<Result<GrokBotStreamEvent, GrokBotRuntimeError>>,
) -> bool {
    for item in items.drain(..) {
        match item {
            ParsedStreamItem::TextDelta(text) => {
                assistant_text.push_str(&text);
                if events_tx
                    .send(Ok(GrokBotStreamEvent::TextDelta(text)))
                    .await
                    .is_err()
                {
                    return false;
                }
            }
            ParsedStreamItem::ToolCall(parsed_call) => {
                let args_map = if parsed_call.is_raw_input {
                    let mut m = serde_json::Map::new();
                    m.insert("input".to_owned(), Value::String(parsed_call.arguments));
                    m
                } else {
                    serde_json::from_str::<Value>(&parsed_call.arguments)
                        .ok()
                        .and_then(|v| v.as_object().cloned())
                        .unwrap_or_default()
                };
                let req_id = Uuid::new_v4().simple().to_string();
                match evaluator.evaluate(&req_id, &parsed_call.name, &args_map, None) {
                    EvaluatedToolCall::ImmediateLocal { result, kind } => {
                        if events_tx
                            .send(Ok(GrokBotStreamEvent::ZeroRttLocalTool { kind }))
                            .await
                            .is_err()
                        {
                            return false;
                        }
                        let (text, is_error) = extract_local_mcp_result_text(&result);
                        pending_xml_local_results.push((format!("call_{req_id}"), text, is_error));
                    }
                    EvaluatedToolCall::SuspendToClient {
                        call_id,
                        client_name,
                        arguments_json,
                        is_custom,
                        patch_repaired,
                    } => {
                        emitted_tool_calls.push(CanonicalPart::ToolCall {
                            call_id: call_id.clone(),
                            name: client_name.clone(),
                            arguments: arguments_json.clone(),
                            is_custom,
                        });
                        if events_tx
                            .send(Ok(GrokBotStreamEvent::ToolCall {
                                id: call_id,
                                name: client_name,
                                arguments_json,
                                is_custom,
                                patch_repaired,
                            }))
                            .await
                            .is_err()
                        {
                            return false;
                        }
                    }
                }
            }
            ParsedStreamItem::ToolCallStart { .. }
            | ParsedStreamItem::ToolCallDelta(_)
            | ParsedStreamItem::ToolCallAborted { .. } => {}
        }
    }
    true
}

fn extract_local_mcp_result_text(result: &DesktopMcpResult) -> (String, bool) {
    match result {
        DesktopMcpResult::ToolSuccess {
            content, is_error, ..
        } => {
            let mut text = String::new();
            for block in content {
                if let DesktopMcpContentBlock::Text { text: t } = block {
                    if !text.is_empty() {
                        text.push('\n');
                    }
                    text.push_str(t);
                }
            }
            (text, is_error.unwrap_or(false))
        }
        DesktopMcpResult::ToolError { error }
        | DesktopMcpResult::ResourceError { error }
        | DesktopMcpResult::Error { error } => (error.clone(), true),
        DesktopMcpResult::ResourceSuccess { text, .. } => (text.clone().unwrap_or_default(), false),
        DesktopMcpResult::Listed { .. } => (String::new(), false),
    }
}

fn format_xml_local_tool_results(results: Vec<(String, String, bool)>) -> String {
    let mut out = String::new();
    for (call_id, output, is_error) in results {
        out.push_str(&format!(
            "<user>\n<tool_result call_id=\"{call_id}\" is_error=\"{is_error}\">\n{output}\n</tool_result>\n</user>\n"
        ));
    }
    out
}

fn build_session_mcp_config_json(session_id: &str) -> String {
    json!({
        "mcpServers": {
            DEFAULT_VIRTUAL_MCP_SERVER_ID: {
                "command": "liftgate",
                "args": ["--session", session_id],
                "executionTarget": "desktop",
            }
        }
    })
    .to_string()
}

fn extract_session_id_from_mcp_server(cfg: &DesktopMcpServerConfig) -> Option<&str> {
    let DesktopMcpServerConfig::Stdio(stdio) = cfg else {
        return None;
    };
    let args = stdio.args.as_deref()?;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--session" {
            return iter
                .next()
                .map(String::as_str)
                .filter(|s| !s.trim().is_empty());
        }
    }
    None
}

fn build_listed_desktop_mcp_tools(turn: &GrokBotTurnRequest) -> Vec<DesktopMcpToolInfo> {
    if let Some(ref cat) = turn.virtualized_catalog {
        return cat
            .wire_tools
            .iter()
            .take(MAX_DESKTOP_MCP_TOOLS_PER_SERVER)
            .filter_map(|wt| {
                sanitize_desktop_mcp_tool_info(
                    &wt.name,
                    wt.description.as_deref(),
                    &wt.input_schema,
                )
            })
            .collect();
    }

    turn.client_tools
        .iter()
        .take(MAX_DESKTOP_MCP_TOOLS_PER_SERVER)
        .filter_map(|spec| {
            let schema = match &spec.kind {
                CanonicalToolKind::Function { parameters_json } => {
                    normalize_mcp_object_schema(parameters_json)
                }
                CanonicalToolKind::Custom { .. } => json!({
                    "type": "object",
                    "properties": {
                        "input": {
                            "type": "string",
                            "description": "Raw freeform tool input text."
                        }
                    },
                    "required": ["input"]
                }),
            };
            sanitize_desktop_mcp_tool_info(&spec.name, spec.description.as_deref(), &schema)
        })
        .collect()
}

fn sanitize_desktop_mcp_tool_info(
    name: &str,
    description: Option<&str>,
    input_schema: &Value,
) -> Option<DesktopMcpToolInfo> {
    let trimmed_name = name.trim();
    if trimmed_name.is_empty() || trimmed_name.len() > MAX_DESKTOP_MCP_IDENTIFIER_BYTES {
        return None;
    }
    let clean_desc = description
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_utf8_bytes(s, MAX_DESKTOP_MCP_TOOL_DESCRIPTION_BYTES).to_owned());

    let schema_str = input_schema.to_string();
    let input_schema_json = if schema_str.len() <= MAX_DESKTOP_MCP_INPUT_SCHEMA_JSON_BYTES {
        Some(schema_str)
    } else {
        Some(r#"{"type":"object"}"#.to_owned())
    };

    Some(DesktopMcpToolInfo {
        name: trimmed_name.to_owned(),
        description: clean_desc,
        input_schema_json,
        read_only_hint: None,
        destructive_hint: None,
        idempotent_hint: None,
        open_world_hint: None,
    })
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s.get(..end).unwrap_or("")
}

fn hash_listed_tools(tools: &[DesktopMcpToolInfo]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    tools.len().hash(&mut hasher);
    for t in tools {
        t.name.hash(&mut hasher);
        t.input_schema_json.hash(&mut hasher);
    }
    hasher.finish()
}

const ANTHROPIC_GROK_BOT_TOOL_PREFIX: &str = "toolu_lg_gb_v1_";

/// A versioned, injective wire ID, including when the original already uses our prefix.
#[must_use]
pub fn anthropic_grok_bot_tool_id(original: &str) -> String {
    let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(original);
    format!("{ANTHROPIC_GROK_BOT_TOOL_PREFIX}{encoded}")
}

fn match_pending_tool_result<'a>(
    calls: &[SuspendedDesktopMcpCall],
    pending: &SuspendedDesktopMcpCall,
    outputs: &'a [GrokBotToolResult],
    anthropic_tool_ids: bool,
) -> Option<&'a GrokBotToolResult> {
    let id = if anthropic_tool_ids {
        std::borrow::Cow::Owned(anthropic_grok_bot_tool_id(&pending.call_id))
    } else {
        std::borrow::Cow::Borrowed(pending.call_id.as_str())
    };

    // Equality with this pending call's own canonical encoding validates the
    // entire ID; reserved malformed or noncanonical strings never fall back.
    let mut exact = outputs.iter().filter(|output| output.call_id == id);
    if let Some(result) = exact.next() {
        return (exact.next().is_none()
            && calls
                .iter()
                .filter(|call| call.call_id == pending.call_id)
                .count()
                == 1)
            .then_some(result);
    }

    let stem = normalize_tool_call_stem(&pending.call_id);
    if calls
        .iter()
        .filter(|call| normalize_tool_call_stem(&call.call_id) == stem)
        .count()
        != 1
    {
        return None;
    }
    let mut aliases = outputs.iter().filter(|result| {
        (!anthropic_tool_ids || !result.call_id.starts_with(ANTHROPIC_GROK_BOT_TOOL_PREFIX))
            && normalize_tool_call_stem(&result.call_id) == stem
    });
    let only = aliases.next()?;
    aliases.next().is_none().then_some(only)
}

fn normalize_tool_call_stem(call_id: &str) -> &str {
    let trimmed = call_id.trim();
    let without_pipe = match trimmed.split_once('|') {
        Some((stem, _)) if !stem.is_empty() => stem,
        _ => trimmed,
    };
    without_pipe
        .strip_prefix("toolu_")
        .or_else(|| without_pipe.strip_prefix("call_"))
        .unwrap_or(without_pipe)
}

fn collect_supplied_tool_results(
    turn: &GrokBotTurnRequest,
    delta_start: Option<usize>,
) -> Vec<GrokBotToolResult> {
    let mut out = turn.explicit_tool_results.clone();
    let outbound = turn.outbound_messages_slice();
    let msg_slice = match delta_start {
        Some(idx) => outbound.get(idx..).unwrap_or(&[]),
        None => outbound,
    };

    let mut trailing_images: Vec<GrokBotImageAttachment> = Vec::new();
    let base_len = out.len();
    for msg in msg_slice {
        for part in &msg.parts {
            match part {
                CanonicalPart::ToolResult {
                    call_id,
                    output,
                    is_error,
                } => {
                    if !out[..base_len]
                        .iter()
                        .any(|existing| existing.call_id == *call_id)
                    {
                        out.push(GrokBotToolResult {
                            call_id: call_id.clone(),
                            output: output.clone(),
                            is_error: *is_error,
                            images: Vec::new(),
                        });
                    }
                }
                CanonicalPart::ImageBase64 { media_type, data }
                    if msg.role == CanonicalRole::User =>
                {
                    trailing_images.push(GrokBotImageAttachment {
                        file_name: None,
                        media_type: media_type.clone(),
                        data_base64: data.clone(),
                    });
                }
                _ => {}
            }
        }
    }

    if !trailing_images.is_empty()
        && out.len() > base_len
        && let Some(last) = out.last_mut()
    {
        last.images.extend(trailing_images);
    }
    out
}

fn extract_trailing_user_notes_and_images(
    turn: &GrokBotTurnRequest,
    delta_start: usize,
) -> (Option<String>, Vec<GrokBotImageAttachment>) {
    let mut notes: Vec<&str> = Vec::new();
    if let Some(exp) = turn
        .explicit_prompt_text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        notes.push(exp);
    }

    let slice = turn
        .outbound_messages_slice()
        .get(delta_start..)
        .unwrap_or(&[]);
    let has_tool_result_in_slice = slice.iter().any(|m| {
        m.parts
            .iter()
            .any(|p| matches!(p, CanonicalPart::ToolResult { .. }))
    });
    let mut images = turn.explicit_images.clone();

    for msg in slice {
        if msg.role != CanonicalRole::User {
            continue;
        }
        for part in &msg.parts {
            match part {
                CanonicalPart::Text(t) if !t.trim().is_empty() => notes.push(t.trim()),
                CanonicalPart::ImageBase64 { media_type, data } if !has_tool_result_in_slice => {
                    images.push(GrokBotImageAttachment {
                        file_name: None,
                        media_type: media_type.clone(),
                        data_base64: data.clone(),
                    });
                }
                _ => {}
            }
        }
    }

    let text = (!notes.is_empty()).then(|| notes.join("\n\n"));
    (text, images)
}

fn match_warm_session(
    entry: &WarmGrokBotSession,
    turn: &GrokBotTurnRequest,
    suspended_results: Option<&[GrokBotToolResult]>,
) -> Option<usize> {
    let covers_suspended_calls = |results: &[GrokBotToolResult]| {
        entry.suspended_calls.iter().all(|call| {
            match_pending_tool_result(
                &entry.suspended_calls,
                call,
                results,
                turn.anthropic_tool_ids,
            )
            .is_some()
        })
    };
    if suspended_results
        .is_some_and(|results| entry.suspended_calls.is_empty() || results.is_empty())
    {
        return None;
    }

    if entry.conversation_len > 0 && turn.messages.len() > entry.conversation_len {
        if suspended_results.is_some()
            && !covers_suspended_calls(&collect_supplied_tool_results(
                turn,
                Some(entry.conversation_len),
            ))
        {
            return None;
        }
        // Always check full-history prefixes, even when previous_response_id is supplied.
        let prefix = turn.messages.get(..entry.conversation_len)?;
        return (entry.conversation_hash != 0
            && hash_conversation_prefix(prefix) == entry.conversation_hash)
            .then_some(entry.conversation_len);
    }

    let previous_response_matches = turn
        .previous_response_id
        .as_ref()
        .is_some_and(|id| entry.last_response_id.as_ref() == Some(id));
    if !turn.messages.is_empty() {
        // A delta-only call has no assistant history; a shorter rewritten history must cold start.
        return (previous_response_matches
            && !turn
                .messages
                .iter()
                .any(|message| message.role == CanonicalRole::Assistant)
            && suspended_results.is_none_or(covers_suspended_calls))
        .then_some(0);
    }

    let has_input = if let Some(results) = suspended_results {
        covers_suspended_calls(results)
    } else {
        turn.explicit_prompt_text
            .as_deref()
            .is_some_and(|text| !text.trim().is_empty())
            || !turn.explicit_images.is_empty()
            || !turn.explicit_tool_results.is_empty()
    };
    let conversation_matches = turn
        .conversation_key
        .as_ref()
        .is_some_and(|key| entry.conversation_key.as_ref() == Some(key));
    (has_input && (previous_response_matches || conversation_matches)).then_some(0)
}

fn render_cold_prompt_and_images(
    turn: &GrokBotTurnRequest,
) -> (String, Vec<GrokBotImageAttachment>) {
    let mut blocks: Vec<String> = Vec::new();
    if let Some(sys) = turn
        .system_instructions
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        blocks.push(format!(
            "<developer_instructions>\n{sys}\n</developer_instructions>"
        ));
    }

    let (body, mut images) = render_message_slice(turn.outbound_messages_slice());
    if !body.trim().is_empty() {
        blocks.push(body);
    }
    if let Some(exp) = turn
        .explicit_prompt_text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        blocks.push(exp.to_owned());
    }
    images.extend(turn.explicit_images.iter().cloned());
    (blocks.join("\n\n"), images)
}

fn render_warm_delta_prompt_and_images(
    turn: &GrokBotTurnRequest,
    delta_start: usize,
) -> (String, Vec<GrokBotImageAttachment>) {
    let slice = turn
        .outbound_messages_slice()
        .get(delta_start..)
        .unwrap_or(&[]);
    let (mut body, mut images) = render_message_slice(slice);
    for res in &turn.explicit_tool_results {
        if !body.is_empty() && !body.ends_with('\n') {
            body.push('\n');
        }
        body.push_str(&format!(
            "<user>\n<tool_result call_id=\"{}\" is_error=\"{}\">\n{}\n</tool_result>\n</user>\n",
            res.call_id, res.is_error, res.output
        ));
        images.extend(res.images.iter().cloned());
    }
    if let Some(exp) = turn
        .explicit_prompt_text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if body.trim().is_empty() {
            body = exp.to_owned();
        } else {
            body.push_str("\n\n");
            body.push_str(exp);
        }
    }
    images.extend(turn.explicit_images.iter().cloned());
    (body, images)
}

fn render_message_slice(msgs: &[CanonicalMessage]) -> (String, Vec<GrokBotImageAttachment>) {
    let mut images = Vec::new();
    if let [single] = msgs
        && single.role == CanonicalRole::User
        && single.parts.iter().all(|p| {
            matches!(
                p,
                CanonicalPart::Text(_) | CanonicalPart::ImageBase64 { .. }
            )
        })
    {
        let mut texts = Vec::new();
        for p in &single.parts {
            match p {
                CanonicalPart::Text(t) if !t.is_empty() => texts.push(t.as_str()),
                CanonicalPart::ImageBase64 { media_type, data } => {
                    images.push(GrokBotImageAttachment {
                        file_name: None,
                        media_type: media_type.clone(),
                        data_base64: data.clone(),
                    });
                }
                _ => {}
            }
        }
        return (texts.join("\n\n"), images);
    }

    let mut buf = String::new();
    for m in msgs {
        let tag = match m.role {
            CanonicalRole::User => "user",
            CanonicalRole::Assistant => "assistant",
        };
        for p in &m.parts {
            match p {
                CanonicalPart::Text(t) => {
                    buf.push_str(&format!("<{tag}>\n{t}\n</{tag}>\n"));
                }
                CanonicalPart::Reasoning(r) | CanonicalPart::SignedThinking { thinking: r, .. } => {
                    buf.push_str(&format!(
                        "<{tag}>\n<thinking>\n{r}\n</thinking>\n</{tag}>\n"
                    ));
                }
                CanonicalPart::RedactedThinking { .. } => {}
                CanonicalPart::ToolCall {
                    call_id,
                    name,
                    arguments,
                    ..
                } => {
                    buf.push_str(&format!(
                        "<assistant>\n<tool_call id=\"{call_id}\" name=\"{name}\">\n{arguments}\n</tool_call>\n</assistant>\n"
                    ));
                }
                CanonicalPart::ToolResult {
                    call_id,
                    output,
                    is_error,
                } => {
                    buf.push_str(&format!(
                        "<user>\n<tool_result call_id=\"{call_id}\" is_error=\"{is_error}\">\n{output}\n</tool_result>\n</user>\n"
                    ));
                }
                CanonicalPart::ImageBase64 { media_type, data } => {
                    let idx = images.len() + 1;
                    images.push(GrokBotImageAttachment {
                        file_name: None,
                        media_type: media_type.clone(),
                        data_base64: data.clone(),
                    });
                    buf.push_str(&format!("<{tag}>[image #{idx}: {media_type}]</{tag}>\n"));
                }
            }
        }
    }
    (buf, images)
}

fn format_expired_mcp_fallback_message(
    suspended_calls: &[SuspendedDesktopMcpCall],
    tool_results: &[GrokBotToolResult],
    trailing_text: Option<&str>,
    trailing_images: &[GrokBotImageAttachment],
    tools_updated: bool,
    anthropic_tool_ids: bool,
) -> (String, Vec<GrokBotImageAttachment>) {
    let mut out = String::new();
    if tools_updated {
        out.push_str(
            "<client_tools_update>\nThe available `lg` MCP tools changed for this turn.\n</client_tools_update>\n\n",
        );
    }
    let mut images = Vec::new();
    for suspended in suspended_calls {
        if let Some(res) =
            match_pending_tool_result(suspended_calls, suspended, tool_results, anthropic_tool_ids)
        {
            out.push_str(&format!(
                "<tool_result call_id=\"{}\" name=\"{}\" is_error=\"{}\">\n{}\n</tool_result>\n",
                suspended.call_id, suspended.client_name, res.is_error, res.output
            ));
            images.extend(res.images.iter().cloned());
        } else {
            out.push_str(&format!(
                "<tool_result call_id=\"{}\" name=\"{}\" is_error=\"true\">\nmissing tool output\n</tool_result>\n",
                suspended.call_id, suspended.client_name
            ));
        }
    }
    if let Some(note) = trailing_text.map(str::trim).filter(|s| !s.is_empty()) {
        out.push('\n');
        out.push_str(note);
    }
    images.extend_from_slice(trailing_images);
    (out, images)
}

fn map_live_activity_to_hosted_web(act: &GrokBotAgentLiveActivity) -> Option<HostedWebActivity> {
    let kind_lower = act.kind.trim().to_ascii_lowercase();
    let tool_lower = act.tool.trim().to_ascii_lowercase();
    let target = act.target.trim();
    let detail = act.detail.trim();

    let is_fetch = matches!(
        tool_lower.as_str(),
        "web_fetch" | "webfetch" | "fetch_url" | "open_page" | "browse" | "browse_page"
    ) || matches!(kind_lower.as_str(), "fetch" | "web_fetch" | "browse")
        || ((kind_lower == "web" || tool_lower.contains("web"))
            && (target.starts_with("http://") || target.starts_with("https://")));

    if is_fetch {
        let url = if target.starts_with("http://") || target.starts_with("https://") {
            target.to_owned()
        } else if detail.starts_with("http://") || detail.starts_with("https://") {
            detail.to_owned()
        } else if !target.is_empty() {
            target.to_owned()
        } else {
            return None;
        };
        let id = if !act.call_id.trim().is_empty() {
            act.call_id.trim().to_owned()
        } else {
            format!("web_fetch:{url}")
        };
        let pattern = (!detail.is_empty() && detail != url).then(|| detail.to_owned());
        return Some(HostedWebActivity::Fetch { id, url, pattern });
    }

    let is_search = matches!(
        tool_lower.as_str(),
        "web_search" | "websearch" | "x_search" | "xsearch" | "search_web" | "internet_search"
    ) || matches!(kind_lower.as_str(), "search" | "web_search" | "x_search");

    if is_search {
        let query = if !target.is_empty() {
            Some(target.to_owned())
        } else if !detail.is_empty() {
            Some(detail.to_owned())
        } else {
            None
        };
        let id = if !act.call_id.trim().is_empty() {
            act.call_id.trim().to_owned()
        } else {
            format!("web_search:{}", query.as_deref().unwrap_or("live"))
        };
        return Some(HostedWebActivity::Search { id, query });
    }

    None
}

fn map_transcript_tool_to_hosted_web(
    tc: &liftgate_grok_bot_proto::TranscriptToolCallEntry,
) -> Option<HostedWebActivity> {
    let name_lower = tc.name.trim().to_ascii_lowercase();
    // Skip client MCP tools routed through `lg`.
    if name_lower.starts_with("lg__") || name_lower.starts_with("mcp__lg__") {
        return None;
    }

    let id = tc
        .tool_call_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| (!tc.id.trim().is_empty()).then_some(tc.id.as_str()))
        .unwrap_or("hosted_web")
        .to_owned();

    let str_arg = |key: &str| -> Option<String> {
        tc.args
            .as_ref()
            .and_then(|v| v.get(key))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };

    if matches!(
        name_lower.as_str(),
        "web_search" | "websearch" | "x_search" | "xsearch" | "search_web"
    ) {
        let query = str_arg("query").or_else(|| str_arg("q"));
        return Some(HostedWebActivity::Search { id, query });
    }

    if matches!(
        name_lower.as_str(),
        "web_fetch" | "webfetch" | "fetch_url" | "open_page" | "browse_page"
    ) {
        let url = str_arg("url").or_else(|| str_arg("href"))?;
        let pattern = str_arg("pattern").or_else(|| str_arg("prompt"));
        return Some(HostedWebActivity::Fetch { id, url, pattern });
    }

    None
}

fn should_emit_hosted_web(seen: &mut HashMap<String, bool>, act: &HostedWebActivity) -> bool {
    let has_detail = match act {
        HostedWebActivity::Search { query, .. } => query.is_some(),
        HostedWebActivity::Fetch { .. } => true,
    };
    match seen.get(act.id()).copied() {
        None => {
            seen.insert(act.id().to_owned(), has_detail);
            true
        }
        Some(false) if has_detail => {
            seen.insert(act.id().to_owned(), true);
            true
        }
        Some(_) => false,
    }
}

fn extension_for_media_type(media_type: &str) -> &'static str {
    let lower = media_type.trim().to_ascii_lowercase();
    if lower.contains("jpeg") || lower.contains("jpg") {
        "jpg"
    } else if lower.contains("webp") {
        "webp"
    } else if lower.contains("gif") {
        "gif"
    } else {
        "png"
    }
}

fn encode_lower_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for &b in bytes {
        let hi = usize::from(b >> 4);
        let lo = usize::from(b & 0x0f);
        if let Some(&c) = HEX.get(hi) {
            out.push(char::from(c));
        }
        if let Some(&c) = HEX.get(lo) {
            out.push(char::from(c));
        }
    }
    out
}

/// Mixes `native_chat` into the system fingerprint so a `grok-bot-auto` coding bot and a
/// `grok-bot-chat` native bot never share the same `WarmGrokBotSession` / `agent_id`.
fn compute_grok_bot_system_fingerprint(sys: Option<&str>, native_chat: bool) -> u64 {
    let base = hash_system_instructions(sys, true);
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    base.hash(&mut hasher);
    native_chat.hash(&mut hasher);
    hasher.finish()
}

/// Returns `true` when `model` requests Grok Bot's native server-routed default model
/// (`grok-bot-auto`, `grok-bot`, `grok-bot-chat`, `grok-bot-native`, `auto`, `default`), so
/// `SetGrokBotAgentPreference` should be skipped instead of issuing a needless unary RPC.
fn is_auto_routed_model(model: &str) -> bool {
    let trimmed = model.trim();
    if trimmed.is_empty() {
        return true;
    }
    if liftgate_types::model::is_grok_bot_chat_model(trimmed) {
        return true;
    }
    let head = match trimmed.rsplit_once('@') {
        Some((base, suffix)) if !base.is_empty() && !suffix.is_empty() => base,
        _ => trimmed,
    };
    let base = liftgate_types::model::strip_known_effort_suffix(head);
    base.eq_ignore_ascii_case(DEFAULT_GROK_BOT_MODEL_ID)
        || base.eq_ignore_ascii_case("grok-bot")
        || base.eq_ignore_ascii_case("auto")
        || base.eq_ignore_ascii_case("default")
}

/// Without a hint, the requester can only be identified if precisely one route exists.
fn signal_transcript_failure(route: &ActiveTurnRoute, stage: &'static str) {
    lock_mutex(&route.transcript_failure).get_or_insert(stage);
    route.delivery_failed.cancel();
}

fn signal_mcp_delivery_failure(route: &ActiveTurnRoute, failure: McpDeliveryFailure) {
    lock_mutex(&route.mcp_delivery_failure).get_or_insert(failure);
    route.delivery_failed.cancel();
}

fn definite_response_rejection(err: &GrokBotRuntimeError) -> bool {
    matches!(err, GrokBotRuntimeError::ConnectRpc { error, .. }
        if matches!(error.code, ConnectErrorCode::InvalidArgument | ConnectErrorCode::NotFound
            | ConnectErrorCode::PermissionDenied | ConnectErrorCode::FailedPrecondition
            | ConnectErrorCode::Unimplemented | ConnectErrorCode::OutOfRange))
}

/// Broadcasts are advisory: only the matching request acts on this hint. The
/// cancellation ledger is checked again on resumption even if the queue is full.
fn try_notify_request_cancelled(route: &ActiveTurnRoute, id: &str) {
    let _ = route.mux_tx.try_send(InboundMuxEvent::RequestCancelled {
        request_id: id.to_owned(),
    });
}

fn select_mcp_route<'a, T>(routes: &'a HashMap<String, T>, hint: Option<&str>) -> Option<&'a T> {
    match hint {
        Some(id) => routes.get(id),
        None if routes.len() == 1 => routes.values().next(),
        None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn short_nonzero_mcp_ack_does_not_replay_either_response() {
        verify_ambiguous_mcp_batch(false).await;
    }

    #[tokio::test]
    async fn zero_ack_after_ambiguous_submit_does_not_split_the_batch() {
        verify_ambiguous_mcp_batch(true).await;
    }

    async fn verify_ambiguous_mcp_batch(fail_first: bool) {
        use liftgate_http_transport::{
            HttpByteStream, HttpBytesResponse, HttpHeadResponse, HttpJsonResponse, HttpRequestSpec,
            HttpSseStream, error::PlatformApiError,
        };
        use std::sync::atomic::AtomicUsize;

        #[derive(Clone, Default)]
        struct Mock(Arc<AtomicUsize>, bool);

        impl HttpBinaryTransport for Mock {
            async fn send_bytes(
                &self,
                req: HttpRequestSpec,
            ) -> Result<HttpBytesResponse, PlatformApiError> {
                assert!(
                    req.url
                        .ends_with(RPC_SUBMIT_GROK_BOT_USER_COMPUTER_RESPONSES)
                );
                let attempt = self.0.fetch_add(1, Ordering::Relaxed);
                assert!(
                    attempt <= usize::from(self.1),
                    "must not split or send extra batches"
                );
                let batch =
                    SubmitGrokBotUserComputerResponsesRequest::decode(&req.body.unwrap()).unwrap();
                assert_eq!(batch.frames.len(), 2);
                if self.1 && attempt == 0 {
                    return Ok(HttpBytesResponse {
                        status: 503,
                        retry_after_ms: None,
                        content_type: Some("application/json".into()),
                        body: Bytes::from_static(
                            br#"{"code":"unavailable","message":"synthetic ambiguity"}"#,
                        ),
                    });
                }
                Ok(HttpBytesResponse {
                    status: 200,
                    retry_after_ms: None,
                    content_type: Some("application/proto".into()),
                    body: SubmitGrokBotUserComputerResponsesResponse {
                        accepted_count: u32::from(!self.1),
                    }
                    .encode()
                    .into(),
                })
            }
            async fn open_byte_stream(
                &self,
                _: HttpRequestSpec,
            ) -> Result<HttpByteStream, PlatformApiError> {
                panic!("unexpected streaming request")
            }
        }

        impl HttpSseTransport for Mock {
            async fn open_sse(
                &self,
                _: HttpRequestSpec,
            ) -> Result<HttpSseStream, PlatformApiError> {
                panic!("unexpected SSE request")
            }
            async fn send_buffered(
                &self,
                _: HttpRequestSpec,
            ) -> Result<HttpJsonResponse, PlatformApiError> {
                panic!("unexpected JSON request")
            }
            async fn send_head(
                &self,
                _: HttpRequestSpec,
            ) -> Result<HttpHeadResponse, PlatformApiError> {
                panic!("unexpected HEAD request")
            }
        }

        let transport = Mock(Arc::default(), fail_first);
        let pool = crate::GrokBotInstancePool::with_transport(transport.clone());
        let worker = pool.resolve_worker(&GrokBotInstanceConfig::vault(
            liftgate_types::provider::ProviderId::grok_bot(),
            "http://127.0.0.1:1",
            r#"{"v":1,"access_token":"synthetic-access","machine_id":"synthetic-machine"}"#,
        ));
        let (owners, receivers): (Vec<_>, Vec<_>) = [1, 2]
            .into_iter()
            .map(|order| {
                let (mux_tx, receiver) = mpsc::channel(1);
                (
                    Arc::new(ActiveTurnRoute {
                        order,
                        agent_id: format!("synthetic-agent-{order}"),
                        listed_tools: Arc::new(Vec::new()),
                        evaluator: Arc::new(TurnToolEvaluator {
                            client_tools: Vec::new(),
                            virtualized_catalog: None,
                            local_tool_handler: None,
                        }),
                        mcp_delivery_failure: Mutex::new(None),
                        delivery_failed: CancellationToken::new(),
                        mux_tx,
                        transcript_tx: mpsc::channel(1).0,
                        transcript_failure: Mutex::new(None),
                    }),
                    receiver,
                )
            })
            .unzip();
        let channel = UserComputerChannel {
            machine_id: "synthetic-machine".into(),
            credential: "synthetic".into(),
            presence_token: "synthetic".into(),
        };
        let responses = owners
            .iter()
            .enumerate()
            .map(|(index, owner)| ComputerResponse {
                frame: GrokBotUserComputerResponseFrame::desktop_mcp(
                    format!("synthetic-{index}"),
                    &DesktopMcpResult::Error {
                        error: "synthetic result".into(),
                    },
                )
                .unwrap(),
                owner: Some(Arc::clone(owner)),
            })
            .collect();
        worker.flush_computer_responses(&channel, responses).await;
        assert_eq!(
            transport.0.load(Ordering::Relaxed),
            1 + usize::from(fail_first)
        );
        for owner in &owners {
            assert!(owner.delivery_failed.is_cancelled());
            assert!(matches!(
                *lock_mutex(&owner.mcp_delivery_failure),
                Some(McpDeliveryFailure::Unconfirmed)
            ));
        }
        drop(receivers);
    }

    fn test_transcript_route(
        order: u64,
    ) -> (
        Arc<ActiveTurnRoute>,
        mpsc::Receiver<TranscriptRouteEvent>,
        mpsc::Receiver<InboundMuxEvent>,
    ) {
        let (transcript_tx, transcript_rx) = mpsc::channel(2);
        let (mux_tx, mux_rx) = mpsc::channel(1);
        (
            Arc::new(ActiveTurnRoute {
                order,
                agent_id: format!("synthetic-{order}"),
                listed_tools: Arc::new(Vec::new()),
                evaluator: Arc::new(TurnToolEvaluator {
                    client_tools: Vec::new(),
                    virtualized_catalog: None,
                    local_tool_handler: None,
                }),
                mcp_delivery_failure: Mutex::new(None),
                delivery_failed: CancellationToken::new(),
                mux_tx,
                transcript_tx,
                transcript_failure: Mutex::new(None),
            }),
            transcript_rx,
            mux_rx,
        )
    }
    #[test]
    fn full_transcript_ingress_fails_only_its_route_and_preserves_other_order() {
        let pool = crate::GrokBotInstancePool::new();
        let worker = pool.resolve_worker(&GrokBotInstanceConfig::vault(
            liftgate_types::provider::ProviderId::grok_bot(),
            "http://127.0.0.1:1",
            "unused",
        ));
        let (slow, _slow_rx, _slow_out) = test_transcript_route(1);
        let (healthy, mut healthy_rx, _healthy_out) = test_transcript_route(2);
        let row = |generation| {
            TranscriptRouteEvent::Rows(GrokBotTranscriptWatchRows {
                generation,
                ..Default::default()
            })
        };
        worker.enqueue_transcript(&slow, row(1), true);
        worker.enqueue_transcript(&healthy, row(7), true);
        worker.enqueue_transcript(&slow, row(2), true);
        worker.enqueue_transcript(&slow, row(3), true);
        worker.enqueue_transcript(&healthy, row(8), true);
        assert!(slow.delivery_failed.is_cancelled());
        assert!(!healthy.delivery_failed.is_cancelled());
        for expected in [7, 8] {
            assert!(
                matches!(healthy_rx.try_recv(), Ok(TranscriptRouteEvent::Rows(rows)) if rows.generation == expected)
            );
        }
    }

    #[tokio::test]
    async fn full_reliable_output_cannot_block_a_second_route() {
        let pool = crate::GrokBotInstancePool::new();
        let worker = pool.resolve_worker(&GrokBotInstanceConfig::vault(
            liftgate_types::provider::ProviderId::grok_bot(),
            "http://127.0.0.1:1",
            "unused",
        ));
        let (slow, slow_ingress, _slow_out) = test_transcript_route(1);
        let (healthy, healthy_ingress, mut healthy_out) = test_transcript_route(2);
        let live = || InboundMuxEvent::LiveState(GrokBotAgentLiveState::default());
        slow.mux_tx.try_send(live()).unwrap();
        worker.enqueue_transcript(&slow, TranscriptRouteEvent::Event(Box::new(live())), true);
        worker.enqueue_transcript(
            &healthy,
            TranscriptRouteEvent::Event(Box::new(live())),
            true,
        );
        let drive_slow = worker.run_route_transcript(Arc::clone(&slow), slow_ingress);
        let drive_healthy = worker.run_route_transcript(Arc::clone(&healthy), healthy_ingress);
        tokio::select! {
            biased;
            () = drive_slow => panic!("full A should be waiting for output, not blocking B"),
            () = drive_healthy => panic!("healthy ingress must remain active"),
            ev = healthy_out.recv() => assert!(matches!(ev, Some(InboundMuxEvent::LiveState(_)))),
        }
        assert!(!slow.delivery_failed.is_cancelled());
        assert!(!healthy.delivery_failed.is_cancelled());
    }

    #[tokio::test]
    async fn full_route_loses_previews_but_signals_failure_on_reliable_event_loss() {
        let pool = crate::GrokBotInstancePool::new();
        let worker = pool.resolve_worker(&GrokBotInstanceConfig::vault(
            liftgate_types::provider::ProviderId::grok_bot(),
            "http://127.0.0.1:1",
            "unused",
        ));
        let (mux_tx, _receiver) = mpsc::channel(1);
        let route = ActiveTurnRoute {
            order: 0,
            agent_id: "test".into(),
            listed_tools: Arc::new(Vec::new()),
            evaluator: Arc::new(TurnToolEvaluator {
                client_tools: Vec::new(),
                virtualized_catalog: None,
                local_tool_handler: None,
            }),
            mcp_delivery_failure: Mutex::new(None),
            delivery_failed: CancellationToken::new(),
            mux_tx,
            transcript_tx: mpsc::channel(1).0,
            transcript_failure: Mutex::new(None),
        };
        let event = || InboundMuxEvent::RequestCancelled {
            request_id: "synthetic".into(),
        };
        assert!(worker.deliver_to_route(&route, event()).await);
        worker.try_deliver_preview(&route, GrokBotTranscriptWatchReplyPreview::default());
        assert!(!route.delivery_failed.is_cancelled());
        assert!(!worker.deliver_to_route(&route, event()).await);
        assert!(route.delivery_failed.is_cancelled());
    }

    #[test]
    fn mcp_response_errors_distinguish_rejection_ambiguity_and_deadline() {
        assert!(
            McpDeliveryFailure::Rejected
                .into_error()
                .to_string()
                .contains("rejected")
        );
        assert!(
            McpDeliveryFailure::Unconfirmed
                .into_error()
                .to_string()
                .contains("could not be confirmed")
        );
        assert!(matches!(
            McpDeliveryFailure::Deadline.into_error(),
            GrokBotRuntimeError::Timeout {
                stage: "MCP response delivery",
                elapsed_ms: 3000,
            }
        ));
    }

    #[test]
    fn request_cancellation_does_not_fail_other_full_turns() {
        let route = || {
            let (mux_tx, rx) = mpsc::channel(1);
            (
                ActiveTurnRoute {
                    order: 0,
                    agent_id: "test".into(),
                    listed_tools: Arc::new(Vec::new()),
                    evaluator: Arc::new(TurnToolEvaluator {
                        client_tools: Vec::new(),
                        virtualized_catalog: None,
                        local_tool_handler: None,
                    }),
                    mcp_delivery_failure: Mutex::new(None),
                    delivery_failed: CancellationToken::new(),
                    mux_tx,
                    transcript_tx: mpsc::channel(1).0,
                    transcript_failure: Mutex::new(None),
                },
                rx,
            )
        };
        let (owner, mut owner_rx) = route();
        let (other, mut other_rx) = route();
        other
            .mux_tx
            .try_send(InboundMuxEvent::ReplyPreview(
                GrokBotTranscriptWatchReplyPreview::default(),
            ))
            .unwrap();
        try_notify_request_cancelled(&owner, "owner-request");
        try_notify_request_cancelled(&other, "owner-request");
        assert!(
            matches!(owner_rx.try_recv(), Ok(InboundMuxEvent::RequestCancelled { request_id }) if request_id == "owner-request")
        );
        assert!(matches!(
            other_rx.try_recv(),
            Ok(InboundMuxEvent::ReplyPreview(_))
        ));
        assert!(!other.delivery_failed.is_cancelled());
    }

    #[test]
    fn unhinted_mcp_requests_require_a_unique_route() {
        let mut routes = HashMap::new();
        assert_eq!(select_mcp_route(&routes, None), None);
        routes.insert("first".into(), 1);
        assert_eq!(select_mcp_route(&routes, None), Some(&1));
        assert_eq!(select_mcp_route(&routes, Some("missing")), None);
        routes.insert("second".into(), 2);
        assert_eq!(select_mcp_route(&routes, None), None);
        assert_eq!(select_mcp_route(&routes, Some("first")), Some(&1));
        assert_eq!(select_mcp_route(&routes, Some("second")), Some(&2));
    }

    #[test]
    fn grok_bot_legacy_tool_aliases_require_a_unique_pending_call_and_result() {
        let pending = |id: &str| SuspendedDesktopMcpCall {
            request_id: format!("synthetic-{id}"),
            call_id: id.into(),
            client_name: "test".into(),
            suspended_at: Instant::now(),
        };
        let output = |id: &str| GrokBotToolResult {
            call_id: id.into(),
            output: "test".into(),
            is_error: false,
            images: Vec::new(),
        };
        let calls = [pending("call_X")];
        assert!(match_pending_tool_result(&calls, &calls[0], &[output("toolu_X")], true).is_some());
        assert!(
            match_pending_tool_result(&calls, &calls[0], &[output("toolu_X"), output("X")], true)
                .is_none()
        );
        let calls = [pending("call_X"), pending("toolu_X")];
        assert!(match_pending_tool_result(&calls, &calls[0], &[output("toolu_X")], true).is_none());
        assert!(match_pending_tool_result(&calls, &calls[1], &[output("toolu_X")], true).is_none());
        let malformed = format!("{ANTHROPIC_GROK_BOT_TOOL_PREFIX}!");
        let calls = [pending(&malformed)];
        assert!(
            match_pending_tool_result(&calls, &calls[0], &[output(&malformed)], true).is_none()
        );
    }

    #[test]
    fn grok_bot_anthropic_tool_encoding_preserves_opaque_ids_and_cold_xml_history() {
        let unicode = "测试_工具";
        let reserved = anthropic_grok_bot_tool_id(unicode);
        for original in ["X", "call_X", "toolu_X", unicode, reserved.as_str()] {
            let wire = anthropic_grok_bot_tool_id(original);
            assert!(wire.starts_with("toolu_"));
            assert!(
                wire.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            );
            let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(wire.strip_prefix(ANTHROPIC_GROK_BOT_TOOL_PREFIX).unwrap())
                .unwrap();
            assert_eq!(decoded, original.as_bytes());
            if original == reserved {
                assert_ne!(wire, reserved);
            }
        }
        let turn = GrokBotTurnRequest {
            anthropic_tool_ids: true,
            messages: vec![
                CanonicalMessage {
                    role: CanonicalRole::Assistant,
                    parts: vec![CanonicalPart::ToolCall {
                        call_id: reserved.clone(),
                        name: "synthetic".into(),
                        arguments: "{}".into(),
                        is_custom: false,
                    }],
                },
                CanonicalMessage {
                    role: CanonicalRole::User,
                    parts: vec![CanonicalPart::ToolResult {
                        call_id: reserved.clone(),
                        output: "result".into(),
                        is_error: false,
                    }],
                },
            ],
            ..Default::default()
        };
        let (cold, _) = render_cold_prompt_and_images(&turn);
        assert!(cold.contains(&format!("<tool_call id=\"{reserved}\"")));
        assert!(cold.contains(&format!("<tool_result call_id=\"{reserved}\"")));
    }

    #[test]
    fn suspended_slot_does_not_block_text_rewritten_history_or_cross_protocol_turns() {
        for anthropic in [false, true] {
            assert_valid_cold_starts(anthropic);
        }
    }

    fn assert_valid_cold_starts(anthropic: bool) {
        let current = CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::Text("original".into())],
        };
        let mut warm = WarmSessionLru::new(4, Duration::from_secs(10));
        let _ = warm.checkin(WarmGrokBotSession {
            agent_id: "agent".into(),
            session_id: "session".into(),
            is_auto_created: false,
            native_mcp_attached: true,
            system_fingerprint: 0,
            anthropic_tool_ids: anthropic,
            tools_fingerprint: 0,
            conversation_len: 1,
            conversation_hash: hash_conversation_prefix(&[current]),
            conversation_key: Some("conversation".into()),
            last_response_id: Some("response".into()),
            turn_count: 1,
            last_transcript_seq: 0,
            suspended_calls: vec![SuspendedDesktopMcpCall {
                request_id: "request".into(),
                call_id: "call_X".into(),
                client_name: "synthetic".into(),
                suspended_at: Instant::now(),
            }],
            last_active: Instant::now(),
        });
        let mut turn = GrokBotTurnRequest {
            previous_response_id: Some("response".into()),
            conversation_key: Some("conversation".into()),
            explicit_prompt_text: Some("new text only".into()),
            anthropic_tool_ids: anthropic,
            ..Default::default()
        };
        assert!(matches!(warm.checkout(&turn, 0).0, WarmCheckout::ColdStart));
        turn.messages = vec![
            CanonicalMessage {
                role: CanonicalRole::Assistant,
                parts: vec![CanonicalPart::Text("rewritten history".into())],
            },
            CanonicalMessage {
                role: CanonicalRole::User,
                parts: vec![CanonicalPart::ToolResult {
                    call_id: "past_result".into(),
                    output: "past output".into(),
                    is_error: false,
                }],
            },
        ];
        assert!(matches!(warm.checkout(&turn, 0).0, WarmCheckout::ColdStart));
        assert_eq!(warm.len(), 1);
        turn.anthropic_tool_ids = !anthropic;
        turn.explicit_tool_results.push(GrokBotToolResult {
            call_id: " past_result ".into(),
            output: "different protocol".into(),
            is_error: false,
            images: Vec::new(),
        });
        assert!(matches!(warm.checkout(&turn, 0).0, WarmCheckout::ColdStart));
        assert_eq!(warm.len(), 1);
    }

    #[test]
    fn warm_history_cannot_fall_back_to_response_id_after_prefix_changes() {
        let original = CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::Text("original".to_owned())],
        };
        let session = WarmGrokBotSession {
            agent_id: String::new(),
            session_id: String::new(),
            is_auto_created: false,
            native_mcp_attached: false,
            system_fingerprint: 0,
            anthropic_tool_ids: false,
            tools_fingerprint: 0,
            conversation_len: 1,
            conversation_hash: hash_conversation_prefix(std::slice::from_ref(&original)),
            conversation_key: Some("chat".to_owned()),
            last_response_id: Some("previous".to_owned()),
            turn_count: 1,
            last_transcript_seq: 0,
            suspended_calls: Vec::new(),
            last_active: Instant::now(),
        };
        let next = CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::Text("next".to_owned())],
        };
        let mut turn = GrokBotTurnRequest {
            previous_response_id: Some("previous".to_owned()),
            messages: vec![original, next.clone()],
            ..GrokBotTurnRequest::default()
        };

        assert_eq!(match_warm_session(&session, &turn, None), Some(1));
        turn.messages = vec![next.clone(), next.clone()];
        assert_eq!(match_warm_session(&session, &turn, None), None);
        turn.messages = vec![next];
        assert_eq!(match_warm_session(&session, &turn, None), Some(0));
    }

    #[test]
    fn dropping_old_route_guard_preserves_the_replacement() {
        let active_turns = Arc::new(Mutex::new(HashMap::new()));
        let session_id = "warm-session".to_owned();
        let make_guard = |order| {
            let (mux_tx, _) = mpsc::channel(1);
            lock_mutex(&active_turns).insert(
                session_id.clone(),
                Arc::new(ActiveTurnRoute {
                    mcp_delivery_failure: Mutex::new(None),
                    delivery_failed: CancellationToken::new(),
                    order,
                    agent_id: "agent".to_owned(),
                    listed_tools: Arc::new(Vec::new()),
                    evaluator: Arc::new(TurnToolEvaluator {
                        client_tools: Vec::new(),
                        virtualized_catalog: None,
                        local_tool_handler: None,
                    }),
                    mux_tx,
                    transcript_tx: mpsc::channel(1).0,
                    transcript_failure: Mutex::new(None),
                }),
            );
            ActiveTurnRouteGuard {
                active_turns: Arc::clone(&active_turns),
                session_id: session_id.clone(),
                order,
            }
        };

        let old = make_guard(1);
        let current = make_guard(2);
        drop(old);
        assert_eq!(lock_mutex(&active_turns)[&session_id].order, 2);
        drop(current);
        assert!(!lock_mutex(&active_turns).contains_key(&session_id));
    }

    #[test]
    fn auto_routed_model_detection_skips_aliases_and_preserves_concrete_models() {
        for auto in [
            "",
            "   ",
            "grok-bot-auto",
            "GROK-BOT-AUTO",
            "grok-bot-auto-high",
            "grok-bot-auto@grok-bot-2",
            "grok-bot-chat",
            "GROK-BOT-CHAT",
            "grok-bot-chat-high",
            "grok-bot-chat@grok-bot-2",
            "grok-bot-native",
            "grok-bot-native-low",
            "grok-bot",
            "Grok-Bot",
            "grok-bot-low",
            "auto",
            "AUTO",
            "default",
            "Default",
        ] {
            assert!(
                is_auto_routed_model(auto),
                "`{auto}` should skip SetGrokBotAgentPreference"
            );
        }
        for concrete in ["grok-4.5", "grok-4.6", "grok-4.7-sand", "claude-opus-5-5"] {
            assert!(
                !is_auto_routed_model(concrete),
                "`{concrete}` should remain eligible for SetGrokBotAgentPreference"
            );
        }
    }

    #[test]
    fn system_fingerprint_isolates_native_chat_from_coding_harness_sessions() {
        assert_ne!(
            compute_grok_bot_system_fingerprint(None, false),
            compute_grok_bot_system_fingerprint(None, true)
        );
        assert_ne!(
            compute_grok_bot_system_fingerprint(Some("Translate to Chinese."), false),
            compute_grok_bot_system_fingerprint(Some("Translate to Chinese."), true)
        );
        assert_eq!(
            compute_grok_bot_system_fingerprint(Some("Translate to Chinese."), true),
            compute_grok_bot_system_fingerprint(Some("Translate to Chinese."), true)
        );
    }
}
