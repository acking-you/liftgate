use super::*;

/// A Grok Bot failure as the ACP-shaped error the turn pipeline reports, classified by
/// [`GrokBotRuntimeError::error_class`].
pub(super) fn grok_bot_acp_error(
    err: &GrokBotRuntimeError,
    model: &str,
    turn_timeout_secs: u64,
) -> AcpError {
    let detail = liftgate_types::error::format_error_chain(err);
    match err.error_class() {
        _ if matches!(err, GrokBotRuntimeError::Timeout { stage: "turn", .. }) => {
            AcpError::TurnTimeout {
                seconds: turn_timeout_secs,
            }
        }
        ErrorClass::QuotaExhausted => AcpError::UpstreamQuotaExhausted {
            model: model.to_owned(),
            detail,
            model_only: false,
            retry_after_ms: None,
        },
        ErrorClass::RateLimited => AcpError::UpstreamRateLimited {
            model: model.to_owned(),
            detail,
            retry_after_ms: err.retry_after_ms(),
            model_only: false,
        },
        ErrorClass::ContextOverflow => AcpError::ContextLengthExceeded {
            model: model.to_owned(),
            detail,
        },
        class => AcpError::UpstreamFailed { class, detail },
    }
}

/// Runs a turn on a Grok Bot instance (`aiserver.v1.GrokBotService` over Connect RPC).
pub(super) async fn execute_grok_bot_turn(
    telemetry: &Arc<TelemetryHub>,
    cfg: &GatewayRuntimeConfig,
    resolved: ResolvedRequestProvider,
    protocol: TaskProtocol,
    mut req: NormalizedTurnRequest,
    response_id: String,
) -> Result<ActiveTurnStream, GatewayError> {
    prepare_driver_request(telemetry, &resolved, protocol, &mut req, &response_id)?;

    let registry = telemetry.provider_registry();
    let (resolved_model, _) = resolve_non_agy_model_and_effort(
        &resolved.profile,
        registry.catalog_for(&resolved.profile.id).as_deref(),
        &req,
    );
    let model = resolved_model.as_str().to_owned();
    let timeout_secs = cfg.limits.turn_timeout_secs().get();
    let native_chat =
        liftgate_types::provider::is_grok_bot_native_chat_mode(&resolved.profile, &model);
    let instance = match registry.grok_bot_instance_config(
        &resolved.profile,
        resolved.api_key.as_deref(),
        resolved.effective_proxy.clone(),
    ) {
        Ok(instance) => instance,
        Err(err) => {
            let err = GatewayError::Acp {
                source: grok_bot_acp_error(&err, &model, timeout_secs),
            };
            return Err(reject_before_task(
                telemetry,
                &resolved,
                protocol,
                &req,
                &response_id,
                err,
            ));
        }
    };

    let opt_mode = resolved.optimization.mode();
    let provider_id = resolved.profile.id.as_str().to_owned();
    let task_guard = telemetry.begin_task(
        response_id.clone(),
        protocol,
        req.stream,
        req.requested_model
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| model.clone()),
        req.auxiliary_task,
        &req.messages,
    );
    task_guard.set_provider_and_optimization(&provider_id, resolved.route, opt_mode);
    task_guard.bind_session(&format!("grok-bot:{provider_id}:{model}"), false, &model);

    let raw_system_bytes = system_slot_bytes(&req.messages);
    let raw_tool_count = req.client_tools.len();
    let raw_tool_bytes = estimate_raw_tool_bytes(&req.client_tools);
    // Native chat keeps Grok Bot's own tools and none of the harness's.
    let client_tools = if native_chat {
        Vec::new()
    } else {
        req.client_tools.clone()
    };
    let detected_harness = (!native_chat)
        .then(|| {
            req.detected_harness
                .or_else(|| detect_harness_by_tools(&client_tools))
        })
        .flatten();
    let history_spill = task_guard.history_spill(
        cfg,
        &provider_id,
        &resolved.optimization,
        req.auxiliary_task.is_none() && !client_tools.is_empty(),
    );
    let catalog = (!client_tools.is_empty()
        && (resolved.optimization.tool_virtualization
            || resolved.optimization.code_mode_enhancements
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
                budget_override: Some(VirtualizerBudget::NATIVE_PLATFORM_API),
                disable_virtualization: !resolved.optimization.tool_virtualization,
                disable_code_mode_enhancements: !resolved.optimization.code_mode_enhancements,
            },
            &mut NoopSpillSink,
        )
    });
    let (forwarded_tool_count, forwarded_tool_bytes) = catalog.as_ref().map_or(
        (client_tools.len(), estimate_raw_tool_bytes(&client_tools)),
        |c| (c.wire_tools.len(), c.wire_tool_bytes),
    );
    let harness_id = catalog
        .as_ref()
        .map(|c| c.profile_id)
        .or_else(|| detected_harness.map(|h| h.id()))
        .unwrap_or("generic");
    let orch_mode = catalog
        .as_ref()
        .and_then(|c| c.orchestrator_contract().map(|o| o.mode_id()));
    task_guard.set_tool_context(harness_id, orch_mode, 1);

    let rendered = if native_chat {
        std::borrow::Cow::Borrowed(req.messages.as_slice())
    } else {
        req.render_messages_for_outbound(0, None)
    };
    let distilled_caller_system_bytes = system_slot_bytes(&rendered);
    let (mut sys_blocks, conv_msgs, indices) = split_system_and_conversation_messages(
        &rendered,
        resolved.optimization.strip_billing_noise,
    );
    let caller_blocks = sys_blocks.len();
    let is_passthrough = matches!(opt_mode, OptimizationMode::Passthrough);
    if !native_chat && !is_passthrough && req.auxiliary_task.is_none() {
        let rules = build_grok_bot_bridge_rules(
            liftgate_provider_grok_bot::MCP_SERVER_ID,
            catalog
                .as_ref()
                .and_then(McpSessionCatalog::orchestrator_contract),
            catalog
                .as_ref()
                .map_or(&[], |c| c.virtualized_hubs.as_slice()),
            catalog.as_ref().is_some_and(|c| c.has_virtualized_dispatch),
        );
        if !rules.trim().is_empty() {
            sys_blocks.push(rules);
        }
    }
    if !native_chat
        && !is_passthrough
        && (req.gateway_web_search_injected || req.gateway_web_fetch_injected)
        && resolved.capabilities.supports_native_web_search
        && (req.enable_native_web_search || req.enable_native_web_fetch)
    {
        sys_blocks.push(HOSTED_WEB_NOTE.to_owned());
    }
    let injected = || {
        sys_blocks
            .get(caller_blocks..)
            .unwrap_or_default()
            .iter()
            .map(String::as_str)
    };
    let forwarded_system_bytes = injected()
        .map(str::len)
        .fold(distilled_caller_system_bytes, usize::saturating_add);
    if task_guard.captures_context() {
        let forwarded = match &catalog {
            Some(cat) => forwarded_tools_from_description(&cat.routing_table.describe(cat)),
            None => plain_forwarded_tools(&grok_bot_wire_tools(&client_tools)),
        };
        task_guard.record_forwarded_context(forwarded, injected());
        // Set now so a turn that fails before it completes keeps it too.
        task_guard.set_upstream_wire_summary(UpstreamWireSummary {
            provider_id: provider_id.clone(),
            driver: resolved.profile.driver,
            wire_protocol: resolved.capabilities.wire_protocol,
            optimization_mode: opt_mode,
            isomorphic_wire: false,
            raw_system_bytes,
            forwarded_system_bytes,
            raw_tool_count,
            raw_tool_bytes,
            forwarded_tool_count,
            forwarded_tool_bytes,
            spill_enabled: history_spill.is_some(),
            cache_breakpoints_aligned: 0,
            zero_rtt_continuations: 0,
        });
    }
    let system_instructions = (!sys_blocks.is_empty()).then(|| sys_blocks.join("\n\n"));
    // Media retention trims only the copy sent, so the history that decides bot reuse
    // stays the same when an eleventh image arrives.
    let outbound_messages = match retain_outbound_media(
        std::borrow::Cow::Borrowed(&conv_msgs),
        &resolved.optimization,
    ) {
        std::borrow::Cow::Owned(retained) => Some(retained),
        std::borrow::Cow::Borrowed(_) => None,
    };
    let anthropic = matches!(protocol, TaskProtocol::AnthropicMessages);
    let turn_request = GrokBotTurnRequest {
        model: model.clone(),
        system_instructions,
        messages: conv_msgs,
        outbound_messages,
        anthropic_tool_ids: anthropic,
        client_tools: client_tools.clone(),
        virtualized_catalog: catalog,
        history_spill,
        native_chat,
        ephemeral: req.auxiliary_task.is_some(),
        timeout: Duration::from_secs(timeout_secs),
    };
    let stream = match registry
        .grok_bot_pool()
        .execute_turn(&instance, turn_request)
        .await
    {
        Ok(stream) => stream,
        Err(start_error) => {
            let err = GatewayError::Acp {
                source: grok_bot_acp_error(&start_error.source, &model, timeout_secs),
            };
            let mut context = TurnCompletionDiagnostics::for_failure(&req, None);
            if let Some(warm) = start_error.warm {
                task_guard.bind_session(
                    &format!("grok-bot:{provider_id}:{}", warm.session_id),
                    true,
                    &model,
                );
                task_guard.set_tool_context(harness_id, orch_mode, warm.turn_index);
                task_guard.set_tool_transport(warm.tool_transport);
                context.routing_strategy = LowCacheRoutingStrategy::PrefixHash;
                context.delta_start_index = indices.delta(warm.delta_start_index);
                context.session_turn_index = warm.turn_index;
            }
            task_guard.fail_with_context(err.client_message(), Some(context));
            return Err(err);
        }
    };
    task_guard.bind_session(
        &format!("grok-bot:{provider_id}:{}", stream.session_id),
        stream.reused_warm_session,
        &model,
    );
    task_guard.set_tool_context(harness_id, orch_mode, stream.turn_index);
    task_guard.set_tool_transport(stream.tool_transport);

    let (events_tx, events_rx) = mpsc::channel::<TurnEvent>(cfg.limits.channel_capacity().get());
    let turn_cancel = CancellationToken::new();
    let cancel = turn_cancel.clone();
    let telemetry = Arc::clone(telemetry);
    let model_for_task = resolved_model.clone();
    let response_id_for_task = response_id.clone();
    let worker = tokio::spawn(async move {
        // The stream lives in this task: dropping it interrupts the bot's run.
        let mut stream = stream;
        let mut text = String::new();
        let mut calls: Vec<CanonicalPart> = Vec::new();
        let mut web = HostedWebCalls::default();
        let resp_stem = response_id_stem(&response_id_for_task).to_owned();
        let outcome = loop {
            let event = tokio::select! {
                biased;
                () = cancel.cancelled() => return,
                event = stream.events_rx.recv() => event,
            };
            match event {
                Some(Ok(GrokBotStreamEvent::Xml(event))) => task_guard.record_xml(event),
                Some(Ok(GrokBotStreamEvent::TextDelta(delta))) => {
                    text.push_str(&delta);
                    task_guard.record_text(&delta);
                    if events_tx.send(TurnEvent::TextDelta(delta)).await.is_err() {
                        return;
                    }
                }
                Some(Ok(GrokBotStreamEvent::ToolCall {
                    id,
                    name,
                    arguments_json,
                    is_custom,
                    patch_repaired,
                })) => {
                    // Telemetry and history use the id the client sees.
                    let call_id = if anthropic {
                        liftgate_provider_grok_bot::anthropic_grok_bot_tool_id(&id)
                    } else {
                        id
                    };
                    let is_orchestrator = req
                        .client_tools
                        .iter()
                        .find(|t| t.name == name)
                        .is_some_and(is_code_mode_orchestrator_tool);
                    task_guard.record_client_tool(&name);
                    task_guard.begin_tool_call(ToolCallStart {
                        call_id: call_id.clone(),
                        route: ToolCallRoute::ClientRoundtrip,
                        wire_tool_name: name.clone(),
                        client_tool_name: Some(name.clone()),
                        is_orchestrator,
                        code_language: is_orchestrator
                            .then(|| crate::tool_calls::script_language(is_custom, &arguments_json))
                            .flatten(),
                        wire_arguments: arguments_json.clone(),
                        client_arguments: Some(arguments_json.clone()),
                        v4a_auto_repaired: patch_repaired,
                    });
                    calls.push(CanonicalPart::ToolCall {
                        call_id: call_id.clone(),
                        name: name.clone(),
                        arguments: arguments_json.clone(),
                        is_custom,
                    });
                    let event = TurnEvent::ClientToolCall {
                        call_id,
                        name,
                        arguments: arguments_json,
                        is_custom,
                    };
                    if events_tx.send(event).await.is_err() {
                        return;
                    }
                }
                Some(Ok(GrokBotStreamEvent::HostedWeb(activity, report))) => {
                    web.record(&task_guard, &events_tx, &resp_stem, activity, report, None)
                        .await;
                }
                Some(Ok(GrokBotStreamEvent::ZeroRttLocalTool { kind })) => match kind {
                    LocalReplyKind::Search => task_guard.record_zero_rtt_search(),
                    LocalReplyKind::PreflightError | LocalReplyKind::DisabledTool => {
                        task_guard.record_zero_rtt_preflight_heal();
                    }
                    LocalReplyKind::SpillRead => task_guard.record_zero_rtt_spill_read(),
                },
                Some(Ok(GrokBotStreamEvent::Completed { stop_reason })) => break Ok(stop_reason),
                Some(Err(err)) => {
                    break Err(grok_bot_acp_error(
                        &err,
                        model_for_task.as_str(),
                        timeout_secs,
                    ));
                }
                None => break Err(AcpError::TransportClosed),
            }
        };

        let stop_reason = match outcome {
            Ok(stop_reason) => stop_reason,
            Err(err) => {
                task_guard.fail_with_context(
                    err.to_string(),
                    Some(TurnCompletionDiagnostics {
                        routing_strategy: if stream.reused_warm_session {
                            LowCacheRoutingStrategy::PrefixHash
                        } else {
                            LowCacheRoutingStrategy::ColdNewSession
                        },
                        delta_start_index: indices.delta(stream.delta_start_index),
                        session_turn_index: stream.turn_index,
                        ..TurnCompletionDiagnostics::for_failure(&req, None)
                    }),
                );
                let _ = events_tx.send(TurnEvent::Failed(Arc::new(err))).await;
                return;
            }
        };
        if req.auxiliary_task.is_none() && req.retain_response_history {
            let mut messages = req.messages.clone();
            let mut parts = Vec::with_capacity(calls.len().saturating_add(1));
            if !text.trim().is_empty() {
                parts.push(CanonicalPart::Text(text));
            }
            parts.extend(calls);
            if !parts.is_empty() {
                messages.push(CanonicalMessage {
                    role: CanonicalRole::Assistant,
                    parts,
                });
            }
            telemetry.provider_registry().save_continuation(
                response_id_for_task,
                StoredResponseContinuation {
                    messages,
                    developer_slots: req.developer_slots.clone(),
                    client_tools,
                    detected_harness,
                },
            );
        }
        let base_hash = format_conversation_hash_hex(&hash_conversation_state(
            None,
            &req.client_tools,
            WebToolBridgeConfig::default(),
            &model_for_task,
            &req.messages,
        ));
        let diagnostics = TurnCompletionDiagnostics {
            routing_strategy: if stream.reused_warm_session {
                LowCacheRoutingStrategy::PrefixHash
            } else {
                LowCacheRoutingStrategy::ColdNewSession
            },
            delta_start_index: indices.delta(stream.delta_start_index),
            session_turn_index: stream.turn_index,
            session_idle_ms: None,
            previous_session_context_tokens: 0,
            model_switched: false,
            previous_model: None,
            previous_response_id: req.previous_response_id.as_deref(),
            prefix_hash_hex: None,
            base_state_hash_hex: &base_hash,
            reasoning_effort: None,
            web_cfg: WebToolBridgeConfig::default(),
            acp_system_append: None,
            tools_delta_xml: None,
            outbound_acp_blocks: &[],
            messages: &req.messages,
            client_tools: &req.client_tools,
            distill_harness: req.distillation_harness(),
            developer_slots: &req.developer_slots,
        };
        let stop_reason = stop_reason.as_str().to_owned();
        let usage = AcpUsage::default();
        task_guard.complete_with_diagnostics(stop_reason.clone(), usage, Some(diagnostics));
        let _ = events_tx
            .send(TurnEvent::Completed {
                replay: None,
                usage,
                stop_reason,
            })
            .await;
    });

    Ok(ActiveTurnStream::from_parts(
        resolved_model,
        response_id,
        events_rx,
        turn_cancel.drop_guard(),
        worker,
    ))
}

/// The harness tools as the bot is offered them, for full-context captures.
fn grok_bot_wire_tools(tools: &[CanonicalToolSpec]) -> Vec<NativeWireTool> {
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
