use super::*;

/// Normalizes an `AnthropicMessagesRequest` into a `NormalizedTurnRequest`.
///
/// Important ACP compatibility invariant: caller `system` prompts (such as Claude Code's ~30–40 KB
/// workspace + harness system instructions) are emitted as `<developer_instructions>` blocks
/// inside `messages` rather than `_meta.antigravity.systemPrompt.append`, avoiding upstream
/// `429 RESOURCE_EXHAUSTED` rejections on large harness prompts while preserving deterministic
/// `SessionPool` prefix and `/compact` dialogue hashes across turns.
pub fn normalize_anthropic_request(
    req: AnthropicMessagesRequest,
) -> Result<NormalizedTurnRequest, ProtocolError> {
    normalize_anthropic_request_with_options(req, true)
}

/// Normalizes an `AnthropicMessagesRequest` with configurable billing-noise stripping.
pub fn normalize_anthropic_request_with_options(
    req: AnthropicMessagesRequest,
    strip_billing: bool,
) -> Result<NormalizedTurnRequest, ProtocolError> {
    let policy = if strip_billing {
        OptimizationPolicy::optimized()
    } else {
        OptimizationPolicy::passthrough()
    };
    normalize_anthropic_request_with_policy(req, &policy)
}

/// Applies the selected provider's independent prompt, tool and billing settings.
pub fn normalize_anthropic_request_with_policy(
    req: AnthropicMessagesRequest,
    policy: &OptimizationPolicy,
) -> Result<NormalizedTurnRequest, ProtocolError> {
    let strip_billing = policy.strip_billing_noise;
    let choice_type = req
        .tool_choice
        .as_ref()
        .and_then(|v| v.get("type"))
        .and_then(Value::as_str);
    let choice_tool_name = req
        .tool_choice
        .as_ref()
        .and_then(|v| v.get("name"))
        .and_then(Value::as_str);
    let tool_choice_is_none = choice_type == Some("none");

    let mut declared_tools = Vec::new();
    let mut enable_native_web_search = false;
    let mut enable_native_web_fetch = false;
    let mut hosted_web_policy = crate::canonical::HostedWebPolicy::default();

    for tool in req.tools {
        if let Some(tt) = &tool.tool_type {
            if tt.starts_with("web_search") {
                if !tool_choice_is_none {
                    enable_native_web_search = true;
                    hosted_web_policy.anthropic_search_version = Some(tt.clone());
                    hosted_web_policy.search = tool.into_hosted_limits();
                }
                continue;
            }
            if tt.starts_with("web_fetch") {
                if !tool_choice_is_none {
                    enable_native_web_fetch = true;
                    hosted_web_policy.anthropic_fetch_version = Some(tt.clone());
                    hosted_web_policy.fetch = tool.into_hosted_limits();
                }
                continue;
            }
            if tt.starts_with("code_execution") && tool.input_schema.is_none() {
                continue;
            }
        }
        if !tool.name.trim().is_empty() {
            let schema_json = tool.input_schema.as_ref().map_or_else(
                || "{\"type\":\"object\"}".to_owned(),
                |r| r.get().to_owned(),
            );
            declared_tools.push(CanonicalToolSpec {
                name: tool.name,
                description: tool.description,
                kind: CanonicalToolKind::Function {
                    parameters_json: schema_json,
                },
            });
        }
    }

    let detected_harness = crate::harness_prompt::detect_harness_by_tools(&declared_tools);
    let is_claude = detected_harness == Some(crate::harness_prompt::DetectedHarness::ClaudeCode);
    let mut system_segments = req
        .system
        .map(|s| s.into_segments_with_options(strip_billing))
        .unwrap_or_default();

    if is_claude && policy.prompt_distillation {
        system_segments = system_segments
            .into_iter()
            .filter_map(strip_claude_banner)
            .collect();
    }
    let json_schema_directive = req
        .output_config
        .as_ref()
        .and_then(|cfg| cfg.format.as_ref())
        .filter(|fmt| fmt.get("type").and_then(Value::as_str) == Some("json_schema"))
        .and_then(|fmt| fmt.get("schema"))
        .and_then(|schema| serde_json::to_string(schema).ok())
        .map(|schema_json| {
            format!(
                "Respond ONLY with valid JSON conforming strictly to this JSON schema:\n{schema_json}"
            )
        });

    let mut raw_system_parts = system_segments.clone();
    if let Some(directive) = &json_schema_directive {
        raw_system_parts.push(directive.clone());
    }
    let aux_system = (!raw_system_parts.is_empty()).then(|| raw_system_parts.join("\n\n"));

    let mut conv_messages = Vec::with_capacity(req.messages.len());
    let mut developer_slots: Vec<ProtocolDeveloperSlot> = Vec::new();
    let mut has_conversational_input = false;
    for msg in req.messages {
        let is_system_or_developer = matches!(msg.role.as_str(), "system" | "developer");
        let role = if msg.role == "assistant" {
            CanonicalRole::Assistant
        } else {
            CanonicalRole::User
        };

        let mut parts = Vec::new();
        let mut msg_dev_part_indices = Vec::new();
        match msg.content {
            AnthropicMessageContent::Text(s) => {
                if is_system_or_developer {
                    if let Some(wrapped) =
                        wrap_developer_instructions_block_with_options(&s, strip_billing)
                    {
                        msg_dev_part_indices.push(parts.len());
                        parts.push(CanonicalPart::Text(wrapped));
                    }
                } else {
                    has_conversational_input = true;
                    parts.push(CanonicalPart::Text(s));
                }
            }
            AnthropicMessageContent::Blocks(blocks) => {
                for block in blocks {
                    match block {
                        AnthropicInputBlock::Text { text } => {
                            if is_system_or_developer {
                                if let Some(wrapped) =
                                    wrap_developer_instructions_block_with_options(
                                        &text,
                                        strip_billing,
                                    )
                                {
                                    msg_dev_part_indices.push(parts.len());
                                    parts.push(CanonicalPart::Text(wrapped));
                                }
                            } else {
                                has_conversational_input = true;
                                parts.push(CanonicalPart::Text(text));
                            }
                        }
                        AnthropicInputBlock::Image { source } => {
                            has_conversational_input = true;
                            if source.source_type == "base64"
                                && !source.media_type.is_empty()
                                && !source.data.is_empty()
                            {
                                parts.push(CanonicalPart::inline_image(
                                    source.media_type,
                                    source.data,
                                ));
                            } else {
                                return Err(ProtocolError::UnsupportedImageUrl);
                            }
                        }
                        AnthropicInputBlock::Thinking {
                            thinking,
                            signature,
                        } => {
                            has_conversational_input = true;
                            if let Some(sig) = signature
                                .filter(|s| !s.is_empty() && s != ANTHROPIC_THOUGHT_SIGNATURE)
                            {
                                parts.push(CanonicalPart::SignedThinking {
                                    thinking,
                                    signature: sig,
                                });
                            } else {
                                parts.push(CanonicalPart::Reasoning(thinking));
                            }
                        }
                        AnthropicInputBlock::RedactedThinking { data } => {
                            has_conversational_input = true;
                            if !data.is_empty() {
                                parts.push(CanonicalPart::RedactedThinking { data });
                            }
                        }
                        AnthropicInputBlock::ToolUse {
                            id,
                            name,
                            input,
                            caller: _,
                        } => {
                            has_conversational_input = true;
                            let arguments = serde_json::to_string(&input)?;
                            parts.push(CanonicalPart::ToolCall {
                                call_id: id,
                                name,
                                arguments,
                                is_custom: false,
                            });
                        }
                        AnthropicInputBlock::ToolResult {
                            tool_use_id,
                            content,
                            is_error,
                        } => {
                            has_conversational_input = true;
                            let mut image_parts = Vec::new();
                            let output = match content {
                                Some(AnthropicToolResultContent::Text(s)) => s,
                                Some(AnthropicToolResultContent::Blocks(blocks)) => {
                                    let mut text_chunks = Vec::new();
                                    for b in blocks {
                                        if b.block_type == "image" {
                                            if let Some(src) = b.source {
                                                if src.source_type == "base64"
                                                    && !src.media_type.is_empty()
                                                    && !src.data.is_empty()
                                                {
                                                    image_parts.push(CanonicalPart::inline_image(
                                                        src.media_type,
                                                        src.data,
                                                    ));
                                                } else {
                                                    return Err(ProtocolError::UnsupportedImageUrl);
                                                }
                                            }
                                        } else if let Some(t) = b.text {
                                            text_chunks.push(t);
                                        } else if let Some(name) = b.tool_name {
                                            // The client's tool search found this tool and
                                            // declares it from now on.
                                            text_chunks.push(format!("Loaded tool: {name}"));
                                        }
                                    }
                                    if text_chunks.is_empty() && !image_parts.is_empty() {
                                        "[Image attached in tool result]".to_owned()
                                    } else {
                                        text_chunks.join("\n")
                                    }
                                }
                                None => String::new(),
                            };
                            parts.push(CanonicalPart::ToolResult {
                                call_id: tool_use_id,
                                output,
                                is_error: is_error.unwrap_or(false),
                            });
                            parts
                                .extend(image_parts.into_iter().map(CanonicalPart::in_tool_result));
                        }
                        AnthropicInputBlock::ServerToolUse { .. }
                        | AnthropicInputBlock::WebSearchToolResult { .. }
                        | AnthropicInputBlock::WebFetchToolResult { .. }
                        | AnthropicInputBlock::Unknown => {}
                    }
                }
            }
        }

        if !parts.is_empty() {
            let msg_index = conv_messages.len();
            let allow_standalone_base = system_segments.is_empty() && msg_index == 0;
            for part_index in msg_dev_part_indices {
                developer_slots.push(ProtocolDeveloperSlot {
                    msg_index,
                    part_index,
                    kind: ProtocolDeveloperSlotKind::DeveloperItem {
                        allow_standalone_base,
                    },
                });
            }
            conv_messages.push(CanonicalMessage { role, parts });
        }
    }

    if !has_conversational_input || conv_messages.is_empty() {
        return Err(ProtocolError::EmptyInput);
    }

    let mut client_tools = declared_tools;
    if tool_choice_is_none {
        client_tools.clear();
    } else if is_claude && policy.tool_virtualization {
        client_tools.retain(|t| t.name != "DeferredToolPlaceholder");
    }

    use crate::canonical::{ClientToolKind, ToolCallConstraints};
    let named = if choice_type == Some("tool")
        && !(choice_tool_name == Some("web_search") && enable_native_web_search)
        && !(choice_tool_name == Some("web_fetch") && enable_native_web_fetch)
    {
        Some((
            choice_tool_name.ok_or(ProtocolError::InvalidToolChoice)?,
            ClientToolKind::Function { strict: false },
        ))
    } else {
        None
    };
    let tool_constraints = ToolCallConstraints::select(
        &mut client_tools,
        named,
        choice_type == Some("any") && !enable_native_web_search && !enable_native_web_fetch,
        !req.tool_choice
            .as_ref()
            .and_then(|v| v.get("disable_parallel_tool_use"))
            .and_then(Value::as_bool)
            .unwrap_or(false),
    )?;
    if named.is_some() {
        enable_native_web_search = false;
        enable_native_web_fetch = false;
        hosted_web_policy = Default::default();
    }

    let auxiliary_task = detect_auxiliary_task(
        aux_system.as_deref(),
        &conv_messages,
        &client_tools,
        enable_native_web_search,
        enable_native_web_fetch,
    );

    if let Some(aux) = auxiliary_task {
        client_tools.clear();
        if !matches!(
            aux,
            crate::canonical::AuxiliaryTaskKind::WebSearchSubrequest
        ) {
            enable_native_web_search = false;
            enable_native_web_fetch = false;
        }
    }

    let is_compaction = crate::session_key::is_compaction_summarization_turn(
        aux_system.as_deref(),
        &conv_messages,
        &client_tools,
    ) || aux_system
        .as_deref()
        .is_some_and(crate::session_key::is_compaction_instructions_prompt);
    let (gateway_web_search_injected, gateway_web_fetch_injected) =
        crate::canonical::missing_hosted_web_tools(
            detected_harness,
            &client_tools,
            !tool_choice_is_none
                && !tool_constraints
                    .as_deref()
                    .is_some_and(ToolCallConstraints::requires_call)
                && auxiliary_task.is_none()
                && !is_compaction,
            enable_native_web_search,
            enable_native_web_fetch || hosted_web_policy.offline_only,
        );
    enable_native_web_search |= gateway_web_search_injected;
    enable_native_web_fetch |= gateway_web_fetch_injected;
    let allow_prompt_distillation =
        policy.prompt_distillation && auxiliary_task.is_none() && !is_compaction;

    let mut messages = conv_messages;
    match materialize_system_prompt_into_messages_with_slot_and_options(
        aux_system.as_deref(),
        false,
        strip_billing,
        &client_tools,
        &mut messages,
    ) {
        Some(MaterializedSystemSlot::InsertedAtZero) => {
            for slot in &mut developer_slots {
                slot.msg_index = slot.msg_index.saturating_add(1);
            }
            if !system_segments.is_empty() {
                developer_slots.insert(
                    0,
                    ProtocolDeveloperSlot {
                        msg_index: 0,
                        part_index: 0,
                        kind: ProtocolDeveloperSlotKind::AnthropicSystem {
                            segments: system_segments,
                            json_schema_directive,
                        },
                    },
                );
            }
        }
        Some(MaterializedSystemSlot::AppendedCompaction) | None => {}
    }

    let force_native_web_search = enable_native_web_search
        && !gateway_web_search_injected
        && (choice_tool_name == Some("web_search")
            || auxiliary_task == Some(crate::canonical::AuxiliaryTaskKind::WebSearchSubrequest)
            || (choice_type == Some("any") && client_tools.is_empty() && !enable_native_web_fetch));

    let force_native_web_fetch = enable_native_web_fetch
        && !gateway_web_fetch_injected
        && (choice_tool_name == Some("web_fetch")
            || (choice_type == Some("any")
                && client_tools.is_empty()
                && !enable_native_web_search));

    let omit_thinking_text =
        req.thinking.as_ref().and_then(|cfg| cfg.display.as_deref()) == Some("omitted");

    let explicit_effort = req
        .output_config
        .as_ref()
        .and_then(|cfg| cfg.effort.as_deref())
        .and_then(ReasoningEffort::from_effort_str);

    let thinking_disabled = req
        .thinking
        .as_ref()
        .is_some_and(|cfg| cfg.thinking_type == "disabled");

    let (include_thinking, reasoning_effort) = if auxiliary_task.is_some() {
        (false, Some(ReasoningEffort::Low))
    } else {
        match &req.thinking {
            Some(cfg) if cfg.thinking_type == "enabled" || cfg.thinking_type == "adaptive" => {
                let effort = explicit_effort
                    .or_else(|| cfg.budget_tokens.map(ReasoningEffort::from_budget_tokens));
                (true, effort)
            }
            _ => (false, explicit_effort),
        }
    };

    Ok(NormalizedTurnRequest {
        recovery: None,
        hosted_image_tool: false,
        codex_thread: None,
        pi_replay: None,
        codex_outputs: Default::default(),
        trailing_agent_messages: 0,
        requested_model: Some(req.model),
        system_instructions: None,
        messages,
        client_tools,
        tool_constraints: tool_constraints.filter(|_| auxiliary_task.is_none()),
        enable_native_web_search,
        force_native_web_search,
        enable_native_web_fetch,
        gateway_web_search_injected,
        gateway_web_fetch_injected,
        force_native_web_fetch,
        hosted_web_policy,
        auxiliary_task,
        previous_response_id: None,
        prompt_cache_key: None,
        retain_response_history: false,
        referenced_scope: None,
        reasoning_effort,
        include_thinking,
        thinking_disabled,
        omit_thinking_text,
        include_encrypted_reasoning: false,
        stream: req.stream.unwrap_or(false),
        detected_harness,
        allow_prompt_distillation,
        developer_slots,
        interactive_codex_ui: false,
        max_output_tokens: None,
    })
}

/// Estimates token count for `POST /v1/messages/count_tokens`.
#[must_use]
pub fn estimate_anthropic_tokens(req: &AnthropicMessagesRequest) -> u64 {
    let mut chars: usize = 0;
    let tool_choice_is_none = req
        .tool_choice
        .as_ref()
        .and_then(|v| v.get("type"))
        .and_then(Value::as_str)
        == Some("none");
    let mut declared_tools = Vec::new();
    let mut enable_native_web_search = false;
    let mut enable_native_web_fetch = false;
    for tool in &req.tools {
        if let Some(tt) = &tool.tool_type {
            if tt.starts_with("web_search") {
                if !tool_choice_is_none {
                    enable_native_web_search = true;
                }
                continue;
            }
            if tt.starts_with("web_fetch") {
                if !tool_choice_is_none {
                    enable_native_web_fetch = true;
                }
                continue;
            }
            if tt.starts_with("code_execution") && tool.input_schema.is_none() {
                continue;
            }
        }
        if !tool.name.trim().is_empty() {
            declared_tools.push(CanonicalToolSpec {
                name: tool.name.clone(),
                description: tool.description.clone(),
                kind: CanonicalToolKind::Function {
                    parameters_json: tool.input_schema.as_ref().map_or_else(
                        || "{\"type\":\"object\"}".to_owned(),
                        |r| r.get().to_owned(),
                    ),
                },
            });
        }
    }
    let active_tools: &[CanonicalToolSpec] = if tool_choice_is_none {
        &[]
    } else {
        &declared_tools
    };

    let probe_messages: Vec<CanonicalMessage> = req
        .messages
        .iter()
        .filter(|m| !matches!(m.role.as_str(), "system" | "developer"))
        .map(|m| {
            let role = if m.role == "assistant" {
                CanonicalRole::Assistant
            } else {
                CanonicalRole::User
            };
            let mut parts = Vec::new();
            match &m.content {
                AnthropicMessageContent::Text(s) => parts.push(CanonicalPart::Text(s.clone())),
                AnthropicMessageContent::Blocks(blocks) => {
                    for b in blocks {
                        if let AnthropicInputBlock::Text { text } = b {
                            parts.push(CanonicalPart::Text(text.clone()));
                        }
                    }
                }
            }
            CanonicalMessage { role, parts }
        })
        .collect();

    if let Some(sys) = &req.system {
        let segments = sys.cleaned_segments();
        let joined_sys = (!segments.is_empty()).then(|| segments.join("\n\n"));
        let is_auxiliary = detect_auxiliary_task(
            joined_sys.as_deref(),
            &probe_messages,
            active_tools,
            enable_native_web_search,
            enable_native_web_fetch,
        )
        .is_some();
        let is_compaction = crate::session_key::is_compaction_summarization_turn(
            joined_sys.as_deref(),
            &probe_messages,
            active_tools,
        ) || joined_sys
            .as_deref()
            .is_some_and(crate::session_key::is_compaction_instructions_prompt);
        if !is_auxiliary
            && !is_compaction
            && let Some(harness) = crate::harness_prompt::detect_harness_by_tools(&declared_tools)
            && let Some(distilled) =
                crate::harness_prompt::distill_anthropic_system_prompt(harness, &segments)
        {
            chars = chars.saturating_add(distilled.len());
        } else {
            for seg in &segments {
                chars = chars.saturating_add(seg.len());
            }
        }
    }
    for msg in &req.messages {
        match &msg.content {
            AnthropicMessageContent::Text(s) => chars = chars.saturating_add(s.len()),
            AnthropicMessageContent::Blocks(blocks) => {
                for b in blocks {
                    match b {
                        AnthropicInputBlock::Text { text } => {
                            chars = chars.saturating_add(text.len());
                        }
                        AnthropicInputBlock::Image { source } => {
                            chars = chars.saturating_add(source.data.len() / 16 + 1024);
                        }
                        AnthropicInputBlock::Thinking { thinking, .. } => {
                            chars = chars.saturating_add(thinking.len());
                        }
                        AnthropicInputBlock::ToolUse { name, input, .. }
                        | AnthropicInputBlock::ServerToolUse { name, input, .. } => {
                            chars = chars.saturating_add(name.len() + input.to_string().len());
                        }
                        AnthropicInputBlock::ToolResult { content, .. } => {
                            if let Some(c) = content {
                                match c {
                                    AnthropicToolResultContent::Text(s) => {
                                        chars = chars.saturating_add(s.len());
                                    }
                                    AnthropicToolResultContent::Blocks(blocks) => {
                                        for tb in blocks {
                                            if let Some(t) = &tb.text {
                                                chars = chars.saturating_add(t.len());
                                            }
                                            if let Some(src) = &tb.source {
                                                chars = chars
                                                    .saturating_add(src.data.len() / 16 + 1024);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        AnthropicInputBlock::WebSearchToolResult { content, .. }
                        | AnthropicInputBlock::WebFetchToolResult { content, .. } => {
                            chars = chars.saturating_add(content.to_string().len());
                        }
                        AnthropicInputBlock::RedactedThinking { .. }
                        | AnthropicInputBlock::Unknown => {}
                    }
                }
            }
        }
    }
    for tool in &req.tools {
        chars = chars.saturating_add(tool.name.len() + 32);
        if let Some(desc) = &tool.description {
            chars = chars.saturating_add(desc.len());
        }
        if let Some(schema) = &tool.input_schema {
            chars = chars.saturating_add(schema.get().len());
        }
    }
    ((chars / 4) as u64).max(1)
}
