use super::*;

/// Incoming `POST /v1/chat/completions` request body.
#[derive(Debug, Deserialize)]
pub struct ChatCompletionRequest {
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub messages: Vec<ChatCompletionMessage>,
    #[serde(default)]
    pub tools: Vec<ChatCompletionToolSpec>,
    #[serde(default)]
    pub tool_choice: Option<Value>,
    #[serde(default)]
    pub parallel_tool_calls: Option<bool>,
    #[serde(default)]
    pub response_format: Option<ChatCompletionResponseFormat>,
    #[serde(default)]
    pub stream: Option<bool>,
    #[serde(default)]
    pub stream_options: Option<ChatCompletionStreamOptions>,
    #[serde(default)]
    pub max_tokens: Option<u64>,
    #[serde(default)]
    pub max_completion_tokens: Option<u64>,
    #[serde(default)]
    pub temperature: Option<f64>,
    #[serde(default)]
    pub top_p: Option<f64>,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    pub prompt_cache_key: Option<String>,
    #[serde(default)]
    pub user: Option<String>,
    #[serde(default)]
    pub metadata: Option<BTreeMap<String, Value>>,
}

/// Streaming options attached to a `/v1/chat/completions` request.
#[derive(Clone, Copy, Debug, Default, Deserialize)]
pub struct ChatCompletionStreamOptions {
    #[serde(default)]
    pub include_usage: bool,
}

/// Structured output format requested via `/v1/chat/completions`.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ChatCompletionResponseFormat {
    #[serde(rename = "type")]
    pub format_type: String,
    #[serde(default)]
    pub json_schema: Option<ChatCompletionJsonSchema>,
}

/// JSON Schema sub-object inside `response_format` when `type == "json_schema"`.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ChatCompletionJsonSchema {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub schema: Option<Value>,
    #[serde(default)]
    pub strict: Option<bool>,
}

/// Single message inside `POST /v1/chat/completions` `messages`.
#[derive(Debug, Deserialize)]
pub struct ChatCompletionMessage {
    pub role: String,
    #[serde(default)]
    pub content: Option<ResponseMessageContent>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub tool_calls: Vec<ChatCompletionToolCallInput>,
    #[serde(default)]
    pub tool_call_id: Option<String>,
    #[serde(default)]
    pub function_call: Option<ChatCompletionFunctionCallInput>,
}

/// Tool call recorded in an assistant Chat Completions history item.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ChatCompletionToolCallInput {
    #[serde(default)]
    pub id: String,
    #[serde(rename = "type", default = "default_function_type")]
    pub call_type: String,
    #[serde(default)]
    pub function: Option<ChatCompletionFunctionCallInput>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub arguments: Option<String>,
}

/// Function name + JSON string arguments on an incoming Chat Completions tool call.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ChatCompletionFunctionCallInput {
    pub name: String,
    #[serde(default)]
    pub arguments: String,
}

/// Client tool definition supplied in `/v1/chat/completions`.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ChatCompletionToolSpec {
    #[serde(rename = "type", default = "default_function_type")]
    pub tool_type: String,
    #[serde(default)]
    pub function: Option<NestedFunctionDef>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub parameters: Option<Box<RawValue>>,
    #[serde(default)]
    pub format: Option<Box<RawValue>>,
}

fn default_function_type() -> String {
    "function".to_owned()
}

/// Outgoing non-streaming `POST /v1/chat/completions` response payload.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChatCompletionResponse {
    pub id: String,
    pub object: Cow<'static, str>,
    pub created: u64,
    pub model: String,
    pub choices: Vec<ChatCompletionChoice>,
    pub usage: ChatCompletionUsage,
}

/// Single completion choice in a non-streaming response.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChatCompletionChoice {
    pub index: usize,
    pub message: ChatCompletionAssistantMessage,
    pub finish_reason: Cow<'static, str>,
}

/// Assistant message returned in a Chat Completions choice.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChatCompletionAssistantMessage {
    pub role: Cow<'static, str>,
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ChatCompletionToolCallOutput>,
}

/// Outgoing assistant tool call on Chat Completions wire.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChatCompletionToolCallOutput {
    pub id: String,
    #[serde(rename = "type")]
    pub call_type: Cow<'static, str>,
    pub function: ChatCompletionFunctionCallOutput,
}

/// Function name and serialized arguments returned on Chat Completions wire.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChatCompletionFunctionCallOutput {
    pub name: String,
    pub arguments: String,
}

/// Token usage summary for Chat Completions responses and chunks.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct ChatCompletionUsage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    pub prompt_tokens_details: ChatCompletionPromptTokensDetails,
    pub completion_tokens_details: ChatCompletionCompletionTokensDetails,
}

impl From<AcpUsage> for ChatCompletionUsage {
    fn from(u: AcpUsage) -> Self {
        let prompt_tokens = u
            .input_tokens
            .saturating_add(u.cached_read_tokens)
            .saturating_add(u.cached_write_tokens);
        Self {
            prompt_tokens,
            completion_tokens: u.output_tokens,
            total_tokens: prompt_tokens.saturating_add(u.output_tokens),
            prompt_tokens_details: ChatCompletionPromptTokensDetails {
                cached_tokens: u.cached_read_tokens,
            },
            completion_tokens_details: ChatCompletionCompletionTokensDetails {
                reasoning_tokens: u.thought_tokens.min(u.output_tokens),
            },
        }
    }
}

/// Cached prompt token details for Chat Completions usage.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct ChatCompletionPromptTokensDetails {
    pub cached_tokens: u64,
}

/// Reasoning token details for Chat Completions usage.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct ChatCompletionCompletionTokensDetails {
    pub reasoning_tokens: u64,
}

/// Single SSE chunk emitted by streaming `POST /v1/chat/completions`.
#[derive(Clone, Debug, Serialize)]
pub struct ChatCompletionChunk {
    pub id: String,
    pub object: &'static str,
    pub created: u64,
    pub model: String,
    pub choices: Vec<ChatCompletionChunkChoice>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<ChatCompletionUsage>,
}

/// Choice delta inside a streaming [`ChatCompletionChunk`].
#[derive(Clone, Debug, Serialize)]
pub struct ChatCompletionChunkChoice {
    pub index: usize,
    pub delta: ChatCompletionChunkDelta,
    pub finish_reason: Option<&'static str>,
}

/// Incremental assistant delta payload inside a streaming [`ChatCompletionChunkChoice`].
#[derive(Clone, Debug, Default, Serialize)]
pub struct ChatCompletionChunkDelta {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ChatCompletionChunkToolCall>,
}

/// Incremental tool call delta inside a streaming [`ChatCompletionChunkDelta`].
#[derive(Clone, Debug, Serialize)]
pub struct ChatCompletionChunkToolCall {
    pub index: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub call_type: Option<&'static str>,
    pub function: ChatCompletionChunkFunctionDelta,
}

/// Incremental function name/arguments delta for a streamed Chat Completions tool call.
#[derive(Clone, Debug, Serialize)]
pub struct ChatCompletionChunkFunctionDelta {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arguments: Option<String>,
}

/// Extracts ordered, sanitized client session keys from a `/v1/chat/completions` body.
#[must_use]
pub fn extract_chat_completion_session_keys(req: &ChatCompletionRequest) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(meta) = &req.metadata {
        for (field, prefix) in [
            ("parent_thread_id", "sess:thread:"),
            ("thread_id", "sess:thread:"),
            ("session_id", "sess:id:"),
            ("conversation_id", "sess:id:"),
            ("opencode_session_id", "sess:id:"),
            ("omp_session_id", "sess:id:"),
        ] {
            if let Some(raw) = meta.get(field).and_then(Value::as_str) {
                push_clean_session_key(&mut out, prefix, raw);
            }
        }
        if let Some(uid_val) = meta.get("user_id") {
            push_user_id_session_key(&mut out, uid_val);
        }
    }
    if let Some(pck) = req.prompt_cache_key.as_deref().map(str::trim)
        && !pck.is_empty()
    {
        if let Some((_src, parent_id)) = pck.rsplit_once(':')
            && parent_id.len() >= 8
        {
            push_clean_session_key(&mut out, "sess:thread:", parent_id);
            push_clean_session_key(&mut out, "sess:pck:", parent_id);
        }
        push_clean_session_key(&mut out, "sess:pck:", pck);
    }
    if let Some(u) = req.user.as_deref()
        && let Some(sid) = extract_embedded_session_id_from_str(u)
    {
        push_clean_session_key(&mut out, "sess:id:", &sid);
    }
    out
}

/// Normalizes a `ChatCompletionRequest` with default billing-noise stripping enabled.
pub fn normalize_chat_completion_request(
    req: &ChatCompletionRequest,
) -> Result<NormalizedTurnRequest, ProtocolError> {
    normalize_chat_completion_request_with_options(req, true)
}

/// Normalizes a `ChatCompletionRequest` into a canonical `NormalizedTurnRequest`.
pub fn normalize_chat_completion_request_with_options(
    req: &ChatCompletionRequest,
    strip_billing: bool,
) -> Result<NormalizedTurnRequest, ProtocolError> {
    let mut aux_system_parts = Vec::new();
    let mut messages: Vec<CanonicalMessage> = Vec::new();
    let mut developer_slots: Vec<ProtocolDeveloperSlot> = Vec::new();
    let mut has_conversational_input = false;
    let mut has_standalone_base_slot = false;

    let text_cfg = chat_response_format_as_text_config(req.response_format.as_ref());
    if let Some(directive) = response_format_directive(text_cfg.as_ref())
        && let Some(wrapped) = wrap_developer_instructions_block_with_options(&directive, false)
    {
        push_part(
            &mut messages,
            CanonicalRole::User,
            CanonicalPart::Text(wrapped),
        );
    }

    for msg in &req.messages {
        let role_str = msg.role.trim();
        if matches!(role_str, "system" | "developer") {
            if let Some(content) = &msg.content {
                let raw_text = extract_plain_text(content);
                let extracted = if strip_billing {
                    strip_billing_noise(&raw_text)
                } else {
                    raw_text
                };
                let trimmed = extracted.trim();
                if !trimmed.is_empty() {
                    if !has_conversational_input {
                        aux_system_parts.push(trimmed.to_owned());
                    }
                    if let Some(wrapped) =
                        wrap_developer_instructions_block_with_options(trimmed, strip_billing)
                    {
                        let (msg_index, part_index) = push_part(
                            &mut messages,
                            CanonicalRole::User,
                            CanonicalPart::Text(wrapped),
                        );
                        let allow_standalone_base = !has_standalone_base_slot && msg_index == 0;
                        has_standalone_base_slot |= allow_standalone_base;
                        developer_slots.push(ProtocolDeveloperSlot {
                            msg_index,
                            part_index,
                            kind: ProtocolDeveloperSlotKind::DeveloperItem {
                                allow_standalone_base,
                            },
                        });
                    }
                }
            }
            continue;
        }

        if role_str == "tool" || role_str == "function" {
            let output_text = msg.content.as_ref().map_or_else(String::new, |c| {
                let converted = convert_message_content(c);
                match converted {
                    Ok(parts) => parts
                        .into_iter()
                        .filter_map(|p| match p {
                            CanonicalPart::Text(t) => Some(t),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n"),
                    Err(_) => extract_plain_text(c),
                }
            });
            let call_id = msg
                .tool_call_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    msg.name
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                });
            if let Some(call_id) = call_id {
                has_conversational_input = true;
                push_part(
                    &mut messages,
                    CanonicalRole::User,
                    CanonicalPart::ToolResult {
                        call_id,
                        output: output_text,
                        is_error: false,
                    },
                );
            } else if !output_text.trim().is_empty() {
                has_conversational_input = true;
                push_part(
                    &mut messages,
                    CanonicalRole::User,
                    CanonicalPart::Text(output_text),
                );
            }
            continue;
        }

        if role_str == "assistant" {
            let mut pushed_any = false;
            if let Some(content) = &msg.content {
                for part in convert_message_content(content)? {
                    pushed_any = true;
                    push_part(&mut messages, CanonicalRole::Assistant, part);
                }
            }
            for tc in &msg.tool_calls {
                let (fn_name, fn_args) = if let Some(func) = &tc.function {
                    (func.name.clone(), func.arguments.clone())
                } else if let Some(name) = &tc.name {
                    (name.clone(), tc.arguments.clone().unwrap_or_default())
                } else {
                    continue;
                };
                if fn_name.trim().is_empty() {
                    continue;
                }
                pushed_any = true;
                push_part(
                    &mut messages,
                    CanonicalRole::Assistant,
                    CanonicalPart::ToolCall {
                        call_id: tc.id.clone(),
                        name: fn_name,
                        arguments: fn_args,
                        is_custom: tc.call_type == "custom",
                    },
                );
            }
            if let Some(legacy_fn) = &msg.function_call
                && !legacy_fn.name.trim().is_empty()
            {
                pushed_any = true;
                push_part(
                    &mut messages,
                    CanonicalRole::Assistant,
                    CanonicalPart::ToolCall {
                        call_id: legacy_fn.name.clone(),
                        name: legacy_fn.name.clone(),
                        arguments: legacy_fn.arguments.clone(),
                        is_custom: false,
                    },
                );
            }
            has_conversational_input |= pushed_any;
            continue;
        }

        if let Some(content) = &msg.content {
            let converted = convert_message_content(content)?;
            if !converted.is_empty() {
                has_conversational_input = true;
                messages.push(CanonicalMessage {
                    role: CanonicalRole::User,
                    parts: converted,
                });
            }
        }
    }

    if !has_conversational_input || messages.is_empty() {
        return Err(ProtocolError::EmptyInput);
    }

    let tool_choice_is_none = req.tool_choice.as_ref().is_some_and(|choice| {
        choice.as_str() == Some("none")
            || choice.get("type").and_then(Value::as_str) == Some("none")
    });
    let mut declared_tools = Vec::new();
    for tool in &req.tools {
        match tool.tool_type.as_str() {
            "function" => {
                let (name, description, params) = if let Some(func) = &tool.function {
                    (
                        Some(func.name.as_str()),
                        func.description
                            .clone()
                            .or_else(|| tool.description.clone()),
                        func.parameters.as_ref().or(tool.parameters.as_ref()),
                    )
                } else {
                    (
                        tool.name.as_deref(),
                        tool.description.clone(),
                        tool.parameters.as_ref(),
                    )
                };
                if let Some(name) = name.map(str::trim).filter(|s| !s.is_empty()) {
                    declared_tools.push(CanonicalToolSpec {
                        name: name.to_owned(),
                        description,
                        kind: CanonicalToolKind::Function {
                            parameters_json: params
                                .map_or_else(|| "{}".to_owned(), |r| r.get().to_owned()),
                        },
                    });
                }
            }
            "custom" => {
                if let Some(name) = tool
                    .name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    declared_tools.push(CanonicalToolSpec {
                        name: name.to_owned(),
                        description: tool.description.clone(),
                        kind: CanonicalToolKind::Custom {
                            format_json: tool.format.as_ref().map(|r| r.get().to_owned()),
                        },
                    });
                }
            }
            _ => {}
        }
    }

    let mut client_tools = if tool_choice_is_none {
        Vec::new()
    } else {
        declared_tools.clone()
    };
    let aux_system_hint = (!aux_system_parts.is_empty()).then(|| aux_system_parts.join("\n\n"));
    let auxiliary_task = detect_auxiliary_task(
        aux_system_hint.as_deref(),
        &messages,
        &client_tools,
        false,
        false,
    );
    if auxiliary_task.is_some() {
        client_tools.clear();
    }
    let is_compaction = crate::session_key::is_compaction_summarization_turn(
        aux_system_hint.as_deref(),
        &messages,
        &client_tools,
    ) || aux_system_hint
        .as_deref()
        .is_some_and(is_compaction_instructions_prompt);
    let detected_harness = crate::harness_prompt::detect_harness_by_tools(&declared_tools);
    let (mut enable_native_web_search, mut enable_native_web_fetch) = (false, false);
    let (gateway_web_search_injected, gateway_web_fetch_injected) =
        crate::canonical::missing_hosted_web_tools(
            detected_harness,
            &client_tools,
            !tool_choice_is_none && auxiliary_task.is_none() && !is_compaction,
            false,
            false,
        );
    enable_native_web_search |= gateway_web_search_injected;
    enable_native_web_fetch |= gateway_web_fetch_injected;

    let (include_thinking, reasoning_effort) = if auxiliary_task.is_some() {
        (false, Some(ReasoningEffort::Low))
    } else {
        (
            true,
            req.reasoning_effort
                .as_deref()
                .and_then(ReasoningEffort::from_effort_str),
        )
    };

    Ok(NormalizedTurnRequest {
        requested_model: req.model.clone(),
        system_instructions: None,
        messages,
        client_tools,
        enable_native_web_search,
        force_native_web_search: false,
        enable_native_web_fetch,
        gateway_web_search_injected,
        gateway_web_fetch_injected,
        force_native_web_fetch: false,
        hosted_web_policy: crate::canonical::HostedWebPolicy::default(),
        auxiliary_task,
        previous_response_id: None,
        prompt_cache_key: req
            .prompt_cache_key
            .as_deref()
            .map(str::trim)
            .filter(|key| !key.is_empty() && key.len() <= 64 && !key.chars().any(char::is_control))
            .map(str::to_owned),
        retain_response_history: false,
        reasoning_effort,
        include_thinking,
        thinking_disabled: false,
        omit_thinking_text: false,
        include_encrypted_reasoning: false,
        stream: req.stream.unwrap_or(false),
        detected_harness,
        allow_prompt_distillation: auxiliary_task.is_none() && !is_compaction,
        developer_slots,
        interactive_codex_ui: false,
    })
}

fn chat_response_format_as_text_config(
    fmt: Option<&ChatCompletionResponseFormat>,
) -> Option<ResponseTextFormatConfig> {
    let fmt = fmt?;
    let mut options = serde_json::Map::new();
    match fmt.format_type.as_str() {
        "json_object" => Some(ResponseTextFormatConfig {
            format: ResponseFormatTag {
                format_type: Cow::Borrowed("json_object"),
                options,
            },
        }),
        "json_schema" => {
            if let Some(js) = &fmt.json_schema
                && let Some(schema) = &js.schema
            {
                options.insert("schema".to_owned(), schema.clone());
                return Some(ResponseTextFormatConfig {
                    format: ResponseFormatTag {
                        format_type: Cow::Borrowed("json_schema"),
                        options,
                    },
                });
            }
            None
        }
        _ => None,
    }
}
