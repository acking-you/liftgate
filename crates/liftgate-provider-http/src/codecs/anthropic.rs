use super::*;
use liftgate_provider_activity::{Activity, Report, project};
use liftgate_provider_stateful::adapters::HostedWebActivity;

mod models;
use models::{
    ClaudeEffort, ClaudeModelTraits, ClaudeThinkingMode, ClaudeThinkingOff, claude_model_traits,
};

// ============================================================================
// 2. Anthropic Platform (/v1/messages) with Prompt Cache Breakpoint Alignment
// ============================================================================

/// Distinct native effort values the Messages codec can actually send.
#[must_use]
pub fn anthropic_reasoning_levels(model: &str) -> &'static [&'static str] {
    use models::ClaudeEfforts;
    match claude_model_traits(model).efforts {
        ClaudeEfforts::None
            if claude_model_traits(model).thinking == ClaudeThinkingMode::Extended =>
        {
            &["low", "medium", "high", "xhigh"]
        }
        ClaudeEfforts::None => &[],
        ClaudeEfforts::UpToHigh => &["low", "medium", "high"],
        ClaudeEfforts::WithMax => &["low", "medium", "high", "max"],
        ClaudeEfforts::All => &["low", "medium", "high", "xhigh", "max"],
    }
}

/// Whether the Messages API accepts `any` and `tool` on this model.
#[must_use]
pub fn anthropic_supports_forced_tool_choice(model: &str) -> bool {
    claude_model_traits(model).forced_tool_choice
}

pub(super) fn build_anthropic_messages_request(
    input: &NativeDriverInput,
) -> Result<(HttpRequestSpec, PreparedWireMetrics), PlatformApiError> {
    let base = input.endpoint.trim().trim_end_matches('/');
    let url = if base.ends_with("/messages") {
        base.to_owned()
    } else if base.ends_with("/v1") {
        format!("{base}/messages")
    } else {
        format!("{base}/v1/messages")
    };

    let mut breakpoints = 0usize;
    let ephemeral = json!({ "type": "ephemeral" });

    let mut sys_blocks: Vec<Value> = input
        .system_blocks
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| json!({ "type": "text", "text": s }))
        .collect();
    if input.align_cache_breakpoints
        && let Some(last_sys) = sys_blocks.last_mut().and_then(Value::as_object_mut)
    {
        last_sys.insert("cache_control".to_owned(), ephemeral.clone());
        breakpoints += 1;
    }

    let mut tools_json: Vec<Value> = input
        .tools
        .iter()
        .map(|t| {
            let mut obj = json!({
                "name": t.name,
                "input_schema": t.input_schema,
            });
            if let Some(ref d) = t.description
                && let Some(m) = obj.as_object_mut()
            {
                m.insert("description".to_owned(), Value::String(d.clone()));
            }
            obj
        })
        .collect();
    for (enabled, name, version, limits) in [
        (
            input.enable_native_web_search,
            "web_search",
            input
                .hosted_web_policy
                .anthropic_search_version
                .as_deref()
                .unwrap_or("web_search_20250305"),
            &input.hosted_web_policy.search,
        ),
        (
            input.enable_native_web_fetch,
            "web_fetch",
            input
                .hosted_web_policy
                .anthropic_fetch_version
                .as_deref()
                .unwrap_or("web_fetch_20250910"),
            &input.hosted_web_policy.fetch,
        ),
    ] {
        if enabled {
            let mut tool = json!(limits);
            tool["name"] = json!(name);
            tool["type"] = json!(version);
            tools_json.push(tool);
        }
    }
    if input.align_cache_breakpoints
        && let Some(last_tool) = tools_json.last_mut().and_then(Value::as_object_mut)
    {
        last_tool.insert("cache_control".to_owned(), ephemeral.clone());
        breakpoints += 1;
    }

    let mut wire_messages: Vec<(CanonicalRole, Vec<Value>)> = Vec::new();
    let push_block =
        |role: CanonicalRole, block: Value, list: &mut Vec<(CanonicalRole, Vec<Value>)>| {
            if let Some((last_role, last_blocks)) = list.last_mut()
                && *last_role == role
            {
                last_blocks.push(block);
            } else {
                list.push((role, vec![block]));
            }
        };

    for (role, parts) in wire_turns(&input.messages) {
        for part in parts {
            match part.as_ref() {
                CanonicalPart::Text(t) => {
                    if !t.is_empty() {
                        push_block(
                            role,
                            json!({ "type": "text", "text": t }),
                            &mut wire_messages,
                        );
                    }
                }
                CanonicalPart::ImageBase64 {
                    media_type, data, ..
                } => {
                    push_block(
                        CanonicalRole::User,
                        json!({
                            "type": "image",
                            "source": {
                                "type": "base64",
                                "media_type": media_type,
                                "data": data,
                            }
                        }),
                        &mut wire_messages,
                    );
                }
                CanonicalPart::Reasoning(_) => {}
                CanonicalPart::SignedThinking {
                    thinking,
                    signature,
                } => {
                    if !signature.is_empty() {
                        push_block(
                            CanonicalRole::Assistant,
                            json!({
                                "type": "thinking",
                                "thinking": thinking,
                                "signature": signature,
                            }),
                            &mut wire_messages,
                        );
                    }
                }
                CanonicalPart::RedactedThinking { data } => {
                    if !data.is_empty() {
                        push_block(
                            CanonicalRole::Assistant,
                            json!({
                                "type": "redacted_thinking",
                                "data": data,
                            }),
                            &mut wire_messages,
                        );
                    }
                }
                CanonicalPart::ToolCall {
                    call_id,
                    name,
                    arguments,
                    is_custom,
                } => {
                    let parsed_input = if *is_custom {
                        resolve_custom_tool_history_args(name, arguments, &input.tools)
                    } else {
                        serde_json::from_str::<Value>(arguments)
                            .ok()
                            .filter(Value::is_object)
                            .unwrap_or_else(|| json!({ "input": arguments }))
                    };
                    push_block(
                        CanonicalRole::Assistant,
                        json!({
                            "type": "tool_use",
                            "id": call_id,
                            "name": name,
                            "input": parsed_input,
                        }),
                        &mut wire_messages,
                    );
                }
                CanonicalPart::ToolResult {
                    call_id,
                    output,
                    is_error,
                } => {
                    push_block(
                        CanonicalRole::User,
                        json!({
                            "type": "tool_result",
                            "tool_use_id": call_id,
                            "content": output,
                            "is_error": is_error,
                        }),
                        &mut wire_messages,
                    );
                }
            }
        }
    }

    if wire_messages
        .first()
        .is_some_and(|(r, _)| *r == CanonicalRole::Assistant)
    {
        wire_messages.insert(
            0,
            (
                CanonicalRole::User,
                vec![json!({ "type": "text", "text": "." })],
            ),
        );
    }
    let traits = claude_model_traits(&input.model);
    // Extended thinking needs every assistant turn that ends in a tool call (and a prefilled
    // last turn) to start with a thinking block; adaptive thinking does not.
    let has_unsigned_assistant_thinking_gap = traits.thinking == ClaudeThinkingMode::Extended
        && wire_messages
            .iter()
            .enumerate()
            .any(|(idx, (role, blocks))| {
                if *role != CanonicalRole::Assistant {
                    return false;
                }
                let is_last = idx + 1 == wire_messages.len();
                let has_tool_use = blocks
                    .iter()
                    .any(|b| b.get("type").and_then(Value::as_str) == Some("tool_use"));
                if !is_last && !has_tool_use {
                    return false;
                }
                !blocks
                    .first()
                    .and_then(|b| b.get("type"))
                    .and_then(Value::as_str)
                    .is_some_and(|t| matches!(t, "thinking" | "redacted_thinking"))
            });
    if input.align_cache_breakpoints {
        // The last user turn, and the one before it: that is where the previous request of a
        // tool loop put its breakpoint, so its prefix is read back even when this turn added
        // more blocks than the 20 the cache looks back over.
        let mut user_turns = wire_messages
            .iter_mut()
            .rev()
            .filter(|(r, _)| *r == CanonicalRole::User);
        for _ in 0..2 {
            if let Some((_, blocks)) = user_turns.next()
                && let Some(last_blk) = blocks.last_mut().and_then(Value::as_object_mut)
            {
                last_blk.insert("cache_control".to_owned(), ephemeral.clone());
                breakpoints += 1;
            }
        }
    }

    let messages_json: Vec<Value> = wire_messages
        .into_iter()
        .map(|(role, content)| {
            json!({
                "role": match role {
                    CanonicalRole::User => "user",
                    CanonicalRole::Assistant => "assistant",
                },
                "content": content,
            })
        })
        .collect();

    let max_tokens = input.max_output_tokens.unwrap_or(32_768);
    let mut body = Map::new();
    body.insert("model".to_owned(), Value::String(input.model.clone()));
    body.insert("max_tokens".to_owned(), Value::Number(max_tokens.into()));
    body.insert("stream".to_owned(), Value::Bool(true));
    body.insert("messages".to_owned(), Value::Array(messages_json));
    if !sys_blocks.is_empty() {
        body.insert("system".to_owned(), Value::Array(sys_blocks));
    }
    // Opus 5.5, Sonnet 5.5, Fable / Mythos 5.1+ refuse a forced `tool_choice` on every request.
    let rules = input
        .tool_constraints
        .as_deref()
        .filter(|_| !input.tools.is_empty());
    let forced = traits.forced_tool_choice
        && (input.forced_web_tool.is_some() || rules.is_some_and(|r| r.requires_call()));
    let serial = rules.is_some_and(|r| !r.parallel);
    if forced || serial {
        let mut selection = if !forced {
            json!({"type":"auto"})
        } else if let Some(name) = input
            .forced_web_tool
            .or_else(|| rules.and_then(|r| r.named()))
        {
            json!({"type":"tool","name":name})
        } else {
            json!({"type":"any"})
        };
        if serial {
            selection["disable_parallel_tool_use"] = Value::Bool(true);
        }
        body.insert("tool_choice".to_owned(), selection);
    }
    if !tools_json.is_empty() {
        body.insert("tools".to_owned(), Value::Array(tools_json));
    }
    let thinking = thinking_config(
        traits,
        input.effort,
        input.thinking_disabled,
        max_tokens,
        has_unsigned_assistant_thinking_gap || forced,
    );
    let thinking_budget = thinking
        .as_ref()
        .and_then(|thinking| thinking.get("budget_tokens"))
        .and_then(Value::as_u64);
    if let Some(thinking) = thinking {
        body.insert("thinking".to_owned(), thinking);
    }
    if let Some(effort) = input.effort.and_then(|e| traits.effort_for(e)) {
        body.insert(
            "output_config".to_owned(),
            json!({ "effort": effort.as_str() }),
        );
    }

    let raw_bytes =
        serde_json::to_vec(&Value::Object(body)).map_err(|e| PlatformApiError::Protocol {
            message: format!("failed encoding Anthropic Messages payload: {e}"),
        })?;
    let wire_len = raw_bytes.len();

    let mut headers = vec![
        ("Content-Type".to_owned(), "application/json".to_owned()),
        ("Accept".to_owned(), "text/event-stream".to_owned()),
        ("anthropic-version".to_owned(), "2023-06-01".to_owned()),
    ];
    if let Some(ref key) = input.api_key
        && !key.trim().is_empty()
    {
        headers.push(("x-api-key".to_owned(), key.trim().to_owned()));
    }

    Ok((
        HttpRequestSpec {
            method: "POST",
            url,
            headers,
            body: Some(Bytes::from(raw_bytes)),
            proxy: input.proxy.clone(),
            force_direct_proxy: input.force_direct_proxy,
            connect_timeout: input.connect_timeout,
            total_timeout: input.total_timeout,
        },
        PreparedWireMetrics {
            wire_body_bytes: wire_len,
            cache_breakpoints_aligned: breakpoints,
            thinking_budget,
        },
    ))
}

/// The `thinking` field for a model with `traits`, or `None` to leave it out. It depends only
/// on the request's effort and switches, never on the history, so it stays the same from one
/// turn of a conversation to the next and the cached prefix with it. `extended_blocked`: the
/// history or a forced tool call rules extended thinking out.
fn thinking_config(
    traits: ClaudeModelTraits,
    effort: Option<ReasoningEffort>,
    disabled: bool,
    max_tokens: u64,
    extended_blocked: bool,
) -> Option<Value> {
    let disabled_value = json!({ "type": "disabled" });
    match traits.thinking {
        ClaudeThinkingMode::Extended => {
            if disabled {
                return Some(disabled_value);
            }
            let budget = match effort? {
                ReasoningEffort::Off | ReasoningEffort::Minimal | ReasoningEffort::Low => 2_048u64,
                ReasoningEffort::Medium => 8_192,
                ReasoningEffort::High => 16_384,
                ReasoningEffort::XHigh
                | ReasoningEffort::Max
                | ReasoningEffort::Ultra
                | ReasoningEffort::Persistent => 24_576,
            };
            (max_tokens > budget + 1_024 && !extended_blocked)
                .then(|| json!({ "type": "enabled", "budget_tokens": budget }))
        }
        ClaudeThinkingMode::Adaptive => {
            // Claude 5 models omit the thinking text unless asked; it is billed either way.
            let adaptive = json!({ "type": "adaptive", "display": "summarized" });
            if disabled {
                let above_high = effort
                    .and_then(|e| traits.effort_for(e))
                    .is_some_and(ClaudeEffort::above_high);
                return Some(match traits.thinking_off {
                    ClaudeThinkingOff::Disabled => disabled_value,
                    ClaudeThinkingOff::DisabledUpToHigh if !above_high => disabled_value,
                    ClaudeThinkingOff::BetweenToolsUpToHigh if !above_high => {
                        json!({ "type": "between_tools" })
                    }
                    ClaudeThinkingOff::DisabledUpToHigh
                    | ClaudeThinkingOff::BetweenToolsUpToHigh
                    | ClaudeThinkingOff::Never => adaptive,
                });
            }
            // Models that think only when asked (Claude 4.6 – 4.8) think when an effort is set.
            (traits.thinks_by_default || effort.is_some()).then_some(adaptive)
        }
    }
}

#[derive(Default)]
struct PendingAnthropicTool {
    pub(super) id: String,
    pub(super) name: String,
    json_buf: String,
    initial: Option<Value>,
    pub(super) hosted: bool,
}

enum PendingAnthropicThinking {
    Thinking { text: String, signature: String },
    Redacted { data: String },
}

pub(super) async fn decode_anthropic_sse(
    rx: &mut mpsc::Receiver<Result<SseFrame, PlatformApiError>>,
    tx: &mpsc::Sender<Result<NativeStreamEvent, PlatformApiError>>,
) -> Result<(), PlatformApiError> {
    // Errors omit the URL; correlate them with their upstream server_tool_use.
    let mut fetch_urls = HashMap::<String, String>::new();
    const MAX_PENDING: usize = 256;
    let mut active_tools: HashMap<usize, PendingAnthropicTool> = HashMap::new();
    let mut active_thinking: HashMap<usize, PendingAnthropicThinking> = HashMap::new();
    let mut prompt_tokens: u64 = 0;
    let mut cached_read: u64 = 0;
    let mut cached_write: u64 = 0;
    let mut cache_creation = liftgate_types::acp::CacheCreation::default();
    let mut output_tokens: u64 = 0;
    let mut stop_reason = "end_turn".to_owned();
    let mut completed = false;

    while let Some(frame_res) = rx.recv().await {
        let frame = frame_res?;
        let data = frame.data.trim();
        if data.is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(data) else {
            continue;
        };
        let ev_type = val
            .get("type")
            .and_then(Value::as_str)
            .or(frame.event.as_deref())
            .unwrap_or("");

        match ev_type {
            "message_start" => {
                if let Some(u) = val.get("message").and_then(|m| m.get("usage")) {
                    let uncached = u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
                    let cw = u
                        .get("cache_creation_input_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    let cr = u
                        .get("cache_read_input_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    prompt_tokens = uncached;
                    cached_read = cr;
                    cached_write = cw;
                    if let Some(split) = u.get("cache_creation") {
                        cache_creation = serde_json::from_value(split.clone()).unwrap_or_default();
                    }
                    output_tokens = u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
                }
            }
            "content_block_start" => {
                let idx = val
                    .get("index")
                    .and_then(Value::as_u64)
                    .and_then(|v| usize::try_from(v).ok())
                    .unwrap_or(0);
                if let Some(blk) = val.get("content_block") {
                    let btype = blk.get("type").and_then(Value::as_str).unwrap_or("");
                    let hosted = btype == "server_tool_use";
                    if btype == "tool_use" || hosted {
                        if active_tools.len() >= MAX_PENDING {
                            return Err(PlatformApiError::Protocol {
                                message: "too many pending Anthropic tools".into(),
                            });
                        }
                        let id = blk
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or("toolu_1")
                            .to_owned();
                        let name = blk
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        active_tools.insert(
                            idx,
                            PendingAnthropicTool {
                                id,
                                name,
                                json_buf: String::new(),
                                initial: blk.get("input").cloned(),
                                hosted,
                            },
                        );
                    } else if btype == "thinking" {
                        let init_text = blk
                            .get("thinking")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        let init_sig = blk
                            .get("signature")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        if !init_text.is_empty() {
                            let _ = tx
                                .send(Ok(NativeStreamEvent::ReasoningDelta(init_text.clone())))
                                .await;
                        }
                        if !init_sig.is_empty() {
                            let _ = tx
                                .send(Ok(NativeStreamEvent::ThinkingSignatureDelta(
                                    init_sig.clone(),
                                )))
                                .await;
                        }
                        active_thinking.insert(
                            idx,
                            PendingAnthropicThinking::Thinking {
                                text: init_text,
                                signature: init_sig,
                            },
                        );
                    } else if btype == "redacted_thinking" {
                        let data = blk
                            .get("data")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        active_thinking.insert(idx, PendingAnthropicThinking::Redacted { data });
                    } else if btype == "web_fetch_tool_result"
                        && let Some(content) = blk.get("content")
                    {
                        let id = blk
                            .get("tool_use_id")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        let requested = fetch_urls.remove(id);
                        let url = content
                            .get("url")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                            .or(requested)
                            .unwrap_or_default();
                        let _ = tx
                            .send(Ok(NativeStreamEvent::HostedFetchResult {
                                id: id.to_owned(),
                                url,
                                content: content.clone(),
                            }))
                            .await;
                    } else if btype.ends_with("_tool_result")
                        && let Some(id) = blk.get("tool_use_id").and_then(Value::as_str)
                        && let Some(content) = blk.get("content")
                    {
                        // Search results contain opaque encrypted_content alongside public links.
                        let failed = content
                            .get("type")
                            .and_then(Value::as_str)
                            .is_some_and(|t| t.ends_with("_error"))
                            || blk.get("is_error").and_then(Value::as_bool) == Some(true);
                        let report = Report::finished(failed, project(content));
                        let _ = tx
                            .send(Ok(NativeStreamEvent::ProviderTool(Activity::update(
                                id, report,
                            ))))
                            .await;
                    }
                }
            }
            "content_block_delta" => {
                let idx = val
                    .get("index")
                    .and_then(Value::as_u64)
                    .and_then(|v| usize::try_from(v).ok())
                    .unwrap_or(0);
                if let Some(delta) = val.get("delta") {
                    let dtype = delta.get("type").and_then(Value::as_str).unwrap_or("");
                    match dtype {
                        "text_delta" => {
                            if let Some(t) = delta.get("text").and_then(Value::as_str)
                                && !t.is_empty()
                            {
                                let _ = tx
                                    .send(Ok(NativeStreamEvent::TextDelta(t.to_owned())))
                                    .await;
                            }
                        }
                        "thinking_delta" => {
                            if let Some(t) = delta.get("thinking").and_then(Value::as_str)
                                && !t.is_empty()
                            {
                                if let Some(PendingAnthropicThinking::Thinking { text, .. }) =
                                    active_thinking.get_mut(&idx)
                                {
                                    text.push_str(t);
                                }
                                let _ = tx
                                    .send(Ok(NativeStreamEvent::ReasoningDelta(t.to_owned())))
                                    .await;
                            }
                        }
                        "signature_delta" => {
                            if let Some(sig) = delta.get("signature").and_then(Value::as_str)
                                && !sig.is_empty()
                            {
                                if let Some(PendingAnthropicThinking::Thinking {
                                    signature, ..
                                }) = active_thinking.get_mut(&idx)
                                {
                                    signature.push_str(sig);
                                }
                                let _ = tx
                                    .send(Ok(NativeStreamEvent::ThinkingSignatureDelta(
                                        sig.to_owned(),
                                    )))
                                    .await;
                            }
                        }
                        "input_json_delta" => {
                            if let Some(part) = delta.get("partial_json").and_then(Value::as_str)
                                && let Some(tool) = active_tools.get_mut(&idx)
                            {
                                if tool.json_buf.len().saturating_add(part.len())
                                    > crate::sse::MAX_SSE_FRAME_BYTES
                                {
                                    return Err(PlatformApiError::Protocol {
                                        message: "Anthropic tool input exceeds buffer limit".into(),
                                    });
                                }
                                tool.json_buf.push_str(part);
                            }
                        }
                        _ => {}
                    }
                }
            }
            "content_block_stop" => {
                let idx = val
                    .get("index")
                    .and_then(Value::as_u64)
                    .and_then(|v| usize::try_from(v).ok())
                    .unwrap_or(0);
                if let Some(tool) = active_tools.remove(&idx) {
                    let args = if tool.json_buf.trim().is_empty() {
                        tool.initial
                            .map_or_else(|| "{}".to_owned(), |v| v.to_string())
                    } else {
                        tool.json_buf
                    };
                    if tool.hosted {
                        let input: Value = serde_json::from_str(&args).map_err(|e| {
                            PlatformApiError::Protocol {
                                message: format!("invalid hosted tool input: {e}"),
                            }
                        })?;
                        let event = match tool.name.as_str() {
                            "web_search" => NativeStreamEvent::HostedWeb(
                                HostedWebActivity::Search {
                                    id: tool.id,
                                    query: input
                                        .get("query")
                                        .and_then(Value::as_str)
                                        .map(str::to_owned),
                                },
                                Report::Pending,
                            ),
                            "web_fetch" => {
                                if fetch_urls.len() >= MAX_PENDING {
                                    return Err(PlatformApiError::Protocol {
                                        message: "too many outstanding hosted fetches".into(),
                                    });
                                }
                                let url =
                                    input.get("url").and_then(Value::as_str).unwrap_or_default();
                                fetch_urls.insert(tool.id.clone(), url.to_owned());
                                NativeStreamEvent::ProviderTool(Activity::fetch(
                                    &tool.id,
                                    url,
                                    None,
                                    Report::Pending,
                                ))
                            }
                            _ => NativeStreamEvent::ProviderTool(Activity::new(
                                &tool.id,
                                &tool.name,
                                project(&input),
                                Report::Pending,
                            )),
                        };
                        let _ = tx.send(Ok(event)).await;
                        continue;
                    }
                    stop_reason = "tool_use".to_owned();
                    let _ = tx
                        .send(Ok(NativeStreamEvent::ToolCall {
                            id: tool.id,
                            name: tool.name,
                            arguments_json: args,
                            is_custom: false,
                            thought_signature: None,
                        }))
                        .await;
                }
                if let Some(pending) = active_thinking.remove(&idx) {
                    match pending {
                        PendingAnthropicThinking::Thinking { text, signature } => {
                            if !signature.is_empty() {
                                let _ = tx
                                    .send(Ok(NativeStreamEvent::SignedThinkingBlock {
                                        thinking: text,
                                        signature,
                                    }))
                                    .await;
                            }
                        }
                        PendingAnthropicThinking::Redacted { data } => {
                            if !data.is_empty() {
                                let _ = tx
                                    .send(Ok(NativeStreamEvent::RedactedThinkingBlock { data }))
                                    .await;
                            }
                        }
                    }
                }
            }
            "message_delta" => {
                if let Some(sr) = val
                    .get("delta")
                    .and_then(|d| d.get("stop_reason"))
                    .and_then(Value::as_str)
                {
                    // A refusal is the content filter's stop under its common name.
                    stop_reason = if sr == "refusal" {
                        CONTENT_FILTER_STOP_REASON
                    } else {
                        sr
                    }
                    .to_owned();
                }
                // `message_delta.usage` carries the authoritative cumulative totals: Anthropic and
                // compatible gateways may only report provisional prompt/cache counts in
                // `message_start` (e.g. `input_tokens: 9854, cache_read: 0`) and the real split
                // here (`input_tokens: 3, cache_read: 9851`). Prefer every field present.
                if let Some(u) = val.get("usage") {
                    if let Some(out_tok) = u.get("output_tokens").and_then(Value::as_u64) {
                        output_tokens = out_tok;
                    }
                    if let Some(uncached) = u.get("input_tokens").and_then(Value::as_u64) {
                        prompt_tokens = uncached;
                    }
                    if let Some(cr) = u.get("cache_read_input_tokens").and_then(Value::as_u64) {
                        cached_read = cr;
                    }
                    if let Some(cw) = u.get("cache_creation_input_tokens").and_then(Value::as_u64) {
                        cached_write = cw;
                        if let Some(split) = u.get("cache_creation") {
                            cache_creation =
                                serde_json::from_value(split.clone()).unwrap_or_default();
                        }
                    }
                }
            }
            "message_stop" => {
                if !active_tools.is_empty() {
                    return Err(PlatformApiError::Protocol {
                        message: "Anthropic message_stop received before content_block_stop"
                            .to_owned(),
                    });
                }
                let total_prompt = prompt_tokens
                    .saturating_add(cached_read)
                    .saturating_add(cached_write);
                let _ = tx
                    .send(Ok(NativeStreamEvent::Usage(AcpUsage {
                        total_tokens: total_prompt.saturating_add(output_tokens),
                        input_tokens: prompt_tokens,
                        output_tokens,
                        thought_tokens: 0,
                        cached_read_tokens: cached_read,
                        cached_write_tokens: cached_write,
                        cache_creation: cache_creation.bounded(cached_write),
                    })))
                    .await;
                let _ = tx
                    .send(Ok(NativeStreamEvent::Completed {
                        stop_reason: stop_reason.clone(),
                    }))
                    .await;
                completed = true;
            }
            "error" => {
                let err_obj = val.get("error");
                let err_type = err_obj
                    .and_then(|e| e.get("type"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let msg = err_obj
                    .and_then(|e| e.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("Anthropic stream error")
                    .to_owned();
                if matches!(err_type, "rate_limit_error" | "overloaded_error") {
                    return Err(PlatformApiError::RateLimited {
                        status: 429,
                        retry_after_ms: None,
                        message: msg,
                    });
                }
                return Err(PlatformApiError::UpstreamServer {
                    status: 500,
                    message: msg,
                });
            }
            _ => {}
        }
    }

    if !completed {
        return Err(PlatformApiError::Protocol {
            message: "Anthropic SSE stream ended before terminal message_stop event".to_owned(),
        });
    }
    Ok(())
}
