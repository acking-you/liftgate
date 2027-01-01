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

/// A newly started session's models: the ones it may route to, the one it runs, and its id.
pub(super) struct OpenedSession {
    pub(super) available: Vec<PiRpcModelDescriptor>,
    pub(super) selected: PiRpcModelDescriptor,
    pub(super) session_id: String,
}

/// The listed model `requested` names, `None` for a bare id that is not listed: a harness's own
/// default, which the session's model answers. A name with a `/` that is not listed (a
/// `<provider>/<id>`, an aggregator's `<vendor>/<model>`) came from the instance's catalog and
/// names an upstream the CLI is no longer signed in to: the turn fails, never answered by another
/// account's model under that name.
fn listed_model<'a>(
    requested: &str,
    available: &'a [PiRpcModelDescriptor],
    cli: &str,
) -> Result<Option<&'a PiRpcModelDescriptor>, StatefulRpcError> {
    match select_pi_rpc_model(requested, available) {
        None if requested.contains('/') => Err(StatefulRpcError::Upstream {
            kind: UpstreamFailure::ModelUnavailable,
            message: format!("{cli} lists no model `{requested}`"),
            refusal: None,
        }),
        listed => Ok(listed),
    }
}

/// Lists a newly started `cli --mode rpc`'s models (ranked by `routable`) and selects one: the
/// requested one, else (see [`listed_model`]) the one the CLI has selected, else the first listed.
pub(super) async fn open_session(
    peer: &StdioRpcPeer,
    input: &StatefulTurnInput,
    cli: &'static str,
    routable: fn(Vec<PiRpcModelDescriptor>) -> Vec<PiRpcModelDescriptor>,
) -> Result<OpenedSession, StatefulRpcError> {
    let listed = peer.pi_command("get_available_models", &json!({})).await?;
    let available = routable(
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
    let first = available
        .first()
        .ok_or_else(|| StatefulRpcError::Upstream {
            kind: UpstreamFailure::AuthRequired,
            message: format!("{cli} is signed in to no provider"),
            refusal: None,
        })?;
    let selected = listed_model(&input.model, &available, cli)?
        .or_else(|| {
            let (provider, id) = current?;
            available
                .iter()
                .find(|m| m.provider == provider && m.id == id)
        })
        .unwrap_or(first)
        .clone();

    peer.pi_command(
        "set_model",
        &json!({ "provider": selected.provider, "modelId": selected.id }),
    )
    .await?;
    if let Some(effort) = input.effort {
        set_thinking_level(peer, &selected, effort).await?;
    }
    let session_id = state
        .get("sessionId")
        .and_then(Value::as_str)
        .unwrap_or(cli)
        .to_owned();
    Ok(OpenedSession {
        available,
        selected,
        session_id,
    })
}

/// Opens a session on a newly started `pi --mode rpc`: the model selected, the bridge confirmed
/// loaded, and the session's system prompt and tools handed over. Pi's own retries are stopped as
/// each one starts (see [`RunStream::take`]), never switched off: `set_auto_retry` saves the
/// setting, which for an instance in Pi's default directory is the user's own `settings.json`.
pub(super) async fn start_pi_session(
    peer: &StdioRpcPeer,
    input: &StatefulTurnInput,
    sync_token: &str,
) -> Result<DialectSessionHandle, StatefulRpcError> {
    let opened = open_session(peer, input, "pi", routable_models).await?;
    ensure_bridge_loaded(peer, "get_commands", "pi").await?;

    let mut sync = PiSync::new(sync_token.to_owned());
    let system = session_system_prompt(input);
    let tools = bridge_tools(&input.dynamic_tools);
    let synced_tools = tools_hash(&tools);
    lg_sync(
        peer,
        &mut sync,
        json!({ "systemPrompt": system, "tools": tools }),
    )
    .await?;

    Ok(DialectSessionHandle::PiRpc {
        session_id: opened.session_id,
        active_provider: opened.selected.provider,
        active_model: opened.selected.id,
        available_models: opened.available,
        sync,
        synced_system: !system.is_empty(),
        synced_tools,
    })
}

/// The system prompt a session opens with, trimmed; empty when the caller sent none.
pub(super) fn session_system_prompt(input: &StatefulTurnInput) -> &str {
    input
        .system_instructions
        .as_deref()
        .map(str::trim)
        .unwrap_or_default()
}

/// Switches the session to the listed model `model` names, when it is another one. A bare id
/// the session's providers do not list keeps the session's model (see [`listed_model`]).
pub(super) async fn switch_model<'a>(
    peer: &StdioRpcPeer,
    model: &str,
    available: &'a [PiRpcModelDescriptor],
    cli: &str,
    active_provider: &mut String,
    active_model: &mut String,
) -> Result<&'a PiRpcModelDescriptor, StatefulRpcError> {
    if let Some(target) = listed_model(model, available, cli)?
        && (target.provider != *active_provider || target.id != *active_model)
    {
        peer.pi_command(
            "set_model",
            &json!({ "provider": target.provider, "modelId": target.id }),
        )
        .await?;
        active_provider.clone_from(&target.provider);
        active_model.clone_from(&target.id);
        return Ok(target);
    }
    available
        .iter()
        .find(|m| m.provider == *active_provider && m.id == *active_model)
        .ok_or_else(|| pi_protocol_error("active model missing from catalog"))
}

/// The `prompt` command's fields for `message` and the turn's images.
pub(super) fn prompt_fields(message: String, images: &[StatefulInputImage]) -> Value {
    let mut prompt = serde_json::Map::new();
    prompt.insert("message".to_owned(), Value::String(message));
    if !images.is_empty() {
        let images: Vec<Value> = images
            .iter()
            .map(|img| json!({ "type": "image", "data": img.data, "mimeType": img.media_type }))
            .collect();
        prompt.insert("images".to_owned(), Value::Array(images));
    }
    Value::Object(prompt)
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
    let selected = switch_model(
        peer,
        model,
        available_models,
        "pi",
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
        lg_sync(peer, sync, json!({ "systemPrompt": system })).await?;
        *synced_system = true;
    }

    let prompt = prompt_fields(escape_extension_command(prompt_text), images);
    let accepted = peer.pi_command("prompt", &prompt).await?;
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
    for (idx, call) in pending.iter().enumerate() {
        let follow_up = trailing_user_note.filter(|_| idx == last);
        let (output, is_error, images) = resumed_output(tool_outputs, call, follow_up);
        let images: Vec<Value> = images
            .iter()
            .map(|img| json!({ "media_type": img.media_type, "data": img.data }))
            .collect();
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

/// What a suspended tool call is answered with: the caller's output and images, or that the
/// caller did not run it, with the user's follow-up (given for the last call) after it.
pub(super) fn resumed_output<'a>(
    tool_outputs: &'a [ResumedToolOutput],
    call: &PendingRpcToolCall,
    follow_up: Option<&str>,
) -> (String, bool, &'a [StatefulInputImage]) {
    let (mut output, is_error, images) =
        match find_matching_tool_output(tool_outputs, &call.call_id) {
            Some(out) => (out.output.clone(), out.is_error, out.images.as_slice()),
            None => (
                format!("Tool call `{}` was not executed by caller.", call.tool_name),
                true,
                [].as_slice(),
            ),
        };
    if let Some(note) = follow_up.map(str::trim).filter(|s| !s.is_empty()) {
        if !output.is_empty() {
            output.push_str("\n\n");
        }
        output.push_str("[User follow-up]: ");
        output.push_str(note);
    }
    (output, is_error, images)
}

/// The next record of a run: one read earlier, else the CLI's next. While tool calls wait
/// (`collecting`), `None` once no further one arrives within the settle window: parallel calls
/// arrive within a few milliseconds of each other, and go to the caller as one batch.
pub(super) async fn next_run_record(
    peer: &StdioRpcPeer,
    backlog: &mut std::vec::IntoIter<RpcInboundMessage>,
    collecting: bool,
) -> Option<RpcInboundMessage> {
    if let Some(read_earlier) = backlog.next() {
        return Some(read_earlier);
    }
    if !collecting {
        return peer.next_inbound().await;
    }
    if let Some(queued) = peer.try_next_inbound() {
        return Some(queued);
    }
    let settle = tokio::time::sleep(Duration::from_millis(PARALLEL_TOOL_CALL_SETTLE_MS));
    tokio::pin!(settle);
    tokio::select! {
        biased;
        msg = peer.next_inbound() => msg,
        () = &mut settle => None,
    }
}

/// What a run streams the same way from Pi and Oh My Pi: the answer's text and thinking, each
/// model call's usage, the tool calls it suspends on, and how it ends.
pub(super) struct RunStream<'a> {
    events_tx: &'a mpsc::Sender<Result<StatefulStreamEvent, StatefulRpcError>>,
    custom_names: &'a HashSet<String>,
    /// Text and a status to class a failed answer by.
    classify: fn(&str, Option<u64>) -> StatefulRpcError,
    pub(super) suspended: Vec<PendingRpcToolCall>,
    pub(super) failure: Option<StatefulRpcError>,
    stop_reason: &'static str,
}

impl<'a> RunStream<'a> {
    pub(super) const fn new(
        events_tx: &'a mpsc::Sender<Result<StatefulStreamEvent, StatefulRpcError>>,
        custom_names: &'a HashSet<String>,
        classify: fn(&str, Option<u64>) -> StatefulRpcError,
    ) -> Self {
        Self {
            events_tx,
            custom_names,
            classify,
            suspended: Vec::new(),
            failure: None,
            stop_reason: "end_turn",
        }
    }

    async fn send(&self, event: StatefulStreamEvent) {
        let _ = self.events_tx.send(Ok(event)).await;
    }

    /// Streams `msg` when it is a record both CLIs send alike, and says whether it was. A retry
    /// the CLI starts is stopped during its backoff, before it sends anything, so a 429 comes
    /// back at once; an answer after a failure is the CLI recovering on its own (compacting after
    /// an overflow), and the failure no longer stands.
    pub(super) async fn take(
        &mut self,
        peer: &StdioRpcPeer,
        msg: &RpcInboundMessage,
    ) -> Result<bool, StatefulRpcError> {
        match msg.method.as_str() {
            "message_update" => {
                let update = msg.params.get("assistantMessageEvent");
                let field = |key| update?.get(key)?.as_str();
                let delta = field("delta").filter(|d| !d.is_empty());
                match (field("type"), delta) {
                    (Some("text_delta"), Some(d)) => {
                        self.send(StatefulStreamEvent::TextDelta(d.to_owned()))
                            .await;
                    }
                    (Some("thinking_delta"), Some(d)) => {
                        self.send(StatefulStreamEvent::ReasoningDelta(d.to_owned()))
                            .await;
                    }
                    _ => {}
                }
            }
            "message_end" => {
                let Some(message) = msg
                    .params
                    .get("message")
                    .filter(|m| m.get("role").and_then(Value::as_str) == Some("assistant"))
                else {
                    return Ok(true);
                };
                if let Some(usage) = message.get("usage").and_then(parse_pi_usage) {
                    self.send(StatefulStreamEvent::model_call(usage)).await;
                }
                self.failure = None;
                self.stop_reason = "end_turn";
                match message.get("stopReason").and_then(Value::as_str) {
                    Some("error") => {
                        let text = message
                            .get("errorMessage")
                            .and_then(Value::as_str)
                            .unwrap_or("the provider failed the turn");
                        let status = message.get("errorStatus").and_then(Value::as_u64);
                        self.failure = Some((self.classify)(text, status));
                    }
                    Some("length") => self.stop_reason = "max_tokens",
                    _ => {}
                }
            }
            "auto_retry_start" => {
                peer.pi_command("abort_retry", &json!({})).await?;
            }
            // Summarizing the history is one of the turn's model calls too.
            "compaction_end" | "auto_compaction_end" => {
                if let Some(usage) = msg
                    .params
                    .get("result")
                    .and_then(|result| result.get("usage"))
                    .and_then(parse_pi_usage)
                {
                    self.send(StatefulStreamEvent::Usage {
                        spent: usage,
                        context: None,
                    })
                    .await;
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Offers a tool call to the caller. `Some((text, is_error))` is the gateway's own answer,
    /// to send back at once; `None` means the call went to the caller and waits in `suspended`.
    pub(super) async fn tool_call<F, Fut>(
        &mut self,
        on_tool_call: &mut F,
        call: PendingRpcToolCall,
        arguments: Value,
    ) -> Option<(String, bool)>
    where
        F: FnMut(String, Value) -> Fut + Send,
        Fut: Future<Output = DynamicToolDisposition> + Send,
    {
        match on_tool_call(call.tool_name.clone(), arguments.clone()).await {
            DynamicToolDisposition::LocalReply { text, is_error } => Some((text, is_error)),
            DynamicToolDisposition::SuspendToClient => {
                let is_custom = self.custom_names.contains(&call.tool_name);
                self.send(StatefulStreamEvent::ToolCall {
                    id: call.call_id.clone(),
                    name: call.tool_name.clone(),
                    arguments_json: serialize_tool_arguments(&arguments, is_custom),
                    is_custom,
                })
                .await;
                self.suspended.push(call);
                None
            }
        }
    }

    /// The CLI sent nothing more. `Ok` hands back the tool calls the caller must answer before
    /// the run goes on; without any, the run ended without settling.
    pub(super) async fn pause(
        self,
        peer: &StdioRpcPeer,
    ) -> Result<Vec<PendingRpcToolCall>, StatefulRpcError> {
        if self.suspended.is_empty() || peer.is_closed() {
            return Err(self.failure.unwrap_or(StatefulRpcError::ChannelClosed));
        }
        self.send(StatefulStreamEvent::Completed {
            stop_reason: "tool_use".to_owned(),
        })
        .await;
        Ok(self.suspended)
    }

    /// The CLI settled the run: its last answer's failure, or the turn complete.
    pub(super) async fn finish(self) -> Result<DialectTurnOutcome, StatefulRpcError> {
        if let Some(err) = self.failure {
            return Err(err);
        }
        self.send(StatefulStreamEvent::Completed {
            stop_reason: self.stop_reason.to_owned(),
        })
        .await;
        Ok(DialectTurnOutcome::CompletedIdle)
    }
}

/// Streams a run until Pi settles it or suspends it on the caller's tools.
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
    let mut run = RunStream::new(events_tx, custom_names, |text, _| classify_pi_error(text));
    let mut backlog = backlog.into_iter();
    loop {
        let collecting = !run.suspended.is_empty();
        let Some(msg) = next_run_record(peer, &mut backlog, collecting).await else {
            let pending = run.pause(peer).await?;
            return Ok(DialectTurnOutcome::SuspendedPiTools { pending });
        };
        if run.take(peer, &msg).await? {
            continue;
        }
        match msg.method.as_str() {
            "extension_ui_request" => {
                let field = |key| msg.params.get(key).and_then(Value::as_str);
                let Some(ui_id) = field("id").filter(|id| !id.is_empty()) else {
                    continue;
                };
                let method = field("method");
                if method == Some("input") && field("title") == Some(PI_RPC_TOOL_CALL_UI_TITLE) {
                    let call: Value = field("placeholder")
                        .and_then(|raw| serde_json::from_str(raw).ok())
                        .unwrap_or_else(|| json!({}));
                    let name = |key| call.get(key).and_then(Value::as_str);
                    let pending = PendingRpcToolCall {
                        call_id: name("callId")
                            .filter(|s| !s.is_empty())
                            .unwrap_or(ui_id)
                            .to_owned(),
                        req_id: Value::String(ui_id.to_owned()),
                        tool_name: name("name").unwrap_or_default().to_owned(),
                    };
                    let arguments = call.get("arguments").cloned().unwrap_or_else(|| json!({}));
                    if let Some((text, is_error)) =
                        run.tool_call(on_tool_call, pending, arguments).await
                    {
                        let reply = json!({ "output": text, "is_error": is_error, "images": [] })
                            .to_string();
                        peer.send_pi_ui_response(ui_id, Some(&reply)).await?;
                    }
                } else if is_dialog(method) {
                    // No one answers another dialog in a gateway session: dismiss it, so the run
                    // cannot wait on it.
                    peer.send_pi_ui_response(ui_id, None).await?;
                }
            }
            "agent_settled" => return run.finish().await,
            _ => {}
        }
    }
}

/// Whether an extension UI request waits for an answer.
pub(super) fn is_dialog(method: Option<&str>) -> bool {
    matches!(method, Some("select" | "confirm" | "input" | "editor"))
}

/// Sends `/lg_sync` with `fields`, the token and a new nonce: the nonce the bridge acknowledges
/// with, the prompt's id, and the CLI's answer to the prompt.
pub(super) async fn send_sync(
    peer: &StdioRpcPeer,
    sync: &mut PiSync,
    mut fields: Value,
) -> Result<(u64, String, Value), StatefulRpcError> {
    let nonce = sync.next_nonce;
    sync.next_nonce = sync.next_nonce.saturating_add(1);
    if let Some(obj) = fields.as_object_mut() {
        obj.insert("token".to_owned(), Value::String(sync.token.clone()));
        obj.insert("nonce".to_owned(), Value::from(nonce));
    }
    let message = format!("/{PI_RPC_SYNC_COMMAND} {fields}");
    let (id, accepted) = peer
        .pi_command_with_id("prompt", &json!({ "message": message }))
        .await?;
    Ok((nonce, id, accepted))
}

/// The bridge's acknowledgement in `msg` (a `notify` dialog whose message is its JSON): the
/// nonce of the sync it answers, and whether the bridge applied it.
pub(super) fn sync_ack(msg: &RpcInboundMessage) -> Option<(u64, Result<(), StatefulRpcError>)> {
    if msg.method != "extension_ui_request"
        || msg.params.get("method").and_then(Value::as_str) != Some("notify")
    {
        return None;
    }
    let text = msg.params.get("message").and_then(Value::as_str)?;
    let ack = serde_json::from_str::<Value>(text).ok()?;
    let nonce = ack.get(PI_RPC_SYNC_ACK_KEY)?.as_u64().unwrap_or_default();
    if ack.get("ok").and_then(Value::as_bool) == Some(true) {
        return Some((nonce, Ok(())));
    }
    let why = ack
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or("unknown error");
    let refused = pi_protocol_error(&format!(
        "Liftgate's bridge extension could not apply `/lg_sync`: {why}"
    ));
    Some((nonce, Err(refused)))
}

/// The error of a sync the bridge never acknowledged.
pub(super) fn sync_not_acknowledged() -> StatefulRpcError {
    pi_protocol_error("Liftgate's bridge extension did not acknowledge `/lg_sync`")
}

/// Hands the bridge `fields` (`systemPrompt`, `tools`) through `/lg_sync`, and waits for its
/// acknowledgement: a sync the bridge did not apply is an error, never a silent default. What
/// else Pi sent meanwhile is returned in order, for a run in progress to take next.
async fn lg_sync(
    peer: &StdioRpcPeer,
    sync: &mut PiSync,
    fields: Value,
) -> Result<Vec<RpcInboundMessage>, StatefulRpcError> {
    let (nonce, _, accepted) = send_sync(peer, sync, fields).await?;
    if accepted.get("disposition").and_then(Value::as_str) != Some("handled") {
        // Not taken as the bridge's command: stop the run before it reaches the model.
        let _ = peer.pi_command("abort", &json!({})).await;
        return Err(pi_protocol_error(
            "pi ran `/lg_sync` as a prompt: Liftgate's bridge extension is not loaded",
        ));
    }
    // The bridge acknowledges before Pi answers the command, so its notice is already queued.
    let mut others = Vec::new();
    while let Some(msg) = peer.try_next_inbound() {
        match sync_ack(&msg) {
            Some((acked, applied)) if acked == nonce => return applied.map(|()| others),
            // An earlier sync's acknowledgement is nothing a run takes.
            Some(_) => {}
            None => others.push(msg),
        }
    }
    Err(sync_not_acknowledged())
}

/// Fails unless `cli` lists the bridge's `/lg_sync` as an extension command (`list` is its
/// command listing them): sent without it, the sync would reach the model as a prompt.
pub(super) async fn ensure_bridge_loaded(
    peer: &StdioRpcPeer,
    list: &str,
    cli: &str,
) -> Result<(), StatefulRpcError> {
    let listed = peer.pi_command(list, &json!({})).await?;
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
        Err(pi_protocol_error(&format!(
            "{cli} did not load Liftgate's bridge extension (`/lg_sync` is missing)"
        )))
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

/// A hash of a tool list, to tell whether the CLI has it.
pub(super) fn tools_hash(tools: &[Value]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for tool in tools {
        tool.to_string().hash(&mut hasher);
    }
    hasher.finish()
}

/// Check the live descriptor on every caller's path, including warm model
/// switches. Extended levels are opt-in. A fixed model needs no level command.
pub(super) async fn set_thinking_level(
    peer: &StdioRpcPeer,
    selected: &PiRpcModelDescriptor,
    effort: ReasoningEffort,
) -> Result<(), StatefulRpcError> {
    use ReasoningEffort::{High, Low, Max, Medium, Minimal, Off, Persistent, Ultra, XHigh};
    let mut allowed = [
        Off, Minimal, Low, Medium, High, XHigh, Max, Ultra, Persistent,
    ]
    .into_iter()
    .map(|value| {
        (
            value,
            if value == Off {
                "off"
            } else {
                value.as_suffix()
            },
        )
    })
    .filter(|(_, key)| selected.supports_level(key));
    if let Some((_, level)) = allowed
        .clone()
        .rfind(|(value, _)| *value <= effort)
        .or_else(|| allowed.next())
    {
        peer.pi_command("set_thinking_level", &json!({ "level": level }))
            .await?;
    }
    Ok(())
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

/// One model call's usage from the CLI's `Usage` (`reasoning` is already part of `output`).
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
        cache_creation: Default::default(),
    })
}
