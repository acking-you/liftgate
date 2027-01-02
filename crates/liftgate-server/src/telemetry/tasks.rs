use super::*;
use crate::tool_calls::{ClientWaitLease, VerifiedWait};
use liftgate_types::provider::ProviderRouteSource;
use liftgate_types::telemetry::ClientToolWait;

impl ActiveTaskGuard {
    pub(crate) fn spill_store(
        &self,
        dir: &std::path::Path,
        provider: &str,
    ) -> liftgate_spill::SpillStore {
        let hub = Arc::downgrade(&self.hub);
        let task = self.task_id.clone();
        let provider = provider.to_owned();
        liftgate_spill::SpillStore::new(dir).with_observer(Arc::new(move |event| {
            if let Some(hub) = hub.upgrade() {
                hub.record_context_spill(&event);
                hub.provider_registry()
                    .routing()
                    .record_spill(&task, &provider, event);
            }
        }))
    }

    pub(crate) fn record_memory_spill(
        &self,
        provider: &str,
        original: usize,
        limit: usize,
        inline: usize,
    ) {
        use liftgate_types::telemetry::{SpillEvent, SpillStorage};
        self.hub.provider_registry().routing().record_spill(
            &self.task_id,
            provider,
            SpillEvent {
                storage: SpillStorage::Memory,
                budget_bytes: Some(limit),
                inline_bytes: Some(inline),
                ..SpillEvent::context("tool output", original)
            },
        );
    }

    /// Keeps what `provider` does not get of long prompts and results, if the policy allows it and
    /// the request `has_tools`. Where it is `needed` regardless, a prompt that fits stays whole.
    pub(crate) fn history_spill(
        &self,
        cfg: &crate::turn_runner::GatewayRuntimeConfig,
        provider: &str,
        policy: &liftgate_types::provider::OptimizationPolicy,
        has_tools: bool,
        needed: bool,
    ) -> Option<liftgate_spill::HistorySpill> {
        let enabled = has_tools
            && policy.spill_truncation.unwrap_or(!matches!(
                policy.mode(),
                liftgate_types::provider::OptimizationMode::Passthrough
            ));
        let dir = cfg.spill_dir.as_deref().filter(|_| enabled || needed)?;
        let history = liftgate_spill::HistorySpill::new(self.spill_store(dir, provider));
        Some(if enabled {
            history
        } else {
            history.only_long()
        })
    }

    #[must_use]
    pub const fn hub(&self) -> &Arc<TelemetryHub> {
        &self.hub
    }

    #[must_use]
    pub fn task_id(&self) -> &str {
        &self.task_id
    }

    #[must_use]
    pub fn provider_id(&self) -> String {
        self.lock_tool_ctx().provider_id.clone()
    }

    fn lock_tool_ctx(&self) -> std::sync::MutexGuard<'_, ToolCallTaskContext> {
        match self.tool_ctx.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        }
    }

    /// Sets the provider credits this turn spent, in thousandths, for the usage ledger.
    pub fn set_credits_milli(&self, credits_milli: u64) {
        self.credits_milli
            .store(credits_milli, std::sync::atomic::Ordering::Relaxed);
    }

    /// Tags this turn with its resolved upstream provider, the rule that chose it and the
    /// optimization mode.
    pub fn set_provider_and_optimization(
        &self,
        provider_id: &str,
        route: ProviderRouteSource,
        opt_mode: OptimizationMode,
    ) {
        self.set_provider(provider_id, Some(route), Some(opt_mode));
    }

    pub(super) fn set_provider(
        &self,
        provider_id: &str,
        route: Option<ProviderRouteSource>,
        opt_mode: Option<OptimizationMode>,
    ) {
        {
            let mut ctx = self.lock_tool_ctx();
            provider_id.clone_into(&mut ctx.provider_id);
        }
        {
            let mut guard = self.hub.lock_inner();
            if let Some(task) = guard.owned_task_mut(&self.task_id, self.owner) {
                provider_id.clone_into(&mut task.provider_id);
                task.route = route;
                task.optimization_mode = opt_mode;
            }
        }
        self.hub.notify_change();
    }

    /// Providers supply only their own additions in `forwarded_system_bytes`.
    /// Capture completion adds the caller's slots once their rewrites are known.
    pub fn set_upstream_wire_summary(&self, summary: UpstreamWireSummary) {
        if !self.captures_context() {
            return;
        }
        match self.upstream_wire.lock() {
            Ok(mut g) => *g = Some(summary),
            Err(p) => *p.into_inner() = Some(summary),
        }
    }

    /// `true` when this turn keeps a full-context capture; callers skip building capture-only data otherwise.
    #[must_use]
    pub const fn captures_context(&self) -> bool {
        self.text_capture.is_some()
    }

    /// Keeps the tool definitions sent upstream and the system blocks the gateway injected.
    pub fn record_forwarded_context<'a>(
        &self,
        tools: Vec<CapturedForwardedTool>,
        injected: impl IntoIterator<Item = &'a str>,
    ) {
        let Some(capture) = self.text_capture.as_ref() else {
            return;
        };
        let per_part = CONTEXT_STRUCTURE_BUDGET.per_part;
        let mut remaining = CONTEXT_STRUCTURE_BUDGET.total;
        let mut truncated = false;
        let injected_system = injected
            .into_iter()
            .map(|text| CapturedInjectedBlock {
                kind: classify_injected_block(text),
                bytes: text.len(),
                text: bound_part_string(text, &mut remaining, per_part, &mut truncated),
            })
            .collect();
        let forwarded_tools = tools
            .into_iter()
            .map(|mut tool| {
                tool.description = tool
                    .description
                    .map(|d| bound_part_string(&d, &mut remaining, per_part, &mut truncated));
                tool.input_schema =
                    bound_part_string(&tool.input_schema, &mut remaining, per_part, &mut truncated);
                tool
            })
            .collect();
        let mut buf = match capture.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        buf.forwarded_tools = forwarded_tools;
        buf.injected_system = injected_system;
        buf.structure_truncated |= truncated;
    }

    /// The parked driver owns the progress clock. Its reminder is known only
    /// after this turn's catalog and wire summary have been recorded.
    pub(crate) fn record_progress_reminder(&self, text: &'static str) {
        let Some(capture) = self.text_capture.as_ref() else {
            return;
        };
        let block = CapturedInjectedBlock {
            kind: InjectedBlockKind::ProgressReminder,
            text: text.to_owned(),
            bytes: text.len(),
        };
        capture
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .injected_system
            .push(block);
        let mut wire = self.upstream_wire.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(wire) = wire.as_mut() {
            wire.forwarded_system_bytes = wire.forwarded_system_bytes.saturating_add(text.len());
        }
    }

    /// Keeps how a stateful CLI's own host prompt met this turn, with the session prompt the
    /// gateway gave that CLI (`session_prompt`, bounded like any injected block).
    pub fn record_provider_host_prompt(
        &self,
        mut trace: ProviderHostPromptTrace,
        session_prompt: &str,
    ) {
        let Some(capture) = self.text_capture.as_ref() else {
            return;
        };
        let mut remaining = CONTEXT_STRUCTURE_BUDGET.per_part;
        let mut truncated = false;
        trace.effective_system_bytes = session_prompt.len();
        trace.effective_system_prompt = (!session_prompt.is_empty()).then(|| {
            bound_part_string(
                session_prompt,
                &mut remaining,
                CONTEXT_STRUCTURE_BUDGET.per_part,
                &mut truncated,
            )
        });
        let mut buf = match capture.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        buf.provider_host_prompt = Some(trace);
        buf.structure_truncated |= truncated;
    }

    pub fn bind_session(&self, session_id: &str, reused: bool, resolved_model: &str) {
        {
            let mut ctx = self.lock_tool_ctx();
            ctx.session_id = Some(session_id.to_owned());
            resolved_model.clone_into(&mut ctx.model_id);
        }
        {
            let mut guard = match self.hub.inner.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            if let Some(task) = guard.owned_task_mut(&self.task_id, self.owner) {
                task.session_id = Some(session_id.to_owned());
                task.session_reused = reused;
                task.resolved_model = resolved_model.to_owned();
                if task.phase == TaskPhase::InitializingSession {
                    task.phase = TaskPhase::Thinking;
                }
            }
        }
        self.hub.notify_change();
    }

    /// Attributes this turn's tool calls to a harness profile, orchestration mode, and the
    /// session turn index.
    pub fn set_tool_context(
        &self,
        harness_profile: &'static str,
        orchestrator_mode: Option<&'static str>,
        turn_index: u64,
    ) {
        {
            let mut ctx = self.lock_tool_ctx();
            ctx.harness_profile = harness_profile;
            ctx.orchestrator_mode = orchestrator_mode;
            ctx.turn_index = turn_index;
        }
        let changed = {
            let mut guard = self.hub.lock_inner();
            match guard.owned_task_mut(&self.task_id, self.owner) {
                Some(task)
                    if task.harness_profile.as_deref() != Some(harness_profile)
                        || task.orchestrator_mode.as_deref() != orchestrator_mode =>
                {
                    task.harness_profile = Some(harness_profile.to_owned());
                    task.orchestrator_mode = orchestrator_mode.map(str::to_owned);
                    true
                }
                _ => false,
            }
        };
        if changed {
            self.hub.notify_change();
        }
    }

    /// Harness profile attributed to this turn.
    #[must_use]
    pub fn harness_profile(&self) -> &'static str {
        self.lock_tool_ctx().harness_profile
    }

    fn next_tool_context(&self) -> (ToolCallTaskContext, u32) {
        let step = self.next_tool_step.fetch_add(1, Ordering::Relaxed);
        (self.lock_tool_ctx().clone(), step)
    }

    /// Records a call emitted to the caller; it stays pending until its result arrives.
    pub fn begin_tool_call(&self, start: ToolCallStart) {
        self.begin_bound_call(start, None);
    }

    pub(crate) fn begin_bound_call(&self, start: ToolCallStart, wait: Option<&ClientWaitLease>) {
        let (ctx, step) = self.next_tool_context();
        let now_ms = unix_timestamp_ms();
        self.hub
            .lock_inner()
            .tool_calls
            .begin_with_wait(&ctx, step, start, now_ms, wait);
        self.hub.notify_change();
    }

    pub(crate) fn park_client_calls(
        &self,
        lease: &ClientWaitLease,
        ids: &[String],
        session: &str,
        turn: u64,
        ttl: std::time::Duration,
    ) {
        let now = unix_timestamp_ms();
        self.hub.lock_inner().tool_calls.park(
            lease,
            ids,
            session,
            turn,
            ClientToolWait {
                parked_at_unix_ms: now,
                deadline_unix_ms: now
                    .saturating_add(u64::try_from(ttl.as_millis()).unwrap_or(u64::MAX)),
                released_at_unix_ms: None,
            },
        );
        self.hub.notify_change();
    }

    pub(crate) fn receive_client_batch(
        &self,
        batch: VerifiedWait<'_>,
        messages: &[CanonicalMessage],
    ) {
        let now = unix_timestamp_ms();
        let mut guard = self.hub.lock_inner();
        // Checkout itself may have released an expired PTY and reserved
        // its one-shot binding, without an intervening dashboard read.
        guard.tool_calls.sweep_stale(now);
        guard
            .tool_calls
            .complete_batch(&self.task_id, messages, now, Some(batch));
        let flush = guard.tool_calls.take_pending_failure_flush();
        drop(guard);
        self.hub.flush_pending_tool_failures(flush);
        self.hub.notify_change();
    }

    /// Correlate upstream ids only within the attempt that received them. A provider may
    /// restart numbering at every turn, or use the same id as a harness tool.
    pub(crate) fn observe_provider_tool(&self, activity: liftgate_provider_activity::Activity) {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut hash = DefaultHasher::new();
        if activity.id.is_empty() {
            Uuid::new_v4().hash(&mut hash);
        } else {
            activity.id.hash(&mut hash);
        }
        let call_id = format!("ph_{:x}_{:016x}", self.owner, hash.finish());
        let ctx = self.lock_tool_ctx().clone();
        let mut guard = self.hub.lock_inner();
        if guard.owned_task(&self.task_id, self.owner).is_none()
            || !guard.tool_calls.observe_provider(
                &ctx,
                || self.next_tool_step.fetch_add(1, Ordering::Relaxed),
                call_id,
                activity,
                unix_timestamp_ms(),
            )
        {
            return;
        }
        let flush = guard.tool_calls.take_pending_failure_flush();
        drop(guard);
        self.hub.flush_pending_tool_failures(flush);
        self.hub.notify_change();
    }

    /// Records a call answered inside the gateway (0-RTT replies, preflight, web fetch).
    pub fn record_local_tool_call(
        &self,
        start: ToolCallStart,
        outcome: ToolCallOutcome,
        started_ms: u64,
    ) {
        let (ctx, step) = self.next_tool_context();
        let now_ms = unix_timestamp_ms();
        let pending_flush = {
            let mut guard = self.hub.lock_inner();
            guard
                .tool_calls
                .record_local(&ctx, step, start, outcome, started_ms, now_ms);
            guard.tool_calls.take_pending_failure_flush()
        };
        self.hub.flush_pending_tool_failures(pending_flush);
        self.hub.notify_change();
    }

    /// Keeps a client tool result the gateway changed before forwarding, for full-context capture.
    pub fn record_tool_result_rewrite(
        &self,
        call_id: &str,
        nonce_suffix: &str,
        tool_name: &str,
        original: &str,
        rewritten: &str,
        spilled: bool,
    ) {
        let Some(capture) = self.text_capture.as_ref() else {
            return;
        };
        let mut buf = match capture.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        // Bound metadata as well as retained text, even for a long replay of tiny results.
        let key = if nonce_suffix.is_empty() {
            call_id
        } else {
            nonce_suffix
        };
        if buf.rewrite_keys.contains(key) {
            return;
        }
        if buf.tool_result_rewrite_bytes >= CONTEXT_REWRITE_BUDGET.total
            || buf.rewrite_keys.len() >= 256
            || key.len() > 1024
            || call_id.len() > 1024
            || tool_name.len() > 1024
        {
            buf.structure_truncated = true;
            return;
        }
        buf.rewrite_keys.insert(key.to_owned());
        let mut truncated = false;
        let bounded_original =
            bound_rewrite_text(original, &mut buf.tool_result_rewrite_bytes, &mut truncated);
        let bounded_rewritten = bound_rewrite_text(
            rewritten,
            &mut buf.tool_result_rewrite_bytes,
            &mut truncated,
        );
        let entry = PendingToolResultRewrite {
            call_id: call_id.to_owned(),
            nonce_suffix: nonce_suffix.to_owned(),
            tool_name: tool_name.to_owned(),
            original_bytes: original.len(),
            rewritten_bytes: rewritten.len(),
            original: bounded_original,
            rewritten: bounded_rewritten,
            spilled,
            truncated,
        };
        buf.tool_result_rewrites.push(entry);
    }

    /// Replays keep their own rewrite, but only the receiving request can change the live call.
    pub fn record_observed_tool_result_spill(
        &self,
        call_id: &str,
        tool_name: &str,
        original: &str,
        forwarded: &str,
    ) {
        self.record_observed_tool_result(call_id, tool_name, original, forwarded, true);
    }

    /// A complete, more compact rendering also belongs in the tool detail,
    /// but must not increment the spill count.
    pub(crate) fn record_observed_tool_result(
        &self,
        call_id: &str,
        tool_name: &str,
        original: &str,
        forwarded: &str,
        spilled: bool,
    ) {
        let nonce_suffix = strip_call_prefix(call_id);
        self.record_tool_result_rewrite(
            call_id,
            nonce_suffix,
            tool_name,
            original,
            forwarded,
            spilled,
        );
        let mut guard = self.hub.lock_inner();
        let change =
            guard
                .tool_calls
                .record_observed_output(call_id, &self.task_id, forwarded, spilled);
        if change.newly_spilled
            && let Some(task) = guard.owned_task_mut(&self.task_id, self.owner)
        {
            task.spilled_tool_results = task.spilled_tool_results.saturating_add(1);
        }
        drop(guard);
        if change.changed {
            self.hub.notify_change();
        }
    }

    /// Attaches the exact MCP reply to the request that answered this call.
    pub fn finish_client_tool_call(
        &self,
        call_id: &str,
        raw: &str,
        forwarded: &str,
        is_error: bool,
        spilled: bool,
        images: Vec<crate::tool_calls::ToolOutputImage>,
    ) {
        let mut guard = self.hub.lock_inner();
        let changed = match guard.tool_calls.is_pending(call_id) {
            Some(true) => {
                let mut outcome = ToolCallOutcome::from_client(raw, is_error);
                outcome.spilled = spilled;
                outcome.forwarded_output = Some(forwarded.to_owned());
                outcome.images = images;
                guard
                    .tool_calls
                    .complete(call_id, &self.task_id, outcome, unix_timestamp_ms())
            }
            Some(false) => guard.tool_calls.record_forwarded_output(
                call_id,
                &self.task_id,
                Some(forwarded),
                spilled,
            ),
            None => false,
        };
        let flush = guard.tool_calls.take_pending_failure_flush();
        drop(guard);
        self.hub.flush_pending_tool_failures(flush);
        if changed {
            self.hub.notify_change();
        }
    }

    fn capture_text(&self, delta: &str, reasoning: bool) {
        let Some(capture) = self.text_capture.as_ref() else {
            return;
        };
        let mut buf = match capture.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let TurnTextCapture {
            reasoning: reasoning_text,
            output,
            reasoning_truncated,
            output_truncated,
            ..
        } = &mut *buf;
        let (target, truncated) = if reasoning {
            (reasoning_text, reasoning_truncated)
        } else {
            (output, output_truncated)
        };
        if push_bounded(target, delta, MAX_CAPTURED_TURN_TEXT_BYTES) {
            *truncated = true;
        }
    }

    pub fn record_vision_offload(&self, image_count: usize) {
        if image_count == 0 {
            return;
        }
        {
            let mut guard = match self.hub.inner.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            if let Some(task) = guard.owned_task_mut(&self.task_id, self.owner) {
                task.vision_offloaded_images =
                    task.vision_offloaded_images.saturating_add(image_count);
            }
        }
        self.hub.notify_change();
    }

    pub fn record_thought(&self, delta: &str) {
        let delta_chars = delta.chars().count();
        self.capture_text(delta, true);
        let now_ms = unix_timestamp_ms();
        let should_notify = {
            let mut guard = match self.hub.inner.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            if let Some(task) = guard.owned_task_mut(&self.task_id, self.owner) {
                let first_ttft = stamp_ttft_if_first(task, now_ms);
                let phase_changed = task.phase != TaskPhase::Thinking;
                task.phase = TaskPhase::Thinking;
                if !delta.is_empty() {
                    task.first_summary_ms
                        .get_or_insert(now_ms.saturating_sub(task.started_at_unix_ms));
                }
                task.thought_chars = task.thought_chars.saturating_add(delta_chars);
                guard
                    .live_conversations
                    .append_reasoning(&self.task_id, delta);
                phase_changed || first_ttft
            } else {
                false
            }
        };
        if should_notify {
            self.hub.notify_change();
        }
    }

    pub fn record_web_search(&self) {
        let now_ms = unix_timestamp_ms();
        {
            let mut guard = match self.hub.inner.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            if let Some(task) = guard.owned_task_mut(&self.task_id, self.owner) {
                let _ = stamp_ttft_if_first(task, now_ms);
                task.phase = TaskPhase::SearchingWeb;
                task.native_web_searches = task.native_web_searches.saturating_add(1);
            }
        }
        self.hub.notify_change();
    }

    pub fn record_web_fetch(&self) {
        let now_ms = unix_timestamp_ms();
        {
            let mut guard = match self.hub.inner.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            if let Some(task) = guard.owned_task_mut(&self.task_id, self.owner) {
                let _ = stamp_ttft_if_first(task, now_ms);
                task.phase = TaskPhase::FetchingWeb;
                task.native_web_fetches = task.native_web_fetches.saturating_add(1);
            }
        }
        self.hub.notify_change();
    }

    pub fn record_text(&self, delta: &str) {
        self.capture_text(delta, false);
        let now_ms = unix_timestamp_ms();
        let should_notify = {
            let mut guard = match self.hub.inner.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            if let Some(task) = guard.owned_task_mut(&self.task_id, self.owner) {
                let first_ttft = stamp_ttft_if_first(task, now_ms);
                let phase_changed = task.phase != TaskPhase::StreamingText;
                task.phase = TaskPhase::StreamingText;
                if !delta.is_empty() {
                    task.first_text_ms
                        .get_or_insert(now_ms.saturating_sub(task.started_at_unix_ms));
                }
                task.output_chars = task.output_chars.saturating_add(delta.chars().count());
                append_preview_bounded(&mut task.output_preview, delta, MAX_OUTPUT_PREVIEW_CHARS);
                append_tail_bounded(
                    task.output_tail.get_or_insert_with(String::new),
                    delta,
                    MAX_OUTPUT_TAIL_BYTES,
                );
                guard.live_conversations.append_output(&self.task_id, delta);
                phase_changed || first_ttft
            } else {
                false
            }
        };
        if should_notify {
            self.hub.notify_change();
        }
    }

    pub fn mark_thinking_ttft(&self) {
        let now_ms = unix_timestamp_ms();
        let should_notify = {
            let mut guard = match self.hub.inner.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            if let Some(task) = guard.owned_task_mut(&self.task_id, self.owner) {
                let first_ttft = stamp_ttft_if_first(task, now_ms);
                let phase_changed = if task.phase == TaskPhase::InitializingSession {
                    task.phase = TaskPhase::Thinking;
                    true
                } else {
                    false
                };
                phase_changed || first_ttft
            } else {
                false
            }
        };
        if should_notify {
            self.hub.notify_change();
        }
    }

    pub fn mark_calling_client_tool(&self) {
        let now_ms = unix_timestamp_ms();
        let should_notify = {
            let mut guard = match self.hub.inner.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            if let Some(task) = guard.owned_task_mut(&self.task_id, self.owner) {
                let first_ttft = stamp_ttft_if_first(task, now_ms);
                let phase_changed = task.phase != TaskPhase::CallingClientTool;
                task.phase = TaskPhase::CallingClientTool;
                phase_changed || first_ttft
            } else {
                false
            }
        };
        if should_notify {
            self.hub.notify_change();
        }
    }

    pub(crate) fn set_tool_transport(
        &self,
        transport: liftgate_types::telemetry::ClientToolTransport,
    ) {
        use liftgate_types::telemetry::ClientToolTransport;
        self.lock_tool_ctx().tool_transport = transport;
        {
            let mut guard = self.hub.lock_inner();
            let Some(task) = guard.owned_task_mut(&self.task_id, self.owner) else {
                return;
            };
            if task.tool_transport == transport {
                return;
            }
            task.tool_transport = transport;
            if let ClientToolTransport::XmlFallback { .. } = transport {
                let event = liftgate_xml_tools::XmlEvent::Started;
                task.xml_fallback.get_or_insert_default().record(event);
                guard.metrics.xml_fallback.record(event);
            }
        }
        self.hub.notify_change();
    }

    pub(crate) fn record_xml(&self, event: liftgate_xml_tools::XmlEvent) {
        {
            let mut guard = self.hub.lock_inner();
            let Some(task) = guard.owned_task_mut(&self.task_id, self.owner) else {
                return;
            };
            let Some(counts) = task.xml_fallback.as_mut() else {
                return;
            };
            counts.record(event);
            guard.metrics.xml_fallback.record(event);
        }
        self.hub.notify_change();
    }

    pub fn record_client_tool(&self, tool_name: &str) {
        let now_ms = unix_timestamp_ms();
        {
            let mut guard = match self.hub.inner.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            if let Some(task) = guard.owned_task_mut(&self.task_id, self.owner) {
                let _ = stamp_ttft_if_first(task, now_ms);
                task.phase = TaskPhase::CallingClientTool;
                task.first_tool_ms
                    .get_or_insert(now_ms.saturating_sub(task.started_at_unix_ms));
                task.client_tool_calls.push(tool_name.to_owned());
            }
        }
        self.hub.notify_change();
    }

    /// Records a validated native MCP client tool call forwarded over SSE/JSON to the caller,
    /// classifying compound orchestrators (`exec`/`execute`/`eval`/`Bash`/shell) and V4A multi-file patches.
    pub fn record_mcp_forwarded_tool(
        &self,
        tool_name: &str,
        arguments: &str,
        is_first_in_prompt_turn: bool,
    ) {
        let now_ms = unix_timestamp_ms();
        let is_compound = is_compound_orchestrator_or_shell_tool(tool_name);
        let patch_files = extract_v4a_patch_file_count(tool_name, arguments);
        {
            let mut guard = match self.hub.inner.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            if let Some(task) = guard.owned_task_mut(&self.task_id, self.owner) {
                let _ = stamp_ttft_if_first(task, now_ms);
                task.phase = TaskPhase::CallingClientTool;
                task.first_tool_ms
                    .get_or_insert(now_ms.saturating_sub(task.started_at_unix_ms));
                task.client_tool_calls.push(tool_name.to_owned());
            }
            guard.elastic_io.mcp_forwarded_tool_calls =
                guard.elastic_io.mcp_forwarded_tool_calls.saturating_add(1);
            if is_first_in_prompt_turn {
                guard.elastic_io.mcp_tool_using_turns =
                    guard.elastic_io.mcp_tool_using_turns.saturating_add(1);
            }
            if is_compound {
                guard.elastic_io.mcp_orchestrator_calls =
                    guard.elastic_io.mcp_orchestrator_calls.saturating_add(1);
            }
            if let Some(files) = patch_files {
                guard.elastic_io.mcp_patch_calls =
                    guard.elastic_io.mcp_patch_calls.saturating_add(1);
                guard.elastic_io.mcp_patch_files_total = guard
                    .elastic_io
                    .mcp_patch_files_total
                    .saturating_add(files as u64);
                if files >= 2 {
                    guard.elastic_io.mcp_multi_file_patch_calls = guard
                        .elastic_io
                        .mcp_multi_file_patch_calls
                        .saturating_add(1);
                }
            }
        }
        self.hub.notify_change();
    }

    pub fn record_zero_rtt_search(&self) {
        let now_ms = unix_timestamp_ms();
        {
            let mut guard = match self.hub.inner.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            guard.elastic_io.mcp_zero_rtt_searches =
                guard.elastic_io.mcp_zero_rtt_searches.saturating_add(1);
            if let Some(task) = guard.owned_task_mut(&self.task_id, self.owner) {
                let _ = stamp_ttft_if_first(task, now_ms);
                task.zero_rtt_mcp_ops = task.zero_rtt_mcp_ops.saturating_add(1);
            }
        }
        self.hub.notify_change();
    }

    pub fn record_zero_rtt_spill_read(&self) {
        let now_ms = unix_timestamp_ms();
        {
            let mut guard = match self.hub.inner.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            guard.elastic_io.mcp_zero_rtt_spill_reads =
                guard.elastic_io.mcp_zero_rtt_spill_reads.saturating_add(1);
            if let Some(task) = guard.owned_task_mut(&self.task_id, self.owner) {
                let _ = stamp_ttft_if_first(task, now_ms);
                task.zero_rtt_mcp_ops = task.zero_rtt_mcp_ops.saturating_add(1);
            }
        }
        self.hub.notify_change();
    }

    pub fn record_zero_rtt_preflight_heal(&self) {
        let now_ms = unix_timestamp_ms();
        {
            let mut guard = match self.hub.inner.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            guard.elastic_io.mcp_zero_rtt_preflight_heals = guard
                .elastic_io
                .mcp_zero_rtt_preflight_heals
                .saturating_add(1);
            if let Some(task) = guard.owned_task_mut(&self.task_id, self.owner) {
                let _ = stamp_ttft_if_first(task, now_ms);
                task.zero_rtt_mcp_ops = task.zero_rtt_mcp_ops.saturating_add(1);
            }
        }
        self.hub.notify_change();
    }

    pub fn record_mcp_tool_results(&self, total: usize, spilled: usize) {
        if total == 0 {
            return;
        }
        {
            let mut guard = match self.hub.inner.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            guard.elastic_io.mcp_tool_results_total = guard
                .elastic_io
                .mcp_tool_results_total
                .saturating_add(total as u64);
            guard.elastic_io.mcp_tool_results_spilled = guard
                .elastic_io
                .mcp_tool_results_spilled
                .saturating_add(spilled as u64);
            if spilled > 0
                && let Some(task) = guard.owned_task_mut(&self.task_id, self.owner)
            {
                task.spilled_tool_results = task.spilled_tool_results.saturating_add(spilled);
            }
        }
        if spilled > 0 {
            self.hub.notify_change();
        }
    }

    pub fn record_tool_delta(&self, delta_chars: usize) {
        if delta_chars == 0 {
            return;
        }
        let mut guard = match self.hub.inner.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if let Some(task) = guard.owned_task_mut(&self.task_id, self.owner) {
            task.output_chars = task.output_chars.saturating_add(delta_chars);
        }
    }
}

impl Drop for ActiveTaskGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        self.armed = false;
        let now_ms = unix_timestamp_ms();
        {
            let mut guard = match self.hub.inner.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            // An attempt a turn failed over from no longer holds the task: nothing to cancel.
            if let Some(mut task) = guard.take_owned_task(&self.task_id, self.owner) {
                task.phase = TaskPhase::Cancelled;
                task.finished_at_unix_ms = Some(now_ms);
                task.elapsed_ms = now_ms.saturating_sub(task.started_at_unix_ms);
                task.error_message = Some("client disconnected or turn cancelled".to_owned());
                push_recent(&mut guard.recent_tasks, task);
                guard.metrics.cancelled_requests += 1;
            }
            guard.metrics.active_requests = guard.active_tasks.len();
        }
        self.hub.notify_change();
    }
}

mod completion;
