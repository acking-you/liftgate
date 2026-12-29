use super::*;

/// What the model gets for an answer that the client refers to, if the gateway does not have it.
const MISSING_ANSWER: &str = "[An earlier answer of yours belongs here, but it is no longer available. Tell the user if you need it.]";

/// Normalizes an OpenAI `CreateResponseRequest` into a `NormalizedTurnRequest`.
///
/// Important ACP compatibility invariant: OpenAI `/v1/responses` `instructions` and
/// `role: "developer" | "system"` input items (such as Codex CLI's ~25 KB developer prompt)
/// are emitted as `<developer_instructions>` blocks inside `messages` rather than
/// `_meta.antigravity.systemPrompt.append`, avoiding upstream `429 RESOURCE_EXHAUSTED` rejections
/// on large Codex developer prompts while preserving 100% deterministic `SessionPool` prefix
/// hashing across Turn 1..N.
pub fn normalize_responses_request(
    req: &CreateResponseRequest,
) -> Result<NormalizedTurnRequest, ProtocolError> {
    normalize_responses_request_with_options(req, true)
}

/// Normalizes an OpenAI `CreateResponseRequest` with configurable billing-noise stripping.
pub fn normalize_responses_request_with_options(
    req: &CreateResponseRequest,
    strip_billing: bool,
) -> Result<NormalizedTurnRequest, ProtocolError> {
    let mut aux_system_parts = Vec::new();
    let mut messages: Vec<CanonicalMessage> = Vec::new();
    let mut developer_slots: Vec<ProtocolDeveloperSlot> = Vec::new();
    let mut has_conversational_input = false;
    let mut missing_calls = 0_usize;
    let mut trailing_agent_messages = 0;
    let mut codex_outputs = std::collections::HashMap::new();
    let mut has_base_instructions_slot = false;
    let mut deferred_compaction_instructions: Option<String> = None;
    let mut latest_config_effort: Option<ReasoningEffort> = None;
    let mut dynamic_tools: Vec<Value> = Vec::new();

    if let Some(inst) = req.instructions.as_deref() {
        let cleaned: std::borrow::Cow<'_, str> = if strip_billing {
            std::borrow::Cow::Owned(strip_billing_noise(inst))
        } else {
            std::borrow::Cow::Borrowed(inst)
        };
        let trimmed = cleaned.trim();
        if !trimmed.is_empty() {
            aux_system_parts.push(trimmed.to_owned());
            if is_compaction_instructions_prompt(trimmed) {
                deferred_compaction_instructions = Some(trimmed.to_owned());
            } else if let Some(wrapped) =
                wrap_developer_instructions_block_with_options(trimmed, strip_billing)
            {
                has_base_instructions_slot = true;
                let msg_index = messages.len();
                messages.push(CanonicalMessage {
                    role: CanonicalRole::User,
                    parts: vec![CanonicalPart::Text(wrapped)],
                });
                developer_slots.push(ProtocolDeveloperSlot {
                    msg_index,
                    part_index: 0,
                    kind: ProtocolDeveloperSlotKind::PrimaryBase,
                });
            }
        }
    }

    // The format of the answer comes first. But nothing may stand between a call and its result.
    let mut format = response_format_directive(req.text.as_ref())
        .and_then(|format| wrap_developer_instructions_block_with_options(&format, false));
    let mut push_format = |messages: &mut Vec<CanonicalMessage>| {
        if let Some(format) = format.take() {
            push_part(messages, CanonicalRole::User, CanonicalPart::Text(format));
        }
    };

    match &req.input {
        Some(ResponseInput::Text(text)) => {
            push_format(&mut messages);
            has_conversational_input = true;
            messages.push(CanonicalMessage {
                role: CanonicalRole::User,
                parts: vec![CanonicalPart::Text(text.clone())],
            });
        }
        Some(ResponseInput::Items(items)) => {
            for item in items {
                let kind = item.item_type.as_deref().unwrap_or("message");
                if kind != "agent_message" {
                    trailing_agent_messages = 0;
                }
                if !kind.ends_with("_output") {
                    push_format(&mut messages);
                }
                if let Some(id) = item.reference() {
                    // The gateway has put every item that it has in the place of its reference.
                    if id.starts_with("msg_") {
                        messages.push(CanonicalMessage {
                            role: CanonicalRole::User,
                            parts: vec![CanonicalPart::Text(MISSING_ANSWER.to_owned())],
                        });
                    } else {
                        missing_calls += 1;
                    }
                    continue;
                }
                match kind {
                    "agent_message" => {
                        if let Some(mail) = agent_mail(item) {
                            trailing_agent_messages += 1;
                            has_conversational_input = true;
                            messages.push(CanonicalMessage {
                                role: CanonicalRole::User,
                                parts: vec![CanonicalPart::Text(mail)],
                            });
                        }
                    }
                    "function_call" => {
                        if let (Some(call_id), Some(name)) = (&item.call_id, &item.name) {
                            has_conversational_input = true;
                            let qualified =
                                qualify_namespaced_tool_name(item.namespace.as_deref(), name);
                            push_part(
                                &mut messages,
                                CanonicalRole::Assistant,
                                CanonicalPart::ToolCall {
                                    call_id: call_id.clone(),
                                    name: qualified,
                                    arguments: serialize_input_arguments(item.arguments.as_ref()),
                                    is_custom: false,
                                },
                            );
                        }
                    }
                    "tool_search_call" => {
                        let call_id = item
                            .call_id
                            .clone()
                            .unwrap_or_else(|| INTERNAL_CODEX_TOOL_SEARCH_TOOL.to_owned());
                        has_conversational_input = true;
                        push_part(
                            &mut messages,
                            CanonicalRole::Assistant,
                            CanonicalPart::ToolCall {
                                call_id,
                                name: INTERNAL_CODEX_TOOL_SEARCH_TOOL.to_owned(),
                                arguments: serialize_input_arguments(item.arguments.as_ref()),
                                is_custom: false,
                            },
                        );
                    }
                    "tool_search_output" => {
                        let call_id = item
                            .call_id
                            .clone()
                            .unwrap_or_else(|| INTERNAL_CODEX_TOOL_SEARCH_TOOL.to_owned());
                        has_conversational_input = true;
                        stand_in_for_missing_call(&mut messages, &mut missing_calls, &call_id);
                        dynamic_tools.extend(item.tools.iter().cloned());
                        let output_json =
                            serde_json::to_string(&item.tools).unwrap_or_else(|_| "[]".to_owned());
                        push_part(
                            &mut messages,
                            CanonicalRole::User,
                            CanonicalPart::ToolResult {
                                call_id,
                                output: output_json,
                                is_error: item.status.as_deref() == Some("failed"),
                            },
                        );
                    }
                    "additional_tools" => {
                        dynamic_tools.extend(item.tools.iter().cloned());
                    }
                    "configuration_update" => {
                        if let Some(eff) = item
                            .reasoning
                            .as_ref()
                            .and_then(|r| r.effort.as_deref())
                            .and_then(ReasoningEffort::from_effort_str)
                        {
                            latest_config_effort = Some(eff);
                        }
                    }
                    "custom_tool_call" => {
                        if let (Some(call_id), Some(name)) = (&item.call_id, &item.name) {
                            has_conversational_input = true;
                            let qualified =
                                qualify_namespaced_tool_name(item.namespace.as_deref(), name);
                            push_part(
                                &mut messages,
                                CanonicalRole::Assistant,
                                CanonicalPart::ToolCall {
                                    call_id: call_id.clone(),
                                    name: qualified,
                                    arguments: item.input.clone().unwrap_or_default(),
                                    is_custom: true,
                                },
                            );
                        }
                    }
                    "local_shell_call" => {
                        if let Some(call_id) = &item.call_id {
                            has_conversational_input = true;
                            let args_json = item
                                .action
                                .as_ref()
                                .map_or_else(|| "{}".to_owned(), normalize_local_shell_action_json);
                            push_part(
                                &mut messages,
                                CanonicalRole::Assistant,
                                CanonicalPart::ToolCall {
                                    call_id: call_id.clone(),
                                    name: INTERNAL_CODEX_LOCAL_SHELL_TOOL.to_owned(),
                                    arguments: args_json,
                                    is_custom: false,
                                },
                            );
                        }
                    }
                    "apply_patch_call" => {
                        if let Some(call_id) = &item.call_id {
                            has_conversational_input = true;
                            push_part(
                                &mut messages,
                                CanonicalRole::Assistant,
                                CanonicalPart::ToolCall {
                                    call_id: call_id.clone(),
                                    name: "apply_patch".to_owned(),
                                    arguments: item.input.clone().unwrap_or_default(),
                                    is_custom: true,
                                },
                            );
                        }
                    }
                    "function_call_output"
                    | "custom_tool_call_output"
                    | "mcp_tool_call_output"
                    | "local_shell_call_output"
                    | "apply_patch_call_output" => {
                        if let Some(call_id) =
                            item.call_id.as_deref().filter(|s| !s.trim().is_empty())
                        {
                            has_conversational_input = true;
                            stand_in_for_missing_call(&mut messages, &mut missing_calls, call_id);
                            for part in convert_tool_output_parts(
                                call_id,
                                item.output.as_ref(),
                                &mut codex_outputs,
                            )? {
                                push_part(&mut messages, CanonicalRole::User, part);
                            }
                        } else {
                            let parts = convert_unsolicited_tool_output_parts(
                                item.namespace.as_deref(),
                                item.name.as_deref(),
                                item.output.as_ref(),
                                strip_billing,
                            )?;
                            if !parts.is_empty() {
                                has_conversational_input = true;
                                messages.push(CanonicalMessage {
                                    role: CanonicalRole::User,
                                    parts,
                                });
                            }
                        }
                    }
                    "reasoning" | "web_search_call" | "item_reference" | "compaction"
                    | "compaction_summary" | "compaction_trigger" | "context_compaction" => {}
                    _ => {
                        let role_str = item.role.as_deref().unwrap_or("user");
                        if matches!(role_str, "system" | "developer") {
                            if let Some(content) = &item.content {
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
                                        wrap_developer_instructions_block_with_options(
                                            trimmed,
                                            strip_billing,
                                        )
                                    {
                                        let (msg_index, part_index) = push_part(
                                            &mut messages,
                                            CanonicalRole::User,
                                            CanonicalPart::Text(wrapped),
                                        );
                                        let allow_standalone_base =
                                            !has_base_instructions_slot && msg_index == 0;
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
                        let role = if role_str == "assistant" {
                            CanonicalRole::Assistant
                        } else {
                            CanonicalRole::User
                        };
                        if let Some(content) = &item.content {
                            let converted = convert_message_content(content)?;
                            if !converted.is_empty() {
                                has_conversational_input = true;
                                if role == CanonicalRole::Assistant {
                                    for part in converted {
                                        push_part(&mut messages, CanonicalRole::Assistant, part);
                                    }
                                } else {
                                    messages.push(CanonicalMessage {
                                        role,
                                        parts: converted,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
        None => {}
    }
    push_format(&mut messages);

    if let Some(compaction_inst) = deferred_compaction_instructions
        && let Some(wrapped) =
            wrap_developer_instructions_block_with_options(&compaction_inst, strip_billing)
    {
        has_conversational_input = true;
        push_part(
            &mut messages,
            CanonicalRole::User,
            CanonicalPart::Text(wrapped),
        );
    }

    if !has_conversational_input || messages.is_empty() {
        return Err(ProtocolError::EmptyInput);
    }

    let mut declared_tools = Vec::new();
    let mut hosted_image_tool = false;
    let mut enable_native_web_search = false;
    let mut enable_native_web_fetch = false;
    let mut hosted_web_policy = crate::canonical::HostedWebPolicy::default();
    let tool_choice_is_none = req.tool_choice.as_ref().is_some_and(|choice| {
        choice.as_str() == Some("none")
            || choice.get("type").and_then(Value::as_str) == Some("none")
    });

    for tool in &req.tools {
        match tool.tool_type.as_str() {
            "image_generation" if !tool_choice_is_none => {
                if hosted_image_tool {
                    return Err(ProtocolError::InvalidToolChoice);
                }
                hosted_image_tool = true;
                declared_tools.push(CanonicalToolSpec {
                    name: HOSTED_IMAGE_TOOL.to_owned(),
                    description: Some("Generate an image when the user asks for one. Supply a detailed standalone image prompt. The gateway supplies reference images and output options, and returns the image directly. Call this tool alone, once.".to_owned()),
                    kind: CanonicalToolKind::Function {
                        parameters_json: r#"{"type":"object","required":["prompt"],"properties":{"prompt":{"type":"string","maxLength":32000}},"additionalProperties":false}"#.to_owned(),
                    },
                });
            }
            "function" | "custom" => {
                push_function_or_custom_spec(&mut declared_tools, None, tool, None);
            }
            "namespace" => {
                if let Some(ns_name) = tool
                    .name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    && should_activate_tool_namespace(ns_name, &messages)
                {
                    for sub in &tool.tools {
                        push_function_or_custom_spec(
                            &mut declared_tools,
                            Some(ns_name),
                            sub,
                            tool.description.as_deref(),
                        );
                    }
                }
            }
            "tool_search" => {
                let params_json = tool.parameters.as_ref().map_or_else(
                    || {
                        "{\"type\":\"object\",\"properties\":{\"query\":{\"type\":\"string\"},\"limit\":{\"type\":\"integer\"}},\"required\":[\"query\"]}"
                            .to_owned()
                    },
                    |raw| raw.get().to_owned(),
                );
                declared_tools.push(CanonicalToolSpec {
                    name: INTERNAL_CODEX_TOOL_SEARCH_TOOL.to_owned(),
                    description: tool.description.clone().or_else(|| {
                        Some("Search deferred tools and MCP connectors by query.".to_owned())
                    }),
                    kind: CanonicalToolKind::Function {
                        parameters_json: params_json,
                    },
                });
            }
            "local_shell" => {
                declared_tools.push(CanonicalToolSpec {
                    name: INTERNAL_CODEX_LOCAL_SHELL_TOOL.to_owned(),
                    description: Some(
                        "Execute a shell command in the Codex workspace. Pass `command` as an argv array of strings and optional `working_directory`."
                            .to_owned(),
                    ),
                    kind: CanonicalToolKind::Function {
                        parameters_json: "{\"type\":\"object\",\"properties\":{\"command\":{\"type\":\"array\",\"items\":{\"type\":\"string\"}},\"working_directory\":{\"type\":\"string\"},\"timeout_ms\":{\"type\":\"integer\"}},\"required\":[\"command\"]}".to_owned(),
                    },
                });
            }
            "apply_patch" => {
                declared_tools.push(CanonicalToolSpec {
                    name: tool
                        .name
                        .clone()
                        .unwrap_or_else(|| "apply_patch".to_owned()),
                    description: tool.description.clone().or_else(|| {
                        Some(
                            "Apply a file patch using `*** Begin Patch` ... `*** End Patch` format."
                                .to_owned(),
                        )
                    }),
                    kind: CanonicalToolKind::Custom {
                        format_json: tool.format.as_ref().map(|r| r.get().to_owned()),
                    },
                });
            }
            t if !tool_choice_is_none && t.starts_with("web_search") => {
                enable_native_web_search = true;
                // OpenAI Responses API & Codex CLI bundle both web search (`action.type = "search"`)
                // and URL page opening/fetching (`action.type = "open_page"`) under `{"type": "web_search"}`
                // whenever `external_web_access` is not explicitly `false`.
                if tool.external_web_access != Some(false) {
                    enable_native_web_fetch = true;
                }
                hosted_web_policy.offline_only = tool.external_web_access == Some(false);
                let mut allowed_domains = tool.allowed_domains.clone();
                let mut blocked_domains = tool.blocked_domains.clone();
                if let Some(filters) = &tool.filters {
                    allowed_domains.extend_from_slice(&filters.allowed_domains);
                    blocked_domains.extend_from_slice(&filters.blocked_domains);
                }
                hosted_web_policy.search = crate::canonical::HostedWebLimits {
                    max_uses: tool.max_uses,
                    allowed_domains,
                    blocked_domains,
                    ..Default::default()
                };
                hosted_web_policy.fetch = hosted_web_policy.search.clone();
            }
            t if !tool_choice_is_none && t.starts_with("web_fetch") => {
                enable_native_web_fetch = true;
                hosted_web_policy.fetch = crate::canonical::HostedWebLimits {
                    max_uses: tool.max_uses,
                    allowed_domains: tool.allowed_domains.clone(),
                    blocked_domains: tool.blocked_domains.clone(),
                    ..Default::default()
                };
            }
            _ => {}
        }
    }

    // Activate any deferred tools discovered via `tool_search_output` or `additional_tools`
    // without duplicating definitions already present in `req.tools`.
    if !dynamic_tools.is_empty() {
        let mut extra_specs = Vec::new();
        for dyn_tool in &dynamic_tools {
            push_dynamic_tool_value(&mut extra_specs, None, dyn_tool, None);
        }
        for spec in extra_specs {
            if !declared_tools
                .iter()
                .any(|existing| existing.name == spec.name)
            {
                declared_tools.push(spec);
            }
        }
    }

    let detected_harness = crate::harness_prompt::detect_harness_by_tools(&declared_tools);
    if hosted_image_tool
        && declared_tools
            .iter()
            .filter(|t| t.name == HOSTED_IMAGE_TOOL)
            .count()
            != 1
    {
        return Err(ProtocolError::InvalidToolChoice);
    }
    let mut client_tools = if tool_choice_is_none {
        Vec::new()
    } else {
        declared_tools
    };
    use crate::canonical::{ClientToolKind, ToolCallConstraints};
    let choice = req.tool_choice.as_ref();
    let named = match choice.and_then(|v| v.get("type")).and_then(Value::as_str) {
        Some("function") => Some(ClientToolKind::Function { strict: false }),
        Some("custom") => Some(ClientToolKind::Custom),
        _ => None,
    };
    let named = named
        .map(|kind| {
            choice
                .and_then(|v| v.get("name"))
                .and_then(Value::as_str)
                .map(|name| (name, kind))
                .ok_or(ProtocolError::InvalidToolChoice)
        })
        .transpose()?;
    let named =
        if choice.and_then(|v| v.get("type")).and_then(Value::as_str) == Some("image_generation") {
            if !hosted_image_tool {
                return Err(ProtocolError::InvalidToolChoice);
            }
            Some((
                HOSTED_IMAGE_TOOL,
                ClientToolKind::Function { strict: false },
            ))
        } else {
            named
        };
    let tool_constraints = ToolCallConstraints::select(
        &mut client_tools,
        named,
        choice.and_then(Value::as_str) == Some("required")
            && !enable_native_web_search
            && !enable_native_web_fetch,
        req.parallel_tool_calls.unwrap_or(true),
    )?;
    hosted_image_tool &= client_tools.iter().any(|t| t.name == HOSTED_IMAGE_TOOL);
    if named.is_some() {
        enable_native_web_search = false;
        enable_native_web_fetch = false;
        hosted_web_policy = Default::default();
    }

    let aux_system_hint = (!aux_system_parts.is_empty()).then(|| aux_system_parts.join("\n\n"));

    let auxiliary_task = detect_auxiliary_task(
        aux_system_hint.as_deref(),
        &messages,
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
        aux_system_hint.as_deref(),
        &messages,
        &client_tools,
    ) || aux_system_hint
        .as_deref()
        .is_some_and(is_compaction_instructions_prompt);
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
    let allow_prompt_distillation = auxiliary_task.is_none() && !is_compaction;

    let force_native_web_search = enable_native_web_search
        && !gateway_web_search_injected
        && req.tool_choice.as_ref().is_some_and(|choice| {
            choice.as_str().is_some_and(|s| {
                // The Responses web_search tool also opens pages; enabling that action
                // does not turn one required declaration into two optional tools.
                s == "required"
                    && client_tools.is_empty()
                    && !req
                        .tools
                        .iter()
                        .any(|t| t.tool_type.starts_with("web_fetch"))
            }) || choice
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(|t| t.starts_with("web_search"))
        });

    let force_native_web_fetch = enable_native_web_fetch
        && !gateway_web_fetch_injected
        && req.tool_choice.as_ref().is_some_and(|choice| {
            choice.as_str().is_some_and(|s| {
                s == "required" && client_tools.is_empty() && !enable_native_web_search
            }) || choice
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(|t| t.starts_with("web_fetch"))
        });

    let (include_thinking, reasoning_effort) = if auxiliary_task.is_some() {
        (false, Some(ReasoningEffort::Low))
    } else {
        let effort = latest_config_effort.or_else(|| {
            req.reasoning
                .as_ref()
                .and_then(|r| r.effort.as_deref())
                .and_then(ReasoningEffort::from_effort_str)
        });
        let inc = req
            .reasoning
            .as_ref()
            .and_then(|r| r.summary.as_deref())
            .is_none_or(|s| s != "none");
        (inc && effort != Some(ReasoningEffort::Off), effort)
    };

    let include_encrypted_reasoning = req
        .include
        .iter()
        .any(|i| i == "reasoning.encrypted_content");

    Ok(NormalizedTurnRequest {
        recovery: None,
        hosted_image_tool,
        codex_thread: None,
        pi_replay: None,
        codex_outputs,
        trailing_agent_messages,
        requested_model: req.model.clone(),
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
        previous_response_id: req
            .previous_response_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned),
        prompt_cache_key: req
            .prompt_cache_key
            .as_deref()
            .map(str::trim)
            .filter(|key| !key.is_empty() && key.len() <= 64 && !key.chars().any(char::is_control))
            .map(str::to_owned),
        retain_response_history: req.store.unwrap_or(true),
        referenced_scope: None,
        reasoning_effort,
        include_thinking,
        thinking_disabled: reasoning_effort == Some(ReasoningEffort::Off),
        omit_thinking_text: false,
        include_encrypted_reasoning,
        stream: req.stream.unwrap_or(false),
        detected_harness,
        allow_prompt_distillation,
        developer_slots,
        interactive_codex_ui: false,
        max_output_tokens: req.max_output_tokens.filter(|tokens| *tokens > 0),
    })
}
