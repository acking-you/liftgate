use super::*;
use liftgate_provider_activity::{openai_web_report, project};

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
        } else if let Some(immediate) = peer.try_next_inbound() {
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
            peer.ensure_nothing_lost()?;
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
            "item/started" | "item/completed" => {
                if let Some(item) = msg.params.get("item")
                    && let Some(web) = openai_hosted_web_activity(item)
                {
                    let event = if msg.method == "item/completed" {
                        StatefulStreamEvent::HostedWeb(web, openai_web_report(item))
                    } else if !web.id().is_empty() {
                        StatefulStreamEvent::ProviderTool(web.telemetry(Report::Pending))
                    } else {
                        continue;
                    };
                    let _ = events_tx.send(Ok(event)).await;
                }
            }
            "thread/tokenUsage/updated" | "turn/tokenUsage/updated" => {
                // A rate-limit refresh can repeat the previous call's last snapshot.
                // Gate both counters on a fresh delta when totals are available.
                let token_usage = msg.params.get("tokenUsage");
                let last = token_usage
                    .and_then(|u| u.get("last"))
                    .and_then(parse_codex_token_usage);
                let current = token_usage
                    .and_then(|u| u.get("total"))
                    .and_then(parse_codex_token_usage);
                let delta = match current {
                    Some(total) => {
                        // A reset need not include a zero notification. When the new
                        // counter is the last sample itself, start a fresh baseline.
                        let reset =
                            total.total_tokens < usage_baseline.total_tokens && last == Some(total);
                        let delta = if reset {
                            (total.total_tokens > 0).then_some(total)
                        } else {
                            codex_usage_delta(total, *usage_baseline)
                        };
                        *usage_baseline = total;
                        delta
                    }
                    None => {
                        last.or_else(|| msg.params.get("usage").and_then(parse_codex_token_usage))
                    }
                };
                if let Some(delta) = delta {
                    let context = last
                        .filter(|u| u.total_prompt_tokens() > 0)
                        .unwrap_or(delta);
                    let _ = events_tx
                        .send(Ok(StatefulStreamEvent::CodexUsage { delta, context }))
                        .await;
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
    mut codebuddy: Option<&mut crate::codebuddy::McpTurn>,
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
            // If the notification stream closes first, still finish via
            // prompt_rx below so usage and any held text are accounted for.
            Some(msg) = peer.next_inbound() => {
                if let Some(req_id) = msg.id {
                    if let Some(tools) = codebuddy.as_deref_mut() {
                        // CodeBuddy's calls arrive only via the registered MCP
                        // endpoint. Its ACP peer may request permission for one.
                        let reply = if msg.method == "session/request_permission" {
                            tools.permission(&msg.params)
                        } else {
                            json!({"outcome":{"outcome":"cancelled"}})
                        };
                        peer.respond(req_id, &reply).await?;
                        continue;
                    }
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
                    let allowed = msg
                        .params
                        .get("toolCall")
                        .is_some_and(crate::grok::asks_for_client_tool);
                    let option_id = select_permission_option_id(&msg.params, allowed);
                    let _ = peer
                        .respond(
                            req_id,
                            &json!({ "outcome": { "outcome": "selected", "optionId": option_id } }),
                        )
                        .await;
                    continue;
                }
                forward_acp_notification(&msg.method, &msg.params, events_tx, codebuddy.as_deref_mut()).await;
            }
            res = &mut prompt_rx => {
                let prompt_res = res
                    .map_err(|_| StatefulRpcError::ChannelClosed)?
                    .map_err(acp_prompt_error)?;
                while let Some(msg) = peer.try_next_inbound() {
                    forward_acp_notification(&msg.method, &msg.params, events_tx, codebuddy.as_deref_mut()).await;
                }
                // A session that was ended for its unread messages answers like a finished turn.
                peer.ensure_nothing_lost()?;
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
                if let Some(tools) = codebuddy.as_deref_mut() {
                    let tail = tools.tail();
                    if !tail.is_empty() {
                        let _ = events_tx.send(Ok(StatefulStreamEvent::TextDelta(tail))).await;
                    }
                    if let Some(correction) = tools.correction(&stop_reason)? {
                        prompt_rx = peer.start_request("session/prompt", &correction).await?;
                        continue;
                    }
                }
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
    let raw_input = match usage_obj.get("inputTokens").and_then(Value::as_u64) {
        Some(n) => n,
        None if field("outputTokens") > 0 => 0,
        None => return None,
    };
    let cached_read = field("cachedInputTokens").min(raw_input);
    let output_tokens = field("outputTokens");
    Some(AcpUsage {
        total_tokens: raw_input.saturating_add(output_tokens),
        input_tokens: raw_input.saturating_sub(cached_read),
        output_tokens,
        thought_tokens: field("reasoningOutputTokens"),
        cached_read_tokens: cached_read,
        cached_write_tokens: 0,
        cache_creation: Default::default(),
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
        cache_creation: total.cache_creation.saturating_sub(baseline.cache_creation),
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
        cache_creation: usage_val
            .get("cache_creation")
            .and_then(|v| {
                serde_json::from_value::<liftgate_types::acp::CacheCreation>(v.clone()).ok()
            })
            .unwrap_or_default()
            .bounded(cached_write),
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
        .or_else(|| obj.get("cache_read_input_tokens"))
        .or_else(|| obj.get("prompt_cache_hit_tokens"))
        .or_else(|| obj.get("prompt_tokens_details")?.get("cached_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cached_write = obj
        .get("cacheCreationPromptTokens")
        .or_else(|| obj.get("cache_creation_prompt_tokens"))
        .or_else(|| obj.get("cacheCreationTokens"))
        .or_else(|| obj.get("cachedWriteTokens"))
        .or_else(|| obj.get("cache_creation_input_tokens"))
        .or_else(|| obj.get("prompt_cache_write_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let thought_tokens = obj
        .get("reasoningTokens")
        .or_else(|| obj.get("reasoning_tokens"))
        .or_else(|| obj.get("thoughtTokens"))
        .or_else(|| obj.get("completion_thinking_tokens"))
        .or_else(|| {
            obj.get("completion_tokens_details")?
                .get("reasoning_tokens")
        })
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
        cache_creation: usage_val
            .get("cache_creation")
            .and_then(|v| {
                serde_json::from_value::<liftgate_types::acp::CacheCreation>(v.clone()).ok()
            })
            .unwrap_or_default()
            .bounded(cached_write),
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

/// Reject retired Grok Build IDs before inference. Its former fast alias
/// can still be configured for session titles on an upgraded installation.
pub(super) fn select_acp_target(
    requested: &str,
    catalog: &liftgate_acp_catalog::Models,
    current: Option<&str>,
    codebuddy: bool,
) -> Result<String, StatefulRpcError> {
    if !codebuddy
        && !requested.trim().is_empty()
        && !catalog.models.is_empty()
        && catalog.get(requested).is_none()
    {
        if requested.eq_ignore_ascii_case("grok-4.7-build-fast")
            && let Some(standard) = catalog.get("grok-4.7")
        {
            return Ok(standard.id.clone());
        }
        return Err(StatefulRpcError::Upstream {
            kind: crate::stdio_rpc::UpstreamFailure::ModelUnavailable,
            message: "The ACP model is no longer listed. Refresh the provider catalog.".to_owned(),
            refusal: None,
        });
    }
    Ok(select_supported_acp_model(requested, catalog, current))
}

/// The empty request is a read-only model probe. Leave the CLI's selection alone.
pub(super) fn select_supported_acp_model(
    requested: &str,
    catalog: &liftgate_acp_catalog::Models,
    fallback_current: Option<&str>,
) -> String {
    let trimmed = requested.trim();
    // CodeBuddy's stand-in id asks for whichever model the CLI has selected: nothing to set.
    if trimmed.is_empty() || trimmed == liftgate_types::provider::CODEBUDDY_DEFAULT_MODEL {
        return String::new();
    }
    if catalog.models.is_empty() {
        return trimmed.to_owned();
    }
    if let Some(exact) = catalog.get(trimmed) {
        return exact.id.clone();
    }
    let lower = trimmed.to_ascii_lowercase();
    let wants_fast = lower.contains("fast")
        || lower.contains("mini")
        || lower.contains("haiku")
        || lower.contains("flash")
        || lower.contains("luna")
        || lower.contains("hydrogen");
    if wants_fast
        && let Some(fast_m) = catalog
            .models
            .iter()
            .find(|m| m.id.to_ascii_lowercase().contains("fast"))
    {
        return fast_m.id.clone();
    }
    if let Some(cur) = fallback_current.filter(|s| !s.trim().is_empty() && catalog.get(s).is_some())
    {
        return cur.trim().to_owned();
    }
    catalog
        .models
        .first()
        .map(|model| model.id.clone())
        .unwrap_or_else(|| trimmed.to_owned())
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
    codebuddy: Option<&mut crate::codebuddy::McpTurn>,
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
                let text = codebuddy.map_or_else(|| t.to_owned(), |tools| tools.text(t));
                if !text.is_empty() {
                    let _ = events_tx
                        .send(Ok(StatefulStreamEvent::TextDelta(text)))
                        .await;
                }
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
            let u_src = crate::codebuddy::usage_payload(upd);
            if let Some(usage) = parse_acp_usage(u_src) {
                // CodeBuddy may report one model call more than once: keep its latest snapshot.
                let event = match crate::codebuddy::usage_message_id(upd, params) {
                    Some(call_id) => StatefulStreamEvent::CallUsage { call_id, usage },
                    None => StatefulStreamEvent::Usage(usage),
                };
                let _ = events_tx.send(Ok(event)).await;
            }
            // CodeBuddy: the credits one model call spent.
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
            if let Some(tools) = codebuddy
                && kind == "tool_call"
                && upd.get("title").and_then(Value::as_str) != Some("WaitForMcpServers")
            {
                tools.called();
            }
            let report = Report::from_status(
                upd.get("status")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
                upd.get("rawOutput")
                    .and_then(project)
                    .or_else(|| upd.get("content").and_then(project)),
            );
            let event = if let Some(web) = grok_hosted_web_activity(upd) {
                Some(StatefulStreamEvent::HostedWeb(web, report))
            } else if let Some(id) = upd.get("toolCallId").and_then(Value::as_str)
                && !id.is_empty()
                && report != Report::Pending
            {
                // A result may carry just the id, after the original web invocation.
                Some(StatefulStreamEvent::ProviderTool(Activity::update(
                    id, report,
                )))
            } else {
                None
            };
            if let Some(event) = event {
                let _ = events_tx.send(Ok(event)).await;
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
