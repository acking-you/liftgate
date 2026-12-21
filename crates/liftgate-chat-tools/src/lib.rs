//! Client tools over a chat. A chat provider (Grok Bot, Gemini App) takes messages, not a tools
//! array and a history, so the harness's tools are listed for its model here, the model's calls
//! are resolved, and the harness's history is rendered as the text of one message. The provider
//! keeps its transport, its sessions and the decision when a reply is complete.

#![forbid(unsafe_code)]

pub mod prompt;
mod tools;

pub use tools::{
    ClientToolCall, Dispatch, ListedTool, LocalAnswer, LocalReply, ToolBridge, ToolCallOutcome,
};
