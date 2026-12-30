use super::*;

impl ActiveTaskGuard {
    /// Bind a display-only update to this exact attempt, even if it is
    /// evicted, cancelled or retried before the transcript catches up.
    pub(crate) fn shared_projection(&self) -> impl FnOnce(AcpUsage) + Send + 'static + use<> {
        let hub = Arc::downgrade(&self.hub);
        let identity = self
            .hub
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .owned_task(&self.task_id, self.owner)
            .map(|t| {
                (
                    t.task_id.clone(),
                    t.started_at_unix_ms,
                    t.session_id.clone(),
                )
            });
        move |usage| {
            let (Some(hub), Some((id, start, session))) = (hub.upgrade(), identity) else {
                return;
            };
            if usage.total_tokens == 0 || session.is_none() {
                return;
            }
            let mut state = hub
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(task) = state.recent_tasks.iter_mut().find(|t| {
                t.task_id == id
                    && t.started_at_unix_ms == start
                    && t.session_id == session
                    && t.phase == TaskPhase::Completed
                    && t.usage.is_none()
                    && t.shared_usage.is_none()
            }) {
                task.shared_usage = Some(usage);
                drop(state);
                hub.notify_change();
            }
        }
    }

    pub fn complete(self, stop_reason: String, usage: AcpUsage) {
        self.complete_with_diagnostics(stop_reason, usage, None);
    }

    pub fn complete_with_diagnostics(
        self,
        stop_reason: String,
        usage: AcpUsage,
        diagnostics: Option<TurnCompletionDiagnostics<'_>>,
    ) {
        self.complete_accounted(stop_reason, Some(usage), None, diagnostics);
    }

    pub(crate) fn complete_accounted(
        mut self,
        stop_reason: String,
        billable: Option<AcpUsage>,
        shared: Option<AcpUsage>,
        diagnostics: Option<TurnCompletionDiagnostics<'_>>,
    ) {
        let usage = billable.unwrap_or_default();
        self.armed = false;
        let now_ms = unix_timestamp_ms();
        let turn_prompt_tokens = usage.total_prompt_tokens();
        let turn_hit_bps = usage.cache_hit_bps();
        let measure = diagnostics
            .as_ref()
            .map(|d| measure_messages(d.messages, d.delta_start_index));
        let context_sample_segments = diagnostics
            .as_ref()
            .zip(measure.as_ref())
            .map(|(d, m)| message_context_segments(m, d.tools_delta_xml.map_or(0, str::len)));
        let full_context_capture = self.build_full_context_capture(
            diagnostics.as_ref(),
            measure.as_ref(),
            usage,
            now_ms,
            None,
        );

        let (capture_settings, task_snapshot_preview) = {
            let guard = match self.hub.inner.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            let task_meta = guard.owned_task(&self.task_id, self.owner).map(|t| {
                (
                    t.auxiliary_task,
                    t.session_reused,
                    t.stream,
                    t.thought_chars,
                    t.output_chars,
                    t.native_web_searches,
                    t.native_web_fetches,
                    t.vision_offloaded_images,
                    t.client_tool_calls.clone(),
                    t.output_preview.clone(),
                )
            });
            let cs = &guard.cache_store;
            (
                (
                    cs.max_low_cache_records.get(),
                    cs.low_cache_threshold_bps.get(),
                    cs.capture_request_details,
                    cs.payload_dir.clone(),
                ),
                task_meta,
            )
        };

        let prebuilt_low_cache_extras = if let (
            Some(hit_bps),
            Some(diag),
            Some(measure),
            Some((
                None,
                session_reused,
                stream,
                thought_chars,
                output_chars,
                native_web_searches,
                native_web_fetches,
                vision_offloaded_images,
                emitted_client_tools,
                output_preview,
            )),
        ) = (
            turn_hit_bps,
            diagnostics.as_ref(),
            measure.as_ref(),
            task_snapshot_preview,
        ) && capture_settings.0 > 0
            && hit_bps < capture_settings.1
        {
            let (metrics, cause) = build_low_cache_request_metrics(
                diag,
                measure,
                session_reused,
                stream,
                usage,
                thought_chars,
                output_chars,
                native_web_searches,
                native_web_fetches,
                vision_offloaded_images,
                emitted_client_tools,
                &stop_reason,
            );
            let capture = if capture_settings.2 {
                Some(build_and_persist_low_cache_capture(
                    &self.task_id,
                    now_ms,
                    diag,
                    &output_preview,
                    capture_settings.3.as_deref(),
                ))
            } else {
                None
            };
            Some((cause, metrics, capture))
        } else {
            None
        };

        let (prepared, usage_prepared, evicted_records, payload_dir) = {
            let mut guard = match self.hub.inner.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            let mut persist_needed = false;
            let mut usage_prepared = None;
            let mut evicted_records = Vec::new();
            let payload_dir = guard.cache_store.payload_dir.clone();

            if let Some(mut task) = guard.take_owned_task(&self.task_id, self.owner) {
                if let (Some(segments), Some(session_id)) =
                    (context_sample_segments, task.session_id.as_deref())
                {
                    let sample = SessionContextSample {
                        model_id: task.resolved_model.clone(),
                        captured_at_unix_ms: now_ms,
                        segments,
                    };
                    guard.store_session_sample(session_id, sample);
                }
                let elapsed_ms = now_ms.saturating_sub(task.started_at_unix_ms);
                task.phase = TaskPhase::Completed;
                task.finished_at_unix_ms = Some(now_ms);
                task.elapsed_ms = elapsed_ms;
                task.stop_reason = Some(stop_reason);
                task.usage = billable;
                task.shared_usage = shared.filter(|_| billable.is_none());
                let credits_milli = self
                    .credits_milli
                    .load(std::sync::atomic::Ordering::Relaxed);
                task.credits_milli = std::num::NonZeroU64::new(credits_milli);
                task.cache_hit_rate_bps = turn_hit_bps;
                guard.usage.record_with_provider(
                    &task.provider_id,
                    &task.resolved_model,
                    task.auxiliary_task.is_some(),
                    UsageTokens {
                        credits_milli,
                        ..UsageTokens::from_acp(&usage)
                    },
                    now_ms,
                );
                usage_prepared = guard.usage.prepare_persist();

                if let Some(hit_bps) = turn_hit_bps {
                    persist_needed = true;
                    let cs = &mut guard.cache_store;
                    if task.auxiliary_task.is_some() {
                        cs.file_state.auxiliary_turns =
                            cs.file_state.auxiliary_turns.saturating_add(1);
                        cs.file_state.auxiliary_prompt_tokens = cs
                            .file_state
                            .auxiliary_prompt_tokens
                            .saturating_add(turn_prompt_tokens);
                        cs.revision = cs.revision.saturating_add(1);
                    } else {
                        cs.file_state.total_prompt_tokens = cs
                            .file_state
                            .total_prompt_tokens
                            .saturating_add(turn_prompt_tokens);
                        cs.file_state.total_uncached_input_tokens = cs
                            .file_state
                            .total_uncached_input_tokens
                            .saturating_add(usage.input_tokens);
                        cs.file_state.total_cached_read_tokens = cs
                            .file_state
                            .total_cached_read_tokens
                            .saturating_add(usage.cached_read_tokens);
                        cs.file_state.total_cache_creation = cs
                            .file_state
                            .total_cache_creation
                            .saturating_add(usage.cache_creation);
                        cs.file_state.total_cached_write_tokens = cs
                            .file_state
                            .total_cached_write_tokens
                            .saturating_add(usage.cached_write_tokens);
                        cs.file_state.evaluated_turns =
                            cs.file_state.evaluated_turns.saturating_add(1);

                        if task.session_reused {
                            cs.file_state.warm_prompt_tokens = cs
                                .file_state
                                .warm_prompt_tokens
                                .saturating_add(turn_prompt_tokens);
                            cs.file_state.warm_cached_read_tokens = cs
                                .file_state
                                .warm_cached_read_tokens
                                .saturating_add(usage.cached_read_tokens);
                            cs.file_state.warm_evaluated_turns =
                                cs.file_state.warm_evaluated_turns.saturating_add(1);
                        }

                        if hit_bps < cs.low_cache_threshold_bps.get() {
                            cs.file_state.total_low_cache_turns =
                                cs.file_state.total_low_cache_turns.saturating_add(1);
                            let cap = cs.max_low_cache_records.get();
                            if cap > 0 {
                                while cs.file_state.low_cache_records.len() >= cap {
                                    if let Some(old) = cs.file_state.low_cache_records.pop_front() {
                                        evicted_records.push(old);
                                    } else {
                                        break;
                                    }
                                }
                                let (diagnostic_cause, request_metrics, request_capture) =
                                    match prebuilt_low_cache_extras {
                                        Some((cause, metrics, capture)) => {
                                            (cause, Some(metrics), capture)
                                        }
                                        None => (
                                            LowCacheDiagnosticCause::classify(
                                                task.session_reused,
                                                usage.cached_read_tokens,
                                                0,
                                                0,
                                                None,
                                                false,
                                            ),
                                            None,
                                            None,
                                        ),
                                    };
                                cs.file_state.low_cache_records.push_back(Arc::new(
                                    LowCacheHitRecord {
                                        task_id: task.task_id.clone(),
                                        recorded_at_unix_ms: now_ms,
                                        protocol: task.protocol,
                                        requested_model: task.requested_model.clone(),
                                        resolved_model: task.resolved_model.clone(),
                                        session_id: task.session_id.clone(),
                                        session_reused: task.session_reused,
                                        reason: LowCacheHitReason::classify(
                                            task.session_reused,
                                            usage.cached_read_tokens,
                                        ),
                                        diagnostic_cause,
                                        cache_miss: (diagnostic_cause
                                            == LowCacheDiagnosticCause::MidConversationColdRebuild)
                                            .then_some(self.cache_miss),
                                        cache_hit_rate_bps: hit_bps,
                                        input_uncached_tokens: usage.input_tokens,
                                        cached_read_tokens: usage.cached_read_tokens,
                                        cached_write_tokens: usage.cached_write_tokens,
                                        cache_creation: usage.cache_creation,
                                        total_prompt_tokens: turn_prompt_tokens,
                                        output_tokens: usage.output_tokens,
                                        elapsed_ms,
                                        ttft_ms: task.ttft_ms,
                                        prompt_preview: task.prompt_preview.clone(),
                                        request_metrics,
                                        request_capture,
                                    },
                                ));
                                cs.revision = cs.revision.saturating_add(1);
                            }
                        }
                    }
                }

                push_recent(&mut guard.recent_tasks, task);
            }

            guard.metrics.active_requests = guard.active_tasks.len();
            guard.metrics.completed_requests += 1;
            guard.metrics.total_input_tokens = guard
                .metrics
                .total_input_tokens
                .saturating_add(usage.input_tokens);
            guard.metrics.total_output_tokens = guard
                .metrics
                .total_output_tokens
                .saturating_add(usage.output_tokens);
            guard.metrics.total_thought_tokens = guard
                .metrics
                .total_thought_tokens
                .saturating_add(usage.thought_tokens);
            guard.metrics.total_cached_tokens = guard
                .metrics
                .total_cached_tokens
                .saturating_add(usage.cached_read_tokens);
            guard.metrics.total_cache_creation = guard
                .metrics
                .total_cache_creation
                .saturating_add(usage.cache_creation);
            guard.metrics.total_cached_write_tokens = guard
                .metrics
                .total_cached_write_tokens
                .saturating_add(usage.cached_write_tokens);
            let cumulative_prompt = guard
                .metrics
                .total_input_tokens
                .saturating_add(guard.metrics.total_cached_tokens)
                .saturating_add(guard.metrics.total_cached_write_tokens);
            guard.metrics.cache_hit_rate_bps =
                if guard.cache_store.file_state.total_prompt_tokens > 0 {
                    compute_cache_hit_bps(
                        guard.cache_store.file_state.total_cached_read_tokens,
                        guard.cache_store.file_state.total_prompt_tokens,
                    )
                } else {
                    compute_cache_hit_bps(guard.metrics.total_cached_tokens, cumulative_prompt)
                };

            let prep = if persist_needed && !guard.cache_store.pending_snapshot.defer() {
                guard.cache_store.prepare_persist_payload(now_ms)
            } else {
                None
            };
            (prep, usage_prepared, evicted_records, payload_dir)
        };

        remove_payload_files(payload_dir.as_deref(), &evicted_records);
        self.hub.flush_prepared_persist(prepared);
        self.hub.persist_usage(usage_prepared);
        if let Some(capture) = full_context_capture {
            self.hub.persist_context_capture(capture);
        }
        self.hub.notify_change();
    }

    /// Materializes the full-context capture of a finished turn while its borrowed state is
    /// still alive. Completed turns (`error == None`) are captured only while full capture is on;
    /// failed turns also while failure capture is on, together with their tool calls.
    pub(super) fn build_full_context_capture(
        &self,
        diagnostics: Option<&TurnCompletionDiagnostics<'_>>,
        measure: Option<&MessageMeasure>,
        usage: AcpUsage,
        now_ms: u64,
        error: Option<&str>,
    ) -> Option<PendingContextCapture> {
        let capture = self.text_capture.as_ref()?;
        let diag = diagnostics?;
        let (
            slot,
            ticket,
            (
                provider_id,
                opt_mode,
                session_id,
                session_reused,
                resolved_model,
                prompt_preview,
                output_preview,
                zero_rtt_mcp_ops,
            ),
            tool_calls,
            tool_errors,
        ) = {
            let mut guard = self.hub.lock_inner();
            // A turn that completes while carrying errored tool calls (results answered with an
            // error, preflight rejections) is kept like a failed turn.
            let tool_errors = if guard.context_store.captures_failures() {
                guard.tool_calls.error_count_for_task(&self.task_id)
            } else {
                0
            };
            let wanted = if error.is_some() {
                guard.context_store.captures_failures()
            } else {
                guard.context_store.is_capturing() || tool_errors > 0
            };
            if !wanted {
                return None;
            }
            let task = guard.owned_task(&self.task_id, self.owner)?;
            let fields = (
                task.provider_id.clone(),
                task.optimization_mode,
                task.session_id.clone(),
                task.session_reused,
                task.resolved_model.clone(),
                task.prompt_preview.clone(),
                task.output_preview.clone(),
                task.zero_rtt_mcp_ops,
            );
            // Admit before materializing: when the disk falls behind, skip this turn rather than
            // queue another multi-megabyte payload in memory.
            let Ok(slot) = Arc::clone(&self.hub.context_write_slots).try_acquire_owned() else {
                guard.context_store.note_skipped();
                tracing::warn!(
                    task_id = %self.task_id,
                    "skipping full-context capture: earlier captures are still being written"
                );
                return None;
            };
            // take_owned_task finalizes provider tools unconditionally. A capture
            // snapshots the ledger before that, so it needs the same status now.
            guard.tool_calls.finish_provider_calls(&self.task_id);
            let tool_calls = guard.tool_calls.details_for_task(
                &self.task_id,
                MAX_FAILURE_TOOL_CALLS,
                MAX_FAILURE_TOOL_CALL_BYTES,
                error.is_none() && tool_errors == 0,
            );
            // Reserved now, in completion order; the blocking writer may finish later.
            (
                slot,
                guard.context_store.reserve(),
                fields,
                tool_calls,
                tool_errors,
            )
        };
        let (tool_calls, tool_calls_truncated) = tool_calls;
        let TurnTextCapture {
            reasoning,
            output,
            reasoning_truncated,
            output_truncated,
            tool_result_rewrites,
            forwarded_tools,
            injected_system,
            mut provider_host_prompt,
            structure_truncated,
            ..
        } = std::mem::take(&mut *capture.lock().unwrap_or_else(|p| p.into_inner()));
        let request = build_full_request_payload(
            &self.task_id,
            now_ms,
            diag,
            diag.clamped_delta_start(),
            &output_preview,
            CONTEXT_CAPTURE_PAYLOAD_BUDGET,
        );
        let mut record = ContextCaptureRecord {
            task_id: self.task_id.clone(),
            recorded_at_unix_ms: now_ms,
            provider_id,
            optimization_mode: opt_mode,
            session_id,
            harness_profile: Some(self.harness_profile().to_owned()),
            resolved_model,
            session_turn_index: diag.session_turn_index,
            cache_hit_rate_bps: usage.cache_hit_bps(),
            total_prompt_tokens: usage.total_prompt_tokens(),
            output_tokens: usage.output_tokens,
            message_count: diag.messages.len(),
            delta_message_count: measure.map_or(0, |m| m.delta_message_count),
            payload_bytes: 0,
            prompt_preview,
            rewrite_count: None,
            spill_count: None,
            error: error.map(|e| truncate_chars(e.trim(), MAX_CAPTURED_ERROR_PREVIEW_CHARS)),
            tool_error_count: (tool_errors > 0).then_some(tool_errors),
            raw_request_bytes: None,
        };
        let (rewrites, rewrites_truncated) = collect_context_rewrites(diag, tool_result_rewrites);
        let spill_count = rewrites
            .iter()
            .filter(|rw| rw.kind == ContextRewriteKind::ToolResultSpilled)
            .count();
        record.rewrite_count = Some(rewrites.len());
        record.spill_count = (spill_count > 0).then_some(spill_count);
        let mut upstream_wire = match self.upstream_wire.lock() {
            Ok(mut g) => g.take(),
            Err(p) => p.into_inner().take(),
        };
        if let Some(wire) = &mut upstream_wire {
            account_prompt_slots(wire, diag, &rewrites);
            if wire.zero_rtt_continuations == 0 && zero_rtt_mcp_ops > 0 {
                wire.zero_rtt_continuations = zero_rtt_mcp_ops;
            }
        }
        // A checked-out peer can die before its first event and force a cold replay.
        if let Some(trace) = &mut provider_host_prompt {
            trace.session_reused = session_reused;
        }
        let mut payload = FullContextPayload {
            request,
            upstream_wire,
            provider_host_prompt,
            assistant_reasoning: (!reasoning.is_empty()).then_some(reasoning),
            assistant_output: (!output.is_empty()).then_some(output),
            assistant_reasoning_truncated: reasoning_truncated,
            assistant_output_truncated: output_truncated,
            rewrites,
            forwarded_tools,
            injected_system,
            error: error.map(|e| capped_error(e, MAX_CAPTURED_ERROR_BYTES)),
            tool_calls,
            raw_request: None,
        };
        // One indicator for "this capture is incomplete", wherever the cut happened.
        payload.request.payload_truncated |= reasoning_truncated
            || output_truncated
            || rewrites_truncated
            || structure_truncated
            || tool_calls_truncated;
        Some(PendingContextCapture {
            slot,
            ticket,
            record,
            payload,
        })
    }

    /// Marks the turn failed and, when failure capture is on, persists its request context, the
    /// error and the tool calls involved so the failing exchange can be inspected later.
    pub fn fail_with_context(
        self,
        error_message: String,
        diagnostics: Option<TurnCompletionDiagnostics<'_>>,
    ) {
        let now_ms = unix_timestamp_ms();
        let failure_capture = diagnostics.as_ref().and_then(|diag| {
            let measure = measure_messages(diag.messages, diag.delta_start_index);
            self.build_full_context_capture(
                Some(diag),
                Some(&measure),
                AcpUsage::default(),
                now_ms,
                Some(&error_message),
            )
        });
        self.finish_failed(error_message, now_ms, failure_capture);
    }

    /// Marks the turn failed and, when failure capture is on, keeps the request body the
    /// gateway could not parse or normalize (bounded) with the error.
    pub fn fail_with_raw_request(self, error_message: String, raw_body: &[u8]) {
        let now_ms = unix_timestamp_ms();
        let capture = self.build_raw_request_capture(raw_body, now_ms, &error_message);
        self.finish_failed(error_message, now_ms, capture);
    }

    /// Capture of a turn that never became a normalized request: no messages or tools, only the
    /// received body and the error.
    pub(super) fn build_raw_request_capture(
        &self,
        raw_body: &[u8],
        now_ms: u64,
        error: &str,
    ) -> Option<PendingContextCapture> {
        let (slot, ticket, (provider_id, opt_mode, resolved_model)) = {
            let mut guard = self.hub.lock_inner();
            if !guard.context_store.captures_failures() {
                return None;
            }
            let task = guard.owned_task(&self.task_id, self.owner)?;
            let fields = (
                task.provider_id.clone(),
                task.optimization_mode,
                task.resolved_model.clone(),
            );
            let Ok(slot) = Arc::clone(&self.hub.context_write_slots).try_acquire_owned() else {
                guard.context_store.note_skipped();
                tracing::warn!(
                    task_id = %self.task_id,
                    "skipping raw request capture: earlier captures are still being written"
                );
                return None;
            };
            (slot, guard.context_store.reserve(), fields)
        };
        let (raw_request, raw_truncated) =
            bounded_body_text(raw_body, MAX_CAPTURED_RAW_REQUEST_BYTES);
        let record = ContextCaptureRecord {
            task_id: self.task_id.clone(),
            recorded_at_unix_ms: now_ms,
            provider_id,
            optimization_mode: opt_mode,
            session_id: None,
            harness_profile: None,
            resolved_model,
            session_turn_index: 0,
            cache_hit_rate_bps: None,
            total_prompt_tokens: 0,
            output_tokens: 0,
            message_count: 0,
            delta_message_count: 0,
            payload_bytes: 0,
            prompt_preview: String::new(),
            rewrite_count: None,
            spill_count: None,
            error: Some(truncate_chars(
                error.trim(),
                MAX_CAPTURED_ERROR_PREVIEW_CHARS,
            )),
            tool_error_count: None,
            raw_request_bytes: Some(u64::try_from(raw_body.len()).unwrap_or(u64::MAX)),
        };
        let payload = FullContextPayload {
            request: LowCacheFullRequestPayload {
                task_id: self.task_id.clone(),
                recorded_at_unix_ms: now_ms,
                payload_truncated: raw_truncated,
                ..LowCacheFullRequestPayload::default()
            },
            error: Some(capped_error(error, MAX_CAPTURED_ERROR_BYTES)),
            raw_request: Some(raw_request),
            ..FullContextPayload::default()
        };
        Some(PendingContextCapture {
            slot,
            ticket,
            record,
            payload,
        })
    }

    /// Moves the task to `recent_tasks` as failed and persists `capture`, if any.
    pub(super) fn finish_failed(
        mut self,
        error_message: String,
        now_ms: u64,
        capture: Option<PendingContextCapture>,
    ) {
        self.armed = false;
        let credits_milli = self
            .credits_milli
            .load(std::sync::atomic::Ordering::Relaxed);
        let mut usage_prepared = None;
        {
            let mut guard = match self.hub.inner.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            if let Some(mut task) = guard.take_owned_task(&self.task_id, self.owner) {
                // Credits the provider reported before the failure were still charged.
                if credits_milli > 0 {
                    guard.usage.record_with_provider(
                        &task.provider_id,
                        &task.resolved_model,
                        task.auxiliary_task.is_some(),
                        UsageTokens {
                            credits_milli,
                            ..UsageTokens::default()
                        },
                        now_ms,
                    );
                    usage_prepared = guard.usage.prepare_persist();
                }
                task.credits_milli = std::num::NonZeroU64::new(credits_milli);
                task.phase = TaskPhase::Failed;
                task.finished_at_unix_ms = Some(now_ms);
                task.elapsed_ms = now_ms.saturating_sub(task.started_at_unix_ms);
                task.error_message = Some(error_message);
                push_recent(&mut guard.recent_tasks, task);
            }
            guard.metrics.active_requests = guard.active_tasks.len();
            guard.metrics.failed_requests += 1;
        }
        self.hub.persist_usage(usage_prepared);
        if let Some(capture) = capture {
            self.hub.persist_context_capture(capture);
        }
        self.hub.notify_change();
    }
}
