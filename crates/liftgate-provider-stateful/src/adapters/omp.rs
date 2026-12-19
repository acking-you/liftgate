//! `omp --mode rpc` sessions: opening one, running a turn, and resuming the tool calls the caller
//! answers.
//!
//! Oh My Pi is a fork of Pi and streams a run the same way (see [`super::pi`]). It differs in
//! what a client needs around that: it takes the caller's tools natively (`set_host_tools`,
//! `host_tool_call`, `host_tool_result`), so its bridge extension
//! ([`liftgate_omp_catalog::LIFTGATE_OMP_RPC_BRIDGE_MJS`]) only replaces the system prompt; it
//! ends every prompt with a `prompt_result` naming the prompt's id; and it reads more than
//! `/lg_sync` out of a prompt's text, which [`escape_prompt`] keeps it from doing.

use liftgate_omp_catalog::routable_models;

use super::pi::{
    PiSync, RunStream, ensure_bridge_loaded, is_dialog, next_run_record, open_session,
    prompt_fields, resumed_output, send_sync, session_system_prompt, set_thinking_level,
    switch_model, sync_ack, sync_not_acknowledged, tools_hash,
};
use super::*;
use crate::omp::{classify_omp_error, classify_omp_prompt_error, omp_protocol_error};

/// How long the bridge may take to acknowledge `/lg_sync`, which it handles without a model call.
const SYNC_TIMEOUT: Duration = Duration::from_secs(5);

/// Opens a session on a newly started `omp --mode rpc`: the model selected, the bridge confirmed
/// loaded, the caller's tools registered and the session's system prompt handed over.
pub(super) async fn start_omp_session(
    peer: &StdioRpcPeer,
    input: &StatefulTurnInput,
    sync_token: &str,
) -> Result<DialectSessionHandle, StatefulRpcError> {
    // Two things an `omp` without them does without. Its protocol 2 sends a record over 1 MiB
    // in chunks instead of failing it: the models of an instance signed in to an aggregator are
    // such a record. And each update then carries its delta alone, not the whole answer so far.
    let _ = peer
        .pi_command("negotiate_protocol", &json!({ "protocolVersion": 2 }))
        .await;
    let deltas_only = json!({ "events": null, "messageUpdates": "delta" });
    let _ = peer.pi_command("set_event_filter", &deltas_only).await;
    let opened = open_session(peer, input, "omp", routable_models).await?;
    ensure_bridge_loaded(peer, "get_available_commands", "omp").await?;

    let tools = host_tools(&input.dynamic_tools);
    let synced_tools = tools_hash(&tools);
    peer.pi_command("set_host_tools", &json!({ "tools": tools }))
        .await?;

    let mut sync = PiSync::new(sync_token.to_owned());
    let system = session_system_prompt(input);
    if !system.is_empty() {
        lg_sync(peer, &mut sync, system).await?;
    }
    Ok(DialectSessionHandle::OmpRpc {
        session_id: opened.session_id,
        active_provider: opened.selected.provider,
        active_model: opened.selected.id,
        available_models: opened.available,
        sync,
        synced_system: !system.is_empty(),
        synced_tools,
        active_prompt: None,
    })
}

/// Runs one user turn on an open session: the model switched when another listed one is asked
/// for, the system prompt handed over if the session opened without it, then the prompt.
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
        active_prompt,
        ..
    } = handle
    else {
        return Err(omp_protocol_error("not an omp session"));
    };
    let selected = switch_model(
        peer,
        model,
        available_models,
        "omp",
        active_provider,
        active_model,
    )
    .await?;
    if let Some(effort) = effort {
        set_thinking_level(peer, selected, effort).await?;
    }
    if !*synced_system
        && let Some(system) = first_turn_system_fallback
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        lg_sync(peer, sync, system).await?;
        *synced_system = true;
    }

    let prompt = prompt_fields(escape_prompt(prompt_text), images);
    let (prompt_id, accepted) = peer.pi_command_with_id("prompt", &prompt).await?;
    if accepted.get("agentInvoked").and_then(Value::as_bool) == Some(false) {
        // Escaped above, a prompt is never a command: anything else is a protocol fault.
        return Err(omp_protocol_error(
            "omp handled the prompt itself instead of starting a run",
        ));
    }
    pump_omp_turn(
        peer,
        active_prompt.insert(prompt_id),
        custom_tool_names,
        events_tx,
        on_tool_call,
    )
    .await
}

/// Answers every suspended tool call with the caller's output (or says the caller did not run
/// it), the user's follow-up riding on the last one, and streams the rest of the turn. A tool
/// list that changed since the run started is registered first, so the run's next model call
/// (and the session's later turns, which the pool now matches by the new list) has it.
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
        active_prompt: Some(prompt_id),
        ..
    } = handle
    else {
        return Err(omp_protocol_error("no omp run waits on a tool call"));
    };
    let tools = host_tools(dynamic_tools);
    let hash = tools_hash(&tools);
    if hash != *synced_tools {
        peer.pi_command("set_host_tools", &json!({ "tools": tools }))
            .await?;
        *synced_tools = hash;
    }
    let last = pending.len().saturating_sub(1);
    for (idx, call) in pending.iter().enumerate() {
        let follow_up = trailing_user_note.filter(|_| idx == last);
        let (output, is_error, images) = resumed_output(tool_outputs, call, follow_up);
        send_host_tool_result(peer, &call.req_id, &output, is_error, images).await?;
    }
    pump_omp_turn(peer, prompt_id, custom_tool_names, events_tx, on_tool_call).await
}

/// Leaves a turn whose tool calls the caller will not answer: each one failed, then the run
/// aborted.
pub(super) async fn abandon_omp_tools(peer: &StdioRpcPeer, pending: Vec<PendingRpcToolCall>) {
    for call in pending {
        let _ =
            send_host_tool_result(peer, &call.req_id, "Tool execution cancelled", true, &[]).await;
    }
    let _ = peer.pi_command("abort", &json!({})).await;
}

/// Answers the `host_tool_call` `call_id` names with `output` and `images`.
async fn send_host_tool_result(
    peer: &StdioRpcPeer,
    call_id: &Value,
    output: &str,
    is_error: bool,
    images: &[StatefulInputImage],
) -> Result<(), StatefulRpcError> {
    let mut content = Vec::with_capacity(images.len().saturating_add(1));
    if !output.is_empty() || images.is_empty() {
        content.push(json!({ "type": "text", "text": output }));
    }
    content.extend(
        images
            .iter()
            .map(|img| json!({ "type": "image", "data": img.data, "mimeType": img.media_type })),
    );
    peer.send_pi_record(&json!({
        "type": "host_tool_result",
        "id": call_id,
        "result": { "content": content, "details": {} },
        "isError": is_error,
    }))
    .await
}

/// Streams the run of prompt `prompt_id` until `omp` reports it done or it suspends on the
/// caller's tools. Only that prompt's `prompt_result` ends it: an earlier prompt's (a `/lg_sync`,
/// an aborted run) may still be queued.
async fn pump_omp_turn<F, Fut>(
    peer: &StdioRpcPeer,
    prompt_id: &str,
    custom_names: &HashSet<String>,
    events_tx: &mpsc::Sender<Result<StatefulStreamEvent, StatefulRpcError>>,
    on_tool_call: &mut F,
) -> Result<DialectTurnOutcome, StatefulRpcError>
where
    F: FnMut(String, Value) -> Fut + Send,
    Fut: Future<Output = DynamicToolDisposition> + Send,
{
    let mut run = RunStream::new(events_tx, custom_names, classify_omp_error);
    let mut no_backlog = Vec::new().into_iter();
    // The prompt is done, and the session still has work that may start another run.
    let mut settling = false;
    loop {
        let collecting = !run.suspended.is_empty();
        let Some(msg) = next_run_record(peer, &mut no_backlog, collecting).await else {
            let pending = run.pause(peer).await?;
            return Ok(DialectTurnOutcome::SuspendedOmpTools { pending });
        };
        if run.take(peer, &msg).await? {
            continue;
        }
        let field = |key| msg.params.get(key).and_then(Value::as_str);
        match msg.method.as_str() {
            "host_tool_call" => {
                let Some(id) = field("id").filter(|id| !id.is_empty()) else {
                    continue;
                };
                let call_id = Value::String(id.to_owned());
                let pending = PendingRpcToolCall {
                    call_id: field("toolCallId")
                        .filter(|s| !s.is_empty())
                        .unwrap_or(id)
                        .to_owned(),
                    req_id: call_id.clone(),
                    tool_name: field("toolName").unwrap_or_default().to_owned(),
                };
                let arguments = msg
                    .params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                if let Some((text, is_error)) =
                    run.tool_call(on_tool_call, pending, arguments).await
                {
                    send_host_tool_result(peer, &call_id, &text, is_error, &[]).await?;
                }
            }
            "host_tool_cancel" => {
                let cancelled = msg.params.get("targetId");
                run.suspended.retain(|call| Some(&call.req_id) != cancelled);
            }
            "extension_ui_request" => {
                let method = field("method");
                if let Some(ui_id) = field("id").filter(|id| !id.is_empty())
                    && (is_dialog(method) || matches!(method, Some("ask" | "form")))
                {
                    // No one answers a dialog in a gateway session: dismiss it, so the run
                    // cannot wait on it.
                    peer.send_pi_ui_response(ui_id, None).await?;
                }
            }
            "prompt_result" if field("id") == Some(prompt_id) => {
                let invoked = msg.params.get("agentInvoked").and_then(Value::as_bool);
                match field("status") {
                    Some("error") => {
                        run.failure.get_or_insert_with(|| {
                            classify_omp_prompt_error(msg.params.get("error"))
                        });
                    }
                    Some("completed") if invoked != Some(false) => {}
                    _ => {
                        run.failure.get_or_insert_with(|| {
                            omp_protocol_error("omp did not run the prompt")
                        });
                    }
                }
                if msg.params.get("sessionSettled").and_then(Value::as_bool) != Some(false) {
                    return run.finish().await;
                }
                settling = true;
            }
            "session_settled" if settling => return run.finish().await,
            _ => {}
        }
    }
}

/// Hands the bridge the session's system prompt through `/lg_sync`, and waits for `omp` to
/// report the command done: a sync the bridge did not acknowledge by then is an error, never a
/// silent default.
async fn lg_sync(
    peer: &StdioRpcPeer,
    sync: &mut PiSync,
    system: &str,
) -> Result<(), StatefulRpcError> {
    let (nonce, prompt_id, _) = send_sync(peer, sync, json!({ "systemPrompt": system })).await?;
    let deadline = tokio::time::Instant::now() + SYNC_TIMEOUT;
    let mut applied = false;
    loop {
        let msg = tokio::time::timeout_at(deadline, peer.next_inbound())
            .await
            .ok()
            .flatten()
            .ok_or_else(sync_not_acknowledged)?;
        if let Some((acked, outcome)) = sync_ack(&msg) {
            if acked == nonce {
                outcome?;
                applied = true;
            }
        } else if msg.method == "prompt_result"
            && msg.params.get("id").and_then(Value::as_str) == Some(prompt_id.as_str())
        {
            if msg.params.get("agentInvoked").and_then(Value::as_bool) == Some(true) {
                // Not taken as the bridge's command: stop the run it started.
                let _ = peer.pi_command("abort", &json!({})).await;
                return Err(omp_protocol_error(
                    "omp ran `/lg_sync` as a prompt: Liftgate's bridge extension is not loaded",
                ));
            }
            // The bridge acknowledges while it handles the command, so before this.
            return if applied {
                Ok(())
            } else {
                Err(sync_not_acknowledged())
            };
        }
    }
}

/// The caller's tools as `set_host_tools` registers them, each one always offered to the model
/// (`loadMode: "essential"`), never left for the model to look up.
fn host_tools(tools: &[StatefulClientToolSpec]) -> Vec<Value> {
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

/// `prompt` as `omp` must read it: text for the model, and nothing else. Left alone, `omp` runs
/// a leading `/name` as one of its commands (`/lg_sync`, and built-ins such as `/share` or
/// `/compact`), and reads the file or directory an `@path` names into the prompt, which would
/// hand any file of the gateway's host to whoever can send a prompt. A leading space keeps a
/// `/` from starting a command, and a zero-width space before the `@` keeps a mention that
/// could name something outside the session's empty directory from being one.
fn escape_prompt(prompt: &str) -> String {
    const ZERO_WIDTH_SPACE: char = '\u{200B}';
    let mut escaped = String::with_capacity(prompt.len().saturating_add(1));
    if prompt.starts_with('/') {
        escaped.push(' ');
    }
    // `omp` takes an `@` for a mention at the start, after whitespace, a quote or an opening
    // bracket; here every `@` that does not follow a letter or digit is one that might be.
    let mut in_word = false;
    for (at, ch) in prompt.char_indices() {
        let after = prompt.get(at.saturating_add(1)..).unwrap_or_default();
        if ch == '@' && !in_word && mention_may_leave_session_dir(after) {
            escaped.push(ZERO_WIDTH_SPACE);
        }
        escaped.push(ch);
        in_word = ch.is_alphanumeric();
    }
    escaped
}

/// Whether the path a mention names (`after` being the text that follows its `@`) could lie
/// outside the directory the session runs in, which is empty. Only a plain relative name stays
/// inside it (`@Override`, `@types/node`, `@app.route("/")`): one that starts with a letter or
/// `_`, is no drive (`C:`) or `file:` URL, and has no `..` in it. `omp` also takes quotes,
/// brackets, `:`, `~` and a second `@` before a path, so anything else may be absolute.
fn mention_may_leave_session_dir(after: &str) -> bool {
    // `omp` ends the name at JavaScript's `\s` or an `@`. The name read here never ends before
    // that (NEL is whitespace to Rust alone), so a `..` in `omp`'s name is in this one too.
    let name = after
        .split(|ch: char| ch.is_whitespace() && ch != '\u{85}')
        .next()
        .unwrap_or_default();
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let relative = (first.is_ascii_alphabetic() || first == '_')
        && chars.next() != Some(':')
        && !name
            .get(..5)
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case("file:"));
    !relative || name.contains("..")
}
