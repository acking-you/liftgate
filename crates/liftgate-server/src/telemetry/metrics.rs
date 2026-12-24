use super::*;

/// Keeps a finished task among the recent ones. Only a running task shows its latest output.
pub(super) fn push_recent(deque: &mut VecDeque<TaskSnapshot>, mut task: TaskSnapshot) {
    task.output_tail = None;
    if deque.len() >= MAX_RECENT_TASKS {
        let _ = deque.pop_front();
    }
    deque.push_back(task);
}

pub(super) fn extract_last_user_preview(messages: &[CanonicalMessage]) -> String {
    let history = liftgate_types::session_key::ResentHistory::of(messages);
    for skip_ephemeral in [true, false] {
        for msg in messages.iter().rev() {
            if msg.role == CanonicalRole::User {
                for part in history.lasting_parts(msg).iter().rev() {
                    match part {
                        CanonicalPart::Text(t)
                            if !t.trim().is_empty()
                                && (!skip_ephemeral
                                    || !liftgate_types::canonical::is_ephemeral_harness_context_text(
                                        t,
                                    )) =>
                        {
                            return truncate_chars(t.trim(), MAX_PROMPT_PREVIEW_CHARS);
                        }
                        CanonicalPart::ToolResult {
                            call_id, output, ..
                        } => {
                            let summary = format!("[tool_result:{call_id}] {}", output.trim());
                            return truncate_chars(&summary, MAX_PROMPT_PREVIEW_CHARS);
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    String::new()
}

/// `error` cut to `max_bytes` on a char boundary, marked with `…` when cut.
pub(super) fn capped_error(error: &str, max_bytes: usize) -> String {
    if error.len() <= max_bytes {
        return error.to_owned();
    }
    let end = error.floor_char_boundary(max_bytes);
    let mut out = error.get(..end).unwrap_or_default().to_owned();
    out.push('…');
    out
}

/// UTF-8 preview bounded in both input and output bytes. Replacing an invalid input byte
/// can cost three output bytes; never split a character or allocate for the expanded body.
pub(super) fn bounded_body_text(body: &[u8], max_bytes: usize) -> (String, bool) {
    let kept = body.get(..max_bytes).unwrap_or(body);
    let mut text = String::with_capacity(kept.len());
    for chunk in kept.utf8_chunks() {
        let valid = chunk.valid();
        let remaining = max_bytes.saturating_sub(text.len());
        if valid.len() > remaining {
            text.push_str(
                valid
                    .get(..valid.floor_char_boundary(remaining))
                    .unwrap_or_default(),
            );
            return (text, true);
        }
        text.push_str(valid);
        if !chunk.invalid().is_empty() {
            if max_bytes.saturating_sub(text.len()) < char::REPLACEMENT_CHARACTER.len_utf8() {
                return (text, true);
            }
            text.push(char::REPLACEMENT_CHARACTER);
        }
    }
    (text, kept.len() < body.len())
}

pub(super) fn truncate_chars(input: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (idx, ch) in input.chars().enumerate() {
        if idx >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

pub(super) fn append_preview_bounded(buf: &mut String, delta: &str, max_chars: usize) {
    let current_chars = buf.chars().count();
    if current_chars >= max_chars {
        return;
    }
    let remaining = max_chars - current_chars;
    for (idx, ch) in delta.chars().enumerate() {
        if idx >= remaining {
            buf.push('…');
            break;
        }
        buf.push(ch);
    }
}

/// Appends `delta` to `buf`, keeping only its last `max_bytes` bytes, cut at a character
/// boundary: a running turn's latest output stays visible at a bounded size.
pub(super) fn append_tail_bounded(buf: &mut String, delta: &str, max_bytes: usize) {
    buf.push_str(delta);
    let excess = buf.len().saturating_sub(max_bytes);
    if excess == 0 {
        return;
    }
    let cut = buf.ceil_char_boundary(excess);
    buf.drain(..cut);
}

#[must_use]
pub fn unix_timestamp_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

pub(super) fn is_developer_instructions_text(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.starts_with("<developer_instructions>")
        && trimmed.ends_with("</developer_instructions>")
}

pub(super) fn message_content_bytes(msg: &CanonicalMessage) -> usize {
    msg.parts.iter().fold(0usize, |acc, part| {
        acc.saturating_add(part.estimated_heap_bytes())
    })
}

/// Byte and part counts of a conversation, split by content kind.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct MessageMeasure {
    pub(super) delta_message_count: usize,
    conversational_message_count: usize,
    user_message_count: usize,
    assistant_message_count: usize,
    total_conversation_bytes: usize,
    delta_messages_bytes: usize,
    developer_instructions_blocks: usize,
    developer_instructions_bytes: usize,
    user_text_bytes: usize,
    assistant_text_bytes: usize,
    reasoning_part_count: usize,
    reasoning_bytes: usize,
    tool_call_part_count: usize,
    tool_call_bytes: usize,
    tool_result_part_count: usize,
    tool_result_bytes: usize,
    image_part_count: usize,
    image_bytes: usize,
}

pub(super) fn measure_messages(
    messages: &[CanonicalMessage],
    delta_start_index: usize,
) -> MessageMeasure {
    let mut m = MessageMeasure::default();
    let clamped_delta_start = delta_start_index.min(messages.len());
    m.delta_message_count = messages.len().saturating_sub(clamped_delta_start);

    for (idx, msg) in messages.iter().enumerate() {
        let msg_bytes = message_content_bytes(msg);
        m.total_conversation_bytes = m.total_conversation_bytes.saturating_add(msg_bytes);
        if idx >= clamped_delta_start {
            m.delta_messages_bytes = m.delta_messages_bytes.saturating_add(msg_bytes);
        }

        match msg.role {
            CanonicalRole::User => m.user_message_count = m.user_message_count.saturating_add(1),
            CanonicalRole::Assistant => {
                m.assistant_message_count = m.assistant_message_count.saturating_add(1);
            }
        }

        let mut has_conversational_part = false;
        for part in &msg.parts {
            match part {
                CanonicalPart::Text(t) => {
                    if is_developer_instructions_text(t) {
                        m.developer_instructions_blocks =
                            m.developer_instructions_blocks.saturating_add(1);
                        m.developer_instructions_bytes =
                            m.developer_instructions_bytes.saturating_add(t.len());
                    } else {
                        has_conversational_part = true;
                        match msg.role {
                            CanonicalRole::User => {
                                m.user_text_bytes = m.user_text_bytes.saturating_add(t.len());
                            }
                            CanonicalRole::Assistant => {
                                m.assistant_text_bytes =
                                    m.assistant_text_bytes.saturating_add(t.len());
                            }
                        }
                    }
                }
                CanonicalPart::Reasoning(r) => {
                    has_conversational_part = true;
                    m.reasoning_part_count = m.reasoning_part_count.saturating_add(1);
                    m.reasoning_bytes = m.reasoning_bytes.saturating_add(r.len());
                }
                CanonicalPart::SignedThinking {
                    thinking,
                    signature,
                } => {
                    has_conversational_part = true;
                    m.reasoning_part_count = m.reasoning_part_count.saturating_add(1);
                    m.reasoning_bytes = m
                        .reasoning_bytes
                        .saturating_add(thinking.len().saturating_add(signature.len()));
                }
                CanonicalPart::RedactedThinking { data } => {
                    has_conversational_part = true;
                    m.reasoning_part_count = m.reasoning_part_count.saturating_add(1);
                    m.reasoning_bytes = m.reasoning_bytes.saturating_add(data.len());
                }
                CanonicalPart::ImageBase64 {
                    media_type, data, ..
                } => {
                    has_conversational_part = true;
                    m.image_part_count = m.image_part_count.saturating_add(1);
                    m.image_bytes = m
                        .image_bytes
                        .saturating_add(media_type.len())
                        .saturating_add(data.len());
                }
                CanonicalPart::ToolCall {
                    call_id,
                    name,
                    arguments,
                    ..
                } => {
                    has_conversational_part = true;
                    m.tool_call_part_count = m.tool_call_part_count.saturating_add(1);
                    m.tool_call_bytes = m
                        .tool_call_bytes
                        .saturating_add(call_id.len())
                        .saturating_add(name.len())
                        .saturating_add(arguments.len());
                }
                CanonicalPart::ToolResult {
                    call_id, output, ..
                } => {
                    has_conversational_part = true;
                    m.tool_result_part_count = m.tool_result_part_count.saturating_add(1);
                    m.tool_result_bytes = m
                        .tool_result_bytes
                        .saturating_add(call_id.len())
                        .saturating_add(output.len());
                }
            }
        }
        if has_conversational_part {
            m.conversational_message_count = m.conversational_message_count.saturating_add(1);
        }
    }
    m
}

fn estimate_text_tokens(bytes: usize) -> u64 {
    u64::try_from(bytes.saturating_add(3) / 4).unwrap_or(u64::MAX)
}

/// Message-derived context segments of one turn (wire tools and bridge prompts are added by
/// the catalog builder from the live MCP handle).
pub(super) fn message_context_segments(
    m: &MessageMeasure,
    tools_delta_bytes: usize,
) -> Vec<ContextSegment> {
    let text = |key, bytes| ContextSegment {
        key,
        bytes,
        tokens_est: estimate_text_tokens(bytes),
    };
    vec![
        text(ContextSegmentKey::ClientToolsUpdate, tools_delta_bytes),
        text(
            ContextSegmentKey::DeveloperInstructions,
            m.developer_instructions_bytes,
        ),
        text(ContextSegmentKey::UserText, m.user_text_bytes),
        text(ContextSegmentKey::AssistantText, m.assistant_text_bytes),
        text(ContextSegmentKey::Reasoning, m.reasoning_bytes),
        text(ContextSegmentKey::ToolCalls, m.tool_call_bytes),
        text(ContextSegmentKey::ToolResults, m.tool_result_bytes),
        ContextSegment {
            key: ContextSegmentKey::Images,
            bytes: m.image_bytes,
            tokens_est: u64::try_from(m.image_part_count)
                .unwrap_or(u64::MAX)
                .saturating_mul(IMAGE_TOKENS_ESTIMATE),
        },
    ]
}

#[expect(
    clippy::too_many_arguments,
    reason = "aggregates turn routing, token, and task-level counters into a single flat metrics struct"
)]
pub(super) fn build_low_cache_request_metrics(
    diag: &TurnCompletionDiagnostics<'_>,
    measure: &MessageMeasure,
    session_reused: bool,
    stream: bool,
    usage: AcpUsage,
    thought_chars: usize,
    output_chars: usize,
    native_web_searches: usize,
    native_web_fetches: usize,
    vision_offloaded_images: usize,
    emitted_client_tools: Vec<String>,
    stop_reason: &str,
) -> (LowCacheRequestMetrics, LowCacheDiagnosticCause) {
    let MessageMeasure {
        delta_message_count,
        conversational_message_count,
        user_message_count,
        assistant_message_count,
        total_conversation_bytes,
        delta_messages_bytes,
        developer_instructions_blocks,
        developer_instructions_bytes,
        user_text_bytes,
        assistant_text_bytes,
        reasoning_part_count,
        reasoning_bytes,
        tool_call_part_count,
        tool_call_bytes,
        tool_result_part_count,
        tool_result_bytes,
        image_part_count,
        image_bytes,
    } = *measure;

    let client_tools_schema_bytes = diag.client_tools.iter().fold(0usize, |acc, t| {
        acc.saturating_add(t.estimated_heap_bytes())
    });

    let mut outbound_acp_prompt_bytes: usize = 0;
    let mut outbound_acp_text_blocks: usize = 0;
    let mut outbound_acp_image_blocks: usize = 0;
    for block in diag.outbound_acp_blocks {
        match block {
            AcpPromptBlock::Text { text } => {
                outbound_acp_text_blocks = outbound_acp_text_blocks.saturating_add(1);
                outbound_acp_prompt_bytes = outbound_acp_prompt_bytes.saturating_add(text.len());
            }
            AcpPromptBlock::Image { data, mime_type } => {
                outbound_acp_image_blocks = outbound_acp_image_blocks.saturating_add(1);
                outbound_acp_prompt_bytes = outbound_acp_prompt_bytes
                    .saturating_add(mime_type.len())
                    .saturating_add(data.len());
            }
        }
    }

    let cause = LowCacheDiagnosticCause::classify(
        session_reused,
        usage.cached_read_tokens,
        diag.previous_session_context_tokens,
        assistant_message_count,
        diag.session_idle_ms,
        diag.model_switched,
    );

    let metrics = LowCacheRequestMetrics {
        routing_strategy: diag.routing_strategy,
        session_turn_index: diag.session_turn_index,
        session_idle_ms: diag.session_idle_ms,
        previous_session_context_tokens: diag.previous_session_context_tokens,
        model_switched: diag.model_switched,
        previous_model: diag.previous_model.map(str::to_owned),
        previous_response_id: diag.previous_response_id.map(str::to_owned),
        prefix_hash_hex: diag.prefix_hash_hex.map(str::to_owned),
        base_state_hash_hex: diag.base_state_hash_hex.to_owned(),
        tools_updated_on_warm_turn: session_reused && diag.tools_delta_xml.is_some(),
        stream,
        reasoning_effort: diag.reasoning_effort,
        total_message_count: diag.messages.len(),
        conversational_message_count,
        user_message_count,
        assistant_message_count,
        delta_message_count,
        total_conversation_bytes,
        delta_messages_bytes,
        developer_instructions_blocks,
        developer_instructions_bytes,
        user_text_bytes,
        assistant_text_bytes,
        reasoning_part_count,
        reasoning_bytes,
        tool_call_part_count,
        tool_call_bytes,
        tool_result_part_count,
        tool_result_bytes,
        image_part_count,
        image_bytes,
        client_tool_count: diag.client_tools.len(),
        client_tools_schema_bytes,
        acp_system_append_bytes: diag.acp_system_append.map_or(0, str::len),
        tools_delta_xml_bytes: diag.tools_delta_xml.map_or(0, str::len),
        outbound_acp_prompt_bytes,
        outbound_acp_text_blocks,
        outbound_acp_image_blocks,
        thought_tokens: usage.thought_tokens,
        thought_chars,
        output_chars,
        native_web_searches,
        native_web_fetches,
        vision_offloaded_images,
        emitted_client_tools,
        stop_reason: (!stop_reason.is_empty()).then(|| stop_reason.to_owned()),
    };

    (metrics, cause)
}
