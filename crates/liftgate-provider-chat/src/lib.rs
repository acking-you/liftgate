//! What the providers reached through a chat share (Grok Bot, Gemini App). A chat takes one
//! message at a time, not a `tools` array and a history. Here is the turn such a provider runs
//! ([`ChatTurnRequest`], [`ChatTurnStream`]), the harness's tools as its model sees and calls them
//! ([`ToolBridge`], [`XmlFraming`]) and the harness's history as the text of a message
//! ([`message`]). The provider keeps its transport, its sessions and the decision when a reply is
//! complete.

#![forbid(unsafe_code)]

pub mod message;
mod tools;
mod turn;
mod xml;

pub use tools::{
    ClientToolCall, Dispatch, ListedTool, LocalAnswer, LocalReply, ToolBridge, ToolCallOutcome,
};
pub use turn::{
    ChatEnd, ChatError, ChatEvent, ChatEvents, ChatSession, ChatStartError, ChatStop,
    ChatTurnRequest, ChatTurnStream,
};
pub use xml::XmlFraming;
