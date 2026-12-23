//! The harness's tools as one chat turn offers them.

use liftgate_types::harness_prompt::DetectedHarness;

use super::*;

pub(super) struct ToolPlan {
    pub(super) bridge: Arc<ToolBridge>,
    pub(super) detected_harness: Option<DetectedHarness>,
    harness_id: &'static str,
    orchestrator_mode: Option<&'static str>,
}

impl ToolPlan {
    /// The request's tools, virtualized to `budget` as far as the instance's optimization policy
    /// says. A chat without a `budget` is told of none. `archives` lets the turn cut its history.
    pub(super) fn new(
        task: &ActiveTaskGuard,
        cfg: &GatewayRuntimeConfig,
        resolved: &ResolvedRequestProvider,
        protocol: TaskProtocol,
        req: &NormalizedTurnRequest,
        budget: Option<VirtualizerBudget>,
        archives: bool,
    ) -> Self {
        let policy = &resolved.optimization;
        let (client_tools, detected_harness) = match budget {
            Some(_) => (
                req.client_tools.clone(),
                req.detected_harness
                    .or_else(|| detect_harness_by_tools(&req.client_tools)),
            ),
            None => (Vec::new(), None),
        };
        let history = task.history_spill(
            cfg,
            resolved.profile.id.as_str(),
            policy,
            archives && req.auxiliary_task.is_none() && !client_tools.is_empty(),
            false,
        );
        let catalog = (!client_tools.is_empty()
            && (policy.tool_virtualization || policy.code_mode_enhancements || history.is_some()))
        .then(|| {
            partition_tools_with_config(
                match protocol {
                    TaskProtocol::OpenaiResponses => ProtocolHint::OpenAiResponses,
                    TaskProtocol::AnthropicMessages => ProtocolHint::AnthropicMessages,
                },
                &client_tools,
                VirtualizerPlanConfig {
                    session: McpSessionOptions {
                        enable_context_spill_reader: history.is_some(),
                    },
                    target_mode: VirtualizationTargetMode::NativeApiTools,
                    budget_override: budget,
                    enable_lazy_schemas: false,
                    disable_virtualization: !policy.tool_virtualization,
                    disable_code_mode_enhancements: !policy.code_mode_enhancements,
                },
                &mut NoopSpillSink,
            )
        });
        Self {
            harness_id: catalog
                .as_ref()
                .map(|c| c.profile_id)
                .or_else(|| detected_harness.map(|h| h.id()))
                .unwrap_or("generic"),
            orchestrator_mode: catalog
                .as_ref()
                .and_then(|c| c.orchestrator_contract().map(|o| o.mode_id())),
            detected_harness,
            bridge: Arc::new(ToolBridge::new(client_tools, catalog, history)),
        }
    }

    /// Names the harness whose tools turn `turn_index` of a session uses.
    pub(super) fn attribute(&self, task: &ActiveTaskGuard, turn_index: u64) {
        task.set_tool_context(self.harness_id, self.orchestrator_mode, turn_index);
    }

    /// Captures what the turn forwards: these tools and the system blocks `injected` here.
    pub(super) fn capture(
        &self,
        task: &ActiveTaskGuard,
        resolved: &ResolvedRequestProvider,
        req: &NormalizedTurnRequest,
        injected: &[String],
    ) {
        if !task.captures_context() {
            return;
        }
        let (forwarded, forwarded_tool_count, forwarded_tool_bytes) = match self.bridge.catalog() {
            Some(catalog) => (
                forwarded_tools_from_description(&catalog.routing_table.describe(catalog)),
                catalog.wire_tools.len(),
                catalog.wire_tool_bytes,
            ),
            None => {
                let listed = self.listed();
                let (count, bytes) = (listed.len(), listed.iter().map(|tool| tool.bytes).sum());
                (listed, count, bytes)
            }
        };
        task.record_forwarded_context(forwarded, injected.iter().map(String::as_str));
        // Set now so a turn that fails before it completes keeps it too.
        task.set_upstream_wire_summary(UpstreamWireSummary {
            provider_id: resolved.profile.id.as_str().to_owned(),
            driver: resolved.profile.driver,
            wire_protocol: resolved.capabilities.wire_protocol,
            optimization_mode: resolved.optimization.mode(),
            isomorphic_wire: false,
            raw_system_bytes: 0,
            forwarded_system_bytes: injected.iter().map(String::len).sum(),
            raw_tool_count: req.client_tools.len(),
            raw_tool_bytes: estimate_raw_tool_bytes(&req.client_tools),
            forwarded_tool_count,
            forwarded_tool_bytes,
            spill_enabled: self.bridge.history().is_some(),
            cache_breakpoints_aligned: 0,
            zero_rtt_continuations: 0,
        });
    }

    /// The tools without a catalog, as the model is told of them.
    fn listed(&self) -> Vec<CapturedForwardedTool> {
        self.bridge
            .listed()
            .iter()
            .map(|tool| CapturedForwardedTool {
                name: tool.name.clone(),
                role: CatalogWireRole::Direct,
                kind: ForwardedToolKind::Function,
                description: tool.description.clone(),
                input_schema: tool.input_schema_json.clone(),
                bytes: tool.name.len()
                    + tool.description.as_deref().map_or(0, str::len)
                    + tool.input_schema_json.len(),
                serves: vec![tool.name.clone()],
            })
            .collect()
    }
}
