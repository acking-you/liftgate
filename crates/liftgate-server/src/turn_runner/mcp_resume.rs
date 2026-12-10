use super::*;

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
            if let CanonicalPart::ToolResult { call_id, .. } = part {
                let norm = strip_call_prefix(call_id);
                if !norm.is_empty() {
                    provided_suffixes.insert(norm);
                }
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

pub(super) fn sync_and_build_warm_tools_delta<
    S: liftgate_types::session_key::TruncationSpillSink,
>(
    mcp_handle: Option<&Arc<McpSessionHandle>>,
    prev_tools: &[liftgate_types::canonical::CanonicalToolSpec],
    next_tools: &[liftgate_types::canonical::CanonicalToolSpec],
    tool_nonce: &str,
    spill: &mut S,
) -> Option<String> {
    if let Some(handle) = mcp_handle {
        handle.sync_client_tools(next_tools);
        build_mcp_virtualized_tools_delta_xml_with_spill(prev_tools, next_tools, tool_nonce, spill)
    } else {
        build_client_tools_delta_xml_with_spill(prev_tools, next_tools, tool_nonce, spill)
    }
}

/// Records Stage-3 `UpstreamWireSummary`, forwarded MCP wire tools, MCP `initialize.instructions`,
/// and `agy acp`'s own host system-prompt disposition on every `agy` turn (cold, warm, or resumed).
#[expect(
    clippy::too_many_arguments,
    reason = "gathers live ACP lease, optimization policy, and turn routing state in one place"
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
    let mcp_handle = lease.mcp_handle();
    let is_passthrough = matches!(
        optimization.mode(),
        liftgate_types::provider::OptimizationMode::Passthrough
    );
    let raw_system_bytes = crate::provider_runtime::measure_system_slot_bytes(full_messages);
    let distilled_caller_bytes = crate::provider_runtime::measure_system_slot_bytes(
        &req.render_message_slice_for_outbound(full_messages, 0, route_meta.distill_harness),
    );
    let append_bytes = route_meta.acp_system_append.as_deref().map_or(0, str::len);
    let mcp_instr_bytes = if mcp_handle.is_some() {
        crate::mcp_bridge::LOOPBACK_MCP_INSTRUCTIONS.len()
    } else {
        0
    };
    let delta_xml_bytes = route_meta.tools_delta_xml.as_deref().map_or(0, str::len);
    let forwarded_system_bytes = distilled_caller_bytes
        .saturating_add(append_bytes)
        .saturating_add(mcp_instr_bytes)
        .saturating_add(delta_xml_bytes);
    let (forwarded_tool_count, forwarded_tool_bytes) = mcp_handle.map_or((0, 0), |h| {
        let cat = h.catalog();
        (cat.wire_tools.len(), cat.wire_tool_bytes)
    });

    task_guard.set_upstream_wire_summary(liftgate_types::telemetry::UpstreamWireSummary {
        provider_id: lease.provider_id().to_owned(),
        driver: liftgate_types::provider::ProviderDriverKind::AgyAcp,
        wire_protocol: liftgate_types::provider::UpstreamWireProtocol::AcpSession,
        optimization_mode: optimization.mode(),
        isomorphic_wire: false,
        raw_system_bytes,
        forwarded_system_bytes,
        raw_tool_count: req.client_tools.len(),
        raw_tool_bytes: crate::provider_runtime::estimate_raw_tool_bytes(&req.client_tools),
        forwarded_tool_count,
        forwarded_tool_bytes,
        spill_enabled,
        cache_breakpoints_aligned: 0,
        zero_rtt_continuations: 0,
    });

    if !task_guard.captures_context() {
        return;
    }

    let forwarded_tools = mcp_handle.map_or_else(Vec::new, |handle| {
        crate::telemetry::forwarded_tools_from_description(&handle.describe_catalog())
    });
    let mut injected = Vec::new();
    if mcp_handle.is_some() {
        injected.push(crate::mcp_bridge::LOOPBACK_MCP_INSTRUCTIONS.to_owned());
    }
    if let Some(ref td) = route_meta.tools_delta_xml
        && td.trim_start().starts_with("<compaction_directive>")
    {
        injected.push(td.clone());
    }
    task_guard.record_forwarded_context(forwarded_tools, &injected);

    let proc_tel = backend.process_telemetry("", "");
    let session_wire_field = if matches!(
        route_meta.routing_strategy,
        LowCacheRoutingStrategy::PersistedSessionResume
    ) {
        "session/resume → _meta.antigravity.systemPrompt.append"
    } else {
        "session/new → _meta.antigravity.systemPrompt.append"
    };
    let mut host_components = vec![
        "Host prompt sections: <identity>, <artifacts>, <conversation_transcript>, <guidelines>, <communication_style>, <slash_commands>, <messaging>, <mcp_servers>, <subagents>, <skills>, <cli_overrides>, <user_information>".to_owned(),
        "Host built-in tools: read_file, write_file, edit_file, run_command, manage_task, update_steps, ask_question, list_resources, read_resource, invoke_subagent, define_subagent, manage_subagents, run_workflow, swarm, schedule, send_message, call_mcp_tool, search_web".to_owned(),
    ];
    if mcp_handle.is_some() {
        host_components.push(
            "Loopback MCP server `# lg` mounted via `mcpServers` (Eager `mcp_lg_*` or `agy 1.5.28+` Lazy `call_mcp_tool(ServerName=\"lg\")` + MCP `initialize.instructions`)".to_owned(),
        );
    }
    let mut suppressed_or_neutralized = Vec::new();
    if !is_passthrough {
        suppressed_or_neutralized.push(
            "Blocked internal host tools: read_file, write_file, edit_file, run_command, manage_task, update_steps, ask_question, list_resources, read_resource, invoke_subagent, define_subagent, manage_subagents, run_workflow, swarm, schedule, send_message".to_owned(),
        );
        suppressed_or_neutralized.push(
            "Restricted `call_mcp_tool`: permitted strictly for `ServerName: \"lg\"` with unprefixed `ToolName`".to_owned(),
        );
        suppressed_or_neutralized.push(
            "Neutralized host prompt sections & URIs: `liftgate-*` cwd, `<appDataDir>/brain` artifacts/transcripts, `~/.gemini/` `<skills>`, `<slash_commands>`, `<cli_overrides>`, `file://` / `conversation://` / `sidecar://` URIs".to_owned(),
        );
        if !web_cfg.enable_native_web_search {
            suppressed_or_neutralized
                .push("Suppressed host `search_web` unless caller enables web search".to_owned());
        }
    }
    let effective_system_prompt = route_meta
        .acp_system_append
        .clone()
        .filter(|s| !s.is_empty());
    task_guard.record_provider_host_prompt(liftgate_types::telemetry::ProviderHostPromptTrace {
        driver: liftgate_types::provider::ProviderDriverKind::AgyAcp,
        agent_name: proc_tel.agent_name.filter(|s| !s.is_empty()),
        agent_version: proc_tel.agent_version.filter(|s| !s.is_empty()),
        disposition: liftgate_types::telemetry::HostSystemPromptDisposition::RetainedWithAppend,
        host_prompt_text_observable: false,
        session_reused,
        session_wire_field: session_wire_field.to_owned(),
        host_components,
        suppressed_or_neutralized,
        effective_system_bytes: effective_system_prompt.as_deref().map_or(0, str::len),
        effective_system_prompt,
        outbound_turn_prompt: None,
        outbound_turn_prompt_bytes: 0,
    });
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
        &req.client_tools,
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
        acp_system_append: (!step_lease.system_append().is_empty())
            .then(|| step_lease.system_append().to_owned()),
        tools_delta_xml: tools_delta.clone(),
        distill_harness,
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
