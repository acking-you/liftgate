//! What a turn on a chat provider (Grok Bot, Gemini App) does in the gateway whatever the
//! provider: it offers the harness's tools, records the turn's events and ends the turn.

use liftgate_chat_tools::ClientToolCall;
use liftgate_types::harness_prompt::DetectedHarness;

use super::*;
use crate::telemetry::ActiveTaskGuard;

/// A chat runtime's failure as the ACP-shaped error the turn pipeline reports.
pub(super) fn chat_turn_error(
    err: &(dyn std::error::Error + 'static),
    class: ErrorClass,
    retry_after_ms: Option<u64>,
    model: &str,
) -> AcpError {
    let detail = liftgate_types::error::format_error_chain(err);
    let model = model.to_owned();
    match class {
        ErrorClass::QuotaExhausted => AcpError::UpstreamQuotaExhausted {
            model,
            detail,
            model_only: false,
            retry_after_ms: None,
        },
        ErrorClass::RateLimited => AcpError::UpstreamRateLimited {
            model,
            detail,
            retry_after_ms,
            model_only: false,
        },
        ErrorClass::ContextOverflow => AcpError::ContextLengthExceeded { model, detail },
        class => AcpError::UpstreamFailed { class, detail },
    }
}

/// Starts the task that records a turn of `resolved`.
pub(super) fn begin_chat_task(
    telemetry: &Arc<TelemetryHub>,
    resolved: &ResolvedRequestProvider,
    protocol: TaskProtocol,
    req: &NormalizedTurnRequest,
    response_id: &str,
    model: &str,
) -> ActiveTaskGuard {
    let task = telemetry.begin_task(
        response_id.to_owned(),
        protocol,
        req.stream,
        req.requested_model
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| model.to_owned()),
        req.auxiliary_task,
        &req.messages,
    );
    task.set_provider_and_optimization(
        resolved.profile.id.as_str(),
        resolved.route,
        resolved.optimization.mode(),
    );
    task
}

/// The harness's tools as one turn offers them to the chat model.
pub(super) struct ChatTools {
    pub(super) client_tools: Vec<CanonicalToolSpec>,
    pub(super) detected_harness: Option<DetectedHarness>,
    pub(super) history_spill: Option<liftgate_spill::HistorySpill>,
    pub(super) catalog: Option<McpSessionCatalog>,
    pub(super) harness_id: &'static str,
    pub(super) orchestrator_mode: Option<&'static str>,
}

impl ChatTools {
    /// The request's tools virtualized to `budget` as the instance's optimization policy has it.
    /// A `native_chat` uses only the provider's own tools.
    pub(super) fn plan(
        task: &ActiveTaskGuard,
        cfg: &GatewayRuntimeConfig,
        resolved: &ResolvedRequestProvider,
        protocol: TaskProtocol,
        req: &NormalizedTurnRequest,
        native_chat: bool,
        budget: VirtualizerBudget,
    ) -> Self {
        let policy = &resolved.optimization;
        let (client_tools, detected_harness) = if native_chat {
            (Vec::new(), None)
        } else {
            let detected = req
                .detected_harness
                .or_else(|| detect_harness_by_tools(&req.client_tools));
            (req.client_tools.clone(), detected)
        };
        let history_spill = task.history_spill(
            cfg,
            resolved.profile.id.as_str(),
            policy,
            req.auxiliary_task.is_none() && !client_tools.is_empty(),
        );
        let catalog = (!client_tools.is_empty()
            && (policy.tool_virtualization
                || policy.code_mode_enhancements
                || history_spill.is_some()))
        .then(|| {
            partition_tools_with_config(
                match protocol {
                    TaskProtocol::OpenaiResponses => ProtocolHint::OpenAiResponses,
                    TaskProtocol::AnthropicMessages => ProtocolHint::AnthropicMessages,
                },
                &client_tools,
                VirtualizerPlanConfig {
                    session: McpSessionOptions {
                        enable_context_spill_reader: history_spill.is_some(),
                    },
                    target_mode: VirtualizationTargetMode::NativeApiTools,
                    budget_override: Some(budget),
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
            client_tools,
            detected_harness,
            history_spill,
            catalog,
        }
    }

    /// Captures what the turn forwards: its tools and the system blocks the gateway `injected`.
    pub(super) fn record_context(
        &self,
        task: &ActiveTaskGuard,
        resolved: &ResolvedRequestProvider,
        req: &NormalizedTurnRequest,
        injected: &[String],
    ) {
        if !task.captures_context() {
            return;
        }
        let (forwarded, forwarded_tool_count, forwarded_tool_bytes) = match &self.catalog {
            Some(cat) => (
                forwarded_tools_from_description(&cat.routing_table.describe(cat)),
                cat.wire_tools.len(),
                cat.wire_tool_bytes,
            ),
            None => (
                plain_forwarded_tools(&chat_wire_tools(&self.client_tools)),
                self.client_tools.len(),
                estimate_raw_tool_bytes(&self.client_tools),
            ),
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
            spill_enabled: self.history_spill.is_some(),
            cache_breakpoints_aligned: 0,
            zero_rtt_continuations: 0,
        });
    }
}

/// The client hung up.
pub(super) struct ClientGone;

/// One running turn, from its first event to its record.
pub(super) struct ChatTurn {
    pub(super) telemetry: Arc<TelemetryHub>,
    pub(super) task: ActiveTaskGuard,
    pub(super) events: mpsc::Sender<TurnEvent>,
    pub(super) req: NormalizedTurnRequest,
    pub(super) client_tools: Vec<CanonicalToolSpec>,
    pub(super) detected_harness: Option<DetectedHarness>,
    pub(super) response_id: String,
    pub(super) model: ModelId,
    /// Whether the turn continued a conversation the provider already had.
    pub(super) reused: bool,
    /// The turn's number in that conversation, from 1.
    pub(super) turn_index: u64,
    /// The request's first message the provider had not seen.
    pub(super) delta_start: usize,
    pub(super) text: String,
    pub(super) calls: Vec<CanonicalPart>,
}

impl ChatTurn {
    async fn send(&self, event: TurnEvent) -> Result<(), ClientGone> {
        self.events.send(event).await.map_err(|_| ClientGone)
    }

    pub(super) async fn thought(&self, delta: String) -> Result<(), ClientGone> {
        self.task.record_thought(&delta);
        self.send(TurnEvent::ThoughtDelta(delta)).await
    }

    pub(super) async fn text(&mut self, delta: String) -> Result<(), ClientGone> {
        self.text.push_str(&delta);
        self.task.record_text(&delta);
        self.send(TurnEvent::TextDelta(delta)).await
    }

    /// Hands a call to the harness. Its id is the one the client sees, here and in the history.
    pub(super) async fn client_call(&mut self, call: ClientToolCall) -> Result<(), ClientGone> {
        let ClientToolCall {
            call_id,
            name,
            arguments,
            is_custom,
            patch_repaired,
        } = call;
        let is_orchestrator = self
            .req
            .client_tools
            .iter()
            .find(|t| t.name == name)
            .is_some_and(is_code_mode_orchestrator_tool);
        self.task.record_client_tool(&name);
        self.task.begin_tool_call(ToolCallStart {
            call_id: call_id.clone(),
            route: ToolCallRoute::ClientRoundtrip,
            wire_tool_name: name.clone(),
            client_tool_name: Some(name.clone()),
            is_orchestrator,
            code_language: is_orchestrator
                .then(|| crate::tool_calls::script_language(is_custom, &arguments))
                .flatten(),
            wire_arguments: arguments.clone(),
            client_arguments: Some(arguments.clone()),
            v4a_auto_repaired: patch_repaired,
        });
        self.calls.push(CanonicalPart::ToolCall {
            call_id: call_id.clone(),
            name: name.clone(),
            arguments: arguments.clone(),
            is_custom,
        });
        self.send(TurnEvent::ClientToolCall {
            call_id,
            name,
            arguments,
            is_custom,
        })
        .await
    }

    pub(super) fn local_tool(&self, kind: LocalReplyKind) {
        match kind {
            LocalReplyKind::Search => self.task.record_zero_rtt_search(),
            LocalReplyKind::PreflightError | LocalReplyKind::DisabledTool => {
                self.task.record_zero_rtt_preflight_heal();
            }
            LocalReplyKind::SpillRead => self.task.record_zero_rtt_spill_read(),
        }
    }

    const fn routing_strategy(&self) -> LowCacheRoutingStrategy {
        if self.reused {
            LowCacheRoutingStrategy::PrefixHash
        } else {
            LowCacheRoutingStrategy::ColdNewSession
        }
    }

    pub(super) async fn fail(self, err: AcpError) {
        let routing_strategy = self.routing_strategy();
        self.task.fail_with_context(
            err.to_string(),
            Some(TurnCompletionDiagnostics {
                routing_strategy,
                delta_start_index: self.delta_start,
                session_turn_index: self.turn_index,
                ..TurnCompletionDiagnostics::for_failure(&self.req, None)
            }),
        );
        let _ = self.events.send(TurnEvent::Failed(Arc::new(err))).await;
    }

    /// Ends the turn. Chats report no token counts, and the record has none: `client_usage` only
    /// goes to the client.
    pub(super) async fn complete(mut self, stop_reason: &str, client_usage: AcpUsage) {
        self.save_continuation();
        let base_hash = format_conversation_hash_hex(&hash_conversation_state(
            None,
            &self.req.client_tools,
            WebToolBridgeConfig::default(),
            &self.model,
            &self.req.messages,
        ));
        let diagnostics = TurnCompletionDiagnostics {
            routing_strategy: self.routing_strategy(),
            delta_start_index: self.delta_start,
            session_turn_index: self.turn_index,
            base_state_hash_hex: &base_hash,
            reasoning_effort: None,
            web_cfg: WebToolBridgeConfig::default(),
            ..TurnCompletionDiagnostics::for_failure(&self.req, None)
        };
        self.task.complete_with_diagnostics(
            stop_reason.to_owned(),
            AcpUsage::default(),
            Some(diagnostics),
        );
        let _ = self
            .events
            .send(TurnEvent::Completed {
                replay: None,
                usage: client_usage,
                stop_reason: stop_reason.to_owned(),
            })
            .await;
    }

    /// Stores the history a Responses client continues with `previous_response_id`.
    fn save_continuation(&mut self) {
        if self.req.auxiliary_task.is_some() || !self.req.retain_response_history {
            return;
        }
        let mut parts = Vec::with_capacity(self.calls.len().saturating_add(1));
        if !self.text.trim().is_empty() {
            parts.push(CanonicalPart::Text(std::mem::take(&mut self.text)));
        }
        parts.append(&mut self.calls);
        let mut messages = self.req.messages.clone();
        if !parts.is_empty() {
            messages.push(CanonicalMessage {
                role: CanonicalRole::Assistant,
                parts,
            });
        }
        self.telemetry.provider_registry().save_continuation(
            std::mem::take(&mut self.response_id),
            StoredResponseContinuation {
                messages,
                developer_slots: self.req.developer_slots.clone(),
                client_tools: std::mem::take(&mut self.client_tools),
                detected_harness: self.detected_harness,
            },
        );
    }
}

/// The harness tools as the chat model is offered them, for full-context captures.
fn chat_wire_tools(tools: &[CanonicalToolSpec]) -> Vec<NativeWireTool> {
    tools
        .iter()
        .map(|spec| NativeWireTool {
            name: spec.name.clone(),
            description: spec.description.clone(),
            input_schema: match &spec.kind {
                CanonicalToolKind::Function { parameters_json } => {
                    normalize_mcp_object_schema(parameters_json)
                }
                CanonicalToolKind::Custom { .. } => json!({
                    "type": "object",
                    "properties": { "input": { "type": "string", "description": "Raw freeform tool input text." } },
                    "required": ["input"]
                }),
            },
            is_custom_freeform: false,
            custom_format: None,
        })
        .collect()
}
