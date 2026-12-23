//! Monomorphized 3-tier MCP virtualization planner with slack-slot backfill.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use liftgate_types::{
    canonical::{CanonicalToolKind, CanonicalToolSpec},
    session_key::{
        ClaudeFileTools, CodexExecTools, McpOrchestratorContract, TruncationSpillSink,
        compact_mcp_tool_description,
    },
    telemetry::SessionMcpSummary,
};
use serde_json::{Value, json};

use crate::{
    CALL_CLIENT_TOOL_MCP_NAME, NAMESPACE_HUB_MCP_PREFIX, READ_CONTEXT_SPILL_MCP_NAME,
    SEARCH_CLIENT_TOOLS_MCP_NAME,
    budget::{VirtualizationTargetMode, VirtualizerBudget},
    profile::{
        DetectedHarness, HarnessToolProfile, ProtocolHint, ToolPlacement, V4aPatchContract,
        detect_harness,
    },
    profiles::{
        ClaudeCodeToolProfile, CodexToolProfile, DshToolProfile, GenericToolProfile,
        OmpToolProfile, OpenCodeToolProfile, PiToolProfile,
    },
    router::McpRoutingTable,
    schema::{
        ExtractedSchemaMeta, McpBridgedTool, McpWireTool, code_mode_exec_input_schema,
        estimate_wire_tool_bytes, extract_schema_metadata, normalize_mcp_object_schema,
        read_context_spill_input_schema, sanitize_mcp_tool_name,
    },
};

/// Gateway-managed per-session tool capabilities mounted alongside client tools on `lg`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct McpSessionOptions {
    pub enable_context_spill_reader: bool,
}

/// Extended planner configuration supporting both loopback MCP (`mcp_lg_*`) and native HTTP APIs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VirtualizerPlanConfig {
    pub session: McpSessionOptions,
    pub target_mode: VirtualizationTargetMode,
    pub budget_override: Option<VirtualizerBudget>,
    /// When `true` (e.g. `passthrough` or `tool_virtualization = false`), skip hub/dispatch virtualization
    /// and preserve raw tool descriptions verbatim up to the transport slot ceiling.
    pub disable_virtualization: bool,
    /// Enable schema discovery and local validation for lazy MCP tools even
    /// when hub/dispatcher virtualization is off. Disabled for raw passthrough.
    pub enable_lazy_schemas: bool,
    /// When `true` (e.g. `passthrough` or `code_mode_enhancements = false`), skip Code Mode orchestrator
    /// schema synthesis, subordinate folding, and V8 JS normalization.
    pub disable_code_mode_enhancements: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum OwnedOrchestratorContract {
    CodexExec {
        mcp_name: String,
        tools: CodexExecTools,
        has_thread_tools: bool,
        nested_image_tool: Option<&'static str>,
    },
    ClaudeBashFirst {
        bash_mcp_name: String,
        file_tools: ClaudeFileTools,
    },
    ClaudeCodeRepl {
        mcp_name: String,
    },
    OpenCodeExecute {
        mcp_name: String,
        full_code_mode: bool,
    },
    OmpPolyglotEval {
        mcp_name: String,
        elided_subordinate_tools: bool,
    },
    PiCodemode {
        mcp_name: String,
        only_mode: bool,
    },
    DshRunCode {
        repl: bool,
        mcp_name: String,
    },
}

impl OwnedOrchestratorContract {
    fn from_borrowed(contract: McpOrchestratorContract<'_>) -> Self {
        match contract {
            McpOrchestratorContract::CodexExec {
                mcp_name,
                tools,
                has_thread_tools,
                nested_image_tool,
            } => Self::CodexExec {
                mcp_name: mcp_name.to_owned(),
                tools,
                has_thread_tools,
                nested_image_tool,
            },
            McpOrchestratorContract::ClaudeBashFirst {
                bash_mcp_name,
                file_tools,
            } => Self::ClaudeBashFirst {
                bash_mcp_name: bash_mcp_name.to_owned(),
                file_tools,
            },
            McpOrchestratorContract::ClaudeCodeRepl { mcp_name } => Self::ClaudeCodeRepl {
                mcp_name: mcp_name.to_owned(),
            },
            McpOrchestratorContract::OpenCodeExecute {
                mcp_name,
                full_code_mode,
            } => Self::OpenCodeExecute {
                mcp_name: mcp_name.to_owned(),
                full_code_mode,
            },
            McpOrchestratorContract::OmpPolyglotEval {
                mcp_name,
                elided_subordinate_tools,
            } => Self::OmpPolyglotEval {
                mcp_name: mcp_name.to_owned(),
                elided_subordinate_tools,
            },
            McpOrchestratorContract::PiCodemode {
                mcp_name,
                only_mode,
            } => Self::PiCodemode {
                mcp_name: mcp_name.to_owned(),
                only_mode,
            },
            McpOrchestratorContract::DshRunCode { mcp_name, repl } => Self::DshRunCode {
                repl,
                mcp_name: mcp_name.to_owned(),
            },
        }
    }

    fn as_borrowed(&self) -> McpOrchestratorContract<'_> {
        match self {
            Self::CodexExec {
                mcp_name,
                tools,
                has_thread_tools,
                nested_image_tool,
            } => McpOrchestratorContract::CodexExec {
                mcp_name,
                tools: *tools,
                has_thread_tools: *has_thread_tools,
                nested_image_tool: *nested_image_tool,
            },
            Self::ClaudeBashFirst {
                bash_mcp_name,
                file_tools,
            } => McpOrchestratorContract::ClaudeBashFirst {
                bash_mcp_name,
                file_tools: *file_tools,
            },
            Self::ClaudeCodeRepl { mcp_name } => {
                McpOrchestratorContract::ClaudeCodeRepl { mcp_name }
            }
            Self::OpenCodeExecute {
                mcp_name,
                full_code_mode,
            } => McpOrchestratorContract::OpenCodeExecute {
                mcp_name,
                full_code_mode: *full_code_mode,
            },
            Self::OmpPolyglotEval {
                mcp_name,
                elided_subordinate_tools,
            } => McpOrchestratorContract::OmpPolyglotEval {
                mcp_name,
                elided_subordinate_tools: *elided_subordinate_tools,
            },
            Self::PiCodemode {
                mcp_name,
                only_mode,
            } => McpOrchestratorContract::PiCodemode {
                mcp_name,
                only_mode: *only_mode,
            },
            Self::DshRunCode { mcp_name, repl } => McpOrchestratorContract::DshRunCode {
                mcp_name,
                repl: *repl,
            },
        }
    }
}

/// Partitioned client tool catalog ready for `session/new` registration and `McpSessionHandle`.
#[derive(Clone, Debug, Default)]
pub struct McpSessionCatalog {
    pub profile_id: &'static str,
    pub wire_tools: Arc<[McpWireTool]>,
    pub by_mcp_name: HashMap<String, McpBridgedTool>,
    /// `(client_name, mcp_name)` pairs in caller declaration order for `<api_gateway_bridge_rules>`.
    pub bridged_pairs: Vec<(String, String)>,
    /// `(hub_mcp_name, namespace_label, action_count)` summaries when namespace virtualization is active.
    pub virtualized_hubs: Vec<(String, String, usize)>,
    /// `true` when all eligible tools mounted 1:1 in zero-virtualization passthrough (`0` namespace hubs).
    pub is_passthrough: bool,
    /// Initial number of caller-declared tools partitioned into this session catalog.
    pub declared_tool_count: usize,
    /// Estimated total serialized wire bytes across `wire_tools`.
    pub wire_tool_bytes: usize,
    /// Whether `search_client_tools` and `call_client_tool` are mounted on `lg`.
    pub has_virtualized_dispatch: bool,
    /// Whether gateway-local `read_context_spill` (`mcp_lg_read_context_spill`) is mounted on `lg`.
    pub has_context_spill_reader: bool,
    /// Pure zero-IO routing and 0-RTT search table retained by `McpSessionHandle`.
    pub routing_table: Arc<McpRoutingTable>,
    orchestrator: Option<OwnedOrchestratorContract>,
}

impl McpSessionCatalog {
    /// A hub or a dynamically discovered tool has no directly callable alias.
    #[must_use]
    pub fn direct_name(&self, client: &str) -> Option<&str> {
        self.bridged_pairs
            .iter()
            .find_map(|(name, wire)| (name == client).then_some(wire.as_str()))
    }

    /// Exposes the same final catalog to the prompt as to MCP tools/list.
    #[must_use]
    pub fn prompt_spec(&self) -> liftgate_types::session_key::McpBridgePromptSpec<'_> {
        liftgate_types::session_key::McpBridgePromptSpec {
            is_codex: self.profile_id == CodexToolProfile::ID,
            wire_tools: &self.wire_tools,
            bridged_tools: &self.bridged_pairs,
            virtualized_hubs: &self.virtualized_hubs,
            has_virtualized_dispatch: self.has_virtualized_dispatch,
            has_context_spill_reader: self.has_context_spill_reader,
            orchestrator: self.orchestrator_contract(),
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.wire_tools.is_empty()
    }

    #[must_use]
    pub fn lookup(&self, mcp_name: &str) -> Option<&McpBridgedTool> {
        self.by_mcp_name.get(mcp_name)
    }

    /// Active Code Mode or compound-I/O orchestrator prompt contract for `<api_gateway_bridge_rules>`.
    #[must_use]
    pub fn orchestrator_contract(&self) -> Option<McpOrchestratorContract<'_>> {
        self.orchestrator
            .as_ref()
            .map(OwnedOrchestratorContract::as_borrowed)
    }

    /// Builds a wire-serializable [`SessionMcpSummary`] reflecting `declared_tools_len` on the session.
    #[must_use]
    pub fn telemetry_summary(&self, declared_tools_len: usize) -> SessionMcpSummary {
        let orchestrator_mode = self
            .orchestrator_contract()
            .map_or("direct", |c| c.mode_id());
        SessionMcpSummary {
            harness_profile: self.profile_id.to_owned(),
            orchestrator_mode: orchestrator_mode.to_owned(),
            is_passthrough: self.is_passthrough,
            declared_tools: declared_tools_len,
            eager_tools: self.wire_tools.len(),
            virtualized_hubs: self.virtualized_hubs.len(),
            wire_bytes: self.wire_tool_bytes,
        }
    }
}

/// Auto-detects the caller harness and partitions `client_tools` using static enum dispatch.
#[must_use]
pub fn partition_tools_for_mcp<S: TruncationSpillSink>(
    client_tools: &[CanonicalToolSpec],
    spill: &mut S,
) -> McpSessionCatalog {
    partition_tools_for_mcp_with_hint(ProtocolHint::Unknown, client_tools, spill)
}

/// Auto-detects the caller harness (guided by `hint`) and statically dispatches to its ZST profile.
#[must_use]
pub fn partition_tools_for_mcp_with_hint<S: TruncationSpillSink>(
    hint: ProtocolHint,
    client_tools: &[CanonicalToolSpec],
    spill: &mut S,
) -> McpSessionCatalog {
    partition_tools_for_mcp_session_with_options(
        hint,
        client_tools,
        McpSessionOptions::default(),
        spill,
    )
}

/// Auto-detects the caller harness and partitions `client_tools` with full [`McpSessionOptions`].
#[must_use]
pub fn partition_tools_for_mcp_session_with_options<S: TruncationSpillSink>(
    hint: ProtocolHint,
    client_tools: &[CanonicalToolSpec],
    options: McpSessionOptions,
    spill: &mut S,
) -> McpSessionCatalog {
    partition_tools_with_config(
        hint,
        client_tools,
        VirtualizerPlanConfig {
            session: options,
            target_mode: VirtualizationTargetMode::AcpLoopbackMcp,
            budget_override: None,
            disable_virtualization: false,
            enable_lazy_schemas: false,
            disable_code_mode_enhancements: false,
        },
        spill,
    )
}

/// Auto-detects the caller harness and partitions `client_tools` for a stateless native HTTP API.
#[must_use]
pub fn partition_tools_for_native_api<S: TruncationSpillSink>(
    hint: ProtocolHint,
    client_tools: &[CanonicalToolSpec],
    budget_override: Option<VirtualizerBudget>,
    spill: &mut S,
) -> McpSessionCatalog {
    partition_tools_with_config(
        hint,
        client_tools,
        VirtualizerPlanConfig {
            session: McpSessionOptions {
                enable_context_spill_reader: false,
            },
            target_mode: VirtualizationTargetMode::NativeApiTools,
            budget_override: Some(
                budget_override.unwrap_or(VirtualizerBudget::NATIVE_PLATFORM_API),
            ),
            disable_virtualization: false,
            enable_lazy_schemas: false,
            disable_code_mode_enhancements: false,
        },
        spill,
    )
}

/// Auto-detects the caller harness and partitions `client_tools` with [`VirtualizerPlanConfig`].
#[must_use]
pub fn partition_tools_with_config<S: TruncationSpillSink>(
    hint: ProtocolHint,
    client_tools: &[CanonicalToolSpec],
    config: VirtualizerPlanConfig,
    spill: &mut S,
) -> McpSessionCatalog {
    let harness = detect_harness(hint, client_tools);
    match harness {
        DetectedHarness::Codex => {
            plan_virtualization_with_config(CodexToolProfile, client_tools, config, spill)
        }
        DetectedHarness::ClaudeCode => {
            plan_virtualization_with_config(ClaudeCodeToolProfile, client_tools, config, spill)
        }
        DetectedHarness::OpenCode => {
            plan_virtualization_with_config(OpenCodeToolProfile, client_tools, config, spill)
        }
        DetectedHarness::Omp => {
            plan_virtualization_with_config(OmpToolProfile, client_tools, config, spill)
        }
        DetectedHarness::Pi => {
            plan_virtualization_with_config(PiToolProfile, client_tools, config, spill)
        }
        DetectedHarness::Dsh => {
            plan_virtualization_with_config(DshToolProfile, client_tools, config, spill)
        }
        DetectedHarness::Generic => {
            plan_virtualization_with_config(GenericToolProfile, client_tools, config, spill)
        }
    }
}

/// Partitions `client_tools` for an explicit [`DetectedHarness`] without `dyn` dispatch.
#[must_use]
pub fn partition_tools_for_harness<S: TruncationSpillSink>(
    harness: DetectedHarness,
    client_tools: &[CanonicalToolSpec],
    spill: &mut S,
) -> McpSessionCatalog {
    match harness {
        DetectedHarness::Codex => plan_virtualization(CodexToolProfile, client_tools, spill),
        DetectedHarness::ClaudeCode => {
            plan_virtualization(ClaudeCodeToolProfile, client_tools, spill)
        }
        DetectedHarness::OpenCode => plan_virtualization(OpenCodeToolProfile, client_tools, spill),
        DetectedHarness::Omp => plan_virtualization(OmpToolProfile, client_tools, spill),
        DetectedHarness::Pi => plan_virtualization(PiToolProfile, client_tools, spill),
        DetectedHarness::Dsh => plan_virtualization(DshToolProfile, client_tools, spill),
        DetectedHarness::Generic => plan_virtualization(GenericToolProfile, client_tools, spill),
    }
}

/// Monomorphized zero-cost 3-tier virtualization planner parameterized over `P: HarnessToolProfile`.
#[must_use]
pub fn plan_virtualization<P: HarnessToolProfile, S: TruncationSpillSink>(
    profile: P,
    client_tools: &[CanonicalToolSpec],
    spill: &mut S,
) -> McpSessionCatalog {
    plan_virtualization_with_session_options(
        profile,
        client_tools,
        McpSessionOptions::default(),
        spill,
    )
}

/// Monomorphized zero-cost 3-tier virtualization planner with full [`McpSessionOptions`].
#[must_use]
pub fn plan_virtualization_with_session_options<P: HarnessToolProfile, S: TruncationSpillSink>(
    profile: P,
    client_tools: &[CanonicalToolSpec],
    options: McpSessionOptions,
    spill: &mut S,
) -> McpSessionCatalog {
    plan_virtualization_with_config(
        profile,
        client_tools,
        VirtualizerPlanConfig {
            session: options,
            target_mode: VirtualizationTargetMode::AcpLoopbackMcp,
            budget_override: None,
            disable_virtualization: false,
            enable_lazy_schemas: false,
            disable_code_mode_enhancements: false,
        },
        spill,
    )
}

/// Monomorphized zero-cost 3-tier virtualization planner parameterized by [`VirtualizerPlanConfig`].
#[must_use]
pub fn plan_virtualization_with_config<P: HarnessToolProfile, S: TruncationSpillSink>(
    profile: P,
    client_tools: &[CanonicalToolSpec],
    config: VirtualizerPlanConfig,
    spill: &mut S,
) -> McpSessionCatalog {
    assert_eq!(
        std::mem::size_of::<P>(),
        0,
        "HarnessToolProfile implementations must be zero-sized unit structs"
    );
    let options = config.session;
    let target_mode = config.target_mode;
    let budget = config.budget_override.unwrap_or(match target_mode {
        VirtualizationTargetMode::AcpLoopbackMcp | VirtualizationTargetMode::AgyAcp => P::BUDGET,
        VirtualizationTargetMode::NativeApiTools => VirtualizerBudget::NATIVE_PLATFORM_API,
    });
    budget.assert_valid_for_mode(target_mode);

    #[derive(Clone, Debug)]
    enum CandidateKind {
        Orchestrator,
        CoreDirect { rank: u8 },
        Namespaced { namespace: String, action: String },
        Standalone { backfill_rank: u8 },
        FoldedIntoOrchestrator,
    }

    struct EligibleCandidate {
        orig_idx: usize,
        kind: CandidateKind,
        is_orchestrator: bool,
        is_custom: bool,
        unwrap_custom_key: Option<&'static str>,
        v4a_patch: Option<V4aPatchContract>,
        description: Option<String>,
        input_schema: Value,
        parameters_json: Option<String>,
        schema_meta: ExtractedSchemaMeta,
        est_wire_bytes: usize,
    }

    let prepass = profile.build_prepass(client_tools);
    let mut eligible: Vec<EligibleCandidate> = Vec::with_capacity(client_tools.len());

    for (orig_idx, spec) in client_tools.iter().enumerate() {
        let placement = if spec.name == liftgate_types::openai::HOSTED_IMAGE_TOOL
            || liftgate_types::canonical::is_liftgate_image_tool(&spec.name)
        {
            ToolPlacement::CoreDirect { rank: 7 }
        } else {
            profile.classify_tool(spec, &prepass)
        };
        let v4a_patch = if config.disable_virtualization && config.disable_code_mode_enhancements {
            None
        } else {
            profile.v4a_patch_contract(spec)
        };
        let mut command_batch = None;
        let (schema_val, is_custom, unwrap_custom_key, parameters_json) = match &spec.kind {
            CanonicalToolKind::Custom { .. } => {
                let (unwrap_key, schema_val) = match &placement {
                    ToolPlacement::Orchestrator {
                        custom_unwrap_key: Some(key),
                    } if !config.disable_code_mode_enhancements => {
                        if P::ID == CodexToolProfile::ID && target_mode.is_loopback() {
                            command_batch =
                                crate::profiles::CommandBatch::detect(spec, client_tools);
                        }
                        let schema = command_batch.map_or_else(
                            code_mode_exec_input_schema,
                            crate::profiles::CommandBatch::schema,
                        );
                        (*key, schema)
                    }
                    ToolPlacement::Orchestrator { .. }
                    | ToolPlacement::CoreDirect { .. }
                    | ToolPlacement::Namespaced { .. }
                    | ToolPlacement::Standalone { .. }
                    | ToolPlacement::FoldedIntoOrchestrator => profile.custom_tool_mcp_bridge(spec),
                };
                (schema_val, true, Some(unwrap_key), None)
            }
            CanonicalToolKind::Function { parameters_json } => {
                let schema_val = normalize_mcp_object_schema(parameters_json);
                let raw_opt = (!parameters_json.trim().is_empty()).then(|| parameters_json.clone());
                (schema_val, false, None, raw_opt)
            }
        };

        // Disabling the gateway's guidance does not turn embedded tool
        // declarations into a redundant footer on a regular function.
        let declares_runtime = matches!(placement, ToolPlacement::Orchestrator { .. });
        let (cand_kind, is_orchestrator) = match placement {
            ToolPlacement::Orchestrator { .. } if !config.disable_code_mode_enhancements => {
                (CandidateKind::Orchestrator, true)
            }
            ToolPlacement::Orchestrator { .. } => (CandidateKind::CoreDirect { rank: 0 }, false),
            ToolPlacement::CoreDirect { rank } => (CandidateKind::CoreDirect { rank }, false),
            ToolPlacement::Namespaced { namespace, action } => (
                CandidateKind::Namespaced {
                    namespace: namespace.into_owned(),
                    action: action.into_owned(),
                },
                false,
            ),
            ToolPlacement::Standalone { backfill_rank } => {
                (CandidateKind::Standalone { backfill_rank }, false)
            }
            ToolPlacement::FoldedIntoOrchestrator if config.disable_code_mode_enhancements => {
                (CandidateKind::Standalone { backfill_rank: 50 }, false)
            }
            ToolPlacement::FoldedIntoOrchestrator => (CandidateKind::FoldedIntoOrchestrator, false),
        };

        let description = if config.disable_virtualization {
            spec.description.clone()
        } else {
            let max_desc = if declares_runtime {
                budget.max_orchestrator_desc_bytes
            } else {
                budget.max_standard_desc_bytes
            };
            let dehydrated_spec = if declares_runtime {
                None
            } else {
                spec.description.as_deref().and_then(|raw| {
                    let (prose, ts) = profile.dehydrate_description(raw, false);
                    ts.is_some().then(|| CanonicalToolSpec {
                        name: spec.name.clone(),
                        description: Some(prose.to_owned()),
                        kind: spec.kind.clone(),
                    })
                })
            };
            let effective_spec = dehydrated_spec.as_ref().unwrap_or(spec);
            let mut wire = compact_mcp_tool_description(effective_spec, max_desc, spill);
            if is_orchestrator && let Some(desc) = &mut wire {
                profile.compact_runtime_help(spec, desc);
                if let Some(batch) = command_batch
                    && desc.len() + batch.summary().len() <= max_desc
                {
                    desc.insert_str(0, batch.summary());
                }
            }
            wire
        };
        let schema_meta = extract_schema_metadata(parameters_json.as_deref());
        let est_wire_bytes =
            estimate_wire_tool_bytes(&spec.name, description.as_deref(), &schema_val);
        eligible.push(EligibleCandidate {
            orig_idx,
            kind: cand_kind,
            is_orchestrator,
            is_custom,
            unwrap_custom_key,
            v4a_patch,
            description,
            input_schema: schema_val,
            parameters_json,
            schema_meta,
            est_wire_bytes,
        });
    }

    let folded_indices: Vec<usize> = eligible
        .iter()
        .filter(|c| matches!(c.kind, CandidateKind::FoldedIntoOrchestrator))
        .map(|c| c.orig_idx)
        .collect();
    let has_folded_tools = !folded_indices.is_empty();
    if has_folded_tools {
        let folded_block =
            build_folded_orchestrator_tools_block(client_tools, &folded_indices, target_mode);
        if !folded_block.is_empty()
            && let Some(orch_cand) = eligible.iter_mut().find(|c| {
                c.is_orchestrator
                    && client_tools
                        .get(c.orig_idx)
                        .is_some_and(|spec| spec.name != "wait")
            })
        {
            let merged = match orch_cand.description.take() {
                Some(existing) if !existing.is_empty() => format!("{existing}\n\n{folded_block}"),
                _ => folded_block,
            };
            if merged.len() <= budget.max_orchestrator_desc_bytes {
                orch_cand.description = Some(merged);
            } else if let Some(spec) = client_tools.get(orch_cand.orig_idx) {
                let synthetic = CanonicalToolSpec {
                    name: spec.name.clone(),
                    description: Some(merged),
                    kind: spec.kind.clone(),
                };
                orch_cand.description = compact_mcp_tool_description(
                    &synthetic,
                    budget.max_orchestrator_desc_bytes,
                    spill,
                );
            }
            if let Some(spec) = client_tools.get(orch_cand.orig_idx) {
                orch_cand.est_wire_bytes = estimate_wire_tool_bytes(
                    &spec.name,
                    orch_cand.description.as_deref(),
                    &orch_cand.input_schema,
                );
            }
        }
    }

    let wire_eligible_count = eligible
        .iter()
        .filter(|c| !matches!(c.kind, CandidateKind::FoldedIntoOrchestrator))
        .count();
    let non_orch_wire_bytes: usize = eligible
        .iter()
        .filter(|c| !c.is_orchestrator && !matches!(c.kind, CandidateKind::FoldedIntoOrchestrator))
        .fold(0usize, |acc, c| acc.saturating_add(c.est_wire_bytes));
    let reserved_slots: usize =
        2usize.saturating_add(usize::from(options.enable_context_spill_reader));
    let passthrough_max_tools = budget
        .direct_passthrough_max_tools
        .min(budget.max_eager_tools.saturating_sub(reserved_slots));
    let should_virtualize = !config.disable_virtualization
        && (wire_eligible_count > passthrough_max_tools
            || non_orch_wire_bytes > budget.direct_passthrough_max_non_orchestrator_bytes);

    let mut used_mcp_names: HashSet<String> =
        HashSet::with_capacity(budget.max_eager_tools.saturating_add(4));
    used_mcp_names.insert(SEARCH_CLIENT_TOOLS_MCP_NAME.to_owned());
    used_mcp_names.insert(CALL_CLIENT_TOOL_MCP_NAME.to_owned());
    if options.enable_context_spill_reader {
        used_mcp_names.insert(READ_CONTEXT_SPILL_MCP_NAME.to_owned());
    }

    let mut wire_tools: Vec<McpWireTool> = Vec::with_capacity(budget.max_eager_tools);
    let mut by_mcp_name: HashMap<String, McpBridgedTool> = HashMap::new();
    let mut bridged_pairs: Vec<(String, String)> = Vec::new();
    let mut virtualized_hubs: Vec<(String, String, usize)> = Vec::new();
    let mut hub_names_by_namespace: HashMap<String, String> = HashMap::new();
    let mut orchestrator: Option<OwnedOrchestratorContract> = None;
    let call_tool_wire = build_call_client_tool_wire_tool();
    let search_tool_wire = build_search_client_tools_wire_tool(&budget);
    let spill_reader_wire = options
        .enable_context_spill_reader
        .then(build_read_context_spill_wire_tool);

    if !should_virtualize {
        // Nothing else can reach a tool that is left out here. Only agy drops the ones beyond.
        let direct_cap =
            if config.disable_virtualization && target_mode == VirtualizationTargetMode::AgyAcp {
                let aux_slots = usize::from(options.enable_context_spill_reader);
                budget.max_eager_tools.saturating_sub(aux_slots)
            } else {
                usize::MAX
            };
        for c in eligible {
            if wire_tools.len() >= direct_cap {
                break;
            }
            if matches!(c.kind, CandidateKind::FoldedIntoOrchestrator) {
                continue;
            }
            let Some(spec) = client_tools.get(c.orig_idx) else {
                continue;
            };
            let mcp_name = sanitize_mcp_tool_name(&spec.name, &mut used_mcp_names);
            if !config.disable_code_mode_enhancements
                && orchestrator.is_none()
                && let Some(contract) = profile.orchestrator_prompt_contract(
                    spec,
                    &mcp_name,
                    has_folded_tools,
                    client_tools,
                )
            {
                orchestrator = Some(OwnedOrchestratorContract::from_borrowed(contract));
            }
            wire_tools.push(McpWireTool {
                name: mcp_name.clone(),
                description: c.description,
                input_schema: c.input_schema,
            });
            by_mcp_name.insert(
                mcp_name.clone(),
                McpBridgedTool {
                    mcp_name: mcp_name.clone(),
                    client_name: spec.name.clone(),
                    is_custom: c.is_custom,
                    unwrap_custom_key: c.unwrap_custom_key,
                    v4a_patch: c.v4a_patch,
                    parameters_json: c.parameters_json,
                    non_nullable_required_fields: c.schema_meta.non_nullable_required_fields,
                    present_required_fields: c.schema_meta.present_required_fields,
                    declares_tool_summary: c.schema_meta.declares_tool_summary,
                    requires_string_intent_i: c.schema_meta.requires_string_intent_i,
                    requires_string_description: c.schema_meta.requires_string_description,
                    has_root_combinator: c.schema_meta.has_root_combinator,
                    parsed_schema: Default::default(),
                },
            );
            bridged_pairs.push((spec.name.clone(), mcp_name));
        }
        if let Some(sp_wire) = spill_reader_wire {
            wire_tools.push(sp_wire);
        }
        if !config.disable_virtualization && target_mode.is_loopback() {
            wire_tools.push(call_tool_wire);
            wire_tools.push(search_tool_wire);
        } else if config.enable_lazy_schemas
            && !bridged_pairs.is_empty()
            && wire_tools.len() < budget.max_eager_tools
        {
            // Never evict a caller tool for discovery. The prompt includes
            // compact optional-key hints when no lookup slot is available.
            wire_tools.push(search_tool_wire);
        }
    } else {
        let mut core_indices: Vec<(u8, u8, usize)> = eligible
            .iter()
            .enumerate()
            .filter_map(|(pos, c)| match c.kind {
                CandidateKind::Orchestrator => Some((0u8, 0u8, pos)),
                CandidateKind::CoreDirect { rank } => Some((1u8, rank, pos)),
                CandidateKind::Namespaced { .. }
                | CandidateKind::Standalone { .. }
                | CandidateKind::FoldedIntoOrchestrator => None,
            })
            .collect();
        core_indices.sort_by_key(|&(tier, rank, pos)| {
            (tier, rank, eligible.get(pos).map_or(0, |e| e.orig_idx))
        });
        let max_core = budget
            .max_direct_core_tools
            .min(budget.max_eager_tools.saturating_sub(reserved_slots));
        let selected_direct_set: HashSet<usize> = core_indices
            .into_iter()
            .take(max_core)
            .map(|(_, _, pos)| pos)
            .collect();

        struct PendingHub {
            namespace: String,
            actions: Vec<String>,
        }
        let mut hub_order: Vec<PendingHub> = Vec::new();
        let mut hub_idx_by_ns: HashMap<String, usize> = HashMap::new();
        let mut standalone_positions: Vec<(u8, usize, usize)> = Vec::new();

        for (pos, c) in eligible.iter().enumerate() {
            if selected_direct_set.contains(&pos) {
                continue;
            }
            match &c.kind {
                CandidateKind::Namespaced { namespace, action } => {
                    if let Some(&idx) = hub_idx_by_ns.get(namespace) {
                        if let Some(grp) = hub_order.get_mut(idx) {
                            grp.actions.push(action.clone());
                        }
                    } else {
                        let idx = hub_order.len();
                        hub_idx_by_ns.insert(namespace.clone(), idx);
                        hub_order.push(PendingHub {
                            namespace: namespace.clone(),
                            actions: vec![action.clone()],
                        });
                    }
                }
                CandidateKind::Standalone { backfill_rank } => {
                    standalone_positions.push((*backfill_rank, c.est_wire_bytes, pos));
                }
                CandidateKind::Orchestrator => {
                    standalone_positions.push((0, c.est_wire_bytes, pos));
                }
                CandidateKind::CoreDirect { rank } => {
                    standalone_positions.push((*rank, c.est_wire_bytes, pos));
                }
                CandidateKind::FoldedIntoOrchestrator => {}
            }
        }

        let core_slots = selected_direct_set.len();
        let max_hub_slots = budget
            .max_eager_tools
            .saturating_sub(core_slots.saturating_add(reserved_slots));
        if hub_order.len() > max_hub_slots {
            let mut indexed_hubs: Vec<(usize, PendingHub)> =
                hub_order.into_iter().enumerate().collect();
            indexed_hubs.sort_by(|a, b| {
                b.1.actions
                    .len()
                    .cmp(&a.1.actions.len())
                    .then(a.0.cmp(&b.0))
            });
            indexed_hubs.truncate(max_hub_slots);
            indexed_hubs.sort_by_key(|(orig_order, _)| *orig_order);
            hub_order = indexed_hubs.into_iter().map(|(_, grp)| grp).collect();
        }

        let mut reserved_dispatch_bytes = estimate_wire_tool_bytes(
            &call_tool_wire.name,
            call_tool_wire.description.as_deref(),
            &call_tool_wire.input_schema,
        )
        .saturating_add(estimate_wire_tool_bytes(
            &search_tool_wire.name,
            search_tool_wire.description.as_deref(),
            &search_tool_wire.input_schema,
        ));
        if let Some(ref sp_wire) = spill_reader_wire {
            reserved_dispatch_bytes =
                reserved_dispatch_bytes.saturating_add(estimate_wire_tool_bytes(
                    &sp_wire.name,
                    sp_wire.description.as_deref(),
                    &sp_wire.input_schema,
                ));
        }

        let mut built_hub_wires: Vec<(String, String, usize, McpWireTool)> =
            Vec::with_capacity(hub_order.len());
        let mut hubs_wire_bytes: usize = 0;
        for grp in hub_order {
            let raw_hub_name = format!("{NAMESPACE_HUB_MCP_PREFIX}{}", grp.namespace);
            let hub_mcp_name = sanitize_mcp_tool_name(&raw_hub_name, &mut used_mcp_names);
            let wire_hub = build_namespace_hub_wire_tool(
                &hub_mcp_name,
                &grp.namespace,
                &grp.actions,
                budget.small_hub_enum_max_actions,
            );
            hubs_wire_bytes = hubs_wire_bytes.saturating_add(estimate_wire_tool_bytes(
                &wire_hub.name,
                wire_hub.description.as_deref(),
                &wire_hub.input_schema,
            ));
            built_hub_wires.push((hub_mcp_name, grp.namespace, grp.actions.len(), wire_hub));
        }

        let mut direct_wire_bytes: usize = selected_direct_set
            .iter()
            .filter_map(|&pos| eligible.get(pos))
            .filter(|c| !c.is_orchestrator)
            .fold(0usize, |acc, c| acc.saturating_add(c.est_wire_bytes));

        standalone_positions.sort_by_key(|&(rank, bytes, pos)| {
            (rank, bytes, eligible.get(pos).map_or(0, |e| e.orig_idx))
        });
        let mut final_direct_set = selected_direct_set;
        for (_, cand_bytes, pos) in standalone_positions {
            let occupied_slots = final_direct_set
                .len()
                .saturating_add(built_hub_wires.len())
                .saturating_add(reserved_slots);
            if occupied_slots >= budget.max_eager_tools {
                break;
            }
            let projected_bytes = direct_wire_bytes
                .saturating_add(hubs_wire_bytes)
                .saturating_add(reserved_dispatch_bytes)
                .saturating_add(cand_bytes);
            if projected_bytes <= budget.max_eager_wire_bytes {
                final_direct_set.insert(pos);
                direct_wire_bytes = direct_wire_bytes.saturating_add(cand_bytes);
            }
        }

        let mut ordered_direct_positions: Vec<usize> = final_direct_set.into_iter().collect();
        ordered_direct_positions.sort_by_key(|&pos| eligible.get(pos).map_or(0, |e| e.orig_idx));
        for pos in ordered_direct_positions {
            let Some(c) = eligible.get(pos) else {
                continue;
            };
            let Some(spec) = client_tools.get(c.orig_idx) else {
                continue;
            };
            let mcp_name = sanitize_mcp_tool_name(&spec.name, &mut used_mcp_names);
            if !config.disable_code_mode_enhancements
                && orchestrator.is_none()
                && let Some(contract) = profile.orchestrator_prompt_contract(
                    spec,
                    &mcp_name,
                    has_folded_tools,
                    client_tools,
                )
            {
                orchestrator = Some(OwnedOrchestratorContract::from_borrowed(contract));
            }
            wire_tools.push(McpWireTool {
                name: mcp_name.clone(),
                description: c.description.clone(),
                input_schema: c.input_schema.clone(),
            });
            by_mcp_name.insert(
                mcp_name.clone(),
                McpBridgedTool {
                    mcp_name: mcp_name.clone(),
                    client_name: spec.name.clone(),
                    is_custom: c.is_custom,
                    unwrap_custom_key: c.unwrap_custom_key,
                    v4a_patch: c.v4a_patch,
                    parameters_json: c.parameters_json.clone(),
                    non_nullable_required_fields: c
                        .schema_meta
                        .non_nullable_required_fields
                        .clone(),
                    present_required_fields: c.schema_meta.present_required_fields.clone(),
                    declares_tool_summary: c.schema_meta.declares_tool_summary,
                    requires_string_intent_i: c.schema_meta.requires_string_intent_i,
                    requires_string_description: c.schema_meta.requires_string_description,
                    has_root_combinator: c.schema_meta.has_root_combinator,
                    parsed_schema: Default::default(),
                },
            );
            bridged_pairs.push((spec.name.clone(), mcp_name));
        }

        for (hub_mcp_name, namespace, count, wire_hub) in built_hub_wires {
            wire_tools.push(wire_hub);
            virtualized_hubs.push((hub_mcp_name.clone(), namespace.clone(), count));
            hub_names_by_namespace.insert(namespace, hub_mcp_name);
        }

        if let Some(sp_wire) = spill_reader_wire {
            wire_tools.push(sp_wire);
        }
        wire_tools.push(call_tool_wire);
        wire_tools.push(search_tool_wire);
    }

    let wire_tool_bytes = wire_tools.iter().fold(0usize, |acc, wt| {
        acc.saturating_add(estimate_wire_tool_bytes(
            &wt.name,
            wt.description.as_deref(),
            &wt.input_schema,
        ))
    });

    let has_virtualized_dispatch =
        !config.disable_virtualization && (should_virtualize || target_mode.is_loopback());

    let mut routing_obj = McpRoutingTable::build_with_prepass_and_target_mode(
        profile,
        &prepass,
        client_tools,
        by_mcp_name.clone(),
        hub_names_by_namespace,
        has_virtualized_dispatch,
        options.enable_context_spill_reader,
        target_mode,
        budget,
    );
    if config.enable_lazy_schemas {
        routing_obj.schema_preflight = true;
        routing_obj.has_schema_lookup = wire_tools
            .iter()
            .any(|t| t.name == SEARCH_CLIENT_TOOLS_MCP_NAME);
    }
    routing_obj.set_code_mode_enhancements(!config.disable_code_mode_enhancements);
    let routing_table = Arc::new(routing_obj);

    McpSessionCatalog {
        profile_id: P::ID,
        wire_tools: Arc::from(wire_tools.into_boxed_slice()),
        by_mcp_name,
        bridged_pairs,
        virtualized_hubs,
        is_passthrough: !should_virtualize,
        declared_tool_count: client_tools.len(),
        wire_tool_bytes,
        has_virtualized_dispatch,
        has_context_spill_reader: options.enable_context_spill_reader,
        routing_table,
        orchestrator,
    }
}

mod tool_definitions;
use tool_definitions::*;
