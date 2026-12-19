use super::*;
use crate::host_prompt_trace::{AgyBridgeRules, AgyTurn, agy_trace};
use crate::mcp_bridge::AGY_MCP_INSTRUCTIONS;

/// Inline byte ceiling for a single MCP `tools/call` text result when `SpillStore` is active.
///
/// Empirically calibrated on `agy acp 1.5.18`: MCP `CallToolResult` payloads where
/// `raw_text_bytes + 78B_envelope > 10,240 B` (`raw >= 10,163 B`) trigger middle-truncation inside
/// `agy acp` (retaining `9,894 B` and dumping the middle into an unreadable host-private brain file).
/// Capping inline output at `9,600 B` leaves `640 B` of JSON/UTF-8 margin while persisting 100% of
/// the lossless output in `~/.liftgate/spills` for 0-RTT retrieval via `mcp_lg_read_context_spill`.
pub(super) const MAX_INLINE_MCP_TOOL_RESULT_WITH_SPILL_BYTES: usize = 9_600;

pub(super) const MAX_SINGLE_MCP_TOOL_RESULT_BYTES: usize = 96 * 1024;

pub(super) type UnpinnedPromptFuture =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<PromptTurnResult, AcpError>> + Send>>;

pub(super) fn can_satisfy_pending_mcp_calls(
    pending_calls: &[PendingMcpCallInfo],
    delta_messages: &[CanonicalMessage],
) -> bool {
    if pending_calls.is_empty() {
        return false;
    }
    if delta_messages
        .iter()
        .any(|m| m.role == CanonicalRole::Assistant)
    {
        return false;
    }
    let mut provided_suffixes: HashSet<&str> = HashSet::with_capacity(pending_calls.len());
    for msg in delta_messages {
        for part in &msg.parts {
            match part {
                CanonicalPart::ToolResult { call_id, .. } => {
                    let norm = strip_call_prefix(call_id);
                    if !norm.is_empty() {
                        provided_suffixes.insert(norm);
                    }
                }
                // agy can turn MCP image results into private host file paths.
                // Unwind this step and deliver Codex screenshots as actual ACP
                // prompt image blocks. Text-only calls still resume in place.
                CanonicalPart::ImageBase64 { .. }
                    if pending_calls.iter().any(|p| {
                        matches!(
                            p.client_name.as_str(),
                            "mcp__cua_repl.js"
                                | "mcp__cua_repl__js"
                                | "mcp__node_repl.js"
                                | "mcp__node_repl__js"
                                | "view_image"
                                | "exec"
                        )
                    }) =>
                {
                    return false;
                }
                _ => {}
            }
        }
    }
    pending_calls
        .iter()
        .all(|p| provided_suffixes.contains(p.nonce_suffix.as_str()))
}

pub(super) fn abort_suspended_checkout<B: AcpBackend>(
    backend: &Arc<B>,
    checkout: SuspendedCheckoutGuard<B>,
) {
    let entry = checkout.take_for_unwind();
    let sid = entry.session_id.clone();
    drop(entry);
    backend.abort_session_nonblocking(&sid);
}

pub(super) async fn unwind_suspended_to_idle_entry<B: AcpBackend>(
    backend: &Arc<B>,
    checkout: SuspendedCheckoutGuard<B>,
    deadline: Instant,
) -> Option<IdleSessionEntry> {
    let mut entry = checkout.take_for_unwind();
    let sid = entry.session_id.clone();
    if !backend.cancel_prompt_for_reuse(&sid) {
        drop(entry);
        backend.abort_session_nonblocking(&sid);
        return None;
    }

    let (done_tx, done_rx) = oneshot::channel();
    if entry
        .cmd_tx
        .send(McpDriverCommand::CancelForUnwind { done_tx })
        .is_err()
    {
        backend.abort_session_nonblocking(&sid);
        return None;
    }

    let unwind_deadline = deadline.min(Instant::now() + Duration::from_secs(5));
    match timeout_at(unwind_deadline, done_rx).await {
        Ok(Ok(Ok((unwound_ctx, unwound_delta, mcp_handle)))) => {
            let now_ms = unix_timestamp_ms();
            let accumulated_messages = std::mem::take(&mut entry.accumulated_messages);
            let accumulated_developer_slots =
                std::mem::take(&mut entry.accumulated_developer_slots);
            Some(IdleSessionEntry {
                session_id: sid,
                provider_id: entry.provider_id,
                tool_nonce: entry.tool_nonce,
                system_append: entry.system_append,
                resumable_config: entry.resumable_config,
                model_id: entry.model_id,
                mcp_handle: Some(mcp_handle),
                post_turn_hash: entry.post_turn_hash,
                alt_post_turn_hash: entry.alt_pre_user_hash,
                post_turn_dialogue_hash: entry.post_turn_dialogue_hash,
                declared_tools: entry.declared_tools,
                last_context_used: if unwound_ctx > 0 {
                    unwound_ctx
                } else {
                    entry.last_context_used
                },
                total_prompt_tokens: entry
                    .total_prompt_tokens
                    .saturating_add(unwound_delta.total_prompt_tokens()),
                total_cached_read_tokens: entry
                    .total_cached_read_tokens
                    .saturating_add(unwound_delta.cached_read_tokens),
                last_response_id: entry.last_response_id,
                accumulated_messages,
                accumulated_developer_slots,
                message_count: entry.message_count,
                turn_count: entry.turn_count,
                created_at_unix_ms: entry.created_at_unix_ms,
                last_active_unix_ms: now_ms,
                retained_bytes: 0,
            })
        }
        _ => {
            backend.abort_session_nonblocking(&sid);
            None
        }
    }
}

pub(super) fn with_tool_choice(
    directive: Option<String>,
    handle: Option<&McpSessionHandle>,
    req: &NormalizedTurnRequest,
) -> Option<String> {
    use liftgate_types::session_key::ToolPromptTarget;
    let Some(rules) = req.tool_constraints.as_deref() else {
        return directive;
    };
    let target = rules.named().and_then(|name| match handle {
        Some(handle) => {
            let server = handle.server_config().name.as_str();
            match handle.direct_name(name) {
                Some(tool) => Some(ToolPromptTarget::AgyMcp { server, tool }),
                None if handle.has_virtualized_dispatch() => {
                    Some(ToolPromptTarget::AgyDispatcher {
                        server,
                        client: name,
                    })
                }
                None => None,
            }
        }
        None => Some(ToolPromptTarget::Direct(name)),
    });
    let mut text = directive.unwrap_or_default();
    rules.append_step_instruction(&mut text, target);
    (!text.is_empty()).then_some(text)
}

pub(super) fn sync_and_build_warm_tools_delta<
    S: liftgate_types::session_key::TruncationSpillSink,
>(
    mcp_handle: Option<&Arc<McpSessionHandle>>,
    prev_tools: &[liftgate_types::canonical::CanonicalToolSpec],
    req: &NormalizedTurnRequest,
    tool_nonce: &str,
    spill: &mut S,
) -> Option<String> {
    let next_tools = &req.client_tools;
    let directive = if let Some(handle) = mcp_handle {
        handle.sync_client_tools(next_tools);
        build_mcp_virtualized_tools_delta_xml_with_spill(prev_tools, next_tools, tool_nonce, spill)
    } else {
        build_client_tools_delta_xml_with_spill(prev_tools, next_tools, tool_nonce, spill)
    };
    with_tool_choice(directive, mcp_handle.map(Arc::as_ref), req)
}

/// System bytes of a turn's prompt: the `<developer_instructions>` slots of the messages it was
/// rendered from and the tools or compaction directive leading it. Counted only for a turn that
/// keeps a full-context capture, the one place it is read.
pub(super) fn captured_prompt_system_bytes(
    task_guard: &ActiveTaskGuard,
    rendered: &[CanonicalMessage],
    directive: Option<&str>,
) -> Option<usize> {
    task_guard.captures_context().then(|| {
        liftgate_types::harness_prompt::system_slot_bytes(rendered)
            .saturating_add(directive.map_or(0, str::len))
    })
}

/// Keeps what an `agy` turn (cold, warm or resumed) forwarded in its full-context capture: the
/// wire summary, the `lg` tools with the MCP server's instructions, and how `agy`'s own host prompt
/// met the session prompt. Does nothing when the turn keeps no capture.
///
/// The wire summary counts only what this turn sends: the messages new to the session and, when
/// `session/new` or `session/resume` opens it, the session prompt and the MCP server's
/// instructions. A warm session already holds those, so the host prompt trace keeps them instead.
#[expect(
    clippy::too_many_arguments,
    reason = "reads the lease, the request and the turn's routing in one place"
)]
pub(super) fn record_agy_turn_context_trace<B: AcpBackend>(
    task_guard: &ActiveTaskGuard,
    backend: &B,
    lease: &SessionLeaseGuard<B>,
    session_reused: bool,
    req: &NormalizedTurnRequest,
    full_messages: &[CanonicalMessage],
    route_meta: &TurnRoutingMetadata,
    web_cfg: WebToolBridgeConfig,
    optimization: &OptimizationPolicy,
    spill_enabled: bool,
) {
    if !task_guard.captures_context() {
        return;
    }
    let resumed = matches!(
        route_meta.routing_strategy,
        LowCacheRoutingStrategy::PersistedSessionResume
    );
    let opens_session = !session_reused || resumed;
    let mcp_handle = lease.mcp_handle();
    let session_prompt = lease.system_append();
    let sent_session_prompt = if opens_session { session_prompt } else { "" };
    let sent_mcp_instructions = mcp_handle
        .filter(|_| opens_session)
        .map(|_| AGY_MCP_INSTRUCTIONS);
    let sent_messages = full_messages
        .get(route_meta.delta_start_index..)
        .unwrap_or_default();
    let forwarded_system_bytes = route_meta
        .prompt_system_bytes
        .unwrap_or_default()
        .saturating_add(sent_session_prompt.len())
        .saturating_add(sent_mcp_instructions.map_or(0, str::len));
    let catalog = mcp_handle.map(|handle| handle.catalog());
    task_guard.set_upstream_wire_summary(liftgate_types::telemetry::UpstreamWireSummary {
        provider_id: lease.provider_id().to_owned(),
        driver: liftgate_types::provider::ProviderDriverKind::AgyAcp,
        wire_protocol: liftgate_types::provider::UpstreamWireProtocol::AcpSession,
        optimization_mode: optimization.mode(),
        isomorphic_wire: false,
        raw_system_bytes: liftgate_types::harness_prompt::system_slot_bytes(sent_messages),
        forwarded_system_bytes,
        raw_tool_count: req.client_tools.len(),
        raw_tool_bytes: crate::provider_runtime::estimate_raw_tool_bytes(&req.client_tools),
        forwarded_tool_count: catalog.map_or(0, |cat| cat.wire_tools.len()),
        forwarded_tool_bytes: catalog.map_or(0, |cat| cat.wire_tool_bytes),
        spill_enabled,
        cache_breakpoints_aligned: 0,
        zero_rtt_continuations: 0,
    });
    task_guard.record_forwarded_context(
        mcp_handle.map_or_else(Vec::new, |handle| {
            crate::telemetry::forwarded_tools_from_description(&handle.describe_catalog())
        }),
        sent_mcp_instructions,
    );

    let bridge_rules = match catalog {
        Some(_)
            if matches!(
                optimization.mode(),
                liftgate_types::provider::OptimizationMode::Passthrough
            ) =>
        {
            AgyBridgeRules::Passthrough
        }
        Some(cat) if !cat.bridged_pairs.is_empty() || cat.has_virtualized_dispatch => {
            AgyBridgeRules::Mcp
        }
        _ => AgyBridgeRules::Xml,
    };
    let agent = backend.process_telemetry("", "");
    task_guard.record_provider_host_prompt(
        agy_trace(AgyTurn {
            agent_name: agent.agent_name.filter(|name| !name.is_empty()),
            agent_version: agent.agent_version.filter(|version| !version.is_empty()),
            mcp_server: mcp_handle.map(|handle| handle.server_config().name.as_str()),
            bridge_rules,
            resumed,
            session_reused,
            native_web_search: web_cfg.enable_native_web_search,
            has_session_prompt: !session_prompt.is_empty(),
        }),
        session_prompt,
    );
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal helper wires promoted MCP continuation step without extra heap indirection"
)]
pub(super) fn spawn_resumed_mcp_continuation<B: AcpBackend>(
    protocol: TaskProtocol,
    backend: Arc<B>,
    mut promoted: PromotedMcpSession,
    step_lease: SessionLeaseGuard<B>,
    vision_offload_enabled: bool,
    task_guard: ActiveTaskGuard,
    mut delta_for_reply: Vec<CanonicalMessage>,
    delta_start_index: usize,
    req: NormalizedTurnRequest,
    web_cfg: WebToolBridgeConfig,
    resolved_model: ModelId,
    acp_mode: AcpModeId,
    response_id: String,
    deadline: Instant,
    timeout_secs: u64,
    channel_cap: usize,
    mut spill_store: Option<SpillStore>,
    optimization: OptimizationPolicy,
) -> ActiveTurnStream {
    let distill_harness =
        req.distillation_harness_with(detect_harness_by_tools(&promoted.declared_tools));
    let tools_delta = sync_and_build_warm_tools_delta(
        step_lease.mcp_handle(),
        &promoted.declared_tools,
        &req,
        step_lease.tool_nonce(),
        &mut spill_store,
    );
    step_lease.refresh_mcp_summary(req.client_tools.len());
    let full_messages = std::mem::take(&mut promoted.accumulated_messages);
    let base_state_hash = hash_conversation_state(
        req.system_instructions.as_deref(),
        &req.client_tools,
        web_cfg,
        &resolved_model,
        &full_messages,
    );
    let dialogue_hash = hash_dialogue_state(&resolved_model, &full_messages);
    if req.auxiliary_task.is_none() {
        step_lease.set_in_flight_hashes(vec![base_state_hash, dialogue_hash]);
    }
    task_guard.bind_session(
        step_lease.session_id().as_str(),
        true,
        resolved_model.as_str(),
    );
    if let Some(handle) = step_lease.mcp_handle() {
        task_guard.set_tool_transport(ClientToolTransport::Mcp);
        let catalog = handle.catalog();
        task_guard.set_tool_context(
            catalog.profile_id,
            catalog.orchestrator_contract().map(|c| c.mode_id()),
            step_lease.turn_count(),
        );
    }

    let route_meta = TurnRoutingMetadata {
        routing_strategy: LowCacheRoutingStrategy::McpSuspendedContinuation,
        delta_start_index,
        session_turn_index: step_lease.turn_count(),
        session_idle_ms: step_lease.idle_before_checkout_ms(),
        previous_session_context_tokens: promoted.last_context_used,
        model_switched: false,
        previous_model: None,
        prefix_hash_hex: Some(format_conversation_hash_hex(&promoted.post_turn_hash)),
        base_state_hash_hex: format_conversation_hash_hex(&base_state_hash),
        acp_system_append: None,
        tools_delta_xml: tools_delta.clone(),
        distill_harness,
        // MCP replies omit developer slots; only the tools directive is sent.
        prompt_system_bytes: captured_prompt_system_bytes(&task_guard, &[], tools_delta.as_deref()),
    };
    record_agy_turn_context_trace(
        &task_guard,
        backend.as_ref(),
        &step_lease,
        true,
        &req,
        &full_messages,
        &route_meta,
        web_cfg,
        &optimization,
        spill_store.is_some(),
    );

    let turn_cancel = CancellationToken::new();
    let cancel_guard = turn_cancel.clone().drop_guard();
    let (events_tx, events_rx) = mpsc::channel::<TurnEvent>(channel_cap);
    let worker_resp_id = response_id.clone();
    let worker_model = resolved_model.clone();

    let worker = tokio::spawn(async move {
        let mut vision_offload_usage = AcpUsage::default();
        let has_delta_images = delta_for_reply.iter().any(|m| {
            m.parts
                .iter()
                .any(|p| matches!(p, CanonicalPart::ImageBase64 { .. }))
        });
        if vision_offload_enabled
            && promoted.last_context_used >= LONG_CONTEXT_VISION_OFFLOAD_THRESHOLD_TOKENS
            && has_delta_images
        {
            let vision_blocks = delta_messages_to_vision_blocks(&delta_for_reply);
            match offload_images_via_ephemeral_session(
                &backend,
                &vision_blocks,
                &worker_model,
                &acp_mode,
                deadline,
                channel_cap,
                &mut spill_store,
                &turn_cancel,
            )
            .await
            {
                VisionOffloadOutcome::Replaced {
                    text_blocks,
                    usage,
                    image_count,
                } => {
                    vision_offload_usage = usage;
                    task_guard.record_vision_offload(image_count);
                    replace_delta_images_with_vision_text(&mut delta_for_reply, &text_blocks);
                }
                VisionOffloadOutcome::FallbackOriginal => {}
                VisionOffloadOutcome::RateLimited(err) => {
                    step_lease.finish_ephemeral();
                    task_guard.fail_with_context(
                        format_error_chain(&err),
                        Some(turn_diagnostics(
                            &route_meta,
                            &req,
                            web_cfg,
                            &[],
                            &full_messages,
                        )),
                    );
                    let _ = events_tx.send(TurnEvent::Failed(Arc::new(err))).await;
                    return;
                }
                VisionOffloadOutcome::Cancelled => return,
            }
        }

        let built_replies = build_mcp_tool_replies_with_policy(
            &promoted.pending_calls,
            &delta_for_reply,
            tools_delta.as_deref(),
            &mut spill_store,
            &optimization,
            &task_guard,
        );
        task_guard
            .record_mcp_tool_results(built_replies.total_results, built_replies.spilled_results);
        let sid = step_lease.session_id().clone();
        let raw_lease = step_lease.into_raw_parts();
        let resumed = McpResumedStepInput {
            protocol,
            raw_lease,
            task_guard,
            req,
            web_cfg,
            full_messages,
            route_meta,
            outbound_diag_blocks: built_replies.diag_blocks,
            response_id: worker_resp_id,
            tool_replies: built_replies.replies,
            vision_offload_usage,
            events_tx,
            step_cancel: turn_cancel,
            spill_store,
            optimization,
            retire_after_turn: false,
            deadline,
            timeout_secs,
        };
        if let Err(McpDriverCommand::ResumeStep(failed_box)) = promoted
            .cmd_tx
            .send(McpDriverCommand::ResumeStep(Box::new(resumed)))
        {
            let McpResumedStepInput {
                raw_lease,
                task_guard,
                req,
                events_tx,
                ..
            } = *failed_box;
            drop(raw_lease);
            backend.abort_session_nonblocking(&sid);
            let err = AcpError::TransportClosed;
            task_guard.fail_with_context(
                format_error_chain(&err),
                Some(TurnCompletionDiagnostics::for_failure(&req, None)),
            );
            let _ = events_tx.send(TurnEvent::Failed(Arc::new(err))).await;
        }
    });

    ActiveTurnStream {
        resolved_model,
        response_id,
        rx: events_rx,
        _cancel_guard: cancel_guard,
        _worker: worker,
    }
}
