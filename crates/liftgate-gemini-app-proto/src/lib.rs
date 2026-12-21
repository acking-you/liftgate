//! The web chat protocol of `gemini.google.com`: the session cookie, the tokens on the `/app`
//! page, `StreamGenerate` requests and their streamed replies. No runtime, HTTP client or I/O.
//!
//! Only the surface behind the visible chat is covered, on purpose: see `AGENTS.md`.

#![forbid(unsafe_code)]

mod cookie;
mod reply;
mod request;

pub use cookie::{CookieError, SessionCookie};
pub use reply::{Refusal, Reply, ReplyError};
pub use request::{Bootstrap, Conversation, GenerateRequest, ModelSelector};

/// The only origin a session cookie may be sent to.
pub const ORIGIN: &str = "https://gemini.google.com";
pub const BOOTSTRAP_PATH: &str = "/app";
pub const GENERATE_PATH: &str =
    "/_/BardChatUi/data/assistant.lamda.BardFrontendService/StreamGenerate";
