//! Pure zero-IO in-memory routing table, 0-RTT `search_client_tools` engine, and preflight validator.

use std::borrow::Cow;
use std::collections::HashMap;

use liftgate_types::{
    canonical::{CanonicalToolKind, CanonicalToolSpec},
    parser::{
        ApplyPatchPreflightError, CodeModeJsOptions, normalize_code_mode_exec_js_with_options,
        normalize_dsh_run_code_ts,
    },
    session_key::{is_code_mode_custom_exec, is_code_mode_orchestrator_tool},
    telemetry::{CatalogToolEntry, CatalogToolTier, CatalogWireRole, CatalogWireTool},
};
use serde_json::Value;

use crate::{
    CALL_CLIENT_TOOL_MCP_NAME, READ_CONTEXT_SPILL_MCP_NAME, SEARCH_CLIENT_TOOLS_MCP_NAME,
    budget::{VirtualizationTargetMode, VirtualizerBudget},
    planner::McpSessionCatalog,
    profile::{HarnessToolProfile, ToolPlacement, V4aPatchContract},
    schema::{
        McpBridgedTool, code_mode_exec_input_schema, code_mode_js_options_for_tools,
        coerce_stringified_container_fields, estimate_wire_tool_bytes, extract_custom_tool_input,
        extract_schema_metadata, normalize_apply_patch_text, normalize_mcp_object_schema,
        truncate_utf8_prefix, validate_apply_patch_preflight,
    },
};

/// Classification of a gateway-local immediate MCP reply (never forwarded to the client).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalReplyKind {
    Search,
    PreflightError,
    DisabledTool,
    SpillRead,
}

/// Pure transport-independent resolution of an incoming `tools/call` against [`McpRoutingTable`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VirtualizedCallDecision {
    /// Forward this translated call to the external caller harness.
    ForwardToClient {
        client_name: String,
        arguments: String,
        is_custom: bool,
        /// V4A auto-repair rewrote the patch text the model sent before it was forwarded.
        patch_repaired: bool,
    },
    /// Resolve immediately inside the gateway in 0-RTT without contacting the caller.
    LocalReply {
        text: String,
        is_error: bool,
        kind: LocalReplyKind,
    },
    /// Read a bounded line slice or search matches from a gateway-local context spill file in 0-RTT.
    ReadContextSpill {
        path: String,
        start_line: usize,
        byte_offset: usize,
        max_lines: usize,
        query: Option<String>,
    },
}

/// Profile placement of a client tool, retained so the catalog can explain the final tier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PlacementTier {
    Orchestrator,
    CoreDirect,
    Namespaced,
    Standalone,
    FoldedIntoOrchestrator,
}

impl PlacementTier {
    const fn of(placement: &ToolPlacement<'_>) -> Self {
        match placement {
            ToolPlacement::Orchestrator { .. } => Self::Orchestrator,
            ToolPlacement::CoreDirect { .. } => Self::CoreDirect,
            ToolPlacement::Namespaced { .. } => Self::Namespaced,
            ToolPlacement::Standalone { .. } => Self::Standalone,
            ToolPlacement::FoldedIntoOrchestrator => Self::FoldedIntoOrchestrator,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct IndexedClientTool {
    pub(crate) client_name: String,
    pub(crate) placement: PlacementTier,
    pub(crate) namespace: Option<String>,
    pub(crate) short_action: Option<String>,
    pub(crate) invoke_via_mcp_name: String,
    pub(crate) folded_into_orchestrator: bool,
    pub(crate) is_custom: bool,
    pub(crate) unwrap_custom_key: Option<&'static str>,
    pub(crate) v4a_patch: Option<V4aPatchContract>,
    pub(crate) prose_description: String,
    pub(crate) ts_declaration: Option<String>,
    pub(crate) parameters_json: Option<String>,
    parsed_schema: std::sync::OnceLock<std::sync::Arc<Value>>,
    pub(crate) required_fields: Vec<String>,
    pub(crate) non_nullable_required_fields: Vec<String>,
    pub(crate) present_required_fields: Vec<String>,
    pub(crate) declares_tool_summary: bool,
    pub(crate) requires_string_intent_i: bool,
    pub(crate) requires_string_description: bool,
    pub(crate) has_root_combinator: bool,
    pub(crate) searchable_lower: String,
}

impl IndexedClientTool {
    #[must_use]
    pub(crate) fn estimated_heap_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            .saturating_add(self.client_name.len())
            .saturating_add(self.namespace.as_deref().map_or(0, str::len))
            .saturating_add(self.short_action.as_deref().map_or(0, str::len))
            .saturating_add(self.invoke_via_mcp_name.len())
            .saturating_add(self.prose_description.len())
            .saturating_add(self.ts_declaration.as_deref().map_or(0, str::len))
            .saturating_add(self.parameters_json.as_deref().map_or(0, str::len))
            .saturating_add(self.searchable_lower.len())
            .saturating_add(
                self.required_fields
                    .iter()
                    .fold(0usize, |acc, s| acc.saturating_add(s.len())),
            )
    }
}

#[derive(Clone, Debug, Default)]
struct HubNamespaceTable {
    namespace: String,
    hub_mcp_name: String,
    actions: Vec<IndexedClientTool>,
}

type RebuildRoutingFn = fn(
    &[CanonicalToolSpec],
    HashMap<String, McpBridgedTool>,
    HashMap<String, String>,
    bool,
    bool,
    VirtualizationTargetMode,
    VirtualizerBudget,
) -> McpRoutingTable;

/// Live routing and 0-RTT search snapshot for an ACP session's active client tools.
///
/// Retains a monomorphized `rebuild_fn` pointer (`build_routing_table_for_profile::<P>`) so
/// dynamic warm-turn tool additions/removals re-index under the exact same zero-cost
/// [`HarnessToolProfile`] `P` without infecting session-pool types with generic parameters or `dyn`.
#[derive(Clone, Debug)]
pub struct McpRoutingTable {
    profile_id: &'static str,
    budget: VirtualizerBudget,
    source_tools: Vec<CanonicalToolSpec>,
    direct_by_mcp: HashMap<String, McpBridgedTool>,
    hub_names_by_namespace: HashMap<String, String>,
    hubs_by_mcp: HashMap<String, HubNamespaceTable>,
    all_indexed_tools: Vec<IndexedClientTool>,
    has_virtualized_dispatch: bool,
    pub(crate) has_schema_lookup: bool,
    pub(crate) schema_preflight: bool,
    has_context_spill_reader: bool,
    code_mode_enhancements: bool,
    target_mode: VirtualizationTargetMode,
    rebuild_fn: RebuildRoutingFn,
}

impl Default for McpRoutingTable {
    fn default() -> Self {
        Self {
            profile_id: crate::profiles::GenericToolProfile::ID,
            budget: VirtualizerBudget::DEFAULT_AGY_ACP,
            source_tools: Vec::new(),
            direct_by_mcp: HashMap::new(),
            hub_names_by_namespace: HashMap::new(),
            hubs_by_mcp: HashMap::new(),
            all_indexed_tools: Vec::new(),
            has_virtualized_dispatch: false,
            has_schema_lookup: false,
            schema_preflight: false,
            has_context_spill_reader: false,
            code_mode_enhancements: true,
            target_mode: VirtualizationTargetMode::AcpLoopbackMcp,
            rebuild_fn: build_routing_table_for_profile::<crate::profiles::GenericToolProfile>,
        }
    }
}

pub(crate) fn build_routing_table_for_profile<P: HarnessToolProfile>(
    client_tools: &[CanonicalToolSpec],
    direct_by_mcp: HashMap<String, McpBridgedTool>,
    hub_names_by_namespace: HashMap<String, String>,
    has_virtualized_dispatch: bool,
    has_context_spill_reader: bool,
    target_mode: VirtualizationTargetMode,
    budget: VirtualizerBudget,
) -> McpRoutingTable {
    let profile = P::default();
    let prepass = profile.build_prepass(client_tools);
    McpRoutingTable::build_with_prepass_and_target_mode(
        profile,
        &prepass,
        client_tools,
        direct_by_mcp,
        hub_names_by_namespace,
        has_virtualized_dispatch,
        has_context_spill_reader,
        target_mode,
        budget,
    )
}

impl McpRoutingTable {
    /// Builds a live routing and search index monomorphized over `profile: P`.
    #[must_use]
    pub fn build_with_profile<P: HarnessToolProfile>(
        profile: P,
        client_tools: &[CanonicalToolSpec],
        direct_by_mcp: HashMap<String, McpBridgedTool>,
        hub_names_by_namespace: HashMap<String, String>,
        has_virtualized_dispatch: bool,
    ) -> Self {
        Self::build_with_profile_and_session_options(
            profile,
            client_tools,
            direct_by_mcp,
            hub_names_by_namespace,
            has_virtualized_dispatch,
            false,
        )
    }

    /// Builds a live routing and search index with gateway `gateway_web_fetch` and `read_context_spill` flags.
    #[must_use]
    pub fn build_with_profile_and_session_options<P: HarnessToolProfile>(
        profile: P,
        client_tools: &[CanonicalToolSpec],
        direct_by_mcp: HashMap<String, McpBridgedTool>,
        hub_names_by_namespace: HashMap<String, String>,
        has_virtualized_dispatch: bool,
        has_context_spill_reader: bool,
    ) -> Self {
        let prepass = profile.build_prepass(client_tools);
        Self::build_with_prepass_and_session_options(
            profile,
            &prepass,
            client_tools,
            direct_by_mcp,
            hub_names_by_namespace,
            has_virtualized_dispatch,
            has_context_spill_reader,
        )
    }

    /// Builds a routing table reusing an already-computed profile prepass.
    #[must_use]
    pub fn build_with_prepass_and_options<P: HarnessToolProfile>(
        profile: P,
        prepass: &P::Prepass,
        client_tools: &[CanonicalToolSpec],
        direct_by_mcp: HashMap<String, McpBridgedTool>,
        hub_names_by_namespace: HashMap<String, String>,
        has_virtualized_dispatch: bool,
    ) -> Self {
        Self::build_with_prepass_and_session_options(
            profile,
            prepass,
            client_tools,
            direct_by_mcp,
            hub_names_by_namespace,
            has_virtualized_dispatch,
            false,
        )
    }

    /// Builds a routing table reusing an already-computed profile prepass and full session options.
    #[must_use]
    pub fn build_with_prepass_and_session_options<P: HarnessToolProfile>(
        profile: P,
        prepass: &P::Prepass,
        client_tools: &[CanonicalToolSpec],
        direct_by_mcp: HashMap<String, McpBridgedTool>,
        hub_names_by_namespace: HashMap<String, String>,
        has_virtualized_dispatch: bool,
        has_context_spill_reader: bool,
    ) -> Self {
        Self::build_with_prepass_and_target_mode(
            profile,
            prepass,
            client_tools,
            direct_by_mcp,
            hub_names_by_namespace,
            has_virtualized_dispatch,
            has_context_spill_reader,
            VirtualizationTargetMode::AcpLoopbackMcp,
            P::BUDGET,
        )
    }

    /// Builds a routing table reusing an already-computed profile prepass, target wire mode, and budget.
    #[must_use]
    #[expect(
        clippy::too_many_arguments,
        reason = "internal zero-cost monomorphized builder passes prepass, mode, and budget directly"
    )]
    pub fn build_with_prepass_and_target_mode<P: HarnessToolProfile>(
        profile: P,
        prepass: &P::Prepass,
        client_tools: &[CanonicalToolSpec],
        mut direct_by_mcp: HashMap<String, McpBridgedTool>,
        hub_names_by_namespace: HashMap<String, String>,
        has_virtualized_dispatch: bool,
        has_context_spill_reader: bool,
        target_mode: VirtualizationTargetMode,
        budget: VirtualizerBudget,
    ) -> Self {
        assert_eq!(
            std::mem::size_of::<P>(),
            0,
            "HarnessToolProfile implementations must be zero-sized unit structs"
        );
        let mut client_to_mcp_key: HashMap<String, String> =
            HashMap::with_capacity(direct_by_mcp.len());
        for (mcp_key, b) in &direct_by_mcp {
            client_to_mcp_key.insert(b.client_name.clone(), mcp_key.clone());
        }

        let mut hubs_by_mcp: HashMap<String, HubNamespaceTable> =
            HashMap::with_capacity(hub_names_by_namespace.len());
        for (ns, hub_mcp) in &hub_names_by_namespace {
            hubs_by_mcp.insert(
                hub_mcp.clone(),
                HubNamespaceTable {
                    namespace: ns.clone(),
                    hub_mcp_name: hub_mcp.clone(),
                    actions: Vec::new(),
                },
            );
        }

        let mut all_indexed_tools = Vec::with_capacity(client_tools.len());
        for spec in client_tools {
            let placement = profile.classify_tool(spec, prepass);
            let placement_tier = PlacementTier::of(&placement);
            let profile_v4a_patch = profile.v4a_patch_contract(spec);
            let is_orchestrator = matches!(placement, ToolPlacement::Orchestrator { .. });
            let folded_into_orchestrator =
                matches!(placement, ToolPlacement::FoldedIntoOrchestrator);
            let custom_bridge = match &spec.kind {
                CanonicalToolKind::Custom { .. } => match &placement {
                    ToolPlacement::Orchestrator {
                        custom_unwrap_key: Some(key),
                    } => Some((*key, code_mode_exec_input_schema())),
                    ToolPlacement::Orchestrator { .. }
                    | ToolPlacement::CoreDirect { .. }
                    | ToolPlacement::Namespaced { .. }
                    | ToolPlacement::Standalone { .. }
                    | ToolPlacement::FoldedIntoOrchestrator => {
                        Some(profile.custom_tool_mcp_bridge(spec))
                    }
                },
                CanonicalToolKind::Function { .. } => None,
            };
            let custom_unwrap_key = custom_bridge.as_ref().map(|(k, _)| *k);
            let is_custom_eligible = custom_bridge.is_some();

            let params_json = match &spec.kind {
                CanonicalToolKind::Custom { .. } => {
                    custom_bridge.map(|(_, schema_val)| schema_val.to_string())
                }
                CanonicalToolKind::Function { parameters_json } => {
                    if parameters_json.trim().is_empty() {
                        Some(normalize_mcp_object_schema(parameters_json).to_string())
                    } else {
                        Some(parameters_json.clone())
                    }
                }
            };

            let raw_desc = spec.description.as_deref().unwrap_or("");
            let (prose, ts_decl) = profile.dehydrate_description(raw_desc, is_orchestrator);
            let schema_meta = extract_schema_metadata(params_json.as_deref());

            let (namespace, short_action, invoke_via_mcp_name, is_custom, unwrap_key, v4a_patch) =
                if let Some(mcp_key) = client_to_mcp_key.get(spec.name.as_str())
                    && let Some(direct_mut) = direct_by_mcp.get_mut(mcp_key)
                {
                    direct_mut.is_custom = is_custom_eligible;
                    direct_mut.unwrap_custom_key = custom_unwrap_key;
                    direct_mut.v4a_patch = profile_v4a_patch;
                    if direct_mut.parameters_json != params_json {
                        direct_mut.parsed_schema.take();
                        direct_mut.parameters_json.clone_from(&params_json);
                    }
                    direct_mut
                        .non_nullable_required_fields
                        .clone_from(&schema_meta.non_nullable_required_fields);
                    direct_mut
                        .present_required_fields
                        .clone_from(&schema_meta.present_required_fields);
                    direct_mut.declares_tool_summary = schema_meta.declares_tool_summary;
                    direct_mut.requires_string_intent_i = schema_meta.requires_string_intent_i;
                    direct_mut.requires_string_description =
                        schema_meta.requires_string_description;
                    direct_mut.has_root_combinator = schema_meta.has_root_combinator;

                    let opt_ns = match &placement {
                        ToolPlacement::Namespaced { namespace, .. } => {
                            Some(namespace.clone().into_owned())
                        }
                        ToolPlacement::Orchestrator { .. }
                        | ToolPlacement::CoreDirect { .. }
                        | ToolPlacement::Standalone { .. }
                        | ToolPlacement::FoldedIntoOrchestrator => None,
                    };
                    (
                        opt_ns,
                        None,
                        direct_mut.mcp_name.clone(),
                        direct_mut.is_custom,
                        direct_mut.unwrap_custom_key,
                        direct_mut.v4a_patch,
                    )
                } else if let ToolPlacement::Namespaced { namespace, action } = placement {
                    let ns_owned = namespace.into_owned();
                    let act_owned = action.into_owned();
                    let via = hub_names_by_namespace
                        .get(&ns_owned)
                        .cloned()
                        .unwrap_or_else(|| CALL_CLIENT_TOOL_MCP_NAME.to_owned());
                    (
                        Some(ns_owned),
                        Some(act_owned),
                        via,
                        is_custom_eligible,
                        custom_unwrap_key,
                        profile_v4a_patch,
                    )
                } else {
                    (
                        None,
                        None,
                        CALL_CLIENT_TOOL_MCP_NAME.to_owned(),
                        is_custom_eligible,
                        custom_unwrap_key,
                        profile_v4a_patch,
                    )
                };

            let aliases = profile.search_aliases(spec, namespace.as_deref());
            let searchable_lower = format!(
                "{} {} {} {} {} {}",
                spec.name.to_ascii_lowercase(),
                namespace.as_deref().unwrap_or(""),
                short_action.as_deref().unwrap_or("").to_ascii_lowercase(),
                schema_meta.prop_names_joined.to_ascii_lowercase(),
                prose.to_ascii_lowercase(),
                aliases
            );

            let indexed = IndexedClientTool {
                client_name: spec.name.clone(),
                placement: placement_tier,
                namespace,
                short_action,
                invoke_via_mcp_name: invoke_via_mcp_name.clone(),
                folded_into_orchestrator,
                is_custom,
                unwrap_custom_key: unwrap_key,
                v4a_patch,
                prose_description: prose.to_owned(),
                ts_declaration: ts_decl.map(str::to_owned),
                parameters_json: params_json,
                parsed_schema: Default::default(),
                required_fields: schema_meta.required_fields,
                non_nullable_required_fields: schema_meta.non_nullable_required_fields,
                present_required_fields: schema_meta.present_required_fields,
                declares_tool_summary: schema_meta.declares_tool_summary,
                requires_string_intent_i: schema_meta.requires_string_intent_i,
                requires_string_description: schema_meta.requires_string_description,
                has_root_combinator: schema_meta.has_root_combinator,
                searchable_lower,
            };

            if let Some(hub_table) = hubs_by_mcp.get_mut(&invoke_via_mcp_name) {
                hub_table.actions.push(indexed.clone());
            }
            all_indexed_tools.push(indexed);
        }

        Self {
            profile_id: P::ID,
            budget,
            source_tools: client_tools.to_vec(),
            direct_by_mcp,
            hub_names_by_namespace,
            hubs_by_mcp,
            all_indexed_tools,
            has_virtualized_dispatch,
            has_context_spill_reader,
            has_schema_lookup: has_virtualized_dispatch,
            schema_preflight: target_mode == VirtualizationTargetMode::AgyAcp
                && has_virtualized_dispatch,
            code_mode_enhancements: true,
            target_mode,
            rebuild_fn: build_routing_table_for_profile::<P>,
        }
    }

    /// Controls whether Code Mode JS auto-healing and `btoa`/`atob` polyfill injection run on tool calls.
    pub fn set_code_mode_enhancements(&mut self, enabled: bool) {
        self.code_mode_enhancements = enabled;
    }

    fn code_mode_js_options(
        &self,
        active_tools: &[CanonicalToolSpec],
    ) -> Option<CodeModeJsOptions> {
        self.code_mode_enhancements
            .then(|| code_mode_js_options_for_tools(active_tools))
    }

    /// Active [`HarnessToolProfile::ID`] (`"codex"`, `"claude-code"`, `"generic"`, etc.).
    #[must_use]
    pub const fn profile_id(&self) -> &'static str {
        self.profile_id
    }

    /// Whether `search_client_tools` and `call_client_tool` are active on this table.
    #[must_use]
    pub const fn has_virtualized_dispatch(&self) -> bool {
        self.has_virtualized_dispatch
    }

    /// Target wire mode (`AcpLoopbackMcp` vs `NativeApiTools`) of this routing table.
    #[must_use]
    pub const fn target_mode(&self) -> VirtualizationTargetMode {
        self.target_mode
    }

    /// Returns `Some(rebuilt)` when `client_tools` differs from the indexed tool snapshot,
    /// preserving the exact monomorphized [`HarnessToolProfile`] `P` via `rebuild_fn`.
    #[must_use]
    pub fn rebuild_if_changed(&self, client_tools: &[CanonicalToolSpec]) -> Option<Self> {
        if self.source_tools == client_tools {
            return None;
        }
        let mut rebuilt = (self.rebuild_fn)(
            client_tools,
            self.direct_by_mcp.clone(),
            self.hub_names_by_namespace.clone(),
            self.has_virtualized_dispatch,
            self.has_context_spill_reader,
            self.target_mode,
            self.budget,
        );
        rebuilt.code_mode_enhancements = self.code_mode_enhancements;
        rebuilt.has_schema_lookup = self.has_schema_lookup;
        rebuilt.schema_preflight = self.schema_preflight;
        Some(rebuilt)
    }

    /// Estimates heap bytes retained by all indexed tools in this routing table.
    #[must_use]
    pub fn estimated_retained_bytes(&self) -> usize {
        self.all_indexed_tools.iter().fold(0usize, |acc, item| {
            acc.saturating_add(item.estimated_heap_bytes())
        })
    }

    /// Budget this table was planned against.
    #[must_use]
    pub const fn budget(&self) -> VirtualizerBudget {
        self.budget
    }

    /// Explains how every active client tool maps onto the `lg` wire tools of `catalog`:
    /// tier, serving wire tool, client vs. wire definitions, and per-tool byte attribution.
    #[must_use]
    pub fn describe(&self, catalog: &McpSessionCatalog) -> CatalogDescription {
        let specs: HashMap<&str, &CanonicalToolSpec> = self
            .source_tools
            .iter()
            .map(|spec| (spec.name.as_str(), spec))
            .collect();
        let indexed_by_client: HashMap<&str, &IndexedClientTool> = self
            .all_indexed_tools
            .iter()
            .map(|t| (t.client_name.as_str(), t))
            .collect();
        let mcp_by_client: HashMap<&str, &str> = self
            .direct_by_mcp
            .values()
            .map(|b| (b.client_name.as_str(), b.mcp_name.as_str()))
            .collect();
        let orchestrator_mcp: Option<&str> = self
            .direct_by_mcp
            .values()
            .filter(|b| {
                indexed_by_client
                    .get(b.client_name.as_str())
                    .is_some_and(|t| t.placement == PlacementTier::Orchestrator)
            })
            .map(|b| b.mcp_name.as_str())
            .find(|name| *name != "wait");
        let folded_clients: Vec<String> = self
            .all_indexed_tools
            .iter()
            .filter(|t| t.folded_into_orchestrator)
            .map(|t| t.client_name.clone())
            .collect();

        let mut wire_tools = Vec::with_capacity(catalog.wire_tools.len());
        let mut wire_bytes_by_name: HashMap<&str, usize> =
            HashMap::with_capacity(catalog.wire_tools.len());
        let mut wire_by_name: HashMap<&str, &crate::schema::McpWireTool> =
            HashMap::with_capacity(catalog.wire_tools.len());
        for wire in catalog.wire_tools.iter() {
            let bytes = estimate_wire_tool_bytes(
                &wire.name,
                wire.description.as_deref(),
                &wire.input_schema,
            );
            wire_bytes_by_name.insert(wire.name.as_str(), bytes);
            wire_by_name.insert(wire.name.as_str(), wire);
            let (role, folded_actions) = if is_gateway_wire_tool(&wire.name) {
                (CatalogWireRole::Gateway, Vec::new())
            } else if let Some(hub) = self.hubs_by_mcp.get(&wire.name) {
                (
                    CatalogWireRole::NamespaceHub,
                    hub.actions.iter().map(|a| a.client_name.clone()).collect(),
                )
            } else if let Some(bridged) = self.direct_by_mcp.get(&wire.name) {
                let role = direct_wire_role(
                    indexed_by_client
                        .get(bridged.client_name.as_str())
                        .map(|t| t.placement),
                    catalog.is_passthrough,
                );
                let folded = if role == CatalogWireRole::Orchestrator
                    && orchestrator_mcp == Some(wire.name.as_str())
                {
                    folded_clients.clone()
                } else {
                    Vec::new()
                };
                (role, folded)
            } else {
                (CatalogWireRole::Unknown, Vec::new())
            };
            wire_tools.push(CatalogWireTool {
                wire_name: wire.name.clone(),
                role,
                description: wire.description.clone(),
                input_schema: wire.input_schema.to_string(),
                bytes,
                folded_actions,
            });
        }

        let mut client_tools_bytes = 0usize;
        let mut tools = Vec::with_capacity(self.all_indexed_tools.len());
        for item in &self.all_indexed_tools {
            let spec = specs.get(item.client_name.as_str()).copied();
            let (client_kind, client_schema) = match spec.map(|s| &s.kind) {
                Some(CanonicalToolKind::Function { parameters_json }) => {
                    ("function", Some(parameters_json.clone()))
                }
                Some(CanonicalToolKind::Custom { format_json }) => ("custom", format_json.clone()),
                None => ("function", None),
            };
            let client_description = spec.and_then(|s| s.description.clone());
            let client_bytes = item
                .client_name
                .len()
                .saturating_add(client_description.as_deref().map_or(0, str::len))
                .saturating_add(client_schema.as_deref().map_or(0, str::len));
            client_tools_bytes = client_tools_bytes.saturating_add(client_bytes);

            let direct_mcp = mcp_by_client.get(item.client_name.as_str()).copied();
            let (tier, wire_name, wire_bytes, wire_def) = if item.folded_into_orchestrator {
                (
                    CatalogToolTier::FoldedIntoOrchestrator,
                    orchestrator_mcp.map(str::to_owned),
                    0,
                    None,
                )
            } else if let Some(mcp_name) = direct_mcp {
                let tier = match direct_wire_role(Some(item.placement), catalog.is_passthrough) {
                    CatalogWireRole::Orchestrator => CatalogToolTier::Orchestrator,
                    CatalogWireRole::SlackBackfill => CatalogToolTier::SlackBackfill,
                    CatalogWireRole::Direct
                    | CatalogWireRole::NamespaceHub
                    | CatalogWireRole::Gateway
                    | CatalogWireRole::Unknown => CatalogToolTier::Direct,
                };
                (
                    tier,
                    Some(mcp_name.to_owned()),
                    wire_bytes_by_name.get(mcp_name).copied().unwrap_or(0),
                    wire_by_name.get(mcp_name).copied(),
                )
            } else if let Some(hub) = self.hubs_by_mcp.get(&item.invoke_via_mcp_name) {
                let hub_bytes = wire_bytes_by_name
                    .get(item.invoke_via_mcp_name.as_str())
                    .copied()
                    .unwrap_or(0);
                (
                    CatalogToolTier::NamespaceHubAction,
                    Some(hub.hub_mcp_name.clone()),
                    hub_bytes / hub.actions.len().max(1),
                    None,
                )
            } else {
                (
                    CatalogToolTier::SearchIndexOnly,
                    self.has_virtualized_dispatch
                        .then(|| CALL_CLIENT_TOOL_MCP_NAME.to_owned()),
                    0,
                    None,
                )
            };

            tools.push(CatalogToolEntry {
                client_name: item.client_name.clone(),
                tier,
                wire_name,
                client_kind: client_kind.to_owned(),
                client_description,
                client_schema,
                client_bytes,
                wire_description: wire_def.and_then(|w| w.description.clone()),
                wire_schema: wire_def.map(|w| w.input_schema.to_string()),
                wire_bytes,
                ts_signature: item.ts_declaration.clone(),
            });
        }

        CatalogDescription {
            tools,
            wire_tools,
            search_index_entries: self.all_indexed_tools.len(),
            client_tools_bytes,
            wire_budget_bytes: self.budget.max_eager_wire_bytes,
            eager_tool_budget: self.budget.max_eager_tools,
        }
    }
}

mod dispatch;
pub use dispatch::*;

mod resolve;
