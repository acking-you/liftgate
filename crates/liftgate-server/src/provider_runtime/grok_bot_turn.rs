use super::*;

/// A Grok Bot failure as the ACP-shaped error the turn pipeline reports, classified by
/// [`GrokBotRuntimeError::error_class`].
pub(super) fn grok_bot_acp_error(
    err: &GrokBotRuntimeError,
    model: &str,
    turn_timeout_secs: u64,
) -> AcpError {
    if matches!(err, GrokBotRuntimeError::Timeout { stage: "turn", .. }) {
        return AcpError::TurnTimeout {
            seconds: turn_timeout_secs,
        };
    }
    chat_turn_error(err, err.error_class(), err.retry_after_ms(), model)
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

    let provider_id = resolved.profile.id.as_str().to_owned();
    let task_guard = begin_chat_task(telemetry, &resolved, protocol, &req, &response_id, &model);
    task_guard.bind_session(&format!("grok-bot:{provider_id}:{model}"), false, &model);
    // Native chat keeps Grok Bot's own tools and none of the harness's.
    let tools = ChatTools::plan(
        &task_guard,
        cfg,
        &resolved,
        protocol,
        &req,
        native_chat,
        VirtualizerBudget::NATIVE_PLATFORM_API,
    );
    task_guard.set_tool_context(tools.harness_id, tools.orchestrator_mode, 1);

    let rendered = if native_chat {
        std::borrow::Cow::Borrowed(req.messages.as_slice())
    } else {
        req.render_messages_for_outbound(0, None)
    };
    let (mut sys_blocks, conv_msgs, indices) = split_system_and_conversation_messages(
        &rendered,
        resolved.optimization.strip_billing_noise,
    );
    let caller_blocks = sys_blocks.len();
    let is_passthrough = matches!(resolved.optimization.mode(), OptimizationMode::Passthrough);
    if !native_chat && !is_passthrough && req.auxiliary_task.is_none() {
        let rules = build_grok_bot_bridge_rules(
            liftgate_provider_grok_bot::MCP_SERVER_ID,
            tools
                .catalog
                .as_ref()
                .and_then(McpSessionCatalog::orchestrator_contract),
            tools
                .catalog
                .as_ref()
                .map_or(&[], |c| c.virtualized_hubs.as_slice()),
            tools
                .catalog
                .as_ref()
                .is_some_and(|c| c.has_virtualized_dispatch),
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
    tools.record_context(
        &task_guard,
        &resolved,
        &req,
        sys_blocks.get(caller_blocks..).unwrap_or_default(),
    );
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
        client_tools: tools.client_tools.clone(),
        virtualized_catalog: tools.catalog,
        history_spill: tools.history_spill,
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
                task_guard.set_tool_context(
                    tools.harness_id,
                    tools.orchestrator_mode,
                    warm.turn_index,
                );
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
    task_guard.set_tool_context(tools.harness_id, tools.orchestrator_mode, stream.turn_index);
    task_guard.set_tool_transport(stream.tool_transport);

    let (events_tx, events_rx) = mpsc::channel::<TurnEvent>(cfg.limits.channel_capacity().get());
    let turn_cancel = CancellationToken::new();
    let cancel = turn_cancel.clone();
    let mut turn = ChatTurn {
        telemetry: Arc::clone(telemetry),
        task: task_guard,
        events: events_tx,
        req,
        client_tools: tools.client_tools,
        detected_harness: tools.detected_harness,
        response_id: response_id.clone(),
        model: resolved_model.clone(),
        reused: stream.reused_warm_session,
        turn_index: stream.turn_index,
        delta_start: indices.delta(stream.delta_start_index),
        text: String::new(),
        calls: Vec::new(),
    };
    let worker = tokio::spawn(async move {
        // The stream lives in this task: dropping it interrupts the bot's run.
        let mut stream = stream;
        let mut web = HostedWebCalls::default();
        let resp_stem = response_id_stem(&turn.response_id).to_owned();
        loop {
            let event = tokio::select! {
                biased;
                () = cancel.cancelled() => return,
                event = stream.events_rx.recv() => event,
            };
            let sent = match event {
                Some(Ok(GrokBotStreamEvent::Xml(event))) => {
                    turn.task.record_xml(event);
                    Ok(())
                }
                Some(Ok(GrokBotStreamEvent::TextDelta(delta))) => turn.text(delta).await,
                Some(Ok(GrokBotStreamEvent::ToolCall(mut call))) => {
                    if anthropic {
                        call.call_id =
                            liftgate_provider_grok_bot::anthropic_grok_bot_tool_id(&call.call_id);
                    }
                    turn.client_call(call).await
                }
                Some(Ok(GrokBotStreamEvent::HostedWeb(activity, report))) => {
                    web.record(&turn.task, &turn.events, &resp_stem, activity, report, None)
                        .await;
                    Ok(())
                }
                Some(Ok(GrokBotStreamEvent::ZeroRttLocalTool { kind })) => {
                    turn.local_tool(kind);
                    Ok(())
                }
                Some(Ok(GrokBotStreamEvent::Completed { stop_reason })) => {
                    return turn
                        .complete(stop_reason.as_str(), AcpUsage::default())
                        .await;
                }
                Some(Err(err)) => {
                    let err = grok_bot_acp_error(&err, turn.model.as_str(), timeout_secs);
                    return turn.fail(err).await;
                }
                None => return turn.fail(AcpError::TransportClosed).await,
            };
            if let Err(ClientGone) = sent {
                return;
            }
        }
    });

    Ok(ActiveTurnStream::from_parts(
        resolved_model,
        response_id,
        events_rx,
        turn_cancel.drop_guard(),
        worker,
    ))
}
