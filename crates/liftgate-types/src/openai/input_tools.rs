use super::*;

/// Splits a canonical `"<namespace>.<tool_name>"` identifier back into `(Some(namespace), tool_name)`
/// for OpenAI `/v1/responses` `function_call` output items.
#[must_use]
pub fn split_namespaced_tool_name(full_name: &str) -> (Option<String>, String) {
    if let Some((ns, fn_name)) = full_name.split_once('.')
        && !ns.is_empty()
        && !fn_name.is_empty()
    {
        (Some(ns.to_owned()), fn_name.to_owned())
    } else {
        (None, full_name.to_owned())
    }
}

pub(super) fn serialize_input_arguments(raw: Option<&Value>) -> String {
    match raw {
        None | Some(Value::Null) => "{}".to_owned(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => serde_json::to_string(other).unwrap_or_else(|_| "{}".to_owned()),
    }
}

pub(super) fn push_dynamic_tool_value(
    out: &mut Vec<CanonicalToolSpec>,
    namespace: Option<&str>,
    val: &Value,
    fallback_desc: Option<&str>,
) {
    let Some(obj) = val.as_object() else {
        return;
    };
    let tool_type = obj
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("function");
    match tool_type {
        "function" => {
            if let Some(name) = obj.get("name").and_then(Value::as_str).map(str::trim)
                && !name.is_empty()
            {
                let params_json = obj
                    .get("parameters")
                    .and_then(|p| serde_json::to_string(p).ok())
                    .unwrap_or_else(|| "{}".to_owned());
                let desc = obj
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| fallback_desc.map(str::to_owned));
                out.push(CanonicalToolSpec {
                    name: qualify_namespaced_tool_name(namespace, name),
                    description: desc,
                    kind: CanonicalToolKind::Function {
                        parameters_json: params_json,
                    },
                });
            }
        }
        "custom" => {
            if let Some(name) = obj.get("name").and_then(Value::as_str).map(str::trim)
                && !name.is_empty()
            {
                let format_json = obj
                    .get("format")
                    .and_then(|f| serde_json::to_string(f).ok());
                let desc = obj
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| fallback_desc.map(str::to_owned));
                out.push(CanonicalToolSpec {
                    name: qualify_namespaced_tool_name(namespace, name),
                    description: desc,
                    kind: CanonicalToolKind::Custom { format_json },
                });
            }
        }
        "namespace" => {
            if let Some(ns_name) = obj.get("name").and_then(Value::as_str).map(str::trim)
                && !ns_name.is_empty()
                && let Some(sub_tools) = obj.get("tools").and_then(Value::as_array)
            {
                let ns_desc = obj.get("description").and_then(Value::as_str);
                for sub in sub_tools {
                    push_dynamic_tool_value(out, Some(ns_name), sub, ns_desc);
                }
            }
        }
        _ => {}
    }
}

pub(super) fn qualify_namespaced_tool_name(namespace: Option<&str>, name: &str) -> String {
    match namespace.map(str::trim).filter(|s| !s.is_empty()) {
        Some(ns) => format!("{ns}.{name}"),
        None => name.to_owned(),
    }
}

pub(super) fn push_function_or_custom_spec(
    out: &mut Vec<CanonicalToolSpec>,
    namespace: Option<&str>,
    tool: &ResponseToolSpec,
    fallback_desc: Option<&str>,
) {
    match tool.tool_type.as_str() {
        "function" => {
            if let Some(name) = &tool.name {
                let params_json = tool
                    .parameters
                    .as_ref()
                    .map_or_else(|| "{}".to_owned(), |raw| raw.get().to_owned());
                out.push(CanonicalToolSpec {
                    name: qualify_namespaced_tool_name(namespace, name),
                    description: tool
                        .description
                        .clone()
                        .or_else(|| fallback_desc.map(str::to_owned)),
                    kind: CanonicalToolKind::Function {
                        parameters_json: params_json,
                    },
                });
            } else if let Some(nested) = &tool.function {
                let params_json = nested
                    .parameters
                    .as_ref()
                    .map_or_else(|| "{}".to_owned(), |raw| raw.get().to_owned());
                out.push(CanonicalToolSpec {
                    name: qualify_namespaced_tool_name(namespace, &nested.name),
                    description: nested
                        .description
                        .clone()
                        .or_else(|| fallback_desc.map(str::to_owned)),
                    kind: CanonicalToolKind::Function {
                        parameters_json: params_json,
                    },
                });
            }
        }
        "custom" => {
            if let Some(name) = &tool.name {
                out.push(CanonicalToolSpec {
                    name: qualify_namespaced_tool_name(namespace, name),
                    description: tool
                        .description
                        .clone()
                        .or_else(|| fallback_desc.map(str::to_owned)),
                    kind: CanonicalToolKind::Custom {
                        format_json: tool.format.as_ref().map(|r| r.get().to_owned()),
                    },
                });
            }
        }
        _ => {}
    }
}

/// Core local Codex namespaces (`multi_agent_v1`, `mcp__node_repl`, `mcp__cua_repl`, and custom
/// MCP servers) are always unpacked; deferred remote ChatGPT app connector bundles
/// (`mcp__codex_apps__*`, ~290 KB across 205 tools) are unpacked on-demand when referenced in user
/// messages or prior tool history.
pub(super) fn should_activate_tool_namespace(ns_name: &str, messages: &[CanonicalMessage]) -> bool {
    let Some(raw_app_slug) = ns_name.strip_prefix("mcp__codex_apps__") else {
        return true;
    };
    let ns_prefix = format!("{ns_name}.");
    for msg in messages {
        for part in &msg.parts {
            if let CanonicalPart::ToolCall { name, .. } = part
                && name.starts_with(&ns_prefix)
            {
                return true;
            }
        }
    }
    let slug_lower = raw_app_slug.trim().to_ascii_lowercase();
    if slug_lower.is_empty() {
        return false;
    }
    let ns_lower = ns_name.to_ascii_lowercase();
    let slug_spaced = slug_lower.replace('_', " ");
    for msg in messages {
        if msg.role != CanonicalRole::User {
            continue;
        }
        for part in &msg.parts {
            if let CanonicalPart::Text(txt) = part {
                let tr = txt.trim();
                if tr.starts_with("<developer_instructions>")
                    && tr.ends_with("</developer_instructions>")
                {
                    continue;
                }
                let lower = tr.to_ascii_lowercase();
                if lower.contains(&ns_lower)
                    || lower.contains(&slug_lower)
                    || lower.contains(&slug_spaced)
                {
                    return true;
                }
            }
        }
    }
    false
}

pub(super) fn normalize_local_shell_action_json(action: &Value) -> String {
    if let Value::Object(map) = action {
        let mut cleaned = serde_json::Map::new();
        for (k, v) in map {
            if k == "type" || v.is_null() {
                continue;
            }
            if k == "env" && v.as_object().is_some_and(serde_json::Map::is_empty) {
                continue;
            }
            cleaned.insert(k.clone(), v.clone());
        }
        if let Ok(s) = serde_json::to_string(&Value::Object(cleaned)) {
            return s;
        }
    }
    serde_json::to_string(action).unwrap_or_else(|_| "{}".to_owned())
}

pub(super) fn push_part(
    messages: &mut Vec<CanonicalMessage>,
    role: CanonicalRole,
    part: CanonicalPart,
) -> (usize, usize) {
    let existing_len = messages.len();
    if let Some(last) = messages.last_mut()
        && last.role == role
    {
        let part_idx = last.parts.len();
        last.parts.push(part);
        return (existing_len.saturating_sub(1), part_idx);
    }
    messages.push(CanonicalMessage {
        role,
        parts: vec![part],
    });
    (existing_len, 0)
}

/// Providers refuse a result without its call. If the client only refers to the call and the
/// gateway does not have it, another one takes its place, so that the result stays one.
pub(super) fn stand_in_for_missing_call(
    messages: &mut Vec<CanonicalMessage>,
    missing_calls: &mut usize,
    id: &str,
) {
    let mut parts = messages.iter().flat_map(|msg| &msg.parts);
    if *missing_calls == 0
        || parts
            .any(|part| matches!(part, CanonicalPart::ToolCall { call_id, .. } if call_id == id))
    {
        return;
    }
    *missing_calls -= 1;
    let call = CanonicalPart::ToolCall {
        call_id: id.to_owned(),
        name: "earlier_call".to_owned(),
        arguments: r#"{"note":"What this call was is no longer available."}"#.to_owned(),
        is_custom: false,
    };
    push_part(messages, CanonicalRole::Assistant, call);
}

pub(super) fn extract_plain_text(content: &ResponseMessageContent) -> String {
    match content {
        ResponseMessageContent::Text(s) => s.clone(),
        ResponseMessageContent::Parts(parts) => parts
            .iter()
            .filter_map(|p| p.text.as_deref())
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

/// A V2 mailbox delivery may be the only input on a new worker. Keep the
/// sender and destination separate from user instructions, even when the
/// runtime sends only a payload without its usual human-readable preamble.
pub(super) fn agent_mail(item: &ResponseInputItem) -> Option<String> {
    use std::fmt::Write as _;

    let content = item.content.as_ref()?;
    let mut text = String::from("<agent_message");
    for (key, value) in [("author", &item.author), ("recipient", &item.recipient)] {
        if let Some(value) = value {
            let _ = write!(text, " {key}=\"{}\"", escape_attribute(value));
        }
    }
    text.push('>');
    let start = text.len();
    let mut append = |part: &str| {
        if !part.trim().is_empty() {
            text.push('\n');
            text.push_str(part);
        }
    };
    match content {
        ResponseMessageContent::Text(raw) => append(raw),
        ResponseMessageContent::Parts(parts) => {
            // Like Codex's plaintext_agent_message_content, treat a mixed
            // message as opaque. A partial instruction can reverse its meaning.
            if parts
                .iter()
                .any(|part| part.part_type == "encrypted_content")
            {
                append("[Encrypted agent message unavailable.]");
            } else {
                for part in parts {
                    if let Some(raw) = &part.text {
                        append(raw);
                    }
                }
            }
        }
    }
    if text.len() == start {
        return None;
    }
    text.push_str("\n</agent_message>");
    Some(text)
}

fn escape_attribute(value: &str) -> Cow<'_, str> {
    if value.contains(['&', '"', '<']) {
        Cow::Owned(
            value
                .replace('&', "&amp;")
                .replace('"', "&quot;")
                .replace('<', "&lt;"),
        )
    } else {
        Cow::Borrowed(value)
    }
}

pub(super) fn convert_message_content(
    content: &ResponseMessageContent,
) -> Result<Vec<CanonicalPart>, ProtocolError> {
    match content {
        ResponseMessageContent::Text(s) => Ok(vec![CanonicalPart::Text(s.clone())]),
        ResponseMessageContent::Parts(parts) => {
            let mut out = Vec::with_capacity(parts.len());
            for part in parts {
                match part.part_type.as_str() {
                    "input_image" => {
                        if let Some(img) = &part.image_url {
                            let url = img.as_url();
                            if url.starts_with("data:") {
                                let (media_type, data) = parse_base64_data_url(url)?;
                                out.push(CanonicalPart::inline_image(media_type, data));
                            } else {
                                return Err(ProtocolError::UnsupportedImageUrl);
                            }
                        }
                    }
                    _ => {
                        if let Some(txt) = &part.text {
                            out.push(CanonicalPart::Text(txt.clone()));
                        }
                    }
                }
            }
            Ok(out)
        }
    }
}

pub(super) fn convert_tool_output_parts(
    call_id: &str,
    output: Option<&Value>,
    layouts: &mut std::collections::HashMap<String, crate::canonical::CodexOutputLayout>,
) -> Result<Vec<CanonicalPart>, ProtocolError> {
    let (summary_text, image_parts) = extract_tool_output_payload(output, |items, joined| {
        use crate::canonical::CodexOutputLayout;
        // An App tool update affects the inline budget only at resume.
        // A shorter structured listing still needs the original boundaries
        // to check every command's exit code before grouping matching paths.
        let listing = joined.len() >= CodexOutputLayout::MIN_LISTING_BYTES
            && items.len() > 1
            && joined.starts_with("Script completed\n");
        if (listing || joined.len() > crate::provider::AGY_ACP_MIN_CELL_PREVIEW_BYTES)
            && let Some(layout) = CodexOutputLayout::capture(items, joined)
        {
            layouts.insert(call_id.to_owned(), layout);
        }
    })?;
    let mut out = Vec::with_capacity(1 + image_parts.len());
    out.push(CanonicalPart::ToolResult {
        call_id: call_id.to_owned(),
        output: summary_text,
        is_error: false,
    });
    out.extend(image_parts.into_iter().map(CanonicalPart::in_tool_result));
    Ok(out)
}

/// Converts host-pushed tool outputs that carry no `call_id` (such as Codex Desktop's
/// `codex_app.create_thread` / `codex_app.send_message_to_thread` `<codex_delegation>` blocks,
/// `codex_app.automation_update` `<heartbeat>` prompts, and `agent.*` UI state snapshots) into
/// standalone `User` message parts so every downstream provider receives the delegated prompt
/// without seeing an orphan tool result that lacks a preceding assistant tool call.
pub(super) fn convert_unsolicited_tool_output_parts(
    namespace: Option<&str>,
    name: Option<&str>,
    output: Option<&Value>,
    strip_billing: bool,
) -> Result<Vec<CanonicalPart>, ProtocolError> {
    let (raw_text, image_parts) = extract_tool_output_payload(output, |_, _| {})?;
    let cleaned = if strip_billing {
        strip_billing_noise(&raw_text)
    } else {
        raw_text
    };
    let trimmed = cleaned.trim();
    if trimmed.is_empty() && image_parts.is_empty() {
        return Ok(Vec::new());
    }

    let mut parts = Vec::with_capacity(usize::from(!trimmed.is_empty()) + image_parts.len());
    if !trimmed.is_empty() {
        let formatted = if !starts_with_xml_element(trimmed)
            && let Some(tool_name) = name.map(str::trim).filter(|s| !s.is_empty())
        {
            let qualified = qualify_namespaced_tool_name(namespace, tool_name);
            format!(
                "<host_tool_output name=\"{}\">\n{trimmed}\n</host_tool_output>",
                escape_attribute(&qualified)
            )
        } else {
            trimmed.to_owned()
        };
        parts.push(CanonicalPart::Text(formatted));
    }
    parts.extend(image_parts);
    Ok(parts)
}

fn starts_with_xml_element(trimmed: &str) -> bool {
    trimmed.starts_with('<')
        && trimmed
            .as_bytes()
            .get(1)
            .is_some_and(u8::is_ascii_alphabetic)
}

fn extract_tool_output_payload(
    output: Option<&Value>,
    inspect_text: impl FnOnce(&[&str], &str),
) -> Result<(String, Vec<CanonicalPart>), ProtocolError> {
    match output {
        None => Ok((String::new(), Vec::new())),
        Some(Value::String(s)) => {
            inspect_text(&[s], s);
            Ok((s.clone(), Vec::new()))
        }
        Some(Value::Array(items)) => {
            let mut text_pieces = Vec::new();
            let mut image_parts = Vec::new();
            let mut saw_structured_part = false;
            for elem in items {
                let Some(obj) = elem.as_object() else {
                    continue;
                };
                let item_type = obj.get("type").and_then(Value::as_str).unwrap_or_default();
                match item_type {
                    "input_image" | "image" => {
                        saw_structured_part = true;
                        if let Some(url_val) = obj.get("image_url") {
                            let raw_url = match url_val {
                                Value::String(s) => Some(s.as_str()),
                                Value::Object(m) => m.get("url").and_then(Value::as_str),
                                _ => None,
                            };
                            if let Some(url) = raw_url {
                                if url.starts_with("data:") {
                                    let (media_type, data) = parse_base64_data_url(url)?;
                                    image_parts.push(CanonicalPart::inline_image(media_type, data));
                                } else {
                                    return Err(ProtocolError::UnsupportedImageUrl);
                                }
                            }
                        } else if let Some(src) = obj.get("source").and_then(Value::as_object) {
                            let src_type =
                                src.get("type").and_then(Value::as_str).unwrap_or_default();
                            let media_type = src
                                .get("media_type")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            let data = src.get("data").and_then(Value::as_str).unwrap_or_default();
                            if src_type == "base64" && !media_type.is_empty() && !data.is_empty() {
                                image_parts.push(CanonicalPart::inline_image(
                                    media_type.to_owned(),
                                    data.to_owned(),
                                ));
                            } else {
                                return Err(ProtocolError::UnsupportedImageUrl);
                            }
                        }
                    }
                    "input_text" | "output_text" | "text" => {
                        saw_structured_part = true;
                        if let Some(t) = obj.get("text").and_then(Value::as_str) {
                            text_pieces.push(t);
                        }
                    }
                    "input_audio" | "audio" => {
                        saw_structured_part = true;
                        text_pieces.push("[Audio attached in tool output]");
                    }
                    _ => {
                        if let Some(t) = obj.get("text").and_then(Value::as_str) {
                            saw_structured_part = true;
                            text_pieces.push(t);
                        }
                    }
                }
            }
            if !saw_structured_part {
                return Ok((serde_json::to_string(items)?, Vec::new()));
            }
            let summary_text = if text_pieces.is_empty() && !image_parts.is_empty() {
                "[Image attached in tool output]".to_owned()
            } else {
                text_pieces.join("\n")
            };
            inspect_text(&text_pieces, &summary_text);
            Ok((summary_text, image_parts))
        }
        Some(other) => Ok((serde_json::to_string(other)?, Vec::new())),
    }
}
