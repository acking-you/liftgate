//! Gemini App runtime: turns over `gemini.google.com`'s user-facing chat (`StreamGenerate`),
//! one Google conversation per session, with client tools emulated through the conversation.

#![forbid(unsafe_code)]

mod client;
mod config;
mod error;
mod pool;
mod prompt;
#[cfg(any(test, feature = "test-support"))]
pub mod testing;
#[cfg(test)]
mod tests;
mod tools;
mod turn;

use std::time::Duration;

use liftgate_gemini_app_proto::error::AccountStatus;
use liftgate_types::canonical::{CanonicalMessage, CanonicalToolSpec};
use tokio::sync::mpsc;
use tokio_util::sync::DropGuard;

pub use config::GeminiAppInstanceConfig;
pub use error::GeminiAppRuntimeError;
pub use pool::GeminiAppInstancePool;

/// One turn to run against Gemini App.
pub struct GeminiAppTurnRequest {
    /// Model id; `gemini-app-auto` (or anything unrecognised) runs the account's default model.
    pub model: String,
    pub system_instructions: Option<String>,
    /// The full canonical conversation, oldest first.
    pub messages: Vec<CanonicalMessage>,
    pub client_tools: Vec<CanonicalToolSpec>,
    /// Plain chat with no harness tools or instructions (e.g. title generation).
    pub native_chat: bool,
    /// An auxiliary turn: never reuses or keeps a conversation.
    pub ephemeral: bool,
    pub timeout: Duration,
}

/// Why a Gemini App turn ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GeminiAppStopReason {
    EndTurn,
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

/// What a running Gemini App turn produces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GeminiAppStreamEvent {
    Xml(liftgate_xml_tools::XmlEvent),
    TextDelta(String),
    ToolCall {
        id: String,
        name: String,
        arguments_json: String,
        is_custom: bool,
    },
    Completed {
        stop_reason: GeminiAppStopReason,
    },
}

/// Handle to a running Gemini App turn; dropping it cancels the turn.
pub struct GeminiAppTurnStream {
    pub events_rx: mpsc::Receiver<Result<GeminiAppStreamEvent, GeminiAppRuntimeError>>,
    /// liftgate's id for the conversation.
    pub session_id: String,
    pub reused_conversation: bool,
    /// 1-based turn number inside the conversation.
    pub turn_index: u64,
    /// Where the messages new to Gemini start.
    pub delta_start_index: usize,
    _cancel: DropGuard,
}

/// Result of probing a Gemini App instance.
#[derive(Debug)]
pub struct GeminiAppProbeReport {
    pub account_status: AccountStatus,
    pub build_label: Option<String>,
}
