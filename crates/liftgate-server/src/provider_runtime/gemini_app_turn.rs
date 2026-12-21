use super::*;

/// The tool catalog travels in the prompt, so it is held to the budget of a chat session rather
/// than to that of an API's `tools` array.
const CATALOG_BUDGET: VirtualizerBudget = VirtualizerBudget::CODEX_AGY_ACP;

/// A Gemini App failure as the ACP-shaped error the turn pipeline reports, classified by
/// [`GeminiAppRuntimeError::error_class`].
fn gemini_app_acp_error(
    err: &GeminiAppRuntimeError,
    model: &str,
    turn_timeout_secs: u64,
) -> AcpError {
    if matches!(err, GeminiAppRuntimeError::Timeout { .. }) {
        return AcpError::TurnTimeout {
            seconds: turn_timeout_secs,
        };
    }
    chat_turn_error(err, err.error_class(), err.retry_after_ms(), model)
}

/// Runs a turn on a Gemini App instance (the web chat of `gemini.google.com`).
pub(super) async fn execute_gemini_app_turn(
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
    let instance = match GeminiAppInstanceConfig::from_profile(
        &resolved.profile,
        resolved.api_key.as_deref(),
        resolved.effective_proxy.clone(),
    ) {
        Ok(instance) => instance,
        Err(err) => {
            let err = GatewayError::Acp {
                source: gemini_app_acp_error(&err, &model, timeout_secs),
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
    let tools = ChatTools::plan(
        &task_guard,
        cfg,
        &resolved,
        protocol,
        &req,
        false,
        CATALOG_BUDGET,
    );

    let rendered = req.render_messages_for_outbound(0, None);
    let (mut sys_blocks, conv_msgs, indices) = split_system_and_conversation_messages(
        &rendered,
        resolved.optimization.strip_billing_noise,
    );
    let caller_blocks = sys_blocks.len();
    if !tools.client_tools.is_empty()
        && !matches!(resolved.optimization.mode(), OptimizationMode::Passthrough)
    {
        let catalog = tools.catalog.as_ref();
        sys_blocks.push(build_gemini_app_bridge_rules(
            catalog.and_then(McpSessionCatalog::orchestrator_contract),
            catalog.map_or(&[], |c| c.virtualized_hubs.as_slice()),
            catalog.is_some_and(|c| c.has_virtualized_dispatch),
        ));
    }
    tools.record_context(
        &task_guard,
        &resolved,
        &req,
        sys_blocks.get(caller_blocks..).unwrap_or_default(),
    );
    let system_instructions = (!sys_blocks.is_empty()).then(|| sys_blocks.join("\n\n"));
    let input_bytes = system_instructions.as_deref().map_or(0, str::len)
        + tools.catalog.as_ref().map_or_else(
            || estimate_raw_tool_bytes(&tools.client_tools),
            |c| c.wire_tool_bytes,
        )
        + conv_msgs.iter().map(message_bytes).sum::<usize>();

    let stream = registry.gemini_app_pool().execute_turn(
        &instance,
        GeminiAppTurnRequest {
            system_instructions,
            messages: conv_msgs,
            client_tools: tools.client_tools.clone(),
            virtualized_catalog: tools.catalog,
            history_spill: tools.history_spill,
            ephemeral: req.auxiliary_task.is_some(),
            timeout: Duration::from_secs(timeout_secs),
        },
    );
    task_guard.bind_session(
        &format!("gemini-app:{provider_id}:{}", stream.session_id),
        stream.reused_conversation,
        &model,
    );
    task_guard.set_tool_context(tools.harness_id, tools.orchestrator_mode, stream.turn_index);
    task_guard.set_tool_transport(if tools.client_tools.is_empty() {
        ClientToolTransport::None
    } else {
        ClientToolTransport::XmlFallback {
            reason: liftgate_xml_tools::FallbackReason::ChatOnly,
        }
    });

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
        reused: stream.reused_conversation,
        turn_index: stream.turn_index,
        delta_start: indices.delta(stream.delta_start_index),
        text: String::new(),
        calls: Vec::new(),
    };
    let worker = tokio::spawn(async move {
        // The stream lives in this task: dropping it cancels the turn.
        let mut stream = stream;
        let mut output_bytes = 0usize;
        loop {
            let event = tokio::select! {
                biased;
                () = cancel.cancelled() => return,
                event = stream.events_rx.recv() => event,
            };
            let sent = match event {
                Some(Ok(GeminiAppStreamEvent::Xml(event))) => {
                    turn.task.record_xml(event);
                    Ok(())
                }
                Some(Ok(GeminiAppStreamEvent::ThoughtDelta(delta))) => {
                    output_bytes += delta.len();
                    turn.thought(delta).await
                }
                Some(Ok(GeminiAppStreamEvent::TextDelta(delta))) => {
                    output_bytes += delta.len();
                    turn.text(delta).await
                }
                Some(Ok(GeminiAppStreamEvent::ToolCall(call))) => {
                    output_bytes += call.name.len() + call.arguments.len();
                    turn.client_call(call).await
                }
                Some(Ok(GeminiAppStreamEvent::LocalTool(kind))) => {
                    turn.local_tool(kind);
                    Ok(())
                }
                Some(Ok(GeminiAppStreamEvent::Completed { stop_reason })) => {
                    // The chat reports no token counts, and a harness that sees none never
                    // compacts: the service would silently forget the start of the conversation.
                    let usage = AcpUsage {
                        input_tokens: estimated_tokens(input_bytes),
                        output_tokens: estimated_tokens(output_bytes),
                        total_tokens: estimated_tokens(input_bytes + output_bytes),
                        ..AcpUsage::default()
                    };
                    return turn.complete(stop_reason.as_str(), usage).await;
                }
                Some(Err(err)) => {
                    let err = gemini_app_acp_error(&err, turn.model.as_str(), timeout_secs);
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

/// The bytes of `message` that the chat gets as text.
fn message_bytes(message: &CanonicalMessage) -> usize {
    message
        .parts
        .iter()
        .map(|part| match part {
            CanonicalPart::Text(text)
            | CanonicalPart::Reasoning(text)
            | CanonicalPart::SignedThinking { thinking: text, .. } => text.len(),
            CanonicalPart::ToolCall {
                name, arguments, ..
            } => name.len() + arguments.len(),
            CanonicalPart::ToolResult { output, .. } => output.len(),
            CanonicalPart::ImageBase64 { .. } | CanonicalPart::RedactedThinking { .. } => 0,
        })
        .sum()
}

fn estimated_tokens(bytes: usize) -> u64 {
    u64::try_from(bytes.div_ceil(4)).unwrap_or(u64::MAX)
}
