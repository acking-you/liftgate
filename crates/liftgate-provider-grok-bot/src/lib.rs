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

use liftgate_provider_chat::ChatTurnRequest;
use liftgate_types::canonical::CanonicalMessage;

pub use config::GrokBotInstanceConfig;
pub use error::{GrokBotRuntimeError, RefusalKind};
pub use liftgate_grok_bot_proto::desktop_mcp::MCP_SERVER_ID;
pub use pool::GrokBotInstancePool;
pub use probe::GrokBotProbeReport;

/// One turn to run.
pub struct GrokBotTurnRequest {
    /// The turn before media retention, which decides whether a session's bot is reused.
    pub chat: ChatTurnRequest,
    /// `grok-bot-auto` or `grok-bot-chat` (native chat).
    pub model: String,
    /// The copy of the messages to send when media retention changed them, aligned with them.
    pub outbound_messages: Option<Vec<CanonicalMessage>>,
    /// The harness speaks Anthropic Messages, so it gets tool-call ids that protocol accepts.
    pub anthropic_tool_ids: bool,
    /// Plain chat with Grok Bot's own tools: no harness tools, instructions or plugins.
    pub native_chat: bool,
}

impl GrokBotTurnRequest {
    fn outbound(&self) -> &[CanonicalMessage] {
        self.outbound_messages
            .as_deref()
            .unwrap_or(&self.chat.messages)
    }
}
