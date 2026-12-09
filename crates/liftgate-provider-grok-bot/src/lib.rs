//! Connect RPC runtime, per-instance multiplexed transcript and Desktop MCP worker pool,
//! warm session continuations, connectivity probe, model discovery, and plan-quota reader
//! for Grok Bot (`com.anysphere.sand` on `api2.cursor.sh`).

#![forbid(unsafe_code)]

pub mod client;
pub mod error;
pub mod pool;
pub mod probe;
pub mod quota;
pub mod worker;

pub use client::{
    ConnectServerStream, DEFAULT_CONNECT_TIMEOUT, DEFAULT_UNARY_RPC_TIMEOUT,
    DEFAULT_WATCH_STREAM_TIMEOUT, GrokBotInstanceConfig, GrokBotRpcClient,
    MAX_CONNECT_STREAM_FRAME_BYTES, UnaryCallOptions,
};
pub use error::GrokBotRuntimeError;
pub use liftgate_provider_stateful::adapters::{DynamicToolDisposition, HostedWebActivity};
pub use liftgate_tool_virtualizer::LocalReplyKind;
pub use pool::GrokBotInstancePool;
pub use probe::{
    GrokBotProbeReport, discover_models, map_available_models_response, probe_instance,
    validate_sand_access_status,
};
pub use quota::{
    ProviderQuotaSnapshot, build_plan_quota_snapshot, format_usd_cents, read_plan_quota,
};
pub use worker::{
    DEFAULT_MAX_MCP_SUSPENSION_AGE, DEFAULT_MAX_WARM_SESSIONS_PER_INSTANCE,
    DEFAULT_MUX_READY_TIMEOUT, DEFAULT_TURN_STEP_TIMEOUT, DEFAULT_WARM_SESSION_IDLE_TTL,
    GrokBotImageAttachment, GrokBotInstanceWorker, GrokBotPoolOptions, GrokBotStreamEvent,
    GrokBotToolHandler, GrokBotToolResult, GrokBotTurnRequest, GrokBotTurnStream,
    PARALLEL_TOOL_CALL_SETTLE_WINDOW, anthropic_grok_bot_tool_id,
};
