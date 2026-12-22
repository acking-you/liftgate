//! The web chat protocol of `gemini.google.com`: the tokens on the `/app` page, a
//! `StreamGenerate` request and its streamed reply. No runtime, HTTP client, I/O or credentials.
//!
//! Only the surface behind the visible chat is covered, on purpose: see `AGENTS.md`.

#![forbid(unsafe_code)]

mod conversation;
mod frame;
mod page;
mod provisional;
mod reply;
mod request;

pub use conversation::Conversation;
pub use page::PageTokens;
pub use reply::{Refusal, Reply, ReplyError};
pub use request::{GenerateRequest, ModelSelector};

/// The page a browser opens the chat with.
pub const PAGE_PATH: &str = "/app";
/// Where a message goes.
pub const GENERATE_PATH: &str =
    "/_/BardChatUi/data/assistant.lamda.BardFrontendService/StreamGenerate";
