//! One turn: sends what the harness has, and what the model asks of this gateway, until there is an
//! answer or a call for the harness.

use std::ops::ControlFlow;
use std::sync::Arc;
use std::time::Duration;

use liftgate_browser_bridge::{Answer as News, BridgeError, BrowserBridge, Failure};
use liftgate_provider_chat::{
    ChatEnd, ChatEvent, ChatEvents, ChatSession, ChatStop, ChatTurnRequest, XmlFraming,
    message::{self, ImageSupport, Outgoing},
};
use liftgate_types::telemetry::ClientToolTransport;
use liftgate_xml_tools::{Delivery, FallbackReason, Recovery, XmlBatch, XmlEvent, XmlIssue};
use serde_json::{Value, json};
use tokio::time::{Instant, timeout, timeout_at};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    SITE,
    error::GeminiAppError,
    pace::Pace,
    reader::{Answer, Reader, Shown},
    runtime::Mode,
};

/// Local tool output sent back in one message.
const MAX_LOCAL_BYTES: usize = 100_000;
/// Messages a turn sends on its own: format corrections and local tool results.
const MAX_FOLLOW_UPS: usize = 8;
/// Tools past this much of the list keep only their names.
const MAX_TOOL_LIST_BYTES: usize = 128 * 1024;
/// How long the page's script may say nothing at all. It speaks up every few seconds while it waits
/// for an answer, and gives up by itself when none comes.
const SILENCE: Duration = Duration::from_secs(180);
const HOST_RULE: &str = "Put each block in a ```text code fence of its own, whatever is said above: this page reads everything else as Markdown. Do NOT use built-in code execution, Canvas, image generation or connected-app tools instead. The number of replies is limited and each is slow, so put every call you can already make in one reply: all the files to read, all the searches, all the edits that do not depend on a result.";

/// Why a turn stopped early.
enum Stop {
    /// The client went away.
    Client,
    Failed(GeminiAppError),
}

impl<E: Into<GeminiAppError>> From<E> for Stop {
    fn from(err: E) -> Self {
        Self::Failed(err.into())
    }
}

pub(crate) struct Turn {
    bridge: Arc<BrowserBridge>,
    pace: Arc<Pace>,
    mode: Mode,
    request: ChatTurnRequest,
    /// liftgate's id for the turn, which also frames its tool calls.
    id: String,
    output: Output,
    /// The text the chat held when the model wrote its last reply.
    context_bytes: usize,
    /// Why the page took no message last.
    stuck: Option<Failure>,
    deadline: Instant,
}

impl Turn {
    pub(crate) fn new(
        bridge: Arc<BrowserBridge>,
        pace: Arc<Pace>,
        mode: Mode,
        request: ChatTurnRequest,
        events: ChatEvents<GeminiAppError>,
    ) -> Self {
        Self {
            deadline: request.deadline(),
            bridge,
            pace,
            mode,
            request,
            id: Uuid::new_v4().to_string(),
            output: Output::new(events),
            context_bytes: 0,
            stuck: None,
        }
    }

    /// The session as the caller is told of it: a new one each time.
    pub(crate) fn chat_session(&self) -> ChatSession {
        ChatSession {
            id: self.id.clone(),
            reused: false,
            turn_index: 1,
            delta_start: 0,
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
            Err(_) => Err(GeminiAppError::Timeout {
                elapsed_ms: u64::try_from(self.request.timeout.as_millis()).unwrap_or(u64::MAX),
            }),
        };
        // A client that stopped reading holds only its own turn, until it goes away.
        let _ = self.output.events.send(ended).await;
    }

    async fn drive(&mut self) -> Result<ChatStop, Stop> {
        let mut prompt = self.opening().await?;
        let mut corrected = false;
        for _ in 0..=MAX_FOLLOW_UPS {
            let Answer { calls, text, .. } = self.exchange(&prompt).await?;
            let follow_up = match calls.issue() {
                Some(issue) => {
                    self.correct(issue, std::mem::replace(&mut corrected, true))
                        .await?
                }
                None => match self.dispatch(calls).await? {
                    ControlFlow::Continue(answers) => answers,
                    ControlFlow::Break(stop) => return Ok(stop),
                },
            };
            // The next message is a chat of its own, so it carries this one.
            prompt.push_str(&format!(
                "\n\n<assistant>\n{text}\n</assistant>\n\n{follow_up}"
            ));
        }
        Err(GeminiAppError::LocalToolLimit.into())
    }

    /// The tools, the harness's instructions and its whole history.
    async fn opening(&self) -> Result<String, Stop> {
        let tools = &self.request.tools;
        let list = (!tools.is_empty()).then(|| {
            self.framing()
                .tool_list(tools, HOST_RULE, MAX_TOOL_LIST_BYTES)
        });
        let outgoing = Outgoing {
            preamble: message::opening(
                list.as_deref(),
                self.request.system_instructions.as_deref(),
            ),
            messages: &self.request.messages,
            start: 0,
            images: ImageSupport::TextOnly,
            max_units: usize::MAX,
        };
        Ok(outgoing.render(tools.history()).await?.text)
    }

    fn framing(&self) -> XmlFraming {
        XmlFraming::of_session(&self.id)
    }

    /// Sends one message and reads its answer to the end, giving out its prose. Its calls are only
    /// checked: none runs before the whole batch is known to be valid.
    async fn exchange(&mut self, prompt: &str) -> Result<Answer, Stop> {
        self.output.next_reply();
        let pace = Arc::clone(&self.pace);
        for _ in 0..2 {
            let mut message = pace.message(self.request.dispensable).await?;
            let attempt = self.attempt(prompt).await;
            match &attempt {
                Ok(Some(_)) => message.note(None),
                Ok(None) => message.note(Some(&GeminiAppError::Silent)),
                Err(Stop::Failed(err)) => message.note(Some(err)),
                Err(Stop::Client) => {}
            }
            drop(message);
            if let Some(answer) = attempt? {
                self.context_bytes = prompt.len();
                if answer.empty {
                    return Err(GeminiAppError::EmptyReply.into());
                }
                return Ok(answer);
            }
        }
        Err(self
            .stuck
            .take()
            .map_or(GeminiAppError::Silent, |failure| {
                BridgeError::Failed(failure).into()
            })
            .into())
    }

    /// `None` when no answer began, or the page got stuck before one did.
    async fn attempt(&mut self, prompt: &str) -> Result<Option<Answer>, Stop> {
        let bridge = Arc::clone(&self.bridge);
        let mut call = bridge.call(
            SITE,
            "turn",
            json!({
                "prompt": prompt,
                "model": self.mode.model,
                "level": self.mode.level.name(),
                "brief": self.request.ephemeral,
            }),
        )?;
        let tools = Arc::clone(&self.request.tools);
        let mut reader = Reader::new(&tools, (!tools.is_empty()).then(|| self.framing().parser()));
        let mut began = false;
        loop {
            let news = match timeout(SILENCE, call.next()).await {
                Ok(Err(BridgeError::Failed(failure))) if failure.kind == "page" && !began => {
                    tracing::info!(%failure, "the Gemini page got stuck; sending the message once more");
                    self.stuck = Some(failure);
                    return Ok(None);
                }
                Ok(news) => news?,
                Err(_) if began => return Err(GeminiAppError::Silent.into()),
                Err(_) => return Ok(None),
            };
            match news {
                News::Event(Value::Null) => {}
                News::Event(event) => {
                    let shown = shown(event)?;
                    began |= !shown.blocks.is_empty();
                    let new = reader.look(&shown);
                    self.output.prose(new).await?;
                }
                News::Done(result) => {
                    let mut answer = reader.finish(&shown(result)?);
                    self.output.prose(std::mem::take(&mut answer.prose)).await?;
                    if let Some(xml) = answer.xml.take() {
                        self.output.emit(ChatEvent::Xml(xml)).await?;
                    }
                    return Ok(Some(answer));
                }
            }
        }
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
            return Err(GeminiAppError::InvalidToolBatch {
                reason: issue.reason(),
            }
            .into());
        }
        Ok(self.framing().correction(&self.request.tools, issue))
    }

    /// Answers the calls served here and hands the harness the others. The turn goes on with the
    /// answers unless the harness has something to run.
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
        // Answers beside calls for the harness are lost with this chat: the model asks again.
        let any = !calls.client.is_empty();
        for call in calls.client {
            self.output.emit(ChatEvent::ToolCall(call)).await?;
        }
        Ok(ControlFlow::Break(ChatStop::after_calls(any)))
    }
}

fn shown(value: Value) -> Result<Shown, GeminiAppError> {
    serde_json::from_value(value).map_err(|_| GeminiAppError::UnreadableAnswer)
}

/// What the harness is given. It sees one reply, however many the turn takes: each further one
/// starts a paragraph.
struct Output {
    events: ChatEvents<GeminiAppError>,
    prose: String,
    prose_break: bool,
}

impl Output {
    const fn new(events: ChatEvents<GeminiAppError>) -> Self {
        Self {
            events,
            prose: String::new(),
            prose_break: false,
        }
    }

    fn next_reply(&mut self) {
        self.prose_break = !self.prose.is_empty();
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
