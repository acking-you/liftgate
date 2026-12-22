//! One turn: sends the harness's new messages, streams the reply's prose as it settles, and
//! resolves its tool calls once it is complete.

use std::sync::Arc;
use std::time::Duration;

use liftgate_chat_tools::{
    ClientToolCall, ToolBridge,
    prompt::{self, ImageSupport},
};
use liftgate_gemini_app_proto::{Conversation, Reply};
use liftgate_route_graph::ErrorClass;
use liftgate_types::canonical::{CanonicalMessage, CanonicalPart, CanonicalRole};
use liftgate_types::session_key::{hash_conversation_prefix, hash_system_instructions};
use liftgate_xml_tools::{
    Delivery, IncrementalToolParser, ParsedStreamItem, Recovery, XmlBatch, XmlEvent,
    correction_prompt,
};
use tokio::sync::mpsc;
use tokio::time::{Instant, timeout, timeout_at};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    GeminiAppStopReason, GeminiAppStreamEvent, GeminiAppTurnRequest, GeminiAppTurnStream,
    conversations::Kept,
    error::GeminiAppRuntimeError,
    pool::{Instance, lock},
};

const EVENT_QUEUE: usize = 64;
/// Tools past this much catalog are listed by name only.
const MAX_CATALOG_BYTES: usize = 128 * 1024;
/// Local tool output sent back in one message.
const MAX_LOCAL_BYTES: usize = 100_000;
/// Messages one turn sends on its own: format corrections and local tool results.
const MAX_FOLLOW_UPS: usize = 8;
/// How long a complete answer waits for the context the service saves after it.
const CONTEXT_GRACE: Duration = Duration::from_secs(5);
const HOST_RULE: &str =
    "Do NOT use built-in code execution, Canvas, image generation or connected-app tools instead.";

type Events = mpsc::Sender<Result<GeminiAppStreamEvent, GeminiAppRuntimeError>>;

/// Why a turn stopped early.
enum Stop {
    /// The client went away.
    Client,
    Failed(GeminiAppRuntimeError),
}

impl<E: Into<GeminiAppRuntimeError>> From<E> for Stop {
    fn from(err: E) -> Self {
        Self::Failed(err.into())
    }
}

pub(crate) struct Turn {
    instance: Arc<Instance>,
    events: Events,
    /// The harness's messages, and how many of them Gemini has already seen.
    messages: Vec<CanonicalMessage>,
    seen: usize,
    /// What goes out ahead of them.
    prefix: String,
    tools: ToolBridge,
    session_id: String,
    conversation: Conversation,
    instructions: u64,
    knows_tools: bool,
    reused: bool,
    turns: u64,
    ephemeral: bool,
    started: Instant,
    deadline: Instant,
    /// The text in the conversation before the last reply, and with it.
    context_bytes: (usize, usize),
    /// The prose delivered so far.
    text: String,
    /// The next prose comes from another message and starts a paragraph of its own.
    new_paragraph: bool,
    /// The same for the next thought.
    thought_ended: bool,
    /// A broken call was repaired: the harness's history now differs from what Gemini said, so
    /// the next turn replays it into a new conversation.
    repaired: bool,
}

impl Turn {
    /// Continues the session's conversation when its history matches, else starts a new one with
    /// the whole history.
    pub(crate) fn new(
        instance: Arc<Instance>,
        req: GeminiAppTurnRequest,
        cancel: CancellationToken,
    ) -> (Self, GeminiAppTurnStream) {
        let tools = ToolBridge::new(req.client_tools, req.virtualized_catalog, req.history_spill);
        let system = req.system_instructions.as_deref();
        let instructions = hash_system_instructions(system, false);
        let kept = (!req.ephemeral)
            .then(|| lock(&instance.conversations).find(instructions, &req.messages))
            .flatten();
        let reused = kept.is_some();
        let session_id = kept
            .as_ref()
            .map_or_else(|| Uuid::new_v4().to_string(), |k| k.session_id.clone());
        let catalog = |tools: &ToolBridge| {
            (!tools.is_empty()).then(|| {
                let nonce = prompt::xml_nonce(&session_id);
                prompt::xml_catalog(tools, &nonce, HOST_RULE, MAX_CATALOG_BYTES)
            })
        };
        let (prefix, refs) = match &kept {
            Some(kept) => {
                let mut prefix = kept.unsent.clone();
                if kept.tools != tools.fingerprint() {
                    prefix.push_str(&prompt::tools_changed(catalog(&tools).as_deref()));
                }
                (prefix, kept.history_refs.as_slice())
            }
            None => (
                prompt::opening(catalog(&tools).as_deref(), system),
                &[] as &[String],
            ),
        };
        if let Some(history) = tools.history() {
            history.restore(refs);
        }
        let knows_tools = !tools.is_empty() || kept.as_ref().is_some_and(|k| k.knows_tools);
        let (conversation, seen, turns, context) = kept
            .map(|k| (k.conversation, k.seen, k.turns, k.context_bytes))
            .unwrap_or_default();
        let (events, events_rx) = mpsc::channel(EVENT_QUEUE);
        let stream = GeminiAppTurnStream {
            events_rx,
            session_id: session_id.clone(),
            reused_conversation: reused,
            turn_index: turns.saturating_add(1),
            delta_start_index: seen,
            _cancel: cancel.drop_guard(),
        };
        let started = Instant::now();
        let turn = Self {
            instance,
            events,
            messages: req.messages,
            seen,
            prefix,
            tools,
            session_id,
            conversation,
            instructions,
            knows_tools,
            reused,
            turns,
            ephemeral: req.ephemeral,
            started,
            deadline: started + req.timeout,
            context_bytes: (context, context),
            text: String::new(),
            new_paragraph: false,
            thought_ended: false,
            repaired: false,
        };
        (turn, stream)
    }

    pub(crate) async fn run(mut self, cancel: CancellationToken) {
        tokio::select! {
            biased;
            () = cancel.cancelled() => {}
            () = async {
                let deadline = self.deadline;
                let ended = match timeout_at(deadline, self.drive()).await {
                    Ok(Ok(stop_reason)) => Ok(GeminiAppStreamEvent::Completed {
                        stop_reason,
                        context_bytes: self.context_bytes.0,
                    }),
                    Ok(Err(Stop::Client)) => return,
                    Ok(Err(Stop::Failed(err))) => Err(err),
                    Err(_) => Err(GeminiAppRuntimeError::Timeout {
                        elapsed_ms: u64::try_from(self.started.elapsed().as_millis())
                            .unwrap_or(u64::MAX),
                    }),
                };
                if let Err(err) = &ended {
                    if self.reused && err.blames_conversation() {
                        lock(&self.instance.conversations).forget(&self.session_id);
                    }
                    if err.error_class() == ErrorClass::AuthFailed {
                        self.instance.client.forget_page();
                    }
                }
                // A client that stopped reading holds only its own turn, until it goes away.
                let _ = self.events.send(ended).await;
            } => {}
        }
    }

    async fn emit(&self, event: GeminiAppStreamEvent) -> Result<(), Stop> {
        self.events.send(Ok(event)).await.map_err(|_| Stop::Client)
    }

    async fn drive(&mut self) -> Result<GeminiAppStopReason, Stop> {
        let mut message = prompt::message(
            std::mem::take(&mut self.prefix),
            self.messages.get(self.seen..).unwrap_or_default(),
            self.seen,
            ImageSupport::TextOnly,
            self.tools.history(),
            usize::MAX,
        )
        .await?
        .text;
        let mut corrected = false;
        for _ in 0..=MAX_FOLLOW_UPS {
            let batch = self.round(&message).await?;
            self.new_paragraph = true;
            if let Some(issue) = batch.issue() {
                let recovery = issue.recovery(Delivery::ValidatedBatch {
                    settled: true,
                    corrected,
                });
                self.emit(GeminiAppStreamEvent::Xml(XmlEvent::Rejected {
                    issue,
                    recovery,
                }))
                .await?;
                if recovery != Recovery::RequestCorrection {
                    return Err(GeminiAppRuntimeError::InvalidToolBatch {
                        reason: issue.reason(),
                    }
                    .into());
                }
                corrected = true;
                message = correction_prompt(
                    &prompt::xml_nonce(&self.session_id),
                    issue,
                    !self.tools.is_empty(),
                    |name| self.tools.has_custom(name),
                );
                continue;
            }
            let calls = self
                .tools
                .dispatch(batch.into_calls(), MAX_LOCAL_BYTES)
                .await;
            for kind in calls.local_kinds {
                self.emit(GeminiAppStreamEvent::LocalTool(kind)).await?;
            }
            message = prompt::local_answers(&calls.local);
            if calls.client.is_empty() && !message.is_empty() {
                continue;
            }
            for call in &calls.client {
                self.emit(GeminiAppStreamEvent::ToolCall(call.clone()))
                    .await?;
            }
            let stop_reason = if calls.client.is_empty() {
                GeminiAppStopReason::EndTurn
            } else {
                GeminiAppStopReason::ToolUse
            };
            // With client calls too, the local answers wait for the harness's results.
            self.keep(calls.client, message);
            return Ok(stop_reason);
        }
        Err(GeminiAppRuntimeError::LocalToolLimit.into())
    }

    /// Sends one message and reads its reply to the end, streaming its prose. The tool calls in
    /// it are only checked: nothing runs before the whole batch is known to be valid.
    async fn round(&mut self, message: &str) -> Result<XmlBatch, Stop> {
        let mut body = self
            .instance
            .client
            .generate(message, &self.conversation, self.deadline)
            .await?;
        let mut reply = Reply::to(std::mem::take(&mut self.conversation));
        let mut parser = self
            .knows_tools
            .then(|| IncrementalToolParser::new(&prompt::xml_nonce(&self.session_id), true));
        let mut batch = XmlBatch::default();
        let (mut thoughts, mut text) = (Delivered::default(), Delivered::default());
        let before = self.text.len();
        let mut thought = false;
        loop {
            let next = body.chunks_rx.recv();
            let chunk = if reply.is_complete() {
                // The answer is whole. Whatever ends the body now cannot take it back.
                match timeout(CONTEXT_GRACE, next).await {
                    Ok(Some(Ok(chunk))) => chunk,
                    _ => break,
                }
            } else {
                match next.await {
                    Some(Ok(chunk)) => chunk,
                    Some(Err(source)) => {
                        return Err(GeminiAppRuntimeError::Transport { source }.into());
                    }
                    None => break,
                }
            };
            if let Err(err) = reply.feed(&chunk)
                && !reply.is_complete()
            {
                return Err(err.into());
            }
            // A thought between two pieces of prose would split them into separate items at the
            // harness, whose history would then no longer match this conversation.
            let new = thoughts.advance(reply.thoughts(), reply.is_answering());
            if !new.is_empty() && self.text.is_empty() {
                let gap = if std::mem::take(&mut self.thought_ended) {
                    "\n\n"
                } else {
                    ""
                };
                thought = true;
                self.emit(GeminiAppStreamEvent::ThoughtDelta(format!("{gap}{new}")))
                    .await?;
            }
            // Prose before a possible call is safe to show; the call waits for the whole reply.
            let prose = parser
                .as_ref()
                .map_or(reply.text(), |p| p.preview_prefix(reply.text()));
            let new = text.advance(prose, false).to_owned();
            self.deliver(&new, parser.as_mut(), &mut batch).await?;
        }
        if reply.is_complete() {
            // A rewritten answer may skip prose, but never any of the calls after it.
            let prose = parser
                .as_ref()
                .map_or(reply.text(), |p| p.preview_prefix(reply.text()));
            let calls = reply.text().get(prose.len()..).unwrap_or_default();
            let rest = format!("{}{calls}", text.advance(prose, true));
            self.deliver(&rest, parser.as_mut(), &mut batch).await?;
        }
        self.context_bytes.0 = self.context_bytes.1 + message.len();
        self.context_bytes.1 = self.context_bytes.0 + reply.text().len();
        self.conversation = reply.finish()?;
        self.thought_ended |= thought;
        if let Some(mut parser) = parser {
            let mut items = Vec::new();
            parser.finish_framed(&mut items);
            self.publish(items, &mut batch).await?;
            self.repaired |= parser.recovered_envelopes() > 0;
            self.emit(GeminiAppStreamEvent::Xml(batch.report(&parser)))
                .await?;
        }
        let said = self.text.get(before..).unwrap_or_default();
        if batch.is_empty() && said.trim().is_empty() {
            return Err(GeminiAppRuntimeError::EmptyReply.into());
        }
        Ok(batch)
    }

    async fn deliver(
        &mut self,
        new: &str,
        parser: Option<&mut IncrementalToolParser>,
        batch: &mut XmlBatch,
    ) -> Result<(), Stop> {
        let mut items = Vec::new();
        match parser {
            Some(parser) => parser.feed_framed(new, &mut items),
            None if new.is_empty() => {}
            None => items.push(ParsedStreamItem::TextDelta(new.to_owned())),
        }
        self.publish(items, batch).await
    }

    async fn publish(
        &mut self,
        items: Vec<ParsedStreamItem>,
        batch: &mut XmlBatch,
    ) -> Result<(), Stop> {
        for item in items {
            match item {
                ParsedStreamItem::TextDelta(mut text) => {
                    // Prose around a rejected call is not part of the answer.
                    if batch.issue().is_some() {
                        continue;
                    }
                    if std::mem::take(&mut self.new_paragraph) && !self.text.is_empty() {
                        let gap = if self.text.ends_with('\n') {
                            "\n"
                        } else {
                            "\n\n"
                        };
                        text.insert_str(0, gap);
                    }
                    self.text.push_str(&text);
                    self.emit(GeminiAppStreamEvent::TextDelta(text)).await?;
                }
                ParsedStreamItem::ToolCall(call) => {
                    let kind = self.tools.xml_kind(&call.name);
                    batch.push(call, kind);
                }
                ParsedStreamItem::ToolCallAborted { error, .. } => batch.reject(error.into()),
                ParsedStreamItem::ToolCallStart { .. } | ParsedStreamItem::ToolCallDelta(_) => {}
            }
        }
        Ok(())
    }

    /// Keeps the conversation for the session's next turn, which it recognizes by the history the
    /// harness then sends: this turn's messages and what it was given in reply.
    fn keep(&mut self, calls: Vec<ClientToolCall>, unsent: String) {
        if self.ephemeral || self.repaired || self.messages.is_empty() {
            return;
        }
        let mut parts = Vec::with_capacity(calls.len() + 1);
        if !self.text.trim().is_empty() {
            parts.push(CanonicalPart::Text(std::mem::take(&mut self.text)));
        }
        parts.extend(calls.into_iter().map(|call| CanonicalPart::ToolCall {
            call_id: call.call_id,
            name: call.name,
            arguments: call.arguments,
            is_custom: call.is_custom,
        }));
        self.messages.push(CanonicalMessage {
            role: CanonicalRole::Assistant,
            parts,
        });
        lock(&self.instance.conversations).keep(Kept {
            session_id: self.session_id.clone(),
            conversation: self.conversation.clone(),
            instructions: self.instructions,
            tools: self.tools.fingerprint(),
            knows_tools: self.knows_tools,
            seen: self.messages.len(),
            seen_hash: hash_conversation_prefix(&self.messages),
            context_bytes: self.context_bytes.1,
            history_refs: self
                .tools
                .history()
                .map(liftgate_spill::HistorySpill::references)
                .unwrap_or_default(),
            unsent,
            turns: self.turns.saturating_add(1),
            last_used: Instant::now(),
        });
    }
}

/// How much of a text that arrives whole each time went out.
#[derive(Default)]
struct Delivered(String);

impl Delivered {
    /// What `text` adds. A frame may rewrite what an earlier one said, which cannot be taken
    /// back: go on after the last words shown, and at the `last` frame after as many characters.
    fn advance<'t>(&mut self, text: &'t str, last: bool) -> &'t str {
        let shown = self.0.as_str();
        if shown.starts_with(text) {
            return "";
        }
        let from = if text.starts_with(shown) {
            shown.len()
        } else if let Some(end) = end_of_shown(shown, text) {
            end
        } else if last {
            text.char_indices()
                .nth(shown.chars().count())
                .map_or(text.len(), |(at, _)| at)
        } else {
            return "";
        };
        text.clone_into(&mut self.0);
        text.get(from..).unwrap_or_default()
    }
}

/// Where the last words of `shown` end in the rewritten `text`: the longest of them it still has,
/// at the place nearest to where they were.
fn end_of_shown(shown: &str, text: &str) -> Option<usize> {
    [48, 24, 12].into_iter().find_map(|bytes| {
        let words = shown.get(shown.ceil_char_boundary(shown.len().saturating_sub(bytes))..)?;
        text.match_indices(words)
            .map(|(at, _)| at + words.len())
            .min_by_key(|end| end.abs_diff(shown.len()))
    })
}
