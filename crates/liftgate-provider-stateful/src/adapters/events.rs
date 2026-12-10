use super::*;

pub(super) async fn pump_codex_turn_stream<F, Fut>(
    peer: &StdioRpcPeer,
    custom_names: &HashSet<String>,
    usage_baseline: &mut AcpUsage,
    events_tx: &mpsc::Sender<Result<StatefulStreamEvent, StatefulRpcError>>,
    on_tool_call: &mut F,
) -> Result<DialectTurnOutcome, StatefulRpcError>
where
    F: FnMut(String, Value) -> Fut + Send,
    Fut: Future<Output = DynamicToolDisposition> + Send,
{
    let mut suspended_calls: Vec<PendingRpcToolCall> = Vec::new();

    loop {
        let maybe_msg = if suspended_calls.is_empty() {
            peer.next_inbound().await
        } else if let Some(immediate) = peer.try_next_inbound().await {
            Some(immediate)
        } else {
            let settle = tokio::time::sleep(Duration::from_millis(PARALLEL_TOOL_CALL_SETTLE_MS));
            tokio::pin!(settle);
            tokio::select! {
                biased;
                m = peer.next_inbound() => m,
                () = &mut settle => None,
            }
        };

        let Some(msg) = maybe_msg else {
            if !suspended_calls.is_empty() {
                let _ = events_tx
                    .send(Ok(StatefulStreamEvent::Completed {
                        stop_reason: "tool_use".to_owned(),
                    }))
                    .await;
                return Ok(DialectTurnOutcome::SuspendedCodexTools {
                    pending: suspended_calls,
                });
            }
            return Err(StatefulRpcError::ChannelClosed);
        };

        if let Some(req_id) = msg.id {
            if msg.method == "item/tool/call" {
                let call_id = msg
                    .params
                    .get("callId")
                    .or_else(|| msg.params.get("id"))
                    .and_then(Value::as_str)
                    .unwrap_or("call_codex_dyn")
                    .to_owned();
                let tool_name = msg
                    .params
                    .get("tool")
                    .or_else(|| msg.params.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let args_val = msg
                    .params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                match on_tool_call(tool_name.clone(), args_val.clone()).await {
                    DynamicToolDisposition::LocalReply { text, is_error } => {
                        let _ = peer
                            .respond(
                                req_id,
                                &json!({
                                    "contentItems": [{
                                        "type": "inputText",
                                        "text": text,
                                    }],
                                    "success": !is_error,
                                }),
                            )
                            .await;
                        continue;
                    }
                    DynamicToolDisposition::SuspendToClient => {
                        let is_custom = custom_names.contains(&tool_name);
                        let args_json = serialize_tool_arguments(&args_val, is_custom);
                        let _ = events_tx
                            .send(Ok(StatefulStreamEvent::ToolCall {
                                id: call_id.clone(),
                                name: tool_name.clone(),
                                arguments_json: args_json,
                                is_custom,
                            }))
                            .await;
                        suspended_calls.push(PendingRpcToolCall {
                            call_id,
                            req_id,
                            tool_name,
                        });
                        continue;
                    }
                }
            }
            // Never approve gateway-host command execution or file mutation behind the caller harness's back.
            let _ = peer
                .respond(req_id, &json!({ "decision": "decline" }))
                .await;
            continue;
        }
        match msg.method.as_str() {
            "item/agentMessage/delta" => {
                if let Some(delta) = msg.params.get("delta").and_then(Value::as_str)
                    && !delta.is_empty()
                {
                    let _ = events_tx
                        .send(Ok(StatefulStreamEvent::TextDelta(delta.to_owned())))
                        .await;
                }
            }
            "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
                if let Some(delta) = msg.params.get("delta").and_then(Value::as_str)
                    && !delta.is_empty()
                {
                    let _ = events_tx
                        .send(Ok(StatefulStreamEvent::ReasoningDelta(delta.to_owned())))
                        .await;
                }
            }
            "item/completed" => {
                if let Some(activity) = msg.params.get("item").and_then(openai_hosted_web_activity)
                {
                    let _ = events_tx
                        .send(Ok(StatefulStreamEvent::HostedWeb(activity)))
                        .await;
                }
            }
            "thread/tokenUsage/updated" | "turn/tokenUsage/updated" => {
                // Codex re-sends `TokenCount` when rate limits refresh (carrying the previous
                // call's `last`), so diff the cumulative `total` instead of summing `last`.
                let token_usage = msg.params.get("tokenUsage");
                let current = token_usage
                    .and_then(|u| u.get("total"))
                    .and_then(parse_codex_token_usage);
                let delta = match current {
                    Some(total) => {
                        let delta = codex_usage_delta(total, *usage_baseline);
                        *usage_baseline = total;
                        delta
                    }
                    None => token_usage
                        .and_then(|u| u.get("last"))
                        .or_else(|| msg.params.get("usage"))
                        .and_then(parse_codex_token_usage),
                };
                if let Some(delta) = delta {
                    let _ = events_tx.send(Ok(StatefulStreamEvent::Usage(delta))).await;
                }
            }
            "turn/completed" => {
                if let Some(err_obj) = msg
                    .params
                    .get("turn")
                    .and_then(|t| t.get("error"))
                    .filter(|v| !v.is_null())
                {
                    let message = err_obj
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("codex app-server turn failed")
                        .to_owned();
                    // The typed reason, when Codex gives one, decides.
                    if let Some(kind) = err_obj
                        .get("codexErrorInfo")
                        .and_then(crate::stdio_rpc::UpstreamFailure::from_codex_error_info)
                    {
                        return Err(StatefulRpcError::Upstream {
                            kind,
                            message,
                            refusal: None,
                        });
                    }
                    let lower = message.to_ascii_lowercase();
                    if lower.contains("429")
                        || lower.contains("rate limit")
                        || lower.contains("quota")
                    {
                        return Err(StatefulRpcError::RateLimited { code: 429, message });
                    }
                    return Err(StatefulRpcError::Rpc {
                        code: -32000,
                        message,
                    });
                }
                let stop_reason = msg
                    .params
                    .get("turn")
                    .and_then(|t| t.get("status"))
                    .and_then(Value::as_str)
                    .map(|s| if s == "completed" { "end_turn" } else { s })
                    .unwrap_or("end_turn")
                    .to_owned();
                let _ = events_tx
                    .send(Ok(StatefulStreamEvent::Completed { stop_reason }))
                    .await;
                return Ok(DialectTurnOutcome::CompletedIdle);
            }
            _ => {}
        }
    }
}

pub(super) async fn pump_acp_turn_stream<F, Fut>(
    peer: &StdioRpcPeer,
    custom_names: &HashSet<String>,
    mut prompt_rx: oneshot::Receiver<Result<Value, StatefulRpcError>>,
    events_tx: &mpsc::Sender<Result<StatefulStreamEvent, StatefulRpcError>>,
    external_mcp_suspend: &mut watch::Receiver<bool>,
    on_tool_call: &mut F,
) -> Result<DialectTurnOutcome, StatefulRpcError>
where
    F: FnMut(String, Value) -> Fut + Send,
    Fut: Future<Output = DynamicToolDisposition> + Send,
{
    loop {
        if *external_mcp_suspend.borrow() {
            return Ok(DialectTurnOutcome::SuspendedAcpPrompt {
                prompt_rx,
                pending_rpc: Vec::new(),
            });
        }
        tokio::select! {
            biased;
            Ok(()) = external_mcp_suspend.changed() => {
                if *external_mcp_suspend.borrow() {
                    return Ok(DialectTurnOutcome::SuspendedAcpPrompt {
                        prompt_rx,
                        pending_rpc: Vec::new(),
                    });
                }
            }
            maybe_msg = peer.next_inbound() => {
                let Some(msg) = maybe_msg else {
                    let prompt_res = prompt_rx
                        .await
                        .map_err(|_| StatefulRpcError::ChannelClosed)?
                        .map_err(acp_prompt_error)?;
                    let stop_reason = prompt_res
                        .get("stopReason")
                        .and_then(Value::as_str)
                        .unwrap_or("end_turn")
                        .to_owned();
                    let _ = events_tx
                        .send(Ok(StatefulStreamEvent::Completed { stop_reason }))
                        .await;
                    return Ok(DialectTurnOutcome::CompletedIdle);
                };
                if let Some(req_id) = msg.id {
                    if matches!(
                        msg.method.as_str(),
                        "tool/call" | "session/tool_call" | "item/tool/call"
                    ) {
                        let call_id = msg
                            .params
                            .get("callId")
                            .or_else(|| msg.params.get("id"))
                            .and_then(Value::as_str)
                            .unwrap_or("call_acp_dyn")
                            .to_owned();
                        let tool_name = msg
                            .params
                            .get("tool")
                            .or_else(|| msg.params.get("name"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        let args_val = msg
                            .params
                            .get("arguments")
                            .or_else(|| msg.params.get("input"))
                            .cloned()
                            .unwrap_or_else(|| json!({}));
                        match on_tool_call(tool_name.clone(), args_val.clone()).await {
                            DynamicToolDisposition::LocalReply { text, is_error } => {
                                let _ = peer
                                    .respond(
                                        req_id,
                                        &json!({
                                            "content": [{ "type": "text", "text": text }],
                                            "isError": is_error,
                                        }),
                                    )
                                    .await;
                                continue;
                            }
                            DynamicToolDisposition::SuspendToClient => {
                                let is_custom = custom_names.contains(&tool_name);
                                let args_json = serialize_tool_arguments(&args_val, is_custom);
                                let _ = events_tx
                                    .send(Ok(StatefulStreamEvent::ToolCall {
                                        id: call_id.clone(),
                                        name: tool_name.clone(),
                                        arguments_json: args_json,
                                        is_custom,
                                    }))
                                    .await;
                                let _ = events_tx
                                    .send(Ok(StatefulStreamEvent::Completed {
                                        stop_reason: "tool_use".to_owned(),
                                    }))
                                    .await;
                                return Ok(DialectTurnOutcome::SuspendedAcpPrompt {
                                    prompt_rx,
                                    pending_rpc: vec![PendingRpcToolCall {
                                        call_id,
                                        req_id,
                                        tool_name,
                                    }],
                                });
                            }
                        }
                    }
                    let is_mcp_permission = msg
                        .params
                        .get("toolCall")
                        .is_some_and(|tc| {
                            let by_meta = tc
                                .get("_meta")
                                .and_then(|m| m.get("x.ai/tool"))
                                .and_then(|t| t.get("namespace"))
                                .and_then(Value::as_str)
                                .is_some_and(|ns| ns.eq_ignore_ascii_case("mcp"));
                            let by_name = tc
                                .get("title")
                                .or_else(|| tc.get("name"))
                                .and_then(Value::as_str)
                                .is_some_and(|n| {
                                    n.starts_with("mcp_")
                                        || n.starts_with("lg__")
                                        || n.starts_with("lg:")
                                        || n.starts_with("lg/")
                                        || n == "use_tool"
                                        || n == "search_tool"
                                });
                            by_meta || by_name
                        });
                    let option_id = select_permission_option_id(&msg.params, is_mcp_permission);
                    let _ = peer
                        .respond(
                            req_id,
                            &json!({ "outcome": { "outcome": "selected", "optionId": option_id } }),
                        )
                        .await;
                    continue;
                }
                forward_acp_notification(&msg.method, &msg.params, events_tx).await;
            }
            res = &mut prompt_rx => {
                let prompt_res = res
                    .map_err(|_| StatefulRpcError::ChannelClosed)?
                    .map_err(acp_prompt_error)?;
                while let Some(msg) = peer.try_next_inbound().await {
                    forward_acp_notification(&msg.method, &msg.params, events_tx).await;
                }
                let res_usage_val = prompt_res
                    .get("usage")
                    .or_else(|| prompt_res.get("_meta").and_then(|m| m.get("usage")))
                    .or_else(|| prompt_res.get("_meta"));
                if let Some(usage_val) = res_usage_val
                    && let Some(usage) = parse_acp_usage(usage_val)
                {
                    let _ = events_tx
                        .send(Ok(StatefulStreamEvent::PromptUsageTotals(usage)))
                        .await;
                }
                let stop_reason = prompt_res
                    .get("stopReason")
                    .and_then(Value::as_str)
                    .unwrap_or("end_turn")
                    .to_owned();
                let _ = events_tx
                    .send(Ok(StatefulStreamEvent::Completed { stop_reason }))
                    .await;
                return Ok(DialectTurnOutcome::CompletedIdle);
            }
        }
    }
}

/// Parses a Codex `TokenUsageBreakdown` (`inputTokens` includes `cachedInputTokens`).
fn parse_codex_token_usage(usage_obj: &Value) -> Option<AcpUsage> {
    let field = |k: &str| usage_obj.get(k).and_then(Value::as_u64).unwrap_or(0);
    let raw_input = field("inputTokens");
    let cached_read = field("cachedInputTokens");
    let output_tokens = field("outputTokens");
    Some(AcpUsage {
        total_tokens: raw_input.saturating_add(output_tokens),
        input_tokens: raw_input.saturating_sub(cached_read),
        output_tokens,
        thought_tokens: field("reasoningOutputTokens"),
        cached_read_tokens: cached_read,
        cached_write_tokens: 0,
    })
}

/// Component-wise `total - baseline`; `None` when nothing new was billed.
fn codex_usage_delta(total: AcpUsage, baseline: AcpUsage) -> Option<AcpUsage> {
    let delta = AcpUsage {
        total_tokens: total.total_tokens.saturating_sub(baseline.total_tokens),
        input_tokens: total.input_tokens.saturating_sub(baseline.input_tokens),
        output_tokens: total.output_tokens.saturating_sub(baseline.output_tokens),
        thought_tokens: total.thought_tokens.saturating_sub(baseline.thought_tokens),
        cached_read_tokens: total
            .cached_read_tokens
            .saturating_sub(baseline.cached_read_tokens),
        cached_write_tokens: total
            .cached_write_tokens
            .saturating_sub(baseline.cached_write_tokens),
    };
    (delta.total_tokens > 0 || delta.output_tokens > 0).then_some(delta)
}

/// Parses a Messages-style per-call usage object (`input_tokens` uncached).
fn parse_response_usage(usage_val: &Value) -> Option<AcpUsage> {
    let field = |k: &str| usage_val.get(k).and_then(Value::as_u64).unwrap_or(0);
    let uncached = field("input_tokens");
    let cached_read = field("cache_read_input_tokens");
    let cached_write = field("cache_creation_input_tokens");
    let output_tokens = field("output_tokens");
    let thought_tokens = field("reasoning_tokens");
    if uncached == 0 && cached_read == 0 && cached_write == 0 && output_tokens == 0 {
        return None;
    }
    Some(AcpUsage {
        total_tokens: uncached
            .saturating_add(cached_read)
            .saturating_add(cached_write)
            .saturating_add(output_tokens),
        input_tokens: uncached,
        output_tokens,
        thought_tokens,
        cached_read_tokens: cached_read,
        cached_write_tokens: cached_write,
    })
}

fn parse_acp_usage(usage_val: &Value) -> Option<AcpUsage> {
    let obj = usage_val.as_object()?;
    let has_grok_reasoning_or_total_input = obj.contains_key("reasoningTokens")
        || obj.contains_key("reasoning_tokens")
        || obj.contains_key("promptTokens")
        || obj.contains_key("prompt_tokens")
        || obj.contains_key("cacheCreationTokens")
        || (obj.contains_key("inputTokens")
            && obj.contains_key("cachedReadTokens")
            && !obj.contains_key("thoughtTokens"));
    if !has_grok_reasoning_or_total_input
        && let Ok(u) = serde_json::from_value::<AcpUsage>(usage_val.clone())
        && (u.total_tokens > 0 || u.input_tokens > 0 || u.output_tokens > 0)
    {
        return Some(u);
    }
    let raw_prompt = obj
        .get("promptTokens")
        .or_else(|| obj.get("prompt_tokens"))
        .or_else(|| obj.get("inputTokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output_tokens = obj
        .get("completionTokens")
        .or_else(|| obj.get("completion_tokens"))
        .or_else(|| obj.get("outputTokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cached_read = obj
        .get("cachedPromptTokens")
        .or_else(|| obj.get("cached_prompt_tokens"))
        .or_else(|| obj.get("cachedReadTokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cached_write = obj
        .get("cacheCreationPromptTokens")
        .or_else(|| obj.get("cache_creation_prompt_tokens"))
        .or_else(|| obj.get("cacheCreationTokens"))
        .or_else(|| obj.get("cachedWriteTokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let thought_tokens = obj
        .get("reasoningTokens")
        .or_else(|| obj.get("reasoning_tokens"))
        .or_else(|| obj.get("thoughtTokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if raw_prompt == 0 && output_tokens == 0 && cached_read == 0 && thought_tokens == 0 {
        return None;
    }
    let uncached_input = raw_prompt
        .saturating_sub(cached_read)
        .saturating_sub(cached_write);
    Some(AcpUsage {
        total_tokens: raw_prompt.saturating_add(output_tokens),
        input_tokens: uncached_input,
        output_tokens,
        thought_tokens,
        cached_read_tokens: cached_read,
        cached_write_tokens: cached_write,
    })
}

/// ACP's "authentication required" code on a prompt: the CLI was signed out meanwhile.
fn acp_prompt_error(err: StatefulRpcError) -> StatefulRpcError {
    match err {
        StatefulRpcError::Rpc { code, message } if code == crate::stdio_rpc::ACP_AUTH_REQUIRED => {
            StatefulRpcError::Upstream {
                kind: crate::stdio_rpc::UpstreamFailure::AuthRequired,
                message,
                refusal: None,
            }
        }
        other => other,
    }
}

/// `(model id, display name)` of the models an ACP agent lists with a name
/// (`models.availableModels[].name`).
pub(super) fn extract_acp_model_names(val: &Value) -> Vec<(String, String)> {
    let Some(arr) = val
        .get("models")
        .or_else(|| val.get("_meta").and_then(|m| m.get("modelState")))
        .and_then(|state| state.get("availableModels"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut named: Vec<(String, String)> = Vec::new();
    for item in arr {
        let id = item
            .get("modelId")
            .or_else(|| item.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let name = item
            .get("name")
            .or_else(|| item.get("displayName"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let (Some(id), Some(name)) = (id, name)
            && !named.iter().any(|(known, _)| known == id)
        {
            named.push((id.to_owned(), name.to_owned()));
        }
    }
    named
}

pub(super) fn extract_acp_model_catalog(val: &Value) -> (Vec<String>, Option<String>) {
    let state = val
        .get("models")
        .or_else(|| val.get("_meta").and_then(|m| m.get("modelState")));
    let Some(state_obj) = state.and_then(Value::as_object) else {
        return (Vec::new(), None);
    };
    let current = state_obj
        .get("currentModelId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let mut ids = Vec::new();
    if let Some(arr) = state_obj.get("availableModels").and_then(Value::as_array) {
        for item in arr {
            if let Some(id) = item
                .get("modelId")
                .or_else(|| item.get("id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                && !ids.iter().any(|existing: &String| existing == id)
            {
                ids.push(id.to_owned());
            }
        }
    }
    (ids, current)
}

pub(super) fn extract_acp_effort_options(val: &Value) -> (bool, Vec<String>) {
    let Some(arr) = val.get("configOptions").and_then(Value::as_array) else {
        return (false, Vec::new());
    };
    for opt in arr {
        let id = opt
            .get("id")
            .or_else(|| opt.get("configId"))
            .and_then(Value::as_str);
        if id == Some("reasoning_effort") {
            let mut values = Vec::new();
            if let Some(options) = opt.get("options").and_then(Value::as_array) {
                for item in options {
                    if let Some(v) = item.get("value").and_then(Value::as_str) {
                        values.push(v.to_owned());
                    }
                }
            }
            return (true, values);
        }
    }
    (false, Vec::new())
}

pub(super) fn select_supported_acp_model(
    requested: &str,
    available_models: &[String],
    fallback_current: Option<&str>,
) -> String {
    let trimmed = requested.trim();
    // CodeBuddy's stand-in id asks for whichever model the CLI has selected: nothing to set.
    if trimmed == liftgate_types::provider::CODEBUDDY_DEFAULT_MODEL {
        return String::new();
    }
    if available_models.is_empty() {
        return trimmed.to_owned();
    }
    if let Some(exact) = available_models
        .iter()
        .find(|m| m.eq_ignore_ascii_case(trimmed))
    {
        return exact.clone();
    }
    let lower = trimmed.to_ascii_lowercase();
    let wants_fast = lower.contains("fast")
        || lower.contains("mini")
        || lower.contains("haiku")
        || lower.contains("flash")
        || lower.contains("luna")
        || lower.contains("hydrogen");
    if wants_fast
        && let Some(fast_m) = available_models
            .iter()
            .find(|m| m.to_ascii_lowercase().contains("fast"))
    {
        return fast_m.clone();
    }
    if let Some(cur) = fallback_current.filter(|s| {
        !s.trim().is_empty()
            && available_models
                .iter()
                .any(|m| m.eq_ignore_ascii_case(s.trim()))
    }) {
        return cur.trim().to_owned();
    }
    available_models
        .first()
        .cloned()
        .unwrap_or_else(|| trimmed.to_owned())
}

pub(super) fn select_supported_acp_effort(requested: &str, allowed: &[String]) -> String {
    if allowed.is_empty() || allowed.iter().any(|o| o.eq_ignore_ascii_case(requested)) {
        return requested.to_owned();
    }
    let fallback_order: &[&str] = match requested {
        "minimal" => &["low", "medium", "high"],
        "xhigh" => &["high", "medium", "low"],
        "low" => &["medium", "high"],
        _ => &["high", "medium", "low"],
    };
    for candidate in fallback_order {
        if let Some(found) = allowed.iter().find(|o| o.eq_ignore_ascii_case(candidate)) {
            return found.clone();
        }
    }
    allowed
        .first()
        .cloned()
        .unwrap_or_else(|| requested.to_owned())
}

fn select_permission_option_id(params: &Value, allow: bool) -> String {
    if let Some(options) = params.get("options").and_then(Value::as_array) {
        let target_kinds: &[&str] = if allow {
            &["allow_once", "allow_always"]
        } else {
            &["reject_once", "reject_always"]
        };
        for tk in target_kinds {
            if let Some(found) = options.iter().find_map(|opt| {
                let kind = opt.get("kind").and_then(Value::as_str)?;
                let id = opt.get("optionId").and_then(Value::as_str)?;
                kind.eq_ignore_ascii_case(tk).then(|| id.to_owned())
            }) {
                return found;
            }
        }
        let target_keywords: &[&str] = if allow {
            &["allow_once", "allow"]
        } else {
            &["reject_once", "reject", "deny"]
        };
        for kw in target_keywords {
            if let Some(found) = options.iter().find_map(|opt| {
                let id = opt.get("optionId").and_then(Value::as_str)?;
                (id.eq_ignore_ascii_case(kw) || id.to_ascii_lowercase().contains(kw))
                    .then(|| id.to_owned())
            }) {
                return found;
            }
        }
    }
    if allow {
        "allow_once".to_owned()
    } else {
        "reject_once".to_owned()
    }
}

async fn forward_acp_notification(
    method: &str,
    params: &Value,
    events_tx: &mpsc::Sender<Result<StatefulStreamEvent, StatefulRpcError>>,
) {
    if !matches!(
        method,
        "session/update"
            | "x.ai/session/update"
            | "_x.ai/session/update"
            | "x.ai/session_notification"
            | "_x.ai/session_notification"
    ) {
        return;
    }
    let Some(upd) = params.get("update") else {
        return;
    };
    let kind = upd
        .get("sessionUpdate")
        .and_then(Value::as_str)
        .unwrap_or("");
    match kind {
        "agent_message_chunk" => {
            if let Some(t) = upd
                .get("content")
                .and_then(|c| c.get("text"))
                .and_then(Value::as_str)
                && !t.is_empty()
            {
                let _ = events_tx
                    .send(Ok(StatefulStreamEvent::TextDelta(t.to_owned())))
                    .await;
            }
        }
        "agent_thought_chunk" => {
            if let Some(t) = upd
                .get("content")
                .and_then(|c| c.get("text"))
                .and_then(Value::as_str)
                && !t.is_empty()
            {
                let _ = events_tx
                    .send(Ok(StatefulStreamEvent::ReasoningDelta(t.to_owned())))
                    .await;
            }
        }
        "usage_update" => {
            let u_src = upd.get("usage").unwrap_or(upd);
            if let Some(usage) = parse_acp_usage(u_src) {
                let _ = events_tx.send(Ok(StatefulStreamEvent::Usage(usage))).await;
            }
            // CodeBuddy: the credits the request spent.
            if let Some((request_id, credits_milli)) =
                crate::codebuddy::parse_credit_update(upd, params)
            {
                let _ = events_tx
                    .send(Ok(StatefulStreamEvent::Credits {
                        request_id,
                        credits_milli,
                    }))
                    .await;
            }
        }
        // Grok fills in `kind: fetch` / `variant: WebFetch` only on a later `tool_call_update`.
        "tool_call" | "tool_call_update" => {
            if let Some(activity) = grok_hosted_web_activity(upd) {
                let _ = events_tx
                    .send(Ok(StatefulStreamEvent::HostedWeb(activity)))
                    .await;
            }
        }
        // `grok agent stdio`: one `response_completed` per model call, with Messages-style usage
        // (`input_tokens` already excludes cache reads and cache creation).
        "response_completed" => {
            if let Some(usage) = upd.get("usage").and_then(parse_response_usage) {
                let _ = events_tx.send(Ok(StatefulStreamEvent::Usage(usage))).await;
            }
        }
        _ => {}
    }
}

pub(super) async fn pump_pi_turn_stream<F, Fut>(
    peer: &StdioRpcPeer,
    custom_names: &HashSet<String>,
    events_tx: &mpsc::Sender<Result<StatefulStreamEvent, StatefulRpcError>>,
    on_tool_call: &mut F,
) -> Result<DialectTurnOutcome, StatefulRpcError>
where
    F: FnMut(String, Value) -> Fut + Send,
    Fut: Future<Output = DynamicToolDisposition> + Send,
{
    let mut suspended_calls: Vec<PendingRpcToolCall> = Vec::new();
    let mut pending_error: Option<StatefulRpcError> = None;
    let mut last_stop_reason = "end_turn".to_owned();

    loop {
        let maybe_msg = if suspended_calls.is_empty() {
            peer.next_inbound().await
        } else if let Some(immediate) = peer.try_next_inbound().await {
            Some(immediate)
        } else {
            let settle = tokio::time::sleep(Duration::from_millis(PARALLEL_TOOL_CALL_SETTLE_MS));
            tokio::pin!(settle);
            tokio::select! {
                biased;
                m = peer.next_inbound() => m,
                () = &mut settle => None,
            }
        };

        let Some(msg) = maybe_msg else {
            if !suspended_calls.is_empty() && !peer.is_closed() {
                let _ = events_tx
                    .send(Ok(StatefulStreamEvent::Completed {
                        stop_reason: "tool_use".to_owned(),
                    }))
                    .await;
                return Ok(DialectTurnOutcome::SuspendedPiTools {
                    pending: suspended_calls,
                });
            }
            if let Some(err) = pending_error.take() {
                return Err(err);
            }
            return Err(StatefulRpcError::ChannelClosed);
        };

        match msg.method.as_str() {
            "message_update" => {
                if let Some(ev) = msg.params.get("assistantMessageEvent") {
                    match ev.get("type").and_then(Value::as_str) {
                        Some("text_delta") => {
                            if let Some(delta) = ev.get("delta").and_then(Value::as_str)
                                && !delta.is_empty()
                            {
                                let _ = events_tx
                                    .send(Ok(StatefulStreamEvent::TextDelta(delta.to_owned())))
                                    .await;
                            }
                        }
                        Some("thinking_delta") => {
                            if let Some(delta) = ev.get("delta").and_then(Value::as_str)
                                && !delta.is_empty()
                            {
                                let _ = events_tx
                                    .send(Ok(StatefulStreamEvent::ReasoningDelta(delta.to_owned())))
                                    .await;
                            }
                        }
                        _ => {}
                    }
                }
            }
            "message_end" => {
                if let Some(message) = msg.params.get("message")
                    && message.get("role").and_then(Value::as_str) == Some("assistant")
                {
                    if let Some(usage) = message.get("usage").and_then(parse_pi_usage) {
                        let _ = events_tx.send(Ok(StatefulStreamEvent::Usage(usage))).await;
                    }
                    match message.get("stopReason").and_then(Value::as_str) {
                        Some("length") => {
                            last_stop_reason = "max_tokens".to_owned();
                        }
                        Some("error") => {
                            let err_text = message
                                .get("errorMessage")
                                .and_then(Value::as_str)
                                .unwrap_or("pi upstream provider turn failed");
                            pending_error =
                                Some(crate::stdio_rpc::classify_pi_error_text(err_text));
                        }
                        _ => {
                            last_stop_reason = "end_turn".to_owned();
                        }
                    }
                }
            }
            "extension_ui_request" => {
                let ui_id = msg
                    .id
                    .as_ref()
                    .and_then(Value::as_str)
                    .or_else(|| msg.params.get("id").and_then(Value::as_str))
                    .unwrap_or("")
                    .to_owned();
                let ui_method = msg.params.get("method").and_then(Value::as_str);
                let ui_title = msg.params.get("title").and_then(Value::as_str);

                if ui_method == Some("input")
                    && ui_title == Some(liftgate_pi_catalog::PI_RPC_TOOL_CALL_UI_TITLE)
                    && !ui_id.is_empty()
                {
                    let raw_payload = msg
                        .params
                        .get("placeholder")
                        .and_then(Value::as_str)
                        .unwrap_or("{}");
                    let parsed =
                        serde_json::from_str::<Value>(raw_payload).unwrap_or_else(|_| json!({}));
                    let call_id = parsed
                        .get("callId")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&ui_id)
                        .to_owned();
                    let tool_name = parsed
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let args_val = parsed
                        .get("arguments")
                        .cloned()
                        .unwrap_or_else(|| json!({}));

                    match on_tool_call(tool_name.clone(), args_val.clone()).await {
                        DynamicToolDisposition::LocalReply { text, is_error } => {
                            let reply = json!({
                                "output": text,
                                "is_error": is_error,
                                "images": [],
                            })
                            .to_string();
                            let _ = peer.send_pi_ui_response(&ui_id, Some(&reply), false).await;
                        }
                        DynamicToolDisposition::SuspendToClient => {
                            let is_custom = custom_names.contains(&tool_name);
                            let args_json = serialize_tool_arguments(&args_val, is_custom);
                            let _ = events_tx
                                .send(Ok(StatefulStreamEvent::ToolCall {
                                    id: call_id.clone(),
                                    name: tool_name.clone(),
                                    arguments_json: args_json,
                                    is_custom,
                                }))
                                .await;
                            suspended_calls.push(PendingRpcToolCall {
                                call_id,
                                req_id: Value::String(ui_id),
                                tool_name,
                            });
                        }
                    }
                    continue;
                }

                // Dismiss any unexpected blocking extension dialog so the RPC session cannot hang.
                if !ui_id.is_empty()
                    && matches!(ui_method, Some("select" | "confirm" | "input" | "editor"))
                {
                    let _ = peer.send_pi_ui_response(&ui_id, None, true).await;
                }
            }
            "agent_settled" => {
                if let Some(err) = pending_error.take() {
                    return Err(err);
                }
                let _ = events_tx
                    .send(Ok(StatefulStreamEvent::Completed {
                        stop_reason: last_stop_reason,
                    }))
                    .await;
                return Ok(DialectTurnOutcome::CompletedIdle);
            }
            _ => {}
        }
    }
}

fn parse_pi_usage(usage_val: &Value) -> Option<AcpUsage> {
    let obj = usage_val.as_object()?;
    let input = obj.get("input").and_then(Value::as_u64).unwrap_or(0);
    let output = obj.get("output").and_then(Value::as_u64).unwrap_or(0);
    let cache_read = obj.get("cacheRead").and_then(Value::as_u64).unwrap_or(0);
    let cache_write = obj.get("cacheWrite").and_then(Value::as_u64).unwrap_or(0);
    let reasoning = obj.get("reasoning").and_then(Value::as_u64).unwrap_or(0);
    if input == 0 && output == 0 && cache_read == 0 && cache_write == 0 && reasoning == 0 {
        return None;
    }
    Some(AcpUsage {
        total_tokens: input
            .saturating_add(cache_read)
            .saturating_add(cache_write)
            .saturating_add(output),
        input_tokens: input,
        output_tokens: output,
        thought_tokens: reasoning,
        cached_read_tokens: cache_read,
        cached_write_tokens: cache_write,
    })
}
