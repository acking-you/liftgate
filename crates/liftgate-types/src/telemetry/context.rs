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
    /// Completed turns skipped when the write queue was full or one payload exceeded the disk limit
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
    /// Bytes of the caller's `<developer_instructions>` system slots in the messages this turn
    /// sent upstream (a warm `agy` session is sent only the messages that are new to it).
    pub raw_system_bytes: usize,
    /// System bytes the upstream received this turn: those slots as the gateway rendered them,
    /// plus the instructions it added. An instruction a warm `agy` session already holds (its
    /// `systemPrompt.append`, the `lg` server's instructions) counts only on the turn that sends
    /// it; [`ProviderHostPromptTrace`] keeps the session prompt in effect.
    pub forwarded_system_bytes: usize,
    pub raw_tool_count: usize,
    pub raw_tool_bytes: usize,
    pub forwarded_tool_count: usize,
    pub forwarded_tool_bytes: usize,
    pub spill_enabled: bool,
    pub cache_breakpoints_aligned: usize,
    pub zero_rtt_continuations: usize,
}

/// How a stateful CLI provider's own built-in host system prompt meets the instructions the
/// gateway sends it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HostSystemPromptDisposition {
    /// The CLI keeps its own host prompt and tools and appends the gateway's session instructions
    /// (`agy acp` `_meta.antigravity.systemPrompt.append`).
    RetainedWithAppend,
    /// The CLI keeps the model's base instructions, the gateway turns its environment, permissions
    /// and skills context off and sends its own as developer instructions (`codex app-server`
    /// `thread/start.developerInstructions`).
    BaseRetainedContextSuppressed,
    /// The gateway's instructions replace the CLI's default host prompt (`grok agent stdio`
    /// `_meta.systemPromptOverride`).
    OverriddenByGateway,
    /// The CLI keeps its default host prompt; a session prompt, if any, opens the first turn
    /// instead (an ACP CLI that ignores `_meta.systemPromptOverride`).
    RetainedUnmodified,
    #[serde(other)]
    Unknown,
}

/// A stateful CLI provider's own host prompt as one turn met it: what the CLI brings, what the
/// gateway turned off or forbade, and the session prompt in effect.
///
/// The CLI assembles its host prompt inside the child process, so its text is never seen; the
/// lists name the parts the gateway knows of.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct ProviderHostPromptTrace {
    pub driver: ProviderDriverKind,
    /// Agent name and version the CLI reported (`agy acp` `initialize.agentInfo`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_version: Option<String>,
    pub disposition: HostSystemPromptDisposition,
    /// `true` when the turn reused a session whose prompt was sent when it started.
    #[serde(default)]
    pub session_reused: bool,
    /// JSON-RPC method and field that carried the session prompt.
    #[serde(default)]
    pub session_wire_field: String,
    /// Host prompt sections and built-in tools the CLI brings.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub host_components: Vec<String>,
    /// Host context, features and tools the gateway turned off, replaced or forbade.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub suppressed_or_neutralized: Vec<String>,
    /// The session prompt in effect, clipped to the capture budget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_system_prompt: Option<String>,
    /// Size of `effective_system_prompt` before any clipping.
    #[serde(default)]
    pub effective_system_bytes: usize,
}

/// On-disk payload of one captured turn.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct FullContextPayload {
    #[serde(flatten)]
    pub request: LowCacheFullRequestPayload,
    /// Three-stage pipeline delivery summary (`None` on captures written before multi-provider support).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_wire: Option<UpstreamWireSummary>,
    /// How a stateful CLI's own host prompt met this turn (`None` on stateless HTTP turns and
    /// captures written before it was traced).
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
    /// The loopback `lg` MCP server's `initialize` instructions, which the ACP host shows in its
    /// `<mcp_servers>` prompt section.
    McpServerInstructions,
    /// A separate text item alongside the result of a long Codex workspace step.
    ProgressReminder,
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

/// Built-in catalog templates for comparison only. Neither is evidence of a
/// rewrite on this turn. The captured request and its rewrites are authoritative.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PromptTemplateReference {
    pub previous: Cow<'static, str>,
    pub current: Cow<'static, str>,
}

/// Response served by `GET /api/telemetry/context-captures/{task_id}`.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ContextCaptureDetailResponse {
    pub record: ContextCaptureRecord,
    pub payload: FullContextPayload,
    /// Added when reading a capture, never stored in it or in routing traces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_reference: Option<PromptTemplateReference>,
}

/// One budget decision. Never carries payloads, caller-provided names, paths or tool arguments.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpillEvent {
    pub kind: SpillKind,
    pub reason: SpillReason,
    pub storage: SpillStorage,
    pub original_bytes: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_bytes: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline_bytes: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history: Option<HistoryRange>,
}

/// Inclusive, one-based conversation positions, excluding the system prompt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryRange {
    pub scope: HistoryScope,
    pub first: usize,
    pub last: usize,
    pub message_limit: usize,
    /// First message kept whole. None when even the newest one needed an excerpt.
    pub inline_from: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoryScope {
    ColdReplay,
    WarmDelta,
    ToolReply,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpillKind {
    History,
    ToolResult,
    ToolCatalog,
    Instructions,
    Context,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpillReason {
    ByteLimit,
    MessageLimit,
    BothLimits,
    PromptBudget,
    ArchiveBudget,
    SchemaBudget,
    InstructionsBudget,
    ToolResultBudget,
    InstructionExamples,
    CatalogCompaction,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpillStorage {
    Created,
    Reused,
    Failed,
    Memory,
    #[serde(other)]
    Unknown,
}

impl SpillEvent {
    /// Normalize the ACP prompt planner's internal labels before they reach a trace.
    #[must_use]
    pub fn context(label: &str, original_bytes: usize) -> Self {
        let (kind, reason) = if matches!(
            label,
            "archival turn"
                | "archival conversation history"
                | "omitted archival turns"
                | "archival message text"
                | "archival tool call arguments"
        ) {
            (SpillKind::History, SpillReason::ArchiveBudget)
        } else if label == "archival tool output" {
            // Keep the tool-result reader and storage path. Only the historical
            // prompt budget triggered this spill, not a live MCP reply.
            (SpillKind::ToolResult, SpillReason::ArchiveBudget)
        } else if label == "client tools catalog" {
            (SpillKind::ToolCatalog, SpillReason::CatalogCompaction)
        } else if label.ends_with("instructions") && !label.starts_with("tool_result:") {
            (SpillKind::Instructions, SpillReason::InstructionsBudget)
        } else if label.contains("output") || label.contains("result") {
            (SpillKind::ToolResult, SpillReason::ToolResultBudget)
        } else if label.contains("tool") || label.contains("schema") || label.contains("catalog") {
            (SpillKind::ToolCatalog, SpillReason::SchemaBudget)
        } else {
            (SpillKind::Context, SpillReason::PromptBudget)
        };
        Self {
            kind,
            reason,
            storage: SpillStorage::Failed,
            original_bytes,
            budget_bytes: None,
            inline_bytes: None,
            history: None,
        }
    }
}
