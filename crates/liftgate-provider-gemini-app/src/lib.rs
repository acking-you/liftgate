//! The Gemini App runtime: turns over the visible chat of `gemini.google.com`, on its own page in
//! the browser the person uses. The page makes every request. The harness's tools are emulated in
//! the conversation.
//!
//! [`runtime`](GeminiAppRuntime) starts a `turn`, which sends messages through the browser bridge
//! and takes each answer apart with `reader`. A chat holds one message: every request of a harness
//! brings its whole history, so there is nothing to keep between them. All of them share the
//! `pace` at which the chat is used.

#![forbid(unsafe_code)]

mod error;
mod pace;
mod quota;
mod reader;
mod runtime;
#[cfg(any(test, feature = "test-support"))]
pub mod testing;
#[cfg(test)]
mod tests;
mod turn;
mod usage;

pub use error::GeminiAppError;
pub use runtime::{GeminiAppRuntime, Level, Mode};

/// The name of the scripts for the site in the browser extension.
const SITE: &str = "gemini";
