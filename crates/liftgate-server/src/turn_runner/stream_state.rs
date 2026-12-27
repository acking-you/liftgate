use super::*;

pub(super) const TRANSCRIPT_RUNAWAY_MARKERS: [&str; 8] = [
    "</assistant>",
    "<assistant>",
    "</user>",
    "<client_tool_result",
    "</client_tool_result>",
    "[Client Tool Result id=",
    "--- Prior Conversation Context",
    "### Prior User Turn",
];

pub(super) const MAX_POST_TOOL_BRIDGE_NON_WS_CHARS: usize = 120;

const COMMENTARY_IDLE_FLUSH_DELAY: Duration = Duration::from_millis(450);

/// Only the XML fallback polls this deadline. Interactive Codex restores
/// its working indicator when a message closes, even while a slow inline
/// tool call is being generated. MCP has explicit tool events instead.
pub(super) fn allows_idle_commentary(req: &NormalizedTurnRequest) -> bool {
    req.stream
        && req.interactive_codex_ui
        && (!req.client_tools.is_empty() || req.enable_native_web_search)
}

pub(super) async fn sleep_until_opt(deadline: Option<Instant>) {
    match deadline {
        Some(dl) => tokio::time::sleep_until(dl).await,
        None => std::future::pending().await,
    }
}

pub(super) fn ends_at_commentary_boundary(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    let mut in_fence = false;
    let mut open_fence_ticks = 0usize;
    for line in text.lines() {
        let line_trimmed = line.trim_start_matches([' ', '\t']);
        let ticks = line_trimmed.bytes().take_while(|&b| b == b'`').count();
        if !in_fence {
            if ticks >= 3 {
                in_fence = true;
                open_fence_ticks = ticks;
            }
        } else if ticks >= open_fence_ticks
            && line_trimmed
                .get(ticks..)
                .is_some_and(|rest| rest.trim().is_empty())
        {
            in_fence = false;
            open_fence_ticks = 0;
        }
    }
    if in_fence {
        return false;
    }
    let last_line = text.rsplit('\n').next().unwrap_or(text);
    let inline_ticks = last_line.bytes().filter(|&b| b == b'`').count();
    if !inline_ticks.is_multiple_of(2) {
        return false;
    }
    if text.ends_with('\n') {
        return true;
    }
    let core = trimmed.trim_end_matches(['"', '\'', '”', '’', ')', '）', ']', '】']);
    core.ends_with(['.', '。', '!', '！', '?', '？', '…', ';', '；', ':', '：'])
}

/// A second key for the session after this turn, where the client may resend the conversation
/// another way than it stands.
pub(super) fn compute_alt_post_hash(
    system: Option<&str>,
    tools: &[CanonicalToolSpec],
    web_cfg: WebToolBridgeConfig,
    model: &ModelId,
    prior_messages: &[CanonicalMessage],
    assistant_msg: &CanonicalMessage,
) -> Option<ConversationHash> {
    if let Some(conversation) =
        ResentHistory::of(prior_messages).before_side_question(prior_messages)
    {
        return Some(hash_conversation_state(
            system,
            tools,
            web_cfg,
            model,
            conversation,
        ));
    }
    // Some callers join the message items of a text-only reply when replaying it.
    let parts = &assistant_msg.parts;
    let text = parts.iter().filter_map(|part| match part {
        CanonicalPart::Text(text) => Some(text.as_str()),
        _ => None,
    });
    if parts.len() < 2 || text.clone().count() != parts.len() {
        return None;
    }
    let alt_msg = CanonicalMessage {
        role: CanonicalRole::Assistant,
        parts: vec![CanonicalPart::Text(text.collect())],
    };
    Some(hash_conversation_with_reply(
        system,
        tools,
        web_cfg,
        model,
        prior_messages,
        &alt_msg,
    ))
}

#[derive(Default)]
pub(super) struct ActiveWebFetch {
    pub(super) url: String,
    pub(super) pattern: Option<String>,
    pub(super) emitted_start: bool,
}

pub(super) struct StreamingClientToolState {
    pub(super) name: String,
    pub(super) call_id: String,
    pub(super) is_custom: bool,
    pub(super) emitted_start: bool,
}

/// Only the `AgyAcp` dispatch arm enters this runner. Keep agy-specific filtering
/// here, before text reaches the shared protocol encoders and history.
#[derive(Default)]
pub(super) struct TurnStreamState {
    split_commentary: bool,
    split_web_search: bool,
    pending_search_text: bool,
    pub(super) split_web_fetch: bool,
    pub(super) parsed_buf: Vec<ParsedStreamItem>,
    pub(super) assistant_parts: Vec<CanonicalPart>,
    pub(super) text_accumulator: String,
    pending_marker: String,
    pub(super) post_tool_spill_buf: String,
    pub(super) active_searches: HashMap<String, Option<String>>,
    pub(super) seen_search_ids: HashSet<String>,
    pub(super) saw_web_search: bool,
    pub(super) active_fetches: HashMap<String, ActiveWebFetch>,
    pub(super) seen_fetch_ids: HashSet<String>,
    pub(super) xml_calls: XmlCalls,
    pub(super) active_streaming_tool: Option<StreamingClientToolState>,
    pub(super) commentary_idle_deadline: Option<Instant>,
    pub(super) xml_failure: Option<(String, XmlIssue)>,
    pub(super) emitted_client_tool: bool,
    pub(super) halted_post_tool_runaway: bool,
    pub(super) tainted_session: bool,
    pub(super) peak_context_used: u64,
    pub(super) turn_peak_context_used: u64,
    pub(super) latest_context_used: u64,
    pub(super) step_thought_chars: usize,
    pub(super) step_text_chars: usize,
    pub(super) grounding_rewriter: Option<liftgate_grounding_redirect::StreamingGroundingRewriter>,
}

/// ACP may report cumulative tokens across model steps. Allow a modest overrun of a
/// known window, and keep positive samples from older workers that omit its size.
pub(super) fn is_context_window_sample(used: u64, window: u64) -> bool {
    used != 0 && (window == 0 || used <= window.saturating_add(window / 4))
}

impl TurnStreamState {
    pub(super) fn new(initial_context_used: u64) -> Self {
        Self {
            peak_context_used: initial_context_used,
            latest_context_used: initial_context_used,
            ..Self::default()
        }
    }

    pub(super) fn for_request(
        initial_context_used: u64,
        req: &NormalizedTurnRequest,
        protocol: TaskProtocol,
        task_guard: &ActiveTaskGuard,
        optimization: &OptimizationPolicy,
        deadline: Instant,
    ) -> Self {
        // Match the text blocks the caller will echo. A Responses stream exposes
        // substeps as commentary. Messages only splits at rendered tool blocks,
        // and its non-streaming collector groups searches before the answer.
        let anthropic = protocol == TaskProtocol::AnthropicMessages;
        let mut state = Self {
            split_commentary: protocol == TaskProtocol::OpenaiResponses && req.stream,
            split_web_search: anthropic && req.stream && req.caller_web_search(),
            split_web_fetch: anthropic && req.caller_web_fetch(),
            ..Self::new(initial_context_used)
        };
        if req.enable_native_web_search
            && !matches!(
                optimization.mode(),
                liftgate_types::provider::OptimizationMode::Passthrough
            )
        {
            let pid = task_guard.provider_id();
            let reg = task_guard.hub().provider_registry();
            let (proxy, force_direct) = reg.proxy_config_for(&pid);
            state.grounding_rewriter = Some(reg.grounding_redirects().rewriter(
                proxy,
                force_direct,
                deadline,
            ));
        }
        state
    }

    // agy can send this placeholder as ordinary assistant text. Decide only at a
    // text boundary: even the complete marker may start a literal explanation.
    fn filter_marker(&mut self, delta: String, boundary: bool) -> String {
        const MARKER: &str = "([{thought continues silently}])";
        // Fail open on excessive padding rather than buffering unbounded whitespace.
        const MAX_PENDING: usize = 256;
        if !self.text_accumulator.is_empty() {
            return delta;
        }
        let text = if self.pending_marker.is_empty() {
            delta
        } else {
            self.pending_marker.push_str(&delta);
            std::mem::take(&mut self.pending_marker)
        };
        if text.len() > MAX_PENDING {
            return text;
        }
        let start = text.trim_start();
        if boundary {
            if start.trim_end() == MARKER {
                tracing::debug!("filtered standalone agy silent thought marker");
                return String::new();
            }
        } else if MARKER.starts_with(start) || start.trim_end() == MARKER {
            self.pending_marker = text;
            return String::new();
        }
        text
    }

    async fn finish_text_tail(&mut self, cancel: &CancellationToken) -> String {
        let tail = if let Some(ref mut rw) = self.grounding_rewriter {
            rw.finish(cancel).await
        } else {
            String::new()
        };
        self.filter_marker(tail, true)
    }

    pub(super) fn has_open_streamed_tool(&self) -> bool {
        self.active_streaming_tool
            .as_ref()
            .is_some_and(|active| active.emitted_start)
    }

    /// Keep the active item until the failure is classified. Its start
    /// may already have been published to the client.
    pub(super) fn interrupt_open_tool(&mut self) -> bool {
        if let Some(active) = self
            .active_streaming_tool
            .as_ref()
            .filter(|a| a.emitted_start)
        {
            self.xml_failure = Some((active.name.clone(), XmlIssue::Truncated));
            return true;
        }
        false
    }

    pub(super) fn should_abort_on_banner_signal(
        &self,
        sig: UpstreamBannerSignal,
        unparsed_tail: &str,
    ) -> bool {
        let tail_empty = unparsed_tail.trim().is_empty();
        let no_output_yet = self.text_accumulator.is_empty()
            && self.assistant_parts.is_empty()
            && !self.emitted_client_tool
            && self.seen_search_ids.is_empty()
            && self.seen_fetch_ids.is_empty()
            && tail_empty;
        self.has_open_streamed_tool()
            || no_output_yet
            || (matches!(
                sig,
                UpstreamBannerSignal::QuotaExhausted | UpstreamBannerSignal::ContentPolicyRejected
            ) && !self.emitted_client_tool
                && tail_empty)
    }

    pub(super) fn observe_usage_update(&mut self, used: u64, size: u64) {
        if !is_context_window_sample(used, size) {
            return;
        }
        if self.peak_context_used >= 64_000 && used.saturating_mul(2) < self.peak_context_used {
            tracing::info!(
                previous_peak_tokens = self.peak_context_used,
                compacted_tokens = used,
                window_size = size,
                "detected internal `agy acp` post-turn context compaction; retiring session after delivering current reply"
            );
            self.tainted_session = true;
        }
        self.peak_context_used = self.peak_context_used.max(used);
        self.turn_peak_context_used = self.turn_peak_context_used.max(used);
        self.latest_context_used = used;
    }

    pub(super) fn start_web_search(&mut self, call_id: &str) {
        self.saw_web_search = true;
        // Messages buffers text for all outstanding searches into one result block.
        if self.split_web_search
            && !self.pending_search_text
            && (call_id.is_empty() || !self.seen_search_ids.contains(call_id))
        {
            self.flush_text_part();
            self.pending_search_text = true;
        }
    }

    pub(super) fn flush_text_part(&mut self) {
        self.pending_search_text = false;
        let _ = self.flush_commentary_part();
    }

    fn flush_commentary_part(&mut self) -> bool {
        self.commentary_idle_deadline = None;
        if self.text_accumulator.trim().is_empty() {
            return false;
        }
        // Hashing trims each part. Keep the raw whitespace for clients that join them.
        self.assistant_parts
            .push(CanonicalPart::Text(std::mem::take(
                &mut self.text_accumulator,
            )));
        true
    }

    pub(super) fn push_visible_text(&mut self, chunk: &str, allow_idle_flush: bool) {
        self.text_accumulator.push_str(chunk);
        if allow_idle_flush && !self.emitted_client_tool && self.active_streaming_tool.is_none() {
            self.commentary_idle_deadline = Some(Instant::now() + COMMENTARY_IDLE_FLUSH_DELAY);
        } else {
            self.commentary_idle_deadline = None;
        }
    }
}

async fn send_recorded_text(
    task_guard: &ActiveTaskGuard,
    state: &mut TurnStreamState,
    events_tx: &mpsc::Sender<TurnEvent>,
    text: String,
    allow_idle_flush: bool,
    cancel: &CancellationToken,
) -> bool {
    if text.is_empty() {
        return true;
    }
    task_guard.record_text(&text);
    state.push_visible_text(&text, allow_idle_flush);
    send_cancel_safe(events_tx, TurnEvent::TextDelta(text), cancel).await
}

pub(super) async fn emit_commentary_boundary_if_needed(
    task_guard: &ActiveTaskGuard,
    state: &mut TurnStreamState,
    events_tx: &mpsc::Sender<TurnEvent>,
    cancel: &CancellationToken,
) -> bool {
    let tail = state.finish_text_tail(cancel).await;
    if !send_recorded_text(task_guard, state, events_tx, tail, false, cancel).await {
        return false;
    }
    if state.split_commentary && state.flush_commentary_part() {
        return send_cancel_safe(events_tx, TurnEvent::CommentaryBoundary, cancel).await;
    }
    true
}

pub(super) async fn emit_visible_text_delta(
    req: &NormalizedTurnRequest,
    task_guard: &ActiveTaskGuard,
    state: &mut TurnStreamState,
    events_tx: &mpsc::Sender<TurnEvent>,
    mut delta: String,
    cancel: &CancellationToken,
) -> bool {
    let mut allow_idle_flush = allows_idle_commentary(req);
    if state.saw_web_search
        && let Some(rw) = &mut state.grounding_rewriter
    {
        delta = rw.push_owned_chunk(delta, cancel).await;
        if rw.has_pending_tail() {
            // More text arrived even if the complete URL is still buffered.
            state.commentary_idle_deadline = None;
            allow_idle_flush = false;
        }
    }
    let delta = state.filter_marker(delta, false);
    send_recorded_text(
        task_guard,
        state,
        events_tx,
        delta,
        allow_idle_flush,
        cancel,
    )
    .await
}

pub(super) async fn flush_pending_grounding_text(
    req: &NormalizedTurnRequest,
    task_guard: &ActiveTaskGuard,
    state: &mut TurnStreamState,
    events_tx: &mpsc::Sender<TurnEvent>,
    cancel: &CancellationToken,
) -> bool {
    let tail = state.finish_text_tail(cancel).await;
    send_recorded_text(
        task_guard,
        state,
        events_tx,
        tail,
        allows_idle_commentary(req),
        cancel,
    )
    .await
}

/// Context of a `run_turn_pipeline` turn that failed, for its failure capture.
pub(super) fn turn_diagnostics<'a>(
    route_meta: &'a TurnRoutingMetadata,
    req: &'a NormalizedTurnRequest,
    web_cfg: WebToolBridgeConfig,
    outbound_acp_blocks: &'a [AcpPromptBlock],
    messages: &'a [CanonicalMessage],
) -> TurnCompletionDiagnostics<'a> {
    TurnCompletionDiagnostics {
        routing_strategy: route_meta.routing_strategy,
        delta_start_index: route_meta.delta_start_index,
        session_turn_index: route_meta.session_turn_index,
        session_idle_ms: route_meta.session_idle_ms,
        previous_session_context_tokens: route_meta.previous_session_context_tokens,
        model_switched: route_meta.model_switched,
        previous_model: route_meta.previous_model.as_deref(),
        previous_response_id: req.previous_response_id.as_deref(),
        prefix_hash_hex: route_meta.prefix_hash_hex.as_deref(),
        base_state_hash_hex: &route_meta.base_state_hash_hex,
        reasoning_effort: req.reasoning_effort,
        web_cfg,
        acp_system_append: route_meta.acp_system_append.as_deref(),
        tools_delta_xml: route_meta.tools_delta_xml.as_deref(),
        outbound_acp_blocks,
        messages,
        client_tools: &req.client_tools,
        distill_harness: route_meta.distill_harness,
        developer_slots: &req.developer_slots,
    }
}
