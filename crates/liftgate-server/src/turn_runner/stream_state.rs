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

/// Whether text that pauses after a sentence may be closed as `commentary` before the next
/// event arrives. Only interactive Codex UIs get this: their working indicator returns only
/// after a commentary message completes, which covers a slowly generated tool call. Anyone
/// else would see a plain answer split or mislabeled (#41), so they wait for a real boundary.
pub(super) fn allows_idle_commentary(req: &NormalizedTurnRequest) -> bool {
    req.interactive_codex_ui && (!req.client_tools.is_empty() || req.enable_native_web_search)
}

pub(super) async fn sleep_until_opt(deadline: Option<Instant>) {
    match deadline {
        Some(dl) => tokio::time::sleep_until(dl).await,
        None => std::future::pending().await,
    }
}

fn ends_at_commentary_boundary(text: &str) -> bool {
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

fn build_merged_text_alt_message(
    assistant_msg: &CanonicalMessage,
    raw_merged_text: &str,
) -> Option<CanonicalMessage> {
    let mut text_part_count = 0usize;
    let mut seen_non_text = false;
    for part in &assistant_msg.parts {
        match part {
            CanonicalPart::Text(t) => {
                if !t.trim().is_empty() {
                    if seen_non_text {
                        return None;
                    }
                    text_part_count += 1;
                }
            }
            CanonicalPart::Reasoning(_)
            | CanonicalPart::SignedThinking { .. }
            | CanonicalPart::RedactedThinking { .. } => {}
            CanonicalPart::ImageBase64 { .. }
            | CanonicalPart::ToolCall { .. }
            | CanonicalPart::ToolResult { .. } => {
                seen_non_text = true;
            }
        }
    }
    if text_part_count < 2 {
        return None;
    }
    let merged_trimmed = raw_merged_text.trim();
    if merged_trimmed.is_empty() {
        return None;
    }
    let mut parts = Vec::with_capacity(assistant_msg.parts.len());
    parts.push(CanonicalPart::Text(merged_trimmed.to_owned()));
    for part in &assistant_msg.parts {
        if !matches!(part, CanonicalPart::Text(_)) {
            parts.push(part.clone());
        }
    }
    Some(CanonicalMessage {
        role: CanonicalRole::Assistant,
        parts,
    })
}

pub(super) fn compute_merged_text_alt_hash(
    system: Option<&str>,
    tools: &[CanonicalToolSpec],
    web_cfg: WebToolBridgeConfig,
    model: &ModelId,
    prior_messages: &[CanonicalMessage],
    assistant_msg: &CanonicalMessage,
    raw_merged_text: &str,
) -> Option<ConversationHash> {
    let alt_msg = build_merged_text_alt_message(assistant_msg, raw_merged_text)?;
    Some(hash_conversation_with_reply(
        system,
        tools,
        web_cfg,
        model,
        prior_messages,
        &alt_msg,
    ))
}

pub(super) fn compute_merged_text_alt_dialogue_hash(
    model: &ModelId,
    prior_messages: &[CanonicalMessage],
    assistant_msg: &CanonicalMessage,
    raw_merged_text: &str,
) -> Option<ConversationHash> {
    let alt_msg = build_merged_text_alt_message(assistant_msg, raw_merged_text)?;
    Some(hash_dialogue_with_reply(model, prior_messages, &alt_msg))
}

pub(super) struct StreamingClientToolState {
    pub(super) name: String,
    pub(super) call_id: String,
    pub(super) is_custom: bool,
    pub(super) emitted_start: bool,
}

/// Mutable per-turn stream accumulator shared across `forward_acp_update` and multi-step `web_fetch`.
pub(super) struct TurnStreamState {
    pub(super) parsed_buf: Vec<ParsedStreamItem>,
    pub(super) assistant_parts: Vec<CanonicalPart>,
    pub(super) text_accumulator: String,
    pub(super) raw_merged_text: String,
    pub(super) post_tool_spill_buf: String,
    pub(super) active_searches: HashMap<String, Option<String>>,
    pub(super) seen_search_ids: HashSet<String>,
    pub(super) active_fetches: HashMap<String, (String, Option<String>)>,
    pub(super) seen_fetch_ids: HashSet<String>,
    pub(super) seen_client_tools: HashSet<(String, String)>,
    pub(super) active_streaming_tool: Option<StreamingClientToolState>,
    pub(super) commentary_idle_deadline: Option<Instant>,
    pub(super) truncated_tool_abort: Option<String>,
    pub(super) emitted_client_tool: bool,
    pub(super) halted_post_tool_runaway: bool,
    pub(super) tainted_session: bool,
    pub(super) peak_context_used: u64,
    pub(super) turn_peak_context_used: u64,
    pub(super) latest_context_used: u64,
    pub(super) step_thought_chars: usize,
    pub(super) step_text_chars: usize,
}

impl TurnStreamState {
    pub(super) fn new(initial_context_used: u64) -> Self {
        Self {
            parsed_buf: Vec::new(),
            assistant_parts: Vec::new(),
            text_accumulator: String::new(),
            raw_merged_text: String::new(),
            post_tool_spill_buf: String::new(),
            active_searches: HashMap::new(),
            seen_search_ids: HashSet::new(),
            active_fetches: HashMap::new(),
            seen_fetch_ids: HashSet::new(),
            seen_client_tools: HashSet::new(),
            active_streaming_tool: None,
            commentary_idle_deadline: None,
            truncated_tool_abort: None,
            emitted_client_tool: false,
            halted_post_tool_runaway: false,
            tainted_session: false,
            peak_context_used: initial_context_used,
            turn_peak_context_used: 0,
            latest_context_used: initial_context_used,
            step_thought_chars: 0,
            step_text_chars: 0,
        }
    }

    pub(super) fn has_open_streamed_tool(&self) -> bool {
        self.active_streaming_tool
            .as_ref()
            .is_some_and(|active| active.emitted_start)
    }

    pub(super) fn take_open_streamed_tool_name(&mut self) -> Option<String> {
        if self.has_open_streamed_tool() {
            self.active_streaming_tool.take().map(|active| active.name)
        } else {
            None
        }
    }

    pub(super) fn observe_usage_update(&mut self, used: u64, size: u64) {
        if used == 0 {
            return;
        }
        // `agy acp` occasionally reports a cumulative multi-substep spike far beyond the
        // model's context window (e.g. 3.67M on a 1.05M window). Allow small real pre-compaction
        // overruns (up to 125% of `size`) while ignoring impossible outliers so they never poison
        // `peak_context_used` and trigger false-positive compaction retirements.
        let spike_ceiling = size.saturating_add(size / 4);
        if size > 0 && used > spike_ceiling {
            tracing::warn!(
                reported_used_tokens = used,
                window_size = size,
                "ignoring out-of-window `agy acp` usage_update spike"
            );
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

    pub(super) fn flush_text_part(&mut self) {
        let _ = self.flush_commentary_part();
    }

    fn flush_commentary_part(&mut self) -> bool {
        self.commentary_idle_deadline = None;
        let trimmed = self.text_accumulator.trim();
        let had_text = !trimmed.is_empty();
        if had_text {
            self.assistant_parts
                .push(CanonicalPart::Text(trimmed.to_owned()));
        }
        self.text_accumulator.clear();
        had_text
    }

    pub(super) fn push_visible_text(&mut self, chunk: &str, allow_idle_flush: bool) {
        self.text_accumulator.push_str(chunk);
        self.raw_merged_text.push_str(chunk);
        if allow_idle_flush
            && !self.emitted_client_tool
            && self.active_streaming_tool.is_none()
            && ends_at_commentary_boundary(&self.text_accumulator)
        {
            self.commentary_idle_deadline = Some(Instant::now() + COMMENTARY_IDLE_FLUSH_DELAY);
        } else {
            self.commentary_idle_deadline = None;
        }
    }
}

pub(super) async fn emit_commentary_boundary_if_needed(
    state: &mut TurnStreamState,
    events_tx: &mpsc::Sender<TurnEvent>,
    cancel: &CancellationToken,
) -> bool {
    if state.flush_commentary_part() {
        return send_cancel_safe(events_tx, TurnEvent::CommentaryBoundary, cancel).await;
    }
    true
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
