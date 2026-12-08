//! Pure data, Protobuf v3 wire codec, Connect RPC v1 5-byte envelope framing, client headers,
//! transcript JSON parsers, and Desktop MCP reverse-bridge types for Grok Bot (`com.anysphere.sand`).
//!
//! This crate intentionally takes no async runtime, HTTP client, or filesystem/network I/O dependencies.

#![forbid(unsafe_code)]

pub mod connect;
pub mod desktop_mcp;
pub mod headers;
pub mod messages;
pub mod transcript;
pub mod wire;

pub use connect::{
    CONNECT_ENVELOPE_HEADER_BYTES, CONNECT_FLAG_COMPRESSED, CONNECT_FLAG_END_STREAM,
    CONNECT_PROTOCOL_VERSION, CONNECT_PROTOCOL_VERSION_HEADER, CONTENT_TYPE_CONNECT_STREAM_PROTO,
    CONTENT_TYPE_CONNECT_UNARY_PROTO, CONTENT_TYPE_JSON, ConnectCodecError,
    ConnectEndStreamResponse, ConnectEnvelopeDecoder, ConnectErrorCode, ConnectErrorDetail,
    ConnectFrame, ConnectWireError, DEFAULT_MAX_CONNECT_FRAME_BYTES, encode_connect_envelope,
    encode_connect_gzip_envelope, encode_connect_message_frame, encode_connect_proto_frame,
};
pub use desktop_mcp::{
    DEFAULT_VIRTUAL_MCP_CONFIG_JSON, DEFAULT_VIRTUAL_MCP_SERVER_ID, DesktopMcpContentBlock,
    DesktopMcpHttpMode, DesktopMcpHttpServerConfig, DesktopMcpListedServer, DesktopMcpOp,
    DesktopMcpResult, DesktopMcpServerConfig, DesktopMcpServerStatus, DesktopMcpStdioServerConfig,
    DesktopMcpToolInfo, DesktopMcpWireError, encode_desktop_mcp_result, parse_desktop_mcp_op,
};
pub use headers::{
    DEFAULT_CURSOR_WEBSITE_URL, DEFAULT_GROK_BOT_CLIENT_VERSION, DEFAULT_GROK_BOT_ENDPOINT,
    DEFAULT_GROK_BOT_MODEL_ID, GROK_BOT_BOX_NAMESPACE, GROK_BOT_CHAT_MODEL_ID, GROK_BOT_CLIENT_APP,
    GROK_BOT_CLIENT_SOURCE, GROK_BOT_CLIENT_TYPE, GrokBotClientOs, GrokBotHeaderOptions,
    GrokBotRpcWireKind, build_grok_bot_headers, build_grok_bot_rpc_url, build_grok_bot_user_agent,
    create_cursor_checksum,
};
pub use transcript::{
    TranscriptEntryBody, TranscriptEventEntry, TranscriptEventPayload, TranscriptMessageEntry,
    TranscriptNoticeEntry, TranscriptOtherEntry, TranscriptParseError, TranscriptSendMessageEntry,
    TranscriptSendMessagePayload, TranscriptToolCallEntry, parse_transcript_entry_body,
    parse_transcript_entry_str,
};
pub use wire::{ProtoDecodeError, ProtoEnum, ProtoMessage, ProtoReader, ProtoWriter, WireType};
