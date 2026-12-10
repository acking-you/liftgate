//! Grok Bot's wire formats: the `aiserver.v1` Protobuf messages liftgate uses, Connect
//! framing and errors, the desktop app's request headers, and the JSON of transcript entries
//! and desktop MCP requests. No async runtime, HTTP or I/O.

#![forbid(unsafe_code)]

pub mod connect;
pub mod desktop_mcp;
pub mod headers;
pub mod messages;
pub mod transcript;

pub use connect::{ConnectError, ConnectErrorCode, Frame, FrameDecoder, FrameError, encode_frame};
pub use messages::rpc;
