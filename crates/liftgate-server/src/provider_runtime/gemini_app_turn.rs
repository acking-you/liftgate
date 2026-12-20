use super::*;

/// A Gemini App failure as the ACP-shaped error the turn pipeline reports, classified by
/// [`GeminiAppRuntimeError::error_class`].
pub(super) fn gemini_app_acp_error(
    err: &GeminiAppRuntimeError,
    model: &str,
    turn_timeout_secs: u64,
) -> AcpError {
    let detail = liftgate_types::error::format_error_chain(err);
    match err.error_class() {
        _ if matches!(err, GeminiAppRuntimeError::Timeout { stage: "turn", .. }) => {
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

/// Runs a turn on a Gemini App instance (`gemini.google.com` `StreamGenerate`).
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
    let instance = match registry.gemini_app_instance_config(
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
    task_guard.bind_session(&format!("gemini-app:{provider_id}:{model}"), false, &model);
    task_guard.set_tool_context("generic", None, 1);

    let client_tools = req.client_tools.clone();
    let detected_harness = req
        .detected_harness
        .or_else(|| detect_harness_by_tools(&client_tools));

    let rendered = req.render_messages_for_outbound(0, None);
    let (sys_blocks, conv_msgs, _) = split_system_and_conversation_messages(
        &rendered,
        resolved.optimization.strip_billing_noise,
    );
    let system_instructions = (!sys_blocks.is_empty()).then(|| sys_blocks.join("\n\n"));

    let turn_request = GeminiAppTurnRequest {
        model: model.clone(),
        system_instructions,
        messages: conv_msgs,
        client_tools: client_tools.clone(),
        native_chat: false,
        ephemeral: req.auxiliary_task.is_some(),
        timeout: Duration::from_secs(timeout_secs),
    };
    let stream = match registry
        .gemini_app_pool()
        .execute_turn(&instance, turn_request)
        .await
    {
        Ok(stream) => stream,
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
    task_guard.bind_session(
        &format!("gemini-app:{provider_id}:{}", stream.session_id),
        stream.reused_conversation,
        &model,
    );
    task_guard.set_tool_context("generic", None, stream.turn_index);
    task_guard.set_tool_transport(if client_tools.is_empty() {
        ClientToolTransport::None
    } else {
        ClientToolTransport::XmlFallback {
            reason: liftgate_xml_tools::FallbackReason::DesktopPluginUnsupported,
        }
    });

    let (events_tx, events_rx) = mpsc::channel::<TurnEvent>(cfg.limits.channel_capacity().get());
    let turn_cancel = CancellationToken::new();
    let cancel = turn_cancel.clone();
    let telemetry = Arc::clone(telemetry);
    let model_for_task = resolved_model.clone();
    let response_id_for_task = response_id.clone();
    let worker = tokio::spawn(async move {
        let mut stream = stream;
        let mut text = String::new();
        let mut calls: Vec<CanonicalPart> = Vec::new();
        let outcome = loop {
            let event = tokio::select! {
                biased;
                () = cancel.cancelled() => return,
                event = stream.events_rx.recv() => event,
            };
            match event {
                Some(Ok(GeminiAppStreamEvent::Xml(event))) => task_guard.record_xml(event),
                Some(Ok(GeminiAppStreamEvent::TextDelta(delta))) => {
                    text.push_str(&delta);
                    task_guard.record_text(&delta);
                    if events_tx.send(TurnEvent::TextDelta(delta)).await.is_err() {
                        return;
                    }
                }
                Some(Ok(GeminiAppStreamEvent::ToolCall {
                    id,
                    name,
                    arguments_json,
                    is_custom,
                })) => {
                    task_guard.record_client_tool(&name);
                    task_guard.begin_tool_call(ToolCallStart {
                        call_id: id.clone(),
                        route: ToolCallRoute::ClientRoundtrip,
                        wire_tool_name: name.clone(),
                        client_tool_name: Some(name.clone()),
                        wire_arguments: arguments_json.clone(),
                        client_arguments: Some(arguments_json.clone()),
                        is_orchestrator: false,
                        code_language: None,
                        v4a_auto_repaired: false,
                    });
                    calls.push(CanonicalPart::ToolCall {
                        call_id: id.clone(),
                        name: name.clone(),
                        arguments: arguments_json.clone(),
                        is_custom,
                    });
                    if events_tx
                        .send(TurnEvent::ClientToolCall {
                            call_id: id,
                            name,
                            arguments: arguments_json,
                            is_custom,
                        })
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
                Some(Ok(GeminiAppStreamEvent::Completed { stop_reason })) => {
                    break Ok(stop_reason.as_str().to_owned());
                }
                Some(Err(err)) => {
                    break Err(gemini_app_acp_error(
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
                        routing_strategy: if stream.reused_conversation {
                            LowCacheRoutingStrategy::PrefixHash
                        } else {
                            LowCacheRoutingStrategy::ColdNewSession
                        },
                        delta_start_index: stream.delta_start_index,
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
            routing_strategy: if stream.reused_conversation {
                LowCacheRoutingStrategy::PrefixHash
            } else {
                LowCacheRoutingStrategy::ColdNewSession
            },
            delta_start_index: stream.delta_start_index,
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
