//! The Gemini App runtime: turns over the visible chat of `gemini.google.com`, one Google
//! conversation per session, with the harness's tools emulated through the conversation.
//!
//! [`pool`](GeminiAppInstancePool) starts a `turn`, which picks its session in `sessions`, sends
//! messages through `client` and takes each reply apart with `reader`.

#![forbid(unsafe_code)]

mod client;
mod config;
mod error;
mod pool;
mod reader;
mod sessions;
#[cfg(any(test, feature = "test-support"))]
pub mod testing;
#[cfg(test)]
mod tests;
mod turn;

pub use config::GeminiAppInstanceConfig;
pub use error::GeminiAppRuntimeError;
pub use pool::GeminiAppInstancePool;
