//! The turn every chat provider runs: what it is asked, what it produces and how it fails.

use std::sync::Arc;
use std::time::Duration;

use liftgate_provider_activity::{HostedWebActivity, Report};
use liftgate_route_graph::ErrorClass;
use liftgate_tool_virtualizer::LocalReplyKind;
use liftgate_types::canonical::CanonicalMessage;
use liftgate_types::telemetry::ClientToolTransport;
use liftgate_xml_tools::XmlEvent;
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_util::sync::DropGuard;

use crate::{ClientToolCall, ToolBridge};

/// One turn to run.
pub struct ChatTurnRequest {
    pub system_instructions: Option<String>,
    /// The whole conversation, oldest message first.
    pub messages: Vec<CanonicalMessage>,
    pub tools: Arc<ToolBridge>,
    /// An auxiliary turn (a title): it neither continues nor keeps a session.
    pub ephemeral: bool,
    /// Nothing is lost without its answer: a title, a recap or a suggestion.
    pub dispensable: bool,
    pub timeout: Duration,
}

impl ChatTurnRequest {
    /// When a turn that starts now runs out of time.
    #[must_use]
    pub fn deadline(&self) -> Instant {
        let now = Instant::now();
        now.checked_add(self.timeout)
            .unwrap_or_else(|| now + Duration::from_secs(24 * 60 * 60))
    }
}

/// The session a turn runs in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatSession {
    /// liftgate's id for it.
    pub id: String,
    /// Whether it goes on from an earlier turn.
    pub reused: bool,
    /// The turn's number in it, from 1.
    pub turn_index: u64,
    /// Index of the first message that is new to the provider.
    pub delta_start: usize,
    pub tool_transport: ClientToolTransport,
}

/// What a running turn produces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChatEvent {
    /// Payload-free diagnostics of the tool calls in a reply's text. Never sent as model output.
    Xml(XmlEvent),
    Text(String),
    /// A tool call the harness runs, with the id the harness sees.
    ToolCall(ClientToolCall),
    /// A tool call answered here (tool search, a history read, a disabled tool).
    LocalTool(LocalReplyKind),
    /// The provider's own web search or page read.
    HostedWeb(HostedWebActivity, Report),
    Completed(ChatEnd),
}

/// How a turn ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChatEnd {
    pub stop: ChatStop,
    /// The text the provider's conversation held when the model wrote its last reply. Only for a
    /// chat that forgets what no longer fits without saying so: a harness has to compact in time,
    /// and the chat gives it no token counts to go by.
    pub context_bytes: Option<usize>,
}

/// Why a turn ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatStop {
    EndTurn,
    /// The turn ends on tool calls for the harness.
    ToolUse,
}

impl ChatStop {
    #[must_use]
    pub const fn after_calls(any: bool) -> Self {
        if any { Self::ToolUse } else { Self::EndTurn }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::EndTurn => "end_turn",
            Self::ToolUse => "tool_use",
        }
    }
}

/// A chat runtime's failure, as routing and clients act on it.
pub trait ChatError: std::error::Error + Send + Sync + 'static {
    /// The class failover and cooldowns act on.
    fn error_class(&self) -> ErrorClass;

    /// Whether the failure is about the model alone, so that others of the instance may work.
    fn is_model_only(&self) -> bool {
        false
    }

    /// How long the provider asked to be left alone.
    fn retry_after_ms(&self) -> Option<u64>;

    /// Whether the turn ran out of its own time.
    fn is_turn_timeout(&self) -> bool;
}

/// The sending end of a turn's events.
pub type ChatEvents<E> = mpsc::Sender<Result<ChatEvent, E>>;

/// A running turn. Dropping it ends the turn.
pub struct ChatTurnStream<E> {
    pub session: ChatSession,
    events: mpsc::Receiver<Result<ChatEvent, E>>,
    _cancel: DropGuard,
}

impl<E> ChatTurnStream<E> {
    /// A turn that sends its events to `events` until `cancel` ends it.
    #[must_use]
    pub const fn new(
        session: ChatSession,
        events: mpsc::Receiver<Result<ChatEvent, E>>,
        cancel: DropGuard,
    ) -> Self {
        Self {
            session,
            events,
            _cancel: cancel,
        }
    }

    /// The next event; `None` once the turn's task is gone. Cancel-safe.
    pub async fn next(&mut self) -> Option<Result<ChatEvent, E>> {
        self.events.recv().await
    }
}

impl<E> std::fmt::Debug for ChatTurnStream<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatTurnStream")
            .field("session", &self.session)
            .finish_non_exhaustive()
    }
}

/// A turn that did not start, and the session it would have continued.
#[derive(Debug, thiserror::Error)]
#[error("the chat provider could not start the turn")]
pub struct ChatStartError<E: std::error::Error + 'static> {
    #[source]
    pub source: E,
    pub session: Option<Box<ChatSession>>,
}

impl<E: std::error::Error + 'static> From<E> for ChatStartError<E> {
    fn from(source: E) -> Self {
        Self {
            source,
            session: None,
        }
    }
}
