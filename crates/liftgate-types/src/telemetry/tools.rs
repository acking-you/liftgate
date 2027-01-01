use super::*;

// ============================================================================
// Per-call tool I/O telemetry (`/api/telemetry/tool-calls`)
// ============================================================================

/// How a tool call travelled through the gateway.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallRoute {
    /// Suspended or XML round-trip executed by the caller harness (`exec`, `Bash`, `apply_patch`, ...).
    ClientRoundtrip,
    /// `mcp_lg_ns__*` namespace hub unwrapped to the original client tool.
    NamespaceHub,
    /// `mcp_lg_call_client_tool` generic dispatcher unwrapped to the original client tool.
    GenericDispatcher,
    /// Gateway-local `mcp_lg_search_client_tools` answered without a round-trip.
    ZeroRttSearch,
    /// Gateway-local `mcp_lg_read_context_spill` paging.
    ZeroRttSpillRead,
    /// Gateway-local preflight rejection (missing fields, V4A syntax, unknown or disabled tool).
    ZeroRttPreflight,
    /// Legacy gateway-managed tool (retained for persisted telemetry).
    GatewayManaged,
    /// Built-in tool the upstream provider ran itself (Codex `web_search`, Grok `WebFetch`).
    ProviderHosted,
    #[serde(other)]
    Unknown,
}

/// Lifecycle state of a recorded tool call.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallStatus {
    /// Emitted to the caller; the result has not come back yet.
    Pending,
    Ok,
    Error,
    /// Answered locally by gateway preflight without reaching the caller.
    PreflightRejected,
    /// The result never came back (session evicted, turn cancelled, or result never sent).
    Abandoned,
    #[serde(other)]
    Unknown,
}

impl ToolCallStatus {
    #[must_use]
    pub const fn is_error(self) -> bool {
        matches!(self, Self::Error | Self::PreflightRejected)
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Ok => "ok",
            Self::Error => "error",
            Self::PreflightRejected => "preflight_rejected",
            Self::Abandoned => "abandoned",
            Self::Unknown => "unknown",
        }
    }
}

/// Coarse classification of a failed tool call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallErrorKind {
    /// The caller marked the result as an error.
    ToolError,
    /// A CodeMode script (`exec` / `execute` / `eval` / `REPL`) failed at runtime.
    ScriptException,
    /// A CodeMode script returned `Script completed`, while its nested child script/command
    /// emitted only a syntax error or unhandled traceback.
    SubprocessError,
    /// The caller's command or sandbox policy rejected the invocation (`Rejected(...)`).
    SandboxRejected,
    /// Gateway preflight rejected the arguments (schema, V4A syntax, unknown action).
    PreflightRejected,
    /// The model invoked a tool that is not active for the turn.
    DisabledTool,
    #[serde(other)]
    #[default]
    Unknown,
}

/// Lifetime of the live client-return channel, independent of the HTTP response.
/// A release without a result says nothing about execution on the caller's machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct ClientToolWait {
    pub parked_at_unix_ms: u64,
    pub deadline_unix_ms: u64,
    /// Remains set if a subsequently verified, late batch arrives.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub released_at_unix_ms: Option<u64>,
}

/// Lightweight row served by `GET /api/telemetry/tool-calls`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent per-call flags (orchestrator, V4A repair, sanitization, spill) shown as separate badges"
)]
pub struct ToolCallRecord {
    /// Call id as emitted to the caller (`call_*`), or a gateway-local `lg_*` id.
    pub call_id: String,
    /// Insertion order inside the ring buffer; records with `seq < summary.oldest_seq` were evicted.
    pub seq: u64,
    /// Buffer revision at which this record last changed (used for incremental `?since=` polling).
    pub revision: u64,
    pub task_id: String,
    /// Request that returned the tool result, distinct from the request that emitted the call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_task_id: Option<String>,
    #[serde(default = "default_provider_id_string")]
    pub provider_id: String,
    #[serde(default)]
    pub session_id: Option<String>,
    /// Session turn (one per HTTP request against the session) that emitted the call.
    #[serde(default)]
    pub turn_index: u64,
    /// 0-based order of the call inside its turn.
    #[serde(default)]
    pub step_index: u32,
    /// Detected harness profile (`codex`, `claude-code`, `opencode`, `omp`, `generic`).
    pub harness_profile: String,
    /// Client tool channel of the originating request, retained after task eviction.
    #[serde(default)]
    pub tool_transport: ClientToolTransport,
    #[serde(default)]
    pub orchestrator_mode: Option<String>,
    pub model_id: String,
    pub route: ToolCallRoute,
    /// Tool name the model invoked (`mcp_lg_*` for MCP calls, the client name for XML calls).
    pub wire_tool_name: String,
    /// Client tool that executed the call (`None` for gateway-local calls).
    #[serde(default)]
    pub client_tool_name: Option<String>,
    /// `true` for CodeMode orchestrators (`exec`, `execute`, `eval`, `REPL`).
    #[serde(default)]
    pub is_orchestrator: bool,
    /// Statically visible call sites inside a Code Mode script, by tool. These
    /// are not runtime counts: the caller executes the script outside Liftgate.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub nested_tool_sites: std::collections::BTreeMap<String, u32>,
    /// Script language when it is known (`js`, `py`).
    #[serde(default)]
    pub code_language: Option<String>,
    pub status: ToolCallStatus,
    #[serde(default)]
    pub error_kind: Option<ToolCallErrorKind>,
    /// Normalized failure signature when the call did not end `ok`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_fingerprint: Option<String>,
    /// The gateway rewrote a malformed V4A patch before forwarding it.
    #[serde(default)]
    pub v4a_auto_repaired: bool,
    /// Terminal control sequences or billing noise were scrubbed from the output.
    #[serde(default)]
    pub output_sanitized: bool,
    /// The live result was shortened to fit the wire budget, independently of file creation.
    #[serde(default)]
    pub output_spilled: bool,
    pub started_at_unix_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_wait: Option<ClientToolWait>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    pub input_bytes: usize,
    pub output_bytes: usize,
    /// UTF-8 byte length of the gateway-forwarded output when spilled or rewritten.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forwarded_output_bytes: Option<usize>,
    pub input_tokens_est: u64,
    pub output_tokens_est: u64,
    pub input_preview: String,
    pub output_preview: String,
}

/// Output block of a recorded tool call.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolOutputBlock {
    Text {
        bytes: usize,
        text: String,
    },
    Image {
        mime_type: String,
        base64_bytes: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<u32>,
        /// Bounded base64 preview; absent on older records or images over the preview cap.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        data: Option<String>,
    },
}

/// Predicate for `#[serde(skip_serializing_if = "is_false")]` on boolean flags.
pub(super) const fn is_false(value: &bool) -> bool {
    !*value
}

/// Full record served by `GET /api/telemetry/tool-calls/{call_id}`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct ToolCallDetail {
    #[serde(flatten)]
    pub record: ToolCallRecord,
    /// Arguments exactly as the model emitted them on the wire tool.
    pub wire_arguments: String,
    /// Arguments forwarded to the client tool after unwrapping or repair (`None` when unchanged).
    #[serde(default)]
    pub client_arguments: Option<String>,
    #[serde(default)]
    pub output_blocks: Vec<ToolOutputBlock>,
    /// Output text actually handed back to the model when the gateway spilled or annotated the
    /// client tool result (`None` when forwarded unchanged after basic control-noise scrubbing).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forwarded_output: Option<String>,
    /// The per-field byte cap clipped the stored input.
    #[serde(default)]
    pub input_truncated: bool,
    /// The per-field byte cap clipped the stored output.
    #[serde(default)]
    pub output_truncated: bool,
    /// The per-field byte cap clipped [`Self::forwarded_output`].
    #[serde(default, skip_serializing_if = "is_false")]
    pub forwarded_output_truncated: bool,
}

/// Ring-buffer status carried on the snapshot as `tool_call_telemetry`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct ToolCallTelemetrySummary {
    /// Identifies the buffer (one per gateway process): revisions and `seq` start over when it
    /// changes, so clients holding older records must refetch everything.
    #[serde(default)]
    pub store_id: String,
    /// Bumped on every insert, completion, or eviction.
    #[serde(default)]
    pub revision: u64,
    /// `seq` of the oldest retained record (equal to the next `seq` when empty).
    #[serde(default)]
    pub oldest_seq: u64,
    #[serde(default)]
    pub max_records: usize,
    /// Per-field cap applied to stored arguments and output text.
    #[serde(default)]
    pub max_field_bytes: usize,
    #[serde(default)]
    pub max_total_bytes: usize,
    #[serde(default)]
    pub stored_records: usize,
    #[serde(default)]
    pub stored_bytes: usize,
    #[serde(default)]
    pub total_recorded: u64,
    #[serde(default)]
    pub total_evicted: u64,
    /// Number of failed tool-call records currently retained in `tool-failures.jsonl`.
    #[serde(default)]
    pub persisted_failures: usize,
    /// Most frequent normalized failure signatures across retained ledger entries.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub top_failure_patterns: Vec<ToolFailurePattern>,
}

/// Aggregated recurring tool-call failure signature from `tool-failures.jsonl`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct ToolFailurePattern {
    /// Stable normalized key (`<tool>:<error_kind>:<signature>`).
    pub fingerprint: String,
    /// Client or wire tool name (`exec`, `apply_patch`, `exec_command`, ...).
    pub tool_name: String,
    #[serde(default)]
    pub error_kind: ToolCallErrorKind,
    /// Human-readable normalized failure signature with paths, ids, and line numbers masked.
    pub signature: String,
    /// Total occurrences retained in the ledger.
    pub count: u64,
    /// Unix timestamp (ms) of the most recent occurrence.
    pub last_seen_unix_ms: u64,
    /// `call_id` of the most recent occurrence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_call_id: Option<String>,
}

/// Response served by `GET /api/telemetry/tool-calls[?since=<revision>]`.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct ToolCallsResponse {
    pub summary: ToolCallTelemetrySummary,
    /// Records changed after `since` (all retained records when `since` is absent), oldest first.
    pub records: Vec<ToolCallRecord>,
}

// ============================================================================
// Session tool catalog (`/api/telemetry/sessions/{session_id}/tool-catalog`)
// ============================================================================

/// Where a declared client tool ended up after 3-tier virtualization.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CatalogToolTier {
    /// Tier-0 CodeMode orchestrator mounted on `lg`.
    Orchestrator,
    /// Tier-1 one-to-one direct tool.
    Direct,
    /// Folded into the orchestrator contract (e.g. Oh My Pi `<eval_session_tools>`).
    FoldedIntoOrchestrator,
    /// Tier-2 action folded behind an `mcp_lg_ns__*` hub.
    NamespaceHubAction,
    /// Promoted back to a direct tool by slack-slot backfill.
    SlackBackfill,
    /// Reachable only through the 0-RTT search index and `mcp_lg_call_client_tool`.
    SearchIndexOnly,
    #[serde(other)]
    Unknown,
}

/// Role of a tool mounted on the `lg` loopback MCP server.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CatalogWireRole {
    Orchestrator,
    Direct,
    NamespaceHub,
    SlackBackfill,
    /// Gateway-provided tool (`search_client_tools`, `call_client_tool`, `read_context_spill`).
    Gateway,
    #[serde(other)]
    Unknown,
}

/// One client tool as declared by the caller and as mounted for the model.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct CatalogToolEntry {
    pub client_name: String,
    pub tier: CatalogToolTier,
    /// Wire tool (`mcp_lg_*` without prefix) that serves this client tool.
    #[serde(default)]
    pub wire_name: Option<String>,
    /// `function` or `custom`.
    pub client_kind: String,
    #[serde(default)]
    pub client_description: Option<String>,
    /// JSON Schema or custom grammar exactly as the client declared it.
    #[serde(default)]
    pub client_schema: Option<String>,
    pub client_bytes: usize,
    /// Description mounted on `lg` (`None` when the tool is not mounted directly).
    #[serde(default)]
    pub wire_description: Option<String>,
    #[serde(default)]
    pub wire_schema: Option<String>,
    /// Wire bytes attributable to this tool (hub bytes are split across its actions).
    pub wire_bytes: usize,
    /// TypeScript declaration indexed for 0-RTT search (Codex `code_mode_host` declarations).
    #[serde(default)]
    pub ts_signature: Option<String>,
}

/// One tool mounted on the `lg` loopback MCP server.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct CatalogWireTool {
    /// MCP-local name (the model sees `mcp_lg_<wire_name>`).
    pub wire_name: String,
    pub role: CatalogWireRole,
    #[serde(default)]
    pub description: Option<String>,
    pub input_schema: String,
    pub bytes: usize,
    /// Client tools folded behind this wire tool (hub actions or orchestrator-folded tools).
    #[serde(default)]
    pub folded_actions: Vec<String>,
}
