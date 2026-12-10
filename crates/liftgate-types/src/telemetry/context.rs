use super::*;

/// Category of context bytes shown in the session composition bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextSegmentKey {
    WireTools,
    BridgeRules,
    OrchestratorContract,
    ClientToolsUpdate,
    DeveloperInstructions,
    UserText,
    AssistantText,
    Reasoning,
    ToolCalls,
    ToolResults,
    Images,
    #[serde(other)]
    Unknown,
}

/// Bytes and estimated tokens of one context category.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct ContextSegment {
    pub key: ContextSegmentKey,
    pub bytes: usize,
    pub tokens_est: u64,
}

/// Response served by `GET /api/telemetry/sessions/{session_id}/tool-catalog`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct SessionToolCatalog {
    pub session_id: String,
    pub harness_profile: String,
    #[serde(default)]
    pub orchestrator_mode: Option<String>,
    pub is_passthrough: bool,
    pub model_id: String,
    /// When the context composition was sampled (`0` before the first completed turn).
    #[serde(default)]
    pub captured_at_unix_ms: u64,
    pub wire_budget_bytes: usize,
    pub eager_tool_budget: usize,
    /// Bytes of the tool list as the client declared it (never sent upstream verbatim).
    pub client_tools_bytes: usize,
    /// Context composition of the session's latest completed turn.
    pub segments: Vec<ContextSegment>,
    pub wire_tools: Vec<CatalogWireTool>,
    pub tools: Vec<CatalogToolEntry>,
    /// `<api_gateway_bridge_rules>` sent in `_meta.antigravity.systemPrompt.append` at `session/new`.
    #[serde(default)]
    pub bridge_rules_prompt: Option<String>,
    /// The CodeMode orchestrator contract embedded in the bridge rules.
    #[serde(default)]
    pub orchestrator_contract_prompt: Option<String>,
    pub search_index_entries: usize,
}

// ============================================================================
// Opt-in full-context capture (`/api/telemetry/context-captures`)
// ============================================================================

/// Full-context capture status carried on the snapshot as `context_capture`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct ContextCaptureSummary {
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub enabled: bool,
    /// Failed turns are captured with their request and tool calls even when `enabled` is off.
    #[serde(default)]
    pub capture_failures: bool,
    #[serde(default)]
    pub max_records: usize,
    #[serde(default)]
    pub max_total_bytes: u64,
    #[serde(default)]
    pub stored_records: usize,
    #[serde(default)]
    pub stored_bytes: u64,
    /// Completed turns left uncaptured because earlier captures were still being written
    /// (reset when captures are cleared).
    #[serde(default)]
    pub skipped_records: u64,
    #[serde(default)]
    pub capture_dir: Option<String>,
}

/// Index row describing one captured turn.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct ContextCaptureRecord {
    pub task_id: String,
    pub recorded_at_unix_ms: u64,
    #[serde(default = "default_provider_id_string")]
    pub provider_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub optimization_mode: Option<OptimizationMode>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub harness_profile: Option<String>,
    pub resolved_model: String,
    #[serde(default)]
    pub session_turn_index: u64,
    #[serde(default)]
    pub cache_hit_rate_bps: Option<u16>,
    #[serde(default)]
    pub total_prompt_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub message_count: usize,
    #[serde(default)]
    pub delta_message_count: usize,
    /// Serialized payload size on disk.
    #[serde(default)]
    pub payload_bytes: u64,
    #[serde(default)]
    pub prompt_preview: String,
    /// Places where the gateway changed the harness's context before forwarding it
    /// ([`FullContextPayload::rewrites`]); `None` on captures written before rewrite tracking.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rewrite_count: Option<usize>,
    /// Subset of [`Self::rewrite_count`] that spilled an oversized client tool result; omitted
    /// when zero or on captures written before spill indexing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spill_count: Option<usize>,
    /// Bounded error preview; present only when the turn failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Errored or preflight-rejected tool calls kept with a turn that otherwise completed;
    /// such turns are saved like failures while full capture is off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_error_count: Option<usize>,
    /// Size of a request body the gateway could not parse or normalize; its payload keeps the
    /// body verbatim ([`FullContextPayload::raw_request`]) instead of messages and tools.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_request_bytes: Option<u64>,
}

/// Why the gateway changed a piece of harness context before forwarding it upstream.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextRewriteKind {
    /// A harness system / developer prompt replaced by its distilled ACP-aligned contract.
    PromptDistilled,
    /// A harness developer item dropped as redundant harness-internal boilerplate.
    PromptDropped,
    /// A client tool result cleaned (billing noise, terminal control sequences) or annotated with
    /// a gateway recovery hint before being handed back to the model.
    ToolResultSanitized,
    /// A client tool result exceeded the inline byte limit; the model received a head/tail excerpt
    /// plus a local spill file reference.
    ToolResultSpilled,
    /// Unrecognized rewrite kind written by a newer gateway version.
    #[serde(other)]
    Unknown,
}

/// One gateway change to the harness context: what the harness sent and what went upstream.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct ContextRewrite {
    pub kind: ContextRewriteKind,
    /// Index into [`LowCacheFullRequestPayload::messages`] of the rewritten message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_index: Option<usize>,
    /// Index of the rewritten part inside that message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_index: Option<usize>,
    /// Wire slot of a rewritten prompt: `primary_base`, `anthropic_system`, or `developer_item`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<String>,
    /// Call answered by a rewritten tool result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    /// Size of the harness's original text before any capture cap.
    pub original_bytes: usize,
    /// Size of the forwarded text before any capture cap (`0` when dropped).
    pub rewritten_bytes: usize,
    pub original: String,
    /// Forwarded text; `None` when the gateway dropped the part entirely.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rewritten: Option<String>,
    /// `true` when `original` or `rewritten` was clipped to the capture safety budget.
    #[serde(default, skip_serializing_if = "is_false")]
    pub truncated: bool,
}

/// Response served by `GET /api/telemetry/context-captures` (newest first).
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct ContextCapturesResponse {
    pub summary: ContextCaptureSummary,
    pub records: Vec<ContextCaptureRecord>,
}

/// Stage-3 wire delivery summary enabling 3-stage comparison:
/// `Raw Harness Input -> Gateway Provider-Aware Optimization -> Final Upstream Provider Wire`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct UpstreamWireSummary {
    pub provider_id: String,
    pub driver: ProviderDriverKind,
    pub wire_protocol: UpstreamWireProtocol,
    pub optimization_mode: OptimizationMode,
    /// `true` when ingress and upstream share the same native wire format (e.g. Codex -> OpenAI Responses).
    pub isomorphic_wire: bool,
    pub raw_system_bytes: usize,
    pub forwarded_system_bytes: usize,
    pub raw_tool_count: usize,
    pub raw_tool_bytes: usize,
    pub forwarded_tool_count: usize,
    pub forwarded_tool_bytes: usize,
    pub spill_enabled: bool,
    pub cache_breakpoints_aligned: usize,
    pub zero_rtt_continuations: usize,
}

const fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// How a stateful CLI provider's own built-in host system prompt interacts with the gateway's
/// forwarded instructions on the session wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HostSystemPromptDisposition {
    /// Provider CLI retains its built-in host system prompt and internal tool declarations at the
    /// front and appends the gateway's session instructions after it (`agy acp`
    /// `_meta.antigravity.systemPrompt.append`).
    RetainedWithAppend,
    /// Provider CLI retains model base instructions, disables host environment/permissions/skills
    /// prompt injectors via session config, and applies the gateway's combined developer
    /// instructions (`codex app-server` `thread/start.developerInstructions`).
    BaseRetainedContextSuppressed,
    /// Provider CLI's default host system prompt is replaced by the gateway's combined system
    /// instructions (`grok agent stdio` `_meta.systemPromptOverride`).
    OverriddenByGateway,
    /// Provider CLI retains its default host system prompt with no session-level override.
    RetainedUnmodified,
    #[serde(other)]
    Unknown,
}

/// Observability record describing a stateful provider CLI's own host system prompt surface,
/// which host blocks/tools the gateway suppressed or neutralized, and the exact session-level
/// prompt payload active on the turn.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct ProviderHostPromptTrace {
    pub driver: ProviderDriverKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_version: Option<String>,
    pub disposition: HostSystemPromptDisposition,
    /// `true` only when the provider's own built-in host prompt text is echoed on the wire
    /// (`false` for stateful CLIs that assemble their internal prompt inside the child process).
    #[serde(default)]
    pub host_prompt_text_observable: bool,
    /// `true` when this turn reused an already-initialized stateful session whose session-level
    /// prompt was bound on turn 1 and remains active in provider memory.
    #[serde(default)]
    pub session_reused: bool,
    /// Exact JSON-RPC method and field where the gateway delivered its session prompt.
    pub session_wire_field: String,
    /// Known built-in host prompt sections and internal host tool surfaces owned by the provider CLI.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub host_components: Vec<String>,
    /// Host prompt blocks, session config flags, or internal host tools disabled, overridden, or
    /// neutralized by the gateway.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub suppressed_or_neutralized: Vec<String>,
    /// Complete combined system/append prompt payload active on the stateful session (bounded).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_system_prompt: Option<String>,
    /// UTF-8 byte length of `effective_system_prompt` before any capture bounding.
    #[serde(default)]
    pub effective_system_bytes: usize,
    /// Per-turn prompt text sent on `turn/start` or `session/prompt` for non-`agy` stateful
    /// dialects (`codex-app-server` / `grok-acp`), bounded to capture limits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outbound_turn_prompt: Option<String>,
    /// UTF-8 byte length of `outbound_turn_prompt` before any capture bounding.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub outbound_turn_prompt_bytes: usize,
}

/// On-disk payload of one captured turn.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct FullContextPayload {
    #[serde(flatten)]
    pub request: LowCacheFullRequestPayload,
    /// Three-stage pipeline delivery summary (`None` on captures written before multi-provider support).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_wire: Option<UpstreamWireSummary>,
    /// Stateful CLI provider's own host system-prompt behavior and active session prompt trace
    /// (`None` for stateless Platform HTTP turns or captures written before host-prompt tracing).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_host_prompt: Option<ProviderHostPromptTrace>,
    /// Reasoning the model produced during this turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assistant_reasoning: Option<String>,
    /// Complete text output of this turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assistant_output: Option<String>,
    /// Reasoning beyond the per-field capture cap was dropped.
    #[serde(default)]
    pub assistant_reasoning_truncated: bool,
    /// Output beyond the per-field capture cap was dropped.
    #[serde(default)]
    pub assistant_output_truncated: bool,
    /// Every place the gateway changed the harness context before forwarding it, in message order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rewrites: Vec<ContextRewrite>,
    /// Tool definitions exactly as the gateway sent them upstream (`[]` on older captures).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forwarded_tools: Vec<CapturedForwardedTool>,
    /// System / developer blocks the gateway added on top of the harness prompt.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub injected_system: Vec<CapturedInjectedBlock>,
    /// Error that ended the turn (bounded); `None` for completed turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Tool calls emitted in this turn plus those whose results arrived with its request
    /// (kept on failed turns so the exchange that broke can be replayed).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCallDetail>,
    /// Request body exactly as received (bounded; `payload_truncated` marks a cut), kept only
    /// when the gateway could not parse or normalize it, so `messages` and the tool lists are
    /// empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_request: Option<String>,
}

/// One tool definition the gateway forwarded upstream for a captured turn.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct CapturedForwardedTool {
    /// Name the model sees on the upstream wire.
    pub name: String,
    pub role: CatalogWireRole,
    #[serde(default)]
    pub kind: ForwardedToolKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Serialized JSON Schema sent upstream, or the custom grammar for a freeform tool.
    pub input_schema: String,
    /// Name + description + schema bytes before capture bounding.
    pub bytes: usize,
    /// Client tools this definition serves (empty for gateway-only tools).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub serves: Vec<String>,
}

/// Wire shape of a forwarded tool definition.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ForwardedToolKind {
    /// JSON Schema function tool.
    #[default]
    Function,
    /// Freeform custom tool (OpenAI Responses `custom`), described by its grammar.
    Custom,
    #[serde(other)]
    Unknown,
}

/// Origin of a system block the gateway injected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InjectedBlockKind {
    /// `<api_gateway_bridge_rules>` or the MCP bridge contract.
    BridgeRules,
    /// `<web_tools>` guidance.
    WebTools,
    /// Reversible `lg_*` alias note for reserved Codex tool names.
    ToolAliases,
    /// MCP `initialize.result.instructions` delivered by the loopback `# lg` MCP server into the
    /// ACP host's `<mcp_servers>` prompt section.
    McpServerInstructions,
    /// `<compaction_directive>` injected on warm context-compaction turns.
    CompactionDirective,
    #[serde(other)]
    Unknown,
}

/// One system block the gateway added before forwarding the turn.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct CapturedInjectedBlock {
    pub kind: InjectedBlockKind,
    pub text: String,
    /// Byte length before capture bounding.
    pub bytes: usize,
}

/// Response served by `GET /api/telemetry/context-captures/{task_id}`.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ContextCaptureDetailResponse {
    pub record: ContextCaptureRecord,
    pub payload: FullContextPayload,
}
