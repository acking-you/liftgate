//! The Grok Bot runtime: turns over Cursor's `aiserver.v1.GrokBotService` Connect RPC, each
//! session on a hidden bot of its own, with the harness's tools served to the bot through a
//! reverse desktop MCP channel; plus the connection test and plan quota.

#![forbid(unsafe_code)]

mod client;
mod config;
mod error;
mod mux;
mod pool;
mod probe;
mod prompt;
mod quota;
mod route;
#[cfg(any(test, feature = "test-support"))]
pub mod testing;
mod tools;
mod turn;
mod upload;
mod warm;
mod worker;

use std::time::Duration;

use liftgate_provider_stateful::adapters::HostedWebActivity;
use liftgate_tool_virtualizer::{LocalReplyKind, McpSessionCatalog};
use liftgate_types::canonical::{CanonicalMessage, CanonicalToolSpec};
use tokio::sync::mpsc;
use tokio_util::sync::DropGuard;

pub use config::GrokBotInstanceConfig;
pub use error::{GrokBotRuntimeError, RefusalKind};
pub use liftgate_grok_bot_proto::desktop_mcp::MCP_SERVER_ID;
pub use pool::GrokBotInstancePool;
pub use probe::GrokBotProbeReport;
pub use tools::anthropic_grok_bot_tool_id;

/// One turn to run.
pub struct GrokBotTurnRequest {
    /// `grok-bot-auto` or `grok-bot-chat` (native chat).
    pub model: String,
    pub system_instructions: Option<String>,
    /// The conversation before media retention, which decides whether a session's bot is
    /// reused.
    pub messages: Vec<CanonicalMessage>,
    /// The copy to send when media retention changed it, aligned with `messages`.
    pub outbound_messages: Option<Vec<CanonicalMessage>>,
    /// Tool-call ids go to the client as [`anthropic_grok_bot_tool_id`]s.
    pub anthropic_tool_ids: bool,
    pub client_tools: Vec<CanonicalToolSpec>,
    pub virtualized_catalog: Option<McpSessionCatalog>,
    /// Gateway-local conversation reader, scoped to this bot.
    pub history_spill: Option<liftgate_spill::HistorySpill>,
    /// Plain chat with Grok Bot's own tools: no harness tools, instructions or plugins.
    pub native_chat: bool,
    /// An auxiliary turn (a title): its bot is deleted afterwards and no session is kept.
    pub ephemeral: bool,
    pub timeout: Duration,
}

impl GrokBotTurnRequest {
    fn outbound(&self) -> &[CanonicalMessage] {
        self.outbound_messages.as_deref().unwrap_or(&self.messages)
    }
}

/// Why a turn ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GrokBotStopReason {
    EndTurn,
    /// The turn ends on client tool calls.
    ToolUse,
}

impl GrokBotStopReason {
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
pub enum GrokBotStreamEvent {
    /// Internal, payload-free fallback diagnostics. Never sent as model output.
    Xml(liftgate_xml_tools::XmlEvent),
    TextDelta(String),
    /// A harness tool call, with the bot's id for it.
    ToolCall {
        id: String,
        name: String,
        arguments_json: String,
        is_custom: bool,
        patch_repaired: bool,
    },
    /// The bot's own web search or fetch.
    HostedWeb(HostedWebActivity, liftgate_provider_activity::Report),
    /// A tool call answered locally (tool search, a disabled tool).
    ZeroRttLocalTool {
        kind: LocalReplyKind,
    },
    Completed {
        stop_reason: GrokBotStopReason,
    },
}

/// Session state at a failed warm checkout, before a stream was available.
#[derive(Debug)]
pub struct GrokBotWarmStart {
    pub tool_transport: liftgate_types::telemetry::ClientToolTransport,
    pub session_id: String,
    pub turn_index: u64,
    pub delta_start_index: usize,
}

#[derive(Debug, thiserror::Error)]
#[error("Grok Bot could not start the turn")]
pub struct GrokBotStartError {
    #[source]
    pub source: GrokBotRuntimeError,
    pub warm: Option<Box<GrokBotWarmStart>>,
}

impl From<GrokBotRuntimeError> for GrokBotStartError {
    fn from(source: GrokBotRuntimeError) -> Self {
        Self { source, warm: None }
    }
}

/// A running turn's events. Dropping it interrupts the turn.
pub struct GrokBotTurnStream {
    pub events_rx: mpsc::Receiver<Result<GrokBotStreamEvent, GrokBotRuntimeError>>,
    /// liftgate's id for the session.
    pub session_id: String,
    pub reused_warm_session: bool,
    pub tool_transport: liftgate_types::telemetry::ClientToolTransport,
    /// The session's turn number, from 1.
    pub turn_index: u64,
    /// Where the messages new to the bot start.
    pub delta_start_index: usize,
    _cancel: DropGuard,
}

impl std::fmt::Debug for GrokBotTurnStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GrokBotTurnStream")
            .field("session_id", &self.session_id)
            .field("reused_warm_session", &self.reused_warm_session)
            .field("turn_index", &self.turn_index)
            .finish_non_exhaustive()
    }
}
