//! The Gemini App runtime: turns over the visible chat of `gemini.google.com`, one Google
//! conversation per session, with the harness's tools emulated through the conversation.

#![forbid(unsafe_code)]

mod client;
mod config;
mod conversations;
mod error;
mod pool;
#[cfg(any(test, feature = "test-support"))]
pub mod testing;
#[cfg(test)]
mod tests;
mod turn;

use std::time::Duration;

use liftgate_chat_tools::ClientToolCall;
use liftgate_tool_virtualizer::{LocalReplyKind, McpSessionCatalog};
use liftgate_types::canonical::{CanonicalMessage, CanonicalToolSpec};
use tokio::sync::mpsc;
use tokio_util::sync::DropGuard;

pub use config::GeminiAppInstanceConfig;
pub use error::GeminiAppRuntimeError;
pub use pool::GeminiAppInstancePool;

/// One turn to run on the account's default model, or the one the instance selects.
pub struct GeminiAppTurnRequest {
    pub system_instructions: Option<String>,
    /// The whole conversation, oldest message first.
    pub messages: Vec<CanonicalMessage>,
    pub client_tools: Vec<CanonicalToolSpec>,
    pub virtualized_catalog: Option<McpSessionCatalog>,
    /// Gateway-local reader of the history this conversation left out.
    pub history_spill: Option<liftgate_spill::HistorySpill>,
    /// An auxiliary turn (a title): it neither continues nor keeps a conversation.
    pub ephemeral: bool,
    pub timeout: Duration,
}

/// Why a turn ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GeminiAppStopReason {
    EndTurn,
    /// The turn ends on client tool calls.
    ToolUse,
}

impl GeminiAppStopReason {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::EndTurn => "end_turn",
            Self::ToolUse => "tool_use",
        }
    }
}

/// What a running turn produces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GeminiAppStreamEvent {
    /// Payload-free tool-call diagnostics. Never sent as model output.
    Xml(liftgate_xml_tools::XmlEvent),
    ThoughtDelta(String),
    TextDelta(String),
    ToolCall(ClientToolCall),
    /// A tool call answered here (tool search, a history read, a disabled tool).
    LocalTool(LocalReplyKind),
    Completed {
        stop_reason: GeminiAppStopReason,
        /// The text the conversation held when Gemini wrote its last reply.
        context_bytes: usize,
    },
}

/// A running turn's events. Dropping it cancels the turn.
pub struct GeminiAppTurnStream {
    pub events_rx: mpsc::Receiver<Result<GeminiAppStreamEvent, GeminiAppRuntimeError>>,
    /// liftgate's id for the session.
    pub session_id: String,
    pub reused_conversation: bool,
    /// The session's turn number, from 1.
    pub turn_index: u64,
    /// Where the messages new to Gemini start.
    pub delta_start_index: usize,
    _cancel: DropGuard,
}
