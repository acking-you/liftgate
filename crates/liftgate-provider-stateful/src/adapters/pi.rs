//! `pi --mode rpc` sessions: opening one, running a turn, and resuming the tool calls the bridge
//! extension suspended.
//!
//! Pi has no tool protocol of its own for a client: the bridge extension
//! ([`liftgate_pi_catalog::LIFTGATE_PI_RPC_BRIDGE_MJS`]) registers the caller's tools, and running
//! one opens an `input` dialog the gateway answers once the caller ran it.

use liftgate_pi_catalog::{
    PI_RPC_SYNC_ACK_KEY, PI_RPC_SYNC_COMMAND, PI_RPC_TOOL_CALL_UI_TITLE, PiRpcModelDescriptor,
    routable_models, select_pi_rpc_model,
};

use super::*;
use crate::pi::{classify_pi_error, pi_protocol_error};
use crate::stdio_rpc::{RpcInboundMessage, UpstreamFailure};

/// The token `/lg_sync` requires, and the nonce of the next sync.
#[derive(Clone)]
pub struct PiSync {
    token: String,
    next_nonce: u64,
}

impl PiSync {
    #[must_use]
    pub const fn new(token: String) -> Self {
        Self {
            token,
            next_nonce: 1,
        }
    }
}

impl std::fmt::Debug for PiSync {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PiSync")
            .field("next_nonce", &self.next_nonce)
            .finish_non_exhaustive()
    }
}

/// Opens a session on a newly started `pi --mode rpc`: the model (the requested one, else the
/// one Pi has selected, else the first listed), the bridge confirmed loaded, and the session's
/// system prompt and tools handed over. Pi's own retries are stopped as each one starts (see
/// [`pump_pi_turn`]), never switched off: `set_auto_retry` saves the setting, which for an
/// instance in Pi's default directory is the user's own `settings.json`.
pub(super) async fn start_pi_session(
    peer: &StdioRpcPeer,
    input: &StatefulTurnInput,
    sync_token: &str,
) -> Result<DialectSessionHandle, StatefulRpcError> {
    let listed = peer.pi_command("get_available_models", &json!({})).await?;
    let available = routable_models(
        listed
            .get("models")
            .cloned()
            .map(serde_json::from_value::<Vec<PiRpcModelDescriptor>>)
            .transpose()?
            .unwrap_or_default(),
    );
    let state = peer.pi_command("get_state", &json!({})).await?;
    let current = state
        .get("model")
        .and_then(|m| Some((m.get("provider")?.as_str()?, m.get("id")?.as_str()?)));
    let selected = select_pi_rpc_model(&input.model, &available)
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
            message: "pi is signed in to no provider".to_owned(),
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

    let mut sync = PiSync::new(sync_token.to_owned());
    let system = input
        .system_instructions
        .as_deref()
        .map(str::trim)
        .unwrap_or_default();
    let tools = bridge_tools(&input.dynamic_tools);
    let synced_tools = tools_hash(&tools);
    lg_sync(
        peer,
        &mut sync,
        json!({ "systemPrompt": system, "tools": tools }),
    )
    .await?;

    let session_id = state
        .get("sessionId")
        .and_then(Value::as_str)
        .unwrap_or("pi")
        .to_owned();
    Ok(DialectSessionHandle::PiRpc {
        session_id,
        active_provider: selected.provider,
        active_model: selected.id,
        available_models: available,
        sync,
        synced_system: !system.is_empty(),
        synced_tools,
    })
}

/// Runs one user turn on an open session: the model switched when another listed one is asked
/// for, the system prompt handed over if the session opened without it, then the prompt.
#[expect(
    clippy::too_many_arguments,
    reason = "one turn's inputs, passed through from the dialect dispatch"
)]
pub(super) async fn run_pi_turn<F, Fut>(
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
    let DialectSessionHandle::PiRpc {
        active_provider,
        active_model,
        available_models,
        sync,
        synced_system,
        ..
    } = handle
    else {
        return Err(pi_protocol_error("not a pi session"));
    };
    // An id the session's providers do not list keeps the session's model.
    if let Some(target) = select_pi_rpc_model(model, available_models)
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
    let accepted = peer.pi_command("prompt", &Value::Object(prompt)).await?;
    if accepted.get("disposition").and_then(Value::as_str) != Some("started") {
        // Escaped above, a prompt is never a command: anything else is a protocol fault.
        let _ = peer.pi_command("abort", &json!({})).await;
        return Err(pi_protocol_error("pi did not start a run for the prompt"));
    }
    pump_pi_turn(peer, Vec::new(), custom_tool_names, events_tx, on_tool_call).await
}

/// Answers every suspended tool call with the caller's output (or says the caller did not run
/// it), the user's follow-up riding on the last one, and streams the rest of the turn. A tool
/// list that changed since the run started reaches the bridge first, so the run's next model
/// call (and the session's later turns, which the pool now matches by the new list) has it.
#[expect(
    clippy::too_many_arguments,
    reason = "one resumed step's inputs, passed through from the dialect dispatch"
)]
pub(super) async fn resume_pi_tools<F, Fut>(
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
    let DialectSessionHandle::PiRpc {
        sync, synced_tools, ..
    } = handle
    else {
        return Err(pi_protocol_error("not a pi session"));
    };
    let tools = bridge_tools(dynamic_tools);
    let hash = tools_hash(&tools);
    let backlog = if hash == *synced_tools {
        Vec::new()
    } else {
        let backlog = lg_sync(peer, sync, json!({ "tools": tools })).await?;
        *synced_tools = hash;
        backlog
    };
    let last = pending.len().saturating_sub(1);
    for (idx, call) in pending.into_iter().enumerate() {
        let (mut output, is_error, images) =
            match find_matching_tool_output(tool_outputs, &call.call_id) {
                Some(out) => {
                    let images: Vec<Value> = out
                        .images
                        .iter()
                        .map(|img| json!({ "media_type": img.media_type, "data": img.data }))
                        .collect();
                    (out.output.clone(), out.is_error, images)
                }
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
        let reply = json!({ "output": output, "is_error": is_error, "images": images }).to_string();
        let Some(ui_id) = call.req_id.as_str() else {
            return Err(pi_protocol_error(
                "a suspended pi tool call has no dialog id",
            ));
        };
        peer.send_pi_ui_response(ui_id, Some(&reply)).await?;
    }
    pump_pi_turn(peer, backlog, custom_tool_names, events_tx, on_tool_call).await
}

/// Leaves a turn whose tool calls the caller will not answer: each dialog cancelled (the tools
/// report an error to the model), then the run aborted.
pub(super) async fn abandon_pi_tools(peer: &StdioRpcPeer, pending: Vec<PendingRpcToolCall>) {
    for call in pending {
        if let Some(ui_id) = call.req_id.as_str() {
            let _ = peer.send_pi_ui_response(ui_id, None).await;
        }
    }
    let _ = peer.pi_command("abort", &json!({})).await;
}

/// Streams a run until Pi settles it or suspends it on the caller's tools. A retry Pi starts is
/// stopped during its backoff, before it sends anything, so a 429 comes back at once; an answer
/// after a failure is Pi recovering on its own (compacting after an overflow), and the failure no
/// longer stands.
async fn pump_pi_turn<F, Fut>(
    peer: &StdioRpcPeer,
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
    let mut backlog = backlog.into_iter();

    loop {
        let next = if let Some(read_earlier) = backlog.next() {
            Some(read_earlier)
        } else if suspended.is_empty() {
            peer.next_inbound().await
        } else if let Some(queued) = peer.try_next_inbound().await {
            Some(queued)
        } else {
            // Parallel calls arrive within a few milliseconds of each other: collect them before
            // handing the batch to the caller.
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
                return Ok(DialectTurnOutcome::SuspendedPiTools { pending: suspended });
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
                if let Some(usage) = message.get("usage").and_then(parse_pi_usage) {
                    let _ = events_tx.send(Ok(StatefulStreamEvent::Usage(usage))).await;
                }
                match message.get("stopReason").and_then(Value::as_str) {
                    Some("error") => {
                        let text = message
                            .get("errorMessage")
                            .and_then(Value::as_str)
                            .unwrap_or("the provider failed the turn");
                        failure = Some(classify_pi_error(text));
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
            "compaction_end" => {
                // Summarizing the history is one of the turn's model calls too.
                if let Some(usage) = msg
                    .params
                    .get("result")
                    .and_then(|result| result.get("usage"))
                    .and_then(parse_pi_usage)
                {
                    let _ = events_tx.send(Ok(StatefulStreamEvent::Usage(usage))).await;
                }
            }
            "extension_ui_request" => {
                let ui_id = msg
                    .params
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let method = msg.params.get("method").and_then(Value::as_str);
                let title = msg.params.get("title").and_then(Value::as_str);
                if method == Some("input")
                    && title == Some(PI_RPC_TOOL_CALL_UI_TITLE)
                    && !ui_id.is_empty()
                {
                    let call: Value = msg
                        .params
                        .get("placeholder")
                        .and_then(Value::as_str)
                        .and_then(|raw| serde_json::from_str(raw).ok())
                        .unwrap_or_else(|| json!({}));
                    let call_id = call
                        .get("callId")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&ui_id)
                        .to_owned();
                    let tool_name = call
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let arguments = call.get("arguments").cloned().unwrap_or_else(|| json!({}));
                    match on_tool_call(tool_name.clone(), arguments.clone()).await {
                        DynamicToolDisposition::LocalReply { text, is_error } => {
                            let reply =
                                json!({ "output": text, "is_error": is_error, "images": [] })
                                    .to_string();
                            peer.send_pi_ui_response(&ui_id, Some(&reply)).await?;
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
                                req_id: Value::String(ui_id),
                                tool_name,
                            });
                        }
                    }
                } else if !ui_id.is_empty()
                    && matches!(method, Some("select" | "confirm" | "input" | "editor"))
                {
                    // No one answers another dialog in a gateway session: dismiss it, so the run
                    // cannot wait on it.
                    peer.send_pi_ui_response(&ui_id, None).await?;
                }
            }
            "agent_settled" => {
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

/// Hands the bridge `fields` (`systemPrompt`, `tools`) through `/lg_sync`, and waits for its
/// acknowledgement: a sync the bridge did not apply is an error, never a silent default. What
/// else Pi sent meanwhile is returned in order, for a run in progress to take next.
async fn lg_sync(
    peer: &StdioRpcPeer,
    sync: &mut PiSync,
    mut fields: Value,
) -> Result<Vec<RpcInboundMessage>, StatefulRpcError> {
    let nonce = sync.next_nonce;
    sync.next_nonce = sync.next_nonce.saturating_add(1);
    if let Some(obj) = fields.as_object_mut() {
        obj.insert("token".to_owned(), Value::String(sync.token.clone()));
        obj.insert("nonce".to_owned(), Value::from(nonce));
    }
    let message = format!("/{PI_RPC_SYNC_COMMAND} {fields}");
    let accepted = peer
        .pi_command("prompt", &json!({ "message": message }))
        .await?;
    if accepted.get("disposition").and_then(Value::as_str) != Some("handled") {
        // Not taken as the bridge's command: stop the run before it reaches the model.
        let _ = peer.pi_command("abort", &json!({})).await;
        return Err(pi_protocol_error(
            "pi ran `/lg_sync` as a prompt: Liftgate's bridge extension is not loaded",
        ));
    }
    // The bridge acknowledges before Pi answers the command, so its notice is already queued.
    let mut others = Vec::new();
    while let Some(msg) = peer.try_next_inbound().await {
        let Some(ack) = sync_ack(&msg) else {
            others.push(msg);
            continue;
        };
        if ack.get(PI_RPC_SYNC_ACK_KEY).and_then(Value::as_u64) != Some(nonce) {
            continue;
        }
        if ack.get("ok").and_then(Value::as_bool) == Some(true) {
            return Ok(others);
        }
        let why = ack
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("unknown error");
        return Err(pi_protocol_error(&format!(
            "Liftgate's bridge extension could not apply `/lg_sync`: {why}"
        )));
    }
    Err(pi_protocol_error(
        "Liftgate's bridge extension did not acknowledge `/lg_sync`",
    ))
}

/// The bridge's acknowledgement in `msg`, a `notify` dialog whose message is its JSON.
fn sync_ack(msg: &RpcInboundMessage) -> Option<Value> {
    if msg.method != "extension_ui_request"
        || msg.params.get("method").and_then(Value::as_str) != Some("notify")
    {
        return None;
    }
    let text = msg.params.get("message").and_then(Value::as_str)?;
    serde_json::from_str::<Value>(text)
        .ok()
        .filter(|v| v.get(PI_RPC_SYNC_ACK_KEY).is_some())
}

/// Fails unless Pi lists the bridge's `/lg_sync` as an extension command: sent without it, the
/// sync would reach the model as a prompt.
async fn ensure_bridge_loaded(peer: &StdioRpcPeer) -> Result<(), StatefulRpcError> {
    let listed = peer.pi_command("get_commands", &json!({})).await?;
    let loaded = listed
        .get("commands")
        .and_then(Value::as_array)
        .is_some_and(|commands| {
            commands.iter().any(|c| {
                c.get("name").and_then(Value::as_str) == Some(PI_RPC_SYNC_COMMAND)
                    && c.get("source").and_then(Value::as_str) == Some("extension")
            })
        });
    if loaded {
        Ok(())
    } else {
        Err(pi_protocol_error(
            "pi did not load Liftgate's bridge extension (`/lg_sync` is missing)",
        ))
    }
}

/// The caller's tools as the bridge registers them.
fn bridge_tools(tools: &[StatefulClientToolSpec]) -> Vec<Value> {
    tools
        .iter()
        .map(|t| {
            json!({
                "name": t.name,
                "description": t.description,
                "input_schema": t.input_schema,
            })
        })
        .collect()
}

/// A hash of a tool list, to tell whether the bridge has it.
fn tools_hash(tools: &[Value]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for tool in tools {
        tool.to_string().hash(&mut hasher);
    }
    hasher.finish()
}

/// Sets the thinking level. A model without levels refuses it, and the turn runs as the model
/// does, which is what the effort asks of it.
async fn set_thinking_level(peer: &StdioRpcPeer, effort: ReasoningEffort) {
    let _ = peer
        .pi_command(
            "set_thinking_level",
            &json!({ "level": effort.as_suffix() }),
        )
        .await;
}

/// A prompt that would read as the bridge's command (`/lg_sync …`) gets a leading space, so Pi
/// samples it instead of running the command. The bridge registers no other command, and the
/// session loads no skills or prompt templates, so every other prompt goes through as it is.
fn escape_extension_command(prompt: &str) -> String {
    let command = prompt
        .strip_prefix('/')
        .and_then(|rest| rest.strip_prefix(PI_RPC_SYNC_COMMAND))
        .is_some_and(|after| after.is_empty() || after.starts_with(char::is_whitespace));
    if command {
        format!(" {prompt}")
    } else {
        prompt.to_owned()
    }
}

/// One model call's usage from Pi's `Usage` (`reasoning` is already part of `output`).
fn parse_pi_usage(usage: &Value) -> Option<AcpUsage> {
    let field = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
    let (input, output) = (field("input"), field("output"));
    let (cache_read, cache_write) = (field("cacheRead"), field("cacheWrite"));
    let total = usage
        .get("totalTokens")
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
