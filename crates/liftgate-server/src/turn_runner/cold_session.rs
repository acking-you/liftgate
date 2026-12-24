use super::*;
use liftgate_types::{error::ProtocolError, harness_prompt::DetectedHarness};

/// Each new agy endpoint advertises a catalog and matching prompt from
/// the *current* request. The last turn may have used tool_choice=none.
pub(super) struct AgyMcpRegistration {
    pub(super) handle: Arc<McpSessionHandle>,
    pub(super) system_append: String,
    pub(super) tools_spill: Option<String>,
}

impl AgyMcpRegistration {
    pub(super) fn prepare(
        server: &LoopbackMcpServer,
        protocol: TaskProtocol,
        req: &NormalizedTurnRequest,
        web_cfg: WebToolBridgeConfig,
        config: ResumableSessionConfig,
        nonce: &str,
        spill_store: &mut Option<SpillStore>,
    ) -> Self {
        let proto_hint = match protocol {
            TaskProtocol::OpenaiResponses => ProtocolHint::OpenAiResponses,
            TaskProtocol::AnthropicMessages => ProtocolHint::AnthropicMessages,
        };
        let catalog = liftgate_tool_virtualizer::partition_tools_with_config(
            proto_hint,
            &req.client_tools,
            liftgate_tool_virtualizer::VirtualizerPlanConfig {
                session: crate::mcp_bridge::McpSessionOptions {
                    enable_context_spill_reader: config.enable_context_spill_reader
                        && spill_store.is_some(),
                },
                target_mode: liftgate_tool_virtualizer::VirtualizationTargetMode::AgyAcp,
                budget_override: None,
                enable_lazy_schemas: !config.passthrough,
                disable_virtualization: !config.tool_virtualization,
                disable_code_mode_enhancements: !config.code_mode_enhancements,
            },
            spill_store,
        );
        let (system_append, tools_spill) = if config.passthrough {
            (req.system_instructions.clone().unwrap_or_default(), None)
        } else {
            build_session_system_append_for_mcp_with_spill_sink(
                req.system_instructions.as_deref(),
                catalog.prompt_spec(),
                web_cfg,
                nonce,
                spill_store,
            )
        };
        let handle = server.register_agy_session(catalog, config.passthrough);
        Self {
            handle,
            system_append,
            tools_spill,
        }
    }
}

/// The same full-history prompt, tool registration and lease setup serve both first
/// checkout and recovery from a stalled worker.
pub(super) struct ColdSessionPlan<'a> {
    req: &'a NormalizedTurnRequest,
    messages: &'a [CanonicalMessage],
    model: &'a ModelId,
    web_cfg: WebToolBridgeConfig,
    harness: Option<DetectedHarness>,
    nonce: Arc<str>,
    handle: Option<Arc<McpSessionHandle>>,
    system_append: String,
    resumable_config: ResumableSessionConfig,
    tools_spill: Option<String>,
    blocks: Vec<AcpPromptBlock>,
}

impl<'a> ColdSessionPlan<'a> {
    #[expect(
        clippy::too_many_arguments,
        reason = "cold checkout renders canonical history with the caller's protocol and optimization policy"
    )]
    pub(super) fn prepare(
        req: &'a NormalizedTurnRequest,
        messages: &'a [CanonicalMessage],
        model: &'a ModelId,
        web_cfg: WebToolBridgeConfig,
        optimization: &OptimizationPolicy,
        harness: Option<DetectedHarness>,
        bridge: Option<(&LoopbackMcpServer, TaskProtocol)>,
        task_guard: &ActiveTaskGuard,
        spill_store: &mut Option<SpillStore>,
    ) -> Result<Self, ProtocolError> {
        let nonce = gateway_process_tool_nonce();
        let resumable_config = ResumableSessionConfig {
            // Filled when the session is opened on its selected backend.
            client_workspace: false,
            own_agent: false,
            mcp_enabled: bridge.is_some(),
            relative_mcp_prompt: bridge.is_some(),
            passthrough: matches!(
                optimization.mode(),
                liftgate_types::provider::OptimizationMode::Passthrough
            ),
            tool_virtualization: optimization.tool_virtualization,
            code_mode_enhancements: optimization.code_mode_enhancements,
            enable_context_spill_reader: spill_store.is_some(),
        };
        let mut mcp_session_handle: Option<Arc<McpSessionHandle>> = None;
        let (system_append, initial_tools_spill) = if let Some((mcp_srv, protocol)) = bridge {
            let registration = AgyMcpRegistration::prepare(
                mcp_srv,
                protocol,
                req,
                web_cfg,
                resumable_config,
                &nonce,
                spill_store,
            );
            registration
                .handle
                .record_bridge_rules(&registration.system_append);
            let mut spill = registration.tools_spill;
            if !resumable_config.passthrough {
                registration.handle.append_workspace(
                    &mut spill,
                    req.tool_constraints.as_deref(),
                    false,
                );
            }
            mcp_session_handle = Some(registration.handle);
            (registration.system_append, spill)
        } else {
            build_session_system_append_with_spill_sink(
                req.system_instructions.as_deref(),
                &req.client_tools,
                web_cfg,
                &nonce,
                spill_store,
            )
        };

        let initial_tools_spill =
            with_tool_choice(initial_tools_spill, mcp_session_handle.as_deref(), req);
        let outbound = crate::provider_runtime::retain_outbound_media(
            req.render_message_slice_for_outbound(messages, 0, harness),
            optimization,
        );
        let mut observed_spill = ObservedSpillSink::new(spill_store, task_guard, &[], messages);
        let blocks = build_acp_prompt_plan_with_options(
            &outbound,
            &nonce,
            true,
            initial_tools_spill.as_deref(),
            optimization.strip_billing_noise,
            &mut observed_spill,
        )?;
        observed_spill.finish();
        Ok(Self {
            req,
            messages,
            model,
            web_cfg,
            harness: req.distillation_harness_with(harness),
            nonce,
            handle: mcp_session_handle,
            system_append,
            resumable_config,
            tools_spill: initial_tools_spill,
            blocks,
        })
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "applies one checkout deadline across session creation and configuration"
    )]
    pub(super) async fn open<B: AcpBackend>(
        self,
        provider_id: String,
        backend: &Arc<B>,
        agy_backends: Option<Arc<crate::agy_instances::AgyBackendPool<B>>>,
        pool: &Arc<SessionPool>,
        mode: &AcpModeId,
        telemetry: &TelemetryHub,
        deadline: Instant,
        timeout_secs: u64,
        retire: bool,
    ) -> Result<
        (
            SessionLeaseGuard<B>,
            Vec<AcpPromptBlock>,
            TurnRoutingMetadata,
        ),
        AcpError,
    > {
        let guard = timeout_at(deadline, async {
            let created = if let Some(handle) = &self.handle {
                let created = backend
                    .create_session_with_mcp(
                        &self.system_append,
                        std::slice::from_ref(handle.server_config()),
                    )
                    .await?;
                telemetry.record_mcp_session_registered(handle.catalog().is_passthrough);
                created
            } else {
                backend.create_session(&self.system_append).await?
            };
            // From this point every return, including a dropped configuration future,
            // retires the process-per-session worker unless the lease is handed off.
            let guard = SessionLeaseGuard::new_fresh(
                created.session_id,
                provider_id,
                self.nonce,
                self.model.clone(),
                self.req.client_tools.clone(),
                self.messages.len(),
                Arc::clone(pool),
                Arc::clone(backend),
            )
            .with_agy_backends(agy_backends)
            .with_resumable_context(
                Arc::from(self.system_append.as_str()),
                ResumableSessionConfig {
                    client_workspace: backend.uses_client_workspace(),
                    own_agent: backend.takes_main_agent(),
                    ..self.resumable_config
                },
            )
            .with_mcp_handle(self.handle);
            configure_new_session(
                backend.as_ref(),
                guard.session_id(),
                self.model,
                mode,
                &created.modes,
            )
            .await?;
            Ok::<_, AcpError>(guard)
        })
        .await
        .map_err(|_| AcpError::TurnTimeout {
            seconds: timeout_secs,
        })??;
        let mut route = TurnRoutingMetadata {
            routing_strategy: LowCacheRoutingStrategy::ColdNewSession,
            delta_start_index: 0,
            session_turn_index: 1,
            session_idle_ms: None,
            previous_session_context_tokens: 0,
            model_switched: false,
            previous_model: None,
            prefix_hash_hex: None,
            base_state_hash_hex: String::new(),
            acp_system_append: None,
            tools_delta_xml: None,
            distill_harness: self.harness,
        };
        if self.req.auxiliary_task.is_none() {
            let routing = compute_routing_plan(
                self.req.system_instructions.as_deref(),
                &self.req.client_tools,
                self.web_cfg,
                self.model,
                self.messages,
            );
            if self
                .messages
                .iter()
                .any(|m| m.role == CanonicalRole::Assistant)
            {
                route.routing_strategy = LowCacheRoutingStrategy::ColdMidConversationRebuild;
            }
            route.prefix_hash_hex = routing
                .prefix_lookup
                .map(|(hash, _)| format_conversation_hash_hex(&hash));
            route.base_state_hash_hex =
                format_conversation_hash_hex(&routing.base_state_hash_before_reply);
            route.acp_system_append = Some(self.system_append);
            route.tools_delta_xml = self.tools_spill;
            if !retire {
                guard.set_in_flight_hashes(vec![
                    routing.base_state_hash_before_reply,
                    hash_dialogue_state(self.model, self.messages),
                ]);
            }
        }
        Ok((guard, self.blocks, route))
    }
}
