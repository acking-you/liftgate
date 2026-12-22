//! One turn: sends what the harness has new, and what the model asks of this gateway, until there
//! is an answer or a call for the harness.

use std::ops::ControlFlow;
use std::sync::Arc;

use liftgate_provider_chat::{
    ChatEnd, ChatError as _, ChatEvent, ChatEvents, ChatSession, ChatStop, ChatTurnRequest,
    ClientToolCall,
    message::{self, ImageSupport, Outgoing},
};
use liftgate_route_graph::ErrorClass;
use liftgate_spill::HistorySpill;
use liftgate_types::telemetry::ClientToolTransport;
use liftgate_xml_tools::{Delivery, FallbackReason, Recovery, XmlBatch, XmlEvent, XmlIssue};
use tokio::time::{Instant, timeout_at};
use tokio_util::sync::CancellationToken;

use crate::{
    error::GeminiAppRuntimeError,
    pool::{Instance, lock},
    reader::ReplyReader,
    sessions::{History, Session},
};

/// Local tool output sent back in one message.
const MAX_LOCAL_BYTES: usize = 100_000;
/// Messages a turn sends on its own: format corrections and local tool results.
const MAX_FOLLOW_UPS: usize = 8;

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
    request: ChatTurnRequest,
    session: Session,
    /// The request's first message the session has not seen.
    start: usize,
    /// What the next request is recognized by. An auxiliary turn has none, so nothing of it stays.
    history: Option<History>,
    output: Output,
    /// The text the conversation held when the model wrote its last reply.
    context_bytes: usize,
    /// The harness was given a mended call, which the conversation does not hold. Its next turn
    /// has to tell what happened from an earlier place.
    mended: bool,
    deadline: Instant,
}

impl Turn {
    /// Goes on with the session whose history matches, else starts one with the whole history.
    pub(crate) fn new(
        instance: Arc<Instance>,
        request: ChatTurnRequest,
        events: ChatEvents<GeminiAppRuntimeError>,
    ) -> Self {
        let history = (!request.ephemeral)
            .then(|| History::of(request.system_instructions.as_deref(), &request.messages));
        let (session, start) = history
            .as_ref()
            .and_then(|history| lock(&instance.sessions).find(history, &request.messages))
            .unwrap_or_else(|| (Session::new(), 0));
        Self {
            deadline: request.deadline(),
            instance,
            request,
            session,
            start,
            history,
            output: Output::new(events),
            context_bytes: 0,
            mended: false,
        }
    }

    /// The session as the caller is told of it.
    pub(crate) fn chat_session(&self) -> ChatSession {
        ChatSession {
            id: self.session.id.clone(),
            reused: self.session.turns > 0,
            turn_index: self.session.turns.saturating_add(1),
            delta_start: self.start,
            tool_transport: if self.request.tools.is_empty() {
                ClientToolTransport::None
            } else {
                ClientToolTransport::XmlFallback {
                    reason: FallbackReason::ChatOnly,
                }
            },
        }
    }

    pub(crate) async fn run(mut self, cancel: CancellationToken) {
        tokio::select! {
            biased;
            () = cancel.cancelled() => {}
            () = self.run_to_end() => {}
        }
    }

    async fn run_to_end(&mut self) {
        let ended = match timeout_at(self.deadline, self.drive()).await {
            Ok(Ok(stop)) => Ok(ChatEvent::Completed(ChatEnd {
                stop,
                context_bytes: Some(self.context_bytes),
            })),
            Ok(Err(Stop::Client)) => return,
            Ok(Err(Stop::Failed(err))) => Err(err),
            Err(_) => Err(GeminiAppRuntimeError::Timeout {
                elapsed_ms: u64::try_from(self.request.timeout.as_millis()).unwrap_or(u64::MAX),
            }),
        };
        if let Err(err) = &ended {
            if err.blames_conversation() {
                lock(&self.instance.sessions).forget(&self.session.id);
            }
            if err.error_class() == ErrorClass::AuthFailed {
                self.instance.client.forget_page();
            }
        }
        // A client that stopped reading holds only its own turn, until it goes away.
        let _ = self.output.events.send(ended).await;
    }

    async fn drive(&mut self) -> Result<ChatStop, Stop> {
        let mut message = self.opening().await?;
        let mut corrected = false;
        for _ in 0..=MAX_FOLLOW_UPS {
            let calls = self.exchange(&message).await?;
            message = match calls.issue() {
                Some(issue) => {
                    self.correct(issue, std::mem::replace(&mut corrected, true))
                        .await?
                }
                None => match self.dispatch(calls).await? {
                    ControlFlow::Continue(answers) => answers,
                    ControlFlow::Break(stop) => return Ok(stop),
                },
            };
        }
        Err(GeminiAppRuntimeError::LocalToolLimit.into())
    }

    /// The harness's new messages, behind what the session has to be told first.
    async fn opening(&mut self) -> Result<String, Stop> {
        let tools = &self.request.tools;
        let preamble = self
            .session
            .preamble(tools, self.request.system_instructions.as_deref());
        if let Some(history) = tools.history() {
            history.restore(&self.session.history_refs);
        }
        let outgoing = Outgoing {
            preamble,
            messages: self.request.messages.get(self.start..).unwrap_or_default(),
            start: self.start,
            images: ImageSupport::TextOnly,
            max_units: usize::MAX,
        };
        Ok(outgoing.render(tools.history()).await?.text)
    }

    /// Sends one message and reads its reply to the end, giving out its prose. Its calls are only
    /// checked: none runs before the whole batch is known to be valid.
    async fn exchange(&mut self, message: &str) -> Result<XmlBatch, Stop> {
        let mut body = self
            .instance
            .client
            .generate(message, &self.session.conversation, self.deadline)
            .await?;
        self.output.next_reply();
        let mut reply = ReplyReader::new(
            self.session.conversation.clone(),
            &self.request.tools,
            self.session
                .knows_tools()
                .then(|| self.session.framing().parser()),
        );
        while let Some(chunk) = body.next(reply.is_complete()).await? {
            let new = reply.feed(&chunk)?;
            self.output.thought(new.thought).await?;
            self.output.prose(new.prose).await?;
        }
        let answer = reply.finish()?;
        self.context_bytes = self.session.context_bytes + message.len();
        self.session.context_bytes = self.context_bytes + answer.bytes;
        self.session.conversation = answer.conversation;
        self.mended |= answer.mended;
        self.output.prose(answer.prose).await?;
        if let Some(xml) = answer.xml {
            self.output.emit(ChatEvent::Xml(xml)).await?;
        }
        if answer.empty {
            return Err(GeminiAppRuntimeError::EmptyReply.into());
        }
        Ok(answer.calls)
    }

    /// The message that asks for a rejected batch again. There is one per turn.
    async fn correct(&mut self, issue: XmlIssue, corrected: bool) -> Result<String, Stop> {
        let recovery = issue.recovery(Delivery::ValidatedBatch {
            settled: true,
            corrected,
        });
        self.output
            .emit(ChatEvent::Xml(XmlEvent::Rejected { issue, recovery }))
            .await?;
        if recovery != Recovery::RequestCorrection {
            return Err(GeminiAppRuntimeError::InvalidToolBatch {
                reason: issue.reason(),
            }
            .into());
        }
        Ok(self
            .session
            .framing()
            .correction(&self.request.tools, issue))
    }

    /// Answers the calls served here and hands the harness the others. The turn goes on with the
    /// answers unless the harness has something to run: then they wait for its results.
    async fn dispatch(&mut self, calls: XmlBatch) -> Result<ControlFlow<ChatStop, String>, Stop> {
        let calls = self
            .request
            .tools
            .dispatch(calls.into_calls(), MAX_LOCAL_BYTES)
            .await;
        for kind in calls.local_kinds {
            self.output.emit(ChatEvent::LocalTool(kind)).await?;
        }
        let answers = message::local_answers(&calls.local);
        if calls.client.is_empty() && !answers.is_empty() {
            return Ok(ControlFlow::Continue(answers));
        }
        for call in &calls.client {
            self.output.emit(ChatEvent::ToolCall(call.clone())).await?;
        }
        self.keep(&calls.client, answers);
        Ok(ControlFlow::Break(ChatStop::after_calls(
            !calls.client.is_empty(),
        )))
    }

    /// Keeps the session for the harness's next request.
    fn keep(&mut self, calls: &[ClientToolCall], unsent: String) {
        let Some(history) = self.history.take().filter(|_| !self.mended) else {
            return;
        };
        let session = &mut self.session;
        session.turns = session.turns.saturating_add(1);
        session.unsent = unsent;
        session.history_refs = self
            .request
            .tools
            .history()
            .map(HistorySpill::references)
            .unwrap_or_default();
        lock(&self.instance.sessions).keep(session.clone(), &history, &self.output.prose, calls);
    }
}

/// What the harness is given. It sees one reply, however many the turn takes: each further one
/// starts a paragraph.
struct Output {
    events: ChatEvents<GeminiAppRuntimeError>,
    prose: String,
    prose_break: bool,
    thinking: bool,
    thought_break: bool,
}

impl Output {
    const fn new(events: ChatEvents<GeminiAppRuntimeError>) -> Self {
        Self {
            events,
            prose: String::new(),
            prose_break: false,
            thinking: false,
            thought_break: false,
        }
    }

    fn next_reply(&mut self) {
        self.prose_break = !self.prose.is_empty();
        self.thought_break = self.thinking;
    }

    /// A thought between two pieces of prose would split them into separate items at the harness,
    /// whose history would then no longer match the session's. So thoughts end with the first prose.
    async fn thought(&mut self, mut new: String) -> Result<(), Stop> {
        if new.is_empty() || !self.prose.is_empty() {
            return Ok(());
        }
        if std::mem::take(&mut self.thought_break) {
            new.insert_str(0, "\n\n");
        }
        self.thinking = true;
        self.emit(ChatEvent::Thought(new)).await
    }

    async fn prose(&mut self, mut new: String) -> Result<(), Stop> {
        if new.is_empty() {
            return Ok(());
        }
        if std::mem::take(&mut self.prose_break) {
            let gap = if self.prose.ends_with('\n') {
                "\n"
            } else {
                "\n\n"
            };
            new.insert_str(0, gap);
        }
        self.prose.push_str(&new);
        self.emit(ChatEvent::Text(new)).await
    }

    async fn emit(&self, event: ChatEvent) -> Result<(), Stop> {
        self.events.send(Ok(event)).await.map_err(|_| Stop::Client)
    }
}
