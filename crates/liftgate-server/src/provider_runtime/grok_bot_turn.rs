use super::*;

/// Maps a [`GrokBotRuntimeError`] into a typed [`AcpError`] preserving both its route-graph
/// [`ErrorClass`] and any upstream `Retry-After` backoff duration.
pub(super) fn map_grok_bot_error_to_acp(err: &GrokBotRuntimeError, model: &str) -> AcpError {
    let detail = liftgate_types::error::format_error_chain(err);
    let retry_after_ms = err.retry_after_ms();
    match err.error_class() {
        ErrorClass::QuotaExhausted => AcpError::UpstreamQuotaExhausted {
            model: model.to_owned(),
            detail,
        },
        ErrorClass::RateLimited => AcpError::UpstreamRateLimited {
            model: model.to_owned(),
            detail,
            retry_after_ms,
        },
        ErrorClass::ContextOverflow => AcpError::ContextLengthExceeded {
            model: model.to_owned(),
            detail,
        },
        ErrorClass::Timeout => {
            let seconds = match err {
                GrokBotRuntimeError::Timeout { elapsed_ms, .. } => (elapsed_ms / 1_000).max(1),
                _ => 30,
            };
            AcpError::TurnTimeout { seconds }
        }
        other_class => AcpError::UpstreamFailed {
            class: other_class,
            detail,
        },
    }
}

/// Maps a pre-stream [`GrokBotRuntimeError`] into a [`GatewayError`] with accurate HTTP status,
/// stable wire error kind, [`ErrorClass`], and `Retry-After` metadata.
pub(super) fn map_grok_bot_error_to_gateway(
    err: &GrokBotRuntimeError,
    model: &str,
) -> GatewayError {
    let detail = liftgate_types::error::format_error_chain(err);
    match err.error_class() {
        ErrorClass::AuthFailed => {
            let openai_code = if matches!(
                err,
                GrokBotRuntimeError::Auth {
                    source: GrokBotAuthError::MissingCredentials { .. }
                        | GrokBotAuthError::DesktopSignInNotFound { .. }
                }
            ) {
                "missing_api_key"
            } else {
                "invalid_api_key"
            };
            GatewayError::UpstreamProviderHttp {
                status: StatusCode::UNAUTHORIZED,
                openai_type: "authentication_error",
                openai_code,
                anthropic_type: "authentication_error",
                message: detail,
            }
        }
        ErrorClass::ModelUnavailable => GatewayError::UpstreamProviderHttp {
            status: StatusCode::NOT_FOUND,
            openai_type: "not_found_error",
            openai_code: "model_not_found",
            anthropic_type: "not_found_error",
            message: detail,
        },
        ErrorClass::QuotaExhausted
        | ErrorClass::RateLimited
        | ErrorClass::ContextOverflow
        | ErrorClass::Timeout
        | ErrorClass::InvalidRequest
        | ErrorClass::UpstreamUnavailable
        | ErrorClass::Connection
        | ErrorClass::Protocol
        | ErrorClass::SlowStart
        | ErrorClass::Any
        | ErrorClass::Unknown => GatewayError::Acp {
            source: map_grok_bot_error_to_acp(err, model),
        },
    }
}

fn restore_anthropic_grok_bot_call_ids(
    registry: &ProviderRuntimeRegistry,
    messages: &mut [CanonicalMessage],
) {
    for msg in messages {
        for part in &mut msg.parts {
            let call_id = match part {
                CanonicalPart::ToolCall { call_id, .. }
                | CanonicalPart::ToolResult { call_id, .. } => call_id,
                _ => continue,
            };
            if let Some(original) = registry.resolve_grok_bot_call_id(call_id) {
                *call_id = original;
            } else if let Some(rest) = call_id.strip_prefix("toolu_") {
                *call_id = format!("call_{rest}");
            }
        }
    }
}

fn direct_forwarded_tools(client_tools: &[CanonicalToolSpec]) -> Vec<CapturedForwardedTool> {
    client_tools
        .iter()
        .map(|spec| {
            let schema_str = match &spec.kind {
                CanonicalToolKind::Function { parameters_json } => {
                    normalize_mcp_object_schema(parameters_json).to_string()
                }
                CanonicalToolKind::Custom { .. } => json!({
                    "type": "object",
                    "properties": {
                        "input": { "type": "string", "description": "Raw freeform tool input text." }
                    },
                    "required": ["input"]
                })
                .to_string(),
            };
            CapturedForwardedTool {
                bytes: spec
                    .name
                    .len()
                    .saturating_add(spec.description.as_deref().map_or(0, str::len))
                    .saturating_add(schema_str.len()),
                name: spec.name.clone(),
                role: CatalogWireRole::Direct,
                kind: ForwardedToolKind::Function,
                description: spec.description.clone(),
                input_schema: schema_str,
                serves: vec![spec.name.clone()],
            }
        })
        .collect()
}

fn build_spill_tool_handler(
    catalog: Option<McpSessionCatalog>,
    client_tools: Vec<CanonicalToolSpec>,
    tool_outputs: Arc<HashMap<String, String>>,
) -> Option<GrokBotToolHandler> {
    let cat = catalog?;
    if tool_outputs.is_empty() {
        return None;
    }
    Some(Arc::new(move |wire_name: &str, args: &Value| {
        match cat
            .routing_table
            .resolve_call(wire_name, args, &client_tools)
        {
            VirtualizedCallDecision::ReadContextSpill {
                path,
                start_line,
                byte_offset,
                max_lines,
                query,
            } => {
                let result = tool_outputs
                    .get(&path)
                    .ok_or_else(|| "Unknown tool output in this request.".to_owned())
                    .and_then(|output| {
                        crate::spill_store::SpillStore::read_slice_from(
                            output.as_bytes(),
                            &path,
                            start_line,
                            byte_offset,
                            max_lines,
                            query.as_deref(),
                        )
                        .map_err(|e| e.to_string())
                    });
                match result {
                    Ok(slice) => Some(DynamicToolDisposition::LocalReply {
                        text: slice,
                        is_error: false,
                    }),
                    Err(message) => Some(DynamicToolDisposition::LocalReply {
                        text: message,
                        is_error: true,
                    }),
                }
            }
            VirtualizedCallDecision::LocalReply { .. }
            | VirtualizedCallDecision::ForwardToClient { .. } => None,
        }
    }))
}

/// Dispatches a normalized turn through `ProviderRuntimeRegistry::grok_bot_pool()` over
/// Cursor Connect RPC (`aiserver.v1.GrokBotService`).
pub(super) async fn execute_grok_bot_turn(
    telemetry: &Arc<TelemetryHub>,
    cfg: &GatewayRuntimeConfig,
    resolved: ResolvedRequestProvider,
    protocol: TaskProtocol,
    mut req: NormalizedTurnRequest,
    response_id: String,
    conversation_keys: &[String],
) -> Result<ActiveTurnStream, GatewayError> {
    prepare_driver_request(telemetry, &resolved, protocol, &mut req, &response_id)?;

    let registry = telemetry.provider_registry();
    let live_catalog = registry.catalog_for(&resolved.profile.id);
    let (resolved_model, resolved_effort) =
        resolve_non_agy_model_and_effort(&resolved.profile, live_catalog, &req);
    let native_chat = liftgate_types::provider::is_grok_bot_native_chat_mode(
        &resolved.profile,
        resolved_model.as_str(),
    );

    let (instance_cfg, _) = match registry.grok_bot_instance_config(
        &resolved.profile,
        resolved.api_key.as_deref(),
        resolved.effective_proxy.clone(),
    ) {
        Ok(pair) => pair,
        Err(err) => {
            let gw_err = map_grok_bot_error_to_gateway(&err, resolved_model.as_str());
            return Err(reject_before_task(
                telemetry,
                &resolved,
                protocol,
                &req,
                &response_id,
                gw_err,
            ));
        }
    };

    let requested_label = req
        .requested_model
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| resolved_model.as_str().to_owned());
    let opt_mode = resolved.optimization.mode();
    let provider_id_str = resolved.profile.id.as_str().to_owned();

    let task_guard = telemetry.begin_task(
        response_id.clone(),
        protocol,
        req.stream,
        requested_label,
        req.auxiliary_task,
        &req.messages,
    );
    task_guard.set_provider_and_optimization(&provider_id_str, resolved.route, opt_mode);
    let initial_label = format!("grok-bot:{}:{}", provider_id_str, resolved_model.as_str());
    task_guard.bind_session(&initial_label, false, resolved_model.as_str());

    let raw_system_bytes = measure_system_slot_bytes(&req.messages);
    let raw_tool_count = req.client_tools.len();
    let raw_tool_bytes = estimate_raw_tool_bytes(&req.client_tools);
    let effective_client_tools: Vec<CanonicalToolSpec> = if native_chat {
        Vec::new()
    } else {
        req.client_tools.clone()
    };
    let effective_raw_tool_bytes = if native_chat { 0 } else { raw_tool_bytes };
    let detected_harness = if native_chat {
        None
    } else {
        req.detected_harness
            .or_else(|| detect_harness_by_tools(&effective_client_tools))
    };

    let proto_hint = match protocol {
        TaskProtocol::OpenaiResponses => ProtocolHint::OpenAiResponses,
        TaskProtocol::AnthropicMessages => ProtocolHint::AnthropicMessages,
    };

    let spill_limit = resolved
        .capabilities
        .effective_spill_limit(&resolved.optimization)
        .filter(|_| {
            !native_chat
                && !effective_client_tools.is_empty()
                && req.auxiliary_task.is_none()
                && !req.force_native_web_fetch
                && !req.force_native_web_search
        });

    let mut noop_spill = NoopSpillSink;
    let virtualized_catalog: Option<McpSessionCatalog> = if !native_chat
        && !effective_client_tools.is_empty()
        && (resolved.optimization.tool_virtualization
            || resolved.optimization.code_mode_enhancements
            || spill_limit.is_some())
    {
        Some(partition_tools_with_config(
            proto_hint,
            &effective_client_tools,
            VirtualizerPlanConfig {
                session: McpSessionOptions {
                    enable_context_spill_reader: spill_limit.is_some(),
                },
                target_mode: VirtualizationTargetMode::NativeApiTools,
                budget_override: Some(VirtualizerBudget::NATIVE_PLATFORM_API),
                disable_virtualization: !resolved.optimization.tool_virtualization,
                disable_code_mode_enhancements: !resolved.optimization.code_mode_enhancements,
            },
            &mut noop_spill,
        ))
    } else {
        None
    };

    let forwarded_tool_count = virtualized_catalog
        .as_ref()
        .map_or(effective_client_tools.len(), |c| c.wire_tools.len());
    let forwarded_tool_bytes = virtualized_catalog
        .as_ref()
        .map_or(effective_raw_tool_bytes, |c| c.wire_tool_bytes);
    let harness_id = virtualized_catalog
        .as_ref()
        .map(|c| c.profile_id)
        .or_else(|| detected_harness.map(|h| h.id()))
        .unwrap_or("generic");
    let orch_mode = virtualized_catalog
        .as_ref()
        .and_then(|c| c.orchestrator_contract().map(|o| o.mode_id()));
    task_guard.set_tool_context(harness_id, orch_mode, 1);

    let rendered_cow = if native_chat {
        std::borrow::Cow::Borrowed(req.messages.as_slice())
    } else {
        req.render_messages_for_outbound(0, None)
    };
    let forwarded_system_bytes = measure_system_slot_bytes(&rendered_cow);
    let (mut sys_blocks, mut conv_msgs) = split_system_and_conversation_messages(
        &rendered_cow,
        resolved.optimization.strip_billing_noise,
    );
    if matches!(protocol, TaskProtocol::AnthropicMessages) {
        restore_anthropic_grok_bot_call_ids(&registry, &mut conv_msgs);
    }
    let harness_sys_block_count = sys_blocks.len();

    let tool_outputs: Arc<HashMap<String, String>> = Arc::new(
        spill_limit
            .map(|limit| {
                compact_native_tool_results(&mut conv_msgs, limit, |id, original, forwarded| {
                    let name = find_tool_name_for_call_id(&rendered_cow, id).unwrap_or("tool");
                    task_guard.record_observed_tool_result_spill(id, name, original, forwarded);
                })
            })
            .unwrap_or_default(),
    );

    // Apply `media_retention` ONLY to the outbound copy; `conv_msgs` stays pre-retention so
    // prefix hashes (`hash_conversation_prefix`) remain invariant when an 11th image arrives.
    let outbound_messages = match retain_outbound_media(
        std::borrow::Cow::Borrowed(&conv_msgs),
        &resolved.optimization,
    ) {
        std::borrow::Cow::Owned(retained) => Some(retained),
        std::borrow::Cow::Borrowed(_) => None,
    };

    let is_passthrough = matches!(opt_mode, OptimizationMode::Passthrough);
    let mut bridge_rules: Option<String> = None;
    if !native_chat && !is_passthrough && req.auxiliary_task.is_none() {
        let contract = virtualized_catalog
            .as_ref()
            .and_then(McpSessionCatalog::orchestrator_contract);
        let hubs: &[(String, String, usize)] = virtualized_catalog
            .as_ref()
            .map_or(&[], |c| c.virtualized_hubs.as_slice());
        let has_virt = virtualized_catalog
            .as_ref()
            .is_some_and(|c| c.has_virtualized_dispatch);
        let rules = build_grok_bot_bridge_rules(
            liftgate_grok_bot_proto::DEFAULT_VIRTUAL_MCP_SERVER_ID,
            contract,
            hubs,
            has_virt,
        );
        if !rules.trim().is_empty() {
            bridge_rules = Some(rules.clone());
            sys_blocks.push(rules);
        }
    }

    if !native_chat
        && !is_passthrough
        && req.gateway_web_search_injected
        && resolved.capabilities.supports_native_web_search
        && (req.enable_native_web_search || req.enable_native_web_fetch)
    {
        sys_blocks.push(HOSTED_WEB_NOTE.to_owned());
    }

    if task_guard.captures_context() {
        let forwarded = match virtualized_catalog.as_ref() {
            Some(cat) => forwarded_tools_from_description(&cat.routing_table.describe(cat)),
            None => direct_forwarded_tools(&effective_client_tools),
        };
        task_guard.record_forwarded_context(
            forwarded,
            sys_blocks
                .get(harness_sys_block_count..)
                .unwrap_or_default(),
        );
    }

    let joined_system_instructions = (!sys_blocks.is_empty()).then(|| sys_blocks.join("\n\n"));
    let local_tool_handler = build_spill_tool_handler(
        virtualized_catalog.clone(),
        effective_client_tools.clone(),
        Arc::clone(&tool_outputs),
    );
    let timeout_secs = cfg.limits.turn_timeout_secs().get();
    let conversation_key = if req.auxiliary_task.is_some() {
        None
    } else {
        conversation_keys.first().cloned()
    };

    let turn_request = GrokBotTurnRequest {
        model: resolved_model.as_str().to_owned(),
        effort: resolved_effort,
        conversation_key,
        previous_response_id: req.previous_response_id.clone(),
        response_id: Some(response_id.clone()),
        system_instructions: joined_system_instructions,
        messages: conv_msgs,
        outbound_messages,
        explicit_prompt_text: None,
        explicit_images: Vec::new(),
        explicit_tool_results: Vec::new(),
        client_tools: effective_client_tools.clone(),
        virtualized_catalog,
        local_tool_handler,
        native_chat,
        ephemeral: req.auxiliary_task.is_some(),
        timeout: Some(Duration::from_secs(timeout_secs)),
    };

    let grok_stream = match registry
        .grok_bot_pool()
        .execute_turn(&instance_cfg, turn_request)
        .await
    {
        Ok(stream) => stream,
        Err(err) => {
            let gw_err = map_grok_bot_error_to_gateway(&err, resolved_model.as_str());
            task_guard.fail_with_context(
                gw_err.client_message(),
                Some(TurnCompletionDiagnostics::for_failure(
                    &req,
                    bridge_rules.as_deref(),
                )),
            );
            return Err(gw_err);
        }
    };

    let session_label = format!("grok-bot:{}:{}", provider_id_str, grok_stream.session_id);
    let reused_warm = grok_stream.reused_warm_session;
    let turn_index = grok_stream.turn_index;
    let delta_start_index = grok_stream.delta_start_index;
    task_guard.bind_session(&session_label, reused_warm, resolved_model.as_str());
    task_guard.set_tool_context(harness_id, orch_mode, turn_index);

    let cap = cfg.limits.channel_capacity().get();
    let (events_tx, events_rx) = mpsc::channel::<TurnEvent>(cap);
    let turn_cancel = CancellationToken::new();
    let cancel_child = turn_cancel.clone();
    let cancel_guard = turn_cancel.drop_guard();

    let resolved_model_worker = resolved_model.clone();
    let response_id_for_store = response_id.clone();
    let telemetry_for_worker = Arc::clone(telemetry);
    let resp_stem = response_id_stem(&response_id).to_owned();
    let spill_enabled = spill_limit.is_some();

    let worker = tokio::spawn(async move {
        // Keep the entire `GrokBotTurnStream` (including its cancel DropGuard) alive inside
        // the worker task; disjoint field capture would otherwise drop the guard early.
        let mut grok_stream = grok_stream;
        let mut usage = AcpUsage::default();
        let mut stop_reason = "end_turn".to_owned();
        let mut assistant_text = String::new();
        let mut assistant_tool_calls: Vec<CanonicalPart> = Vec::new();
        let mut seen_hosted_web: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        let mut hosted_web_seq = 0u64;
        let mut zero_rtt_count = 0usize;
        let mut completed = false;

        loop {
            let maybe_ev = tokio::select! {
                biased;
                () = cancel_child.cancelled() => return,
                ev = grok_stream.events_rx.recv() => ev,
            };

            match maybe_ev {
                Some(Ok(GrokBotStreamEvent::TextDelta(delta))) => {
                    assistant_text.push_str(&delta);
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
                    task_guard.record_client_tool(&name);
                    task_guard.begin_tool_call(ToolCallStart {
                        call_id: id.clone(),
                        route: ToolCallRoute::ClientRoundtrip,
                        wire_tool_name: name.clone(),
                        client_tool_name: Some(name.clone()),
                        is_orchestrator: false,
                        code_language: None,
                        wire_arguments: arguments_json.clone(),
                        client_arguments: Some(arguments_json.clone()),
                        v4a_auto_repaired: patch_repaired,
                    });
                    assistant_tool_calls.push(CanonicalPart::ToolCall {
                        call_id: id.clone(),
                        name: name.clone(),
                        arguments: arguments_json.clone(),
                        is_custom,
                    });
                    if matches!(protocol, TaskProtocol::AnthropicMessages) {
                        let toolu_id = if id.starts_with("toolu_") {
                            id.clone()
                        } else {
                            format!("toolu_{}", id.strip_prefix("call_").unwrap_or(&id))
                        };
                        telemetry_for_worker
                            .provider_registry()
                            .remember_grok_bot_call_id(toolu_id, id.clone());
                    }
                    stop_reason = "tool_use".to_owned();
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
                Some(Ok(GrokBotStreamEvent::HostedWeb(activity))) => {
                    let should_record = activity.id().is_empty()
                        || seen_hosted_web.insert(activity.id().to_owned());
                    if should_record {
                        record_hosted_web_activity(
                            &task_guard,
                            &events_tx,
                            &resp_stem,
                            &mut hosted_web_seq,
                            activity,
                            None,
                        )
                        .await;
                    }
                }
                Some(Ok(GrokBotStreamEvent::ZeroRttLocalTool { kind })) => {
                    zero_rtt_count = zero_rtt_count.saturating_add(1);
                    match kind {
                        LocalReplyKind::Search => task_guard.record_zero_rtt_search(),
                        LocalReplyKind::PreflightError | LocalReplyKind::DisabledTool => {
                            task_guard.record_zero_rtt_preflight_heal();
                        }
                        LocalReplyKind::SpillRead => {}
                    }
                }
                Some(Ok(GrokBotStreamEvent::Usage(u))) => {
                    usage = usage.saturating_add(u);
                }
                Some(Ok(GrokBotStreamEvent::Completed { stop_reason: sr })) => {
                    stop_reason = sr;
                    completed = true;
                    break;
                }
                Some(Err(err)) => {
                    let acp_err = map_grok_bot_error_to_acp(&err, resolved_model_worker.as_str());
                    task_guard.fail_with_context(
                        acp_err.to_string(),
                        Some(TurnCompletionDiagnostics::for_failure(
                            &req,
                            bridge_rules.as_deref(),
                        )),
                    );
                    let _ = events_tx.send(TurnEvent::Failed(Arc::new(acp_err))).await;
                    return;
                }
                None => break,
            }
        }

        if !completed {
            let acp_err = AcpError::TransportClosed;
            task_guard.fail_with_context(
                acp_err.to_string(),
                Some(TurnCompletionDiagnostics::for_failure(
                    &req,
                    bridge_rules.as_deref(),
                )),
            );
            let _ = events_tx.send(TurnEvent::Failed(Arc::new(acp_err))).await;
            return;
        }

        let mut final_parts = Vec::new();
        if !assistant_text.trim().is_empty() {
            final_parts.push(CanonicalPart::Text(assistant_text));
        }
        final_parts.extend(assistant_tool_calls);

        if req.auxiliary_task.is_none() && req.retain_response_history {
            let mut accumulated = req.messages.clone();
            if !final_parts.is_empty() {
                accumulated.push(CanonicalMessage {
                    role: CanonicalRole::Assistant,
                    parts: final_parts,
                });
            }
            telemetry_for_worker.provider_registry().save_continuation(
                response_id_for_store,
                StoredResponseContinuation {
                    messages: accumulated,
                    developer_slots: req.developer_slots.clone(),
                    client_tools: effective_client_tools.clone(),
                    detected_harness,
                },
            );
        }

        task_guard.set_upstream_wire_summary(UpstreamWireSummary {
            provider_id: provider_id_str,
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
            spill_enabled,
            cache_breakpoints_aligned: 0,
            zero_rtt_continuations: zero_rtt_count,
        });

        let web_cfg = WebToolBridgeConfig::default();
        let base_hash = format_conversation_hash_hex(&hash_conversation_state(
            None,
            &req.client_tools,
            web_cfg,
            &resolved_model_worker,
            &req.messages,
        ));
        let routing_strategy = if reused_warm {
            LowCacheRoutingStrategy::PrefixHash
        } else {
            LowCacheRoutingStrategy::ColdNewSession
        };
        let diag = TurnCompletionDiagnostics {
            routing_strategy,
            delta_start_index,
            session_turn_index: turn_index,
            session_idle_ms: None,
            previous_session_context_tokens: 0,
            model_switched: false,
            previous_model: None,
            previous_response_id: req.previous_response_id.as_deref(),
            prefix_hash_hex: None,
            base_state_hash_hex: &base_hash,
            reasoning_effort: resolved_effort,
            web_cfg,
            acp_system_append: None,
            tools_delta_xml: None,
            outbound_acp_blocks: &[],
            messages: &req.messages,
            client_tools: &req.client_tools,
            distill_harness: req.distillation_harness(),
            developer_slots: &req.developer_slots,
        };
        task_guard.complete_with_diagnostics(stop_reason.clone(), usage, Some(diag));
        let _ = events_tx
            .send(TurnEvent::Completed { usage, stop_reason })
            .await;
    });

    Ok(ActiveTurnStream::from_parts(
        resolved_model,
        response_id,
        events_rx,
        cancel_guard,
        worker,
    ))
}
