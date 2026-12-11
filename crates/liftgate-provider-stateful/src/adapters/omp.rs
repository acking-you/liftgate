//! `omp --mode rpc` sessions: opening one, running a turn, and resuming native RPC host tool calls.
//!
//! Unlike `pi --mode rpc`, Oh My Pi speaks native RPC host tools (`set_host_tools`,
//! `host_tool_call`, `host_tool_result`), while Liftgate's lightweight bridge extension
//! ([`liftgate_omp_catalog::LIFTGATE_OMP_RPC_BRIDGE_MJS`]) applies the caller's system prompt via
//! `before_agent_start` and stops idle cache-warming timers.

use liftgate_omp_catalog::{
    OMP_RPC_SYNC_ACK_KEY, OMP_RPC_SYNC_COMMAND, OmpRpcModelDescriptor, routable_models,
    select_omp_rpc_model,
};

use super::*;
use crate::omp::{classify_omp_error, classify_omp_prompt_error, omp_protocol_error};
use crate::stdio_rpc::{RpcInboundMessage, UpstreamFailure};

/// The token `/lg_sync` requires, and the nonce of the next sync.
#[derive(Clone)]
pub struct OmpSync {
    token: String,
    next_nonce: u64,
}

impl OmpSync {
    #[must_use]
    pub fn new(token: String) -> Self {
        Self {
            token,
            next_nonce: 1,
        }
    }
}

impl std::fmt::Debug for OmpSync {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OmpSync")
            .field("next_nonce", &self.next_nonce)
            .finish_non_exhaustive()
    }
}

/// Opens a session on a newly spawned `omp --mode rpc`: selects the requested model, confirms
/// `/lg_sync` is loaded, registers the caller's tools natively via `set_host_tools` (pinned to
/// `loadMode: "essential"`), and syncs the session's system prompt.
pub(super) async fn start_omp_session(
    peer: &StdioRpcPeer,
    input: &StatefulTurnInput,
    sync_token: &str,
) -> Result<DialectSessionHandle, StatefulRpcError> {
    let listed = peer.pi_command("get_available_models", &json!({})).await?;
    let available = routable_models(
        listed
            .get("models")
            .cloned()
            .map(serde_json::from_value::<Vec<OmpRpcModelDescriptor>>)
            .transpose()?
            .unwrap_or_default(),
    );
    let state = peer.pi_command("get_state", &json!({})).await?;
    let current = state
        .get("model")
        .and_then(|m| Some((m.get("provider")?.as_str()?, m.get("id")?.as_str()?)));
    let selected = select_omp_rpc_model(&input.model, &available)
        .or_else(|| {
            let (provider, id) = current?;
            available
                .iter()
                .find(|m| m.provider == provider && m.id == id)
        })
        .or_else(|| available.first())
        .cloned()
        .ok_or_else(|| StatefulRpcError::Upstream {
            kind: UpstreamFailure::AuthRequired,
            message: "omp is signed in to no provider".to_owned(),
            refusal: None,
        })?;

    peer.pi_command(
        "set_model",
        &json!({ "provider": selected.provider, "modelId": selected.id }),
    )
    .await?;
    if let Some(effort) = input.effort {
        set_thinking_level(peer, effort).await;
    }
    ensure_bridge_loaded(peer).await?;

    let tools = host_tool_definitions(&input.dynamic_tools);
    let synced_tools = tools_hash(&tools);
    peer.pi_command("set_host_tools", &json!({ "tools": tools }))
        .await?;

    let mut sync = OmpSync::new(sync_token.to_owned());
    let system = input
        .system_instructions
        .as_deref()
        .map(str::trim)
        .unwrap_or_default();
    if !system.is_empty() {
        lg_sync(peer, &mut sync, json!({ "systemPrompt": system })).await?;
    }

    let session_id = state
        .get("sessionId")
        .and_then(Value::as_str)
        .unwrap_or("omp")
        .to_owned();
    Ok(DialectSessionHandle::OmpRpc {
        session_id,
        active_provider: selected.provider,
        active_model: selected.id,
        available_models: available,
        sync,
        synced_system: !system.is_empty(),
        synced_tools,
        active_prompt_id: None,
    })
}

/// Runs one user turn on an open `omp --mode rpc` session.
#[expect(
    clippy::too_many_arguments,
    reason = "one turn's inputs, passed through from the dialect dispatch"
)]
pub(super) async fn run_omp_turn<F, Fut>(
    peer: &StdioRpcPeer,
    handle: &mut DialectSessionHandle,
    custom_tool_names: &HashSet<String>,
    model: &str,
    effort: Option<ReasoningEffort>,
    first_turn_system_fallback: Option<&str>,
    prompt_text: &str,
    images: &[StatefulInputImage],
    events_tx: &mpsc::Sender<Result<StatefulStreamEvent, StatefulRpcError>>,
    on_tool_call: &mut F,
) -> Result<DialectTurnOutcome, StatefulRpcError>
where
    F: FnMut(String, Value) -> Fut + Send,
    Fut: Future<Output = DynamicToolDisposition> + Send,
{
    let DialectSessionHandle::OmpRpc {
        active_provider,
        active_model,
        available_models,
        sync,
        synced_system,
        active_prompt_id,
        ..
    } = handle
    else {
        return Err(omp_protocol_error("not an omp session"));
    };

    if let Some(target) = select_omp_rpc_model(model, available_models)
        && (target.provider != *active_provider || target.id != *active_model)
    {
        peer.pi_command(
            "set_model",
            &json!({ "provider": target.provider, "modelId": target.id }),
        )
        .await?;
        active_provider.clone_from(&target.provider);
        active_model.clone_from(&target.id);
    }
    if let Some(effort) = effort {
        set_thinking_level(peer, effort).await;
    }
    if !*synced_system
        && let Some(system) = first_turn_system_fallback
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        lg_sync(peer, sync, json!({ "systemPrompt": system })).await?;
        *synced_system = true;
    }

    let mut prompt = serde_json::Map::new();
    prompt.insert(
        "message".to_owned(),
        Value::String(escape_extension_command(prompt_text)),
    );
    if !images.is_empty() {
        let images: Vec<Value> = images
            .iter()
            .map(|img| json!({ "type": "image", "data": img.data, "mimeType": img.media_type }))
            .collect();
        prompt.insert("images".to_owned(), Value::Array(images));
    }
    let (prompt_id, accepted) = peer
        .pi_command_with_id("prompt", &Value::Object(prompt))
        .await?;
    if accepted.get("agentInvoked").and_then(Value::as_bool) == Some(false) {
        let _ = peer.pi_command("abort", &json!({})).await;
        return Err(omp_protocol_error(
            "omp handled the prompt locally instead of invoking the model",
        ));
    }
    *active_prompt_id = Some(prompt_id.clone());
    let outcome = pump_omp_turn(
        peer,
        Some(prompt_id.as_str()),
        Vec::new(),
        custom_tool_names,
        events_tx,
        on_tool_call,
    )
    .await;
    if matches!(outcome, Ok(DialectTurnOutcome::CompletedIdle) | Err(_)) {
        *active_prompt_id = None;
    }
    outcome
}

/// Delivers resumed tool outputs via `host_tool_result` frames and pumps the rest of the turn.
#[expect(
    clippy::too_many_arguments,
    reason = "one resumed step's inputs, passed through from the dialect dispatch"
)]
pub(super) async fn resume_omp_tools<F, Fut>(
    peer: &StdioRpcPeer,
    handle: &mut DialectSessionHandle,
    pending: Vec<PendingRpcToolCall>,
    tool_outputs: &[ResumedToolOutput],
    trailing_user_note: Option<&str>,
    dynamic_tools: &[StatefulClientToolSpec],
    custom_tool_names: &HashSet<String>,
    events_tx: &mpsc::Sender<Result<StatefulStreamEvent, StatefulRpcError>>,
    on_tool_call: &mut F,
) -> Result<DialectTurnOutcome, StatefulRpcError>
where
    F: FnMut(String, Value) -> Fut + Send,
    Fut: Future<Output = DynamicToolDisposition> + Send,
{
    let DialectSessionHandle::OmpRpc {
        synced_tools,
        active_prompt_id,
        ..
    } = handle
    else {
        return Err(omp_protocol_error("not an omp session"));
    };
    let tools = host_tool_definitions(dynamic_tools);
    let hash = tools_hash(&tools);
    if hash != *synced_tools {
        peer.pi_command("set_host_tools", &json!({ "tools": tools }))
            .await?;
        *synced_tools = hash;
    }

    let last = pending.len().saturating_sub(1);
    for (idx, call) in pending.into_iter().enumerate() {
        let (mut output, is_error, images) =
            match find_matching_tool_output(tool_outputs, &call.call_id) {
                Some(out) => (out.output.clone(), out.is_error, out.images.clone()),
                None => (
                    format!("Tool call `{}` was not executed by caller.", call.tool_name),
                    true,
                    Vec::new(),
                ),
            };
        if idx == last
            && let Some(note) = trailing_user_note.map(str::trim).filter(|s| !s.is_empty())
        {
            if !output.is_empty() {
                output.push_str("\n\n");
            }
            output.push_str("[User follow-up]: ");
            output.push_str(note);
        }
        let Some(host_req_id) = call.req_id.as_str() else {
            return Err(omp_protocol_error(
                "a suspended omp host tool call has no frame id",
            ));
        };
        send_host_tool_result(peer, host_req_id, &output, is_error, &images).await?;
    }
    let expected = active_prompt_id.clone();
    let outcome = pump_omp_turn(
        peer,
        expected.as_deref(),
        Vec::new(),
        custom_tool_names,
        events_tx,
        on_tool_call,
    )
    .await;
    if matches!(outcome, Ok(DialectTurnOutcome::CompletedIdle) | Err(_)) {
        *active_prompt_id = None;
    }
    outcome
}

/// Fails every suspended `host_tool_call` and aborts the active run when the caller abandons it.
pub(super) async fn abandon_omp_tools(peer: &StdioRpcPeer, pending: Vec<PendingRpcToolCall>) {
    for call in pending {
        if let Some(host_req_id) = call.req_id.as_str() {
            let _ = send_host_tool_result(peer, host_req_id, "Tool execution cancelled", true, &[])
                .await;
        }
    }
    let _ = peer.pi_command("abort", &json!({})).await;
}

async fn send_host_tool_result(
    peer: &StdioRpcPeer,
    host_req_id: &str,
    output: &str,
    is_error: bool,
    images: &[StatefulInputImage],
) -> Result<(), StatefulRpcError> {
    let mut content: Vec<Value> = Vec::with_capacity(images.len().saturating_add(1));
    if !output.is_empty() || images.is_empty() {
        content.push(json!({ "type": "text", "text": output }));
    }
    for image in images {
        content.push(json!({
            "type": "image",
            "data": image.data,
            "mimeType": image.media_type,
        }));
    }
    peer.send_omp_host_tool_result(host_req_id, content, is_error)
        .await
}

async fn pump_omp_turn<F, Fut>(
    peer: &StdioRpcPeer,
    expected_prompt_id: Option<&str>,
    backlog: Vec<RpcInboundMessage>,
    custom_names: &HashSet<String>,
    events_tx: &mpsc::Sender<Result<StatefulStreamEvent, StatefulRpcError>>,
    on_tool_call: &mut F,
) -> Result<DialectTurnOutcome, StatefulRpcError>
where
    F: FnMut(String, Value) -> Fut + Send,
    Fut: Future<Output = DynamicToolDisposition> + Send,
{
    let mut suspended: Vec<PendingRpcToolCall> = Vec::new();
    let mut failure: Option<StatefulRpcError> = None;
    let mut stop_reason = "end_turn";
    let mut awaiting_settle = false;
    let mut backlog = backlog.into_iter();

    loop {
        let next = if let Some(read_earlier) = backlog.next() {
            Some(read_earlier)
        } else if suspended.is_empty() {
            peer.next_inbound().await
        } else if let Some(queued) = peer.try_next_inbound().await {
            Some(queued)
        } else {
            let settle = tokio::time::sleep(Duration::from_millis(PARALLEL_TOOL_CALL_SETTLE_MS));
            tokio::pin!(settle);
            tokio::select! {
                biased;
                msg = peer.next_inbound() => msg,
                () = &mut settle => None,
            }
        };
        let Some(msg) = next else {
            if !suspended.is_empty() && !peer.is_closed() {
                let _ = events_tx
                    .send(Ok(StatefulStreamEvent::Completed {
                        stop_reason: "tool_use".to_owned(),
                    }))
                    .await;
                return Ok(DialectTurnOutcome::SuspendedOmpTools { pending: suspended });
            }
            return Err(failure.unwrap_or(StatefulRpcError::ChannelClosed));
        };

        match msg.method.as_str() {
            "message_update" => {
                let Some(update) = msg.params.get("assistantMessageEvent") else {
                    continue;
                };
                let delta = update
                    .get("delta")
                    .and_then(Value::as_str)
                    .filter(|d| !d.is_empty());
                let event = match (update.get("type").and_then(Value::as_str), delta) {
                    (Some("text_delta"), Some(d)) => StatefulStreamEvent::TextDelta(d.to_owned()),
                    (Some("thinking_delta"), Some(d)) => {
                        StatefulStreamEvent::ReasoningDelta(d.to_owned())
                    }
                    _ => continue,
                };
                let _ = events_tx.send(Ok(event)).await;
            }
            "message_end" => {
                let Some(message) = msg
                    .params
                    .get("message")
                    .filter(|m| m.get("role").and_then(Value::as_str) == Some("assistant"))
                else {
                    continue;
                };
                if let Some(usage) = message.get("usage").and_then(parse_omp_usage) {
                    let _ = events_tx.send(Ok(StatefulStreamEvent::Usage(usage))).await;
                }
                match message.get("stopReason").and_then(Value::as_str) {
                    Some("error") => {
                        let text = message
                            .get("errorMessage")
                            .and_then(Value::as_str)
                            .unwrap_or("the provider failed the turn");
                        failure = Some(classify_omp_error(text, None));
                    }
                    Some("length") => {
                        failure = None;
                        stop_reason = "max_tokens";
                    }
                    _ => {
                        failure = None;
                        stop_reason = "end_turn";
                    }
                }
            }
            "auto_retry_start" => {
                peer.pi_command("abort_retry", &json!({})).await?;
            }
            "auto_compaction_end" | "manual_compaction_end" | "compaction_end" => {
                if let Some(usage) = msg
                    .params
                    .get("result")
                    .and_then(|result| result.get("usage"))
                    .and_then(parse_omp_usage)
                {
                    let _ = events_tx.send(Ok(StatefulStreamEvent::Usage(usage))).await;
                }
            }
            "host_tool_call" => {
                let host_req_id = msg
                    .params
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                if host_req_id.is_empty() {
                    continue;
                }
                let call_id = msg
                    .params
                    .get("toolCallId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&host_req_id)
                    .to_owned();
                let tool_name = msg
                    .params
                    .get("toolName")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let arguments = msg
                    .params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));

                match on_tool_call(tool_name.clone(), arguments.clone()).await {
                    DynamicToolDisposition::LocalReply { text, is_error } => {
                        send_host_tool_result(peer, &host_req_id, &text, is_error, &[]).await?;
                    }
                    DynamicToolDisposition::SuspendToClient => {
                        let is_custom = custom_names.contains(&tool_name);
                        let _ = events_tx
                            .send(Ok(StatefulStreamEvent::ToolCall {
                                id: call_id.clone(),
                                name: tool_name.clone(),
                                arguments_json: serialize_tool_arguments(&arguments, is_custom),
                                is_custom,
                            }))
                            .await;
                        suspended.push(PendingRpcToolCall {
                            call_id,
                            req_id: Value::String(host_req_id),
                            tool_name,
                        });
                    }
                }
            }
            "host_tool_cancel" => {
                if let Some(target_id) = msg.params.get("targetId").and_then(Value::as_str) {
                    suspended.retain(|item| item.req_id.as_str() != Some(target_id));
                }
            }
            "extension_ui_request" => {
                let ui_id = msg
                    .params
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let method = msg.params.get("method").and_then(Value::as_str);
                if !ui_id.is_empty()
                    && matches!(
                        method,
                        Some("select" | "confirm" | "input" | "editor" | "ask")
                    )
                {
                    peer.send_pi_ui_response(ui_id, None).await?;
                }
            }
            "prompt_result" => {
                let res_id = msg.params.get("id").and_then(Value::as_str);
                if let (Some(expected), Some(actual)) = (expected_prompt_id, res_id)
                    && actual != expected
                {
                    continue;
                }
                if msg.params.get("agentInvoked").and_then(Value::as_bool) == Some(false) {
                    continue;
                }
                let status = msg.params.get("status").and_then(Value::as_str);
                if status == Some("error") && failure.is_none() {
                    failure = Some(classify_omp_prompt_error(msg.params.get("error")));
                }
                let settled = msg
                    .params
                    .get("sessionSettled")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                if settled {
                    if let Some(err) = failure.take() {
                        return Err(err);
                    }
                    let _ = events_tx
                        .send(Ok(StatefulStreamEvent::Completed {
                            stop_reason: stop_reason.to_owned(),
                        }))
                        .await;
                    return Ok(DialectTurnOutcome::CompletedIdle);
                }
                awaiting_settle = true;
            }
            "session_settled" | "agent_settled"
                if awaiting_settle || msg.method == "agent_settled" =>
            {
                if let Some(err) = failure.take() {
                    return Err(err);
                }
                let _ = events_tx
                    .send(Ok(StatefulStreamEvent::Completed {
                        stop_reason: stop_reason.to_owned(),
                    }))
                    .await;
                return Ok(DialectTurnOutcome::CompletedIdle);
            }
            _ => {}
        }
    }
}

async fn lg_sync(
    peer: &StdioRpcPeer,
    sync: &mut OmpSync,
    mut fields: Value,
) -> Result<Vec<RpcInboundMessage>, StatefulRpcError> {
    let nonce = sync.next_nonce;
    sync.next_nonce = sync.next_nonce.saturating_add(1);
    if let Some(obj) = fields.as_object_mut() {
        obj.insert("token".to_owned(), Value::String(sync.token.clone()));
        obj.insert("nonce".to_owned(), Value::from(nonce));
    }
    let message = format!("/{OMP_RPC_SYNC_COMMAND} {fields}");
    let (sync_id, accepted) = peer
        .pi_command_with_id("prompt", &json!({ "message": message }))
        .await?;
    if accepted.get("agentInvoked").and_then(Value::as_bool) == Some(true) {
        let _ = peer.pi_command("abort", &json!({})).await;
        return Err(omp_protocol_error(
            "omp ran `/lg_sync` as a model prompt: Liftgate's bridge extension is not loaded",
        ));
    }

    let mut others = Vec::new();
    let mut ack_ok = false;
    let mut sync_settled = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if ack_ok && sync_settled {
            return Ok(others);
        }
        let next = if let Some(msg) = peer.try_next_inbound().await {
            Some(msg)
        } else {
            tokio::time::timeout_at(deadline, peer.next_inbound())
                .await
                .ok()
                .flatten()
        };
        let Some(msg) = next else {
            break;
        };
        if msg.method == "prompt_result"
            && msg.params.get("id").and_then(Value::as_str) == Some(sync_id.as_str())
        {
            sync_settled = true;
            continue;
        }
        let Some(ack) = sync_ack(&msg) else {
            others.push(msg);
            continue;
        };
        if ack.get(OMP_RPC_SYNC_ACK_KEY).and_then(Value::as_u64) != Some(nonce) {
            continue;
        }
        if ack.get("ok").and_then(Value::as_bool) == Some(true) {
            ack_ok = true;
            continue;
        }
        let why = ack
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("unknown error");
        return Err(omp_protocol_error(&format!(
            "Liftgate's OMP bridge extension could not apply `/lg_sync`: {why}"
        )));
    }
    if ack_ok {
        return Ok(others);
    }
    Err(omp_protocol_error(
        "Liftgate's OMP bridge extension did not acknowledge `/lg_sync`",
    ))
}

fn sync_ack(msg: &RpcInboundMessage) -> Option<Value> {
    if msg.method != "extension_ui_request"
        || msg.params.get("method").and_then(Value::as_str) != Some("notify")
    {
        return None;
    }
    let text = msg.params.get("message").and_then(Value::as_str)?;
    serde_json::from_str::<Value>(text)
        .ok()
        .filter(|v| v.get(OMP_RPC_SYNC_ACK_KEY).is_some())
}

async fn ensure_bridge_loaded(peer: &StdioRpcPeer) -> Result<(), StatefulRpcError> {
    let listed = peer
        .pi_command("get_available_commands", &json!({}))
        .await?;
    let loaded = listed
        .get("commands")
        .and_then(Value::as_array)
        .is_some_and(|commands| {
            commands
                .iter()
                .any(|c| c.get("name").and_then(Value::as_str) == Some(OMP_RPC_SYNC_COMMAND))
        });
    if loaded {
        Ok(())
    } else {
        Err(omp_protocol_error(
            "omp did not load Liftgate's bridge extension (`/lg_sync` is missing)",
        ))
    }
}

fn host_tool_definitions(tools: &[StatefulClientToolSpec]) -> Vec<Value> {
    tools
        .iter()
        .map(|t| {
            let parameters = if t.input_schema.is_object() {
                t.input_schema.clone()
            } else {
                json!({ "type": "object", "properties": {} })
            };
            json!({
                "name": t.name,
                "label": t.name,
                "description": t.description,
                "parameters": parameters,
                "loadMode": "essential",
            })
        })
        .collect()
}

fn tools_hash(tools: &[Value]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for tool in tools {
        tool.to_string().hash(&mut hasher);
    }
    hasher.finish()
}

async fn set_thinking_level(peer: &StdioRpcPeer, effort: ReasoningEffort) {
    let _ = peer
        .pi_command(
            "set_thinking_level",
            &json!({ "level": effort.as_suffix() }),
        )
        .await;
}

fn escape_extension_command(prompt: &str) -> String {
    let command = prompt
        .strip_prefix('/')
        .and_then(|rest| rest.strip_prefix(OMP_RPC_SYNC_COMMAND))
        .is_some_and(|after| after.is_empty() || after.starts_with(char::is_whitespace));
    if command {
        format!(" {prompt}")
    } else {
        prompt.to_owned()
    }
}

fn parse_omp_usage(usage: &Value) -> Option<AcpUsage> {
    let field = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
    let (input, output) = (field("input"), field("output"));
    let (cache_read, cache_write) = (field("cacheRead"), field("cacheWrite"));
    let total = usage
        .get("totalTokens")
        .or_else(|| usage.get("total"))
        .and_then(Value::as_u64)
        .unwrap_or_else(|| {
            input
                .saturating_add(output)
                .saturating_add(cache_read)
                .saturating_add(cache_write)
        });
    (total > 0).then(|| AcpUsage {
        total_tokens: total,
        input_tokens: input,
        output_tokens: output,
        thought_tokens: field("reasoning"),
        cached_read_tokens: cache_read,
        cached_write_tokens: cache_write,
    })
}
