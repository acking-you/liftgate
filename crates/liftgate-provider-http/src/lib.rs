//! Stateless native Platform HTTP/SSE client and streaming codecs for OpenAI, Anthropic, and Google Gemini.

pub mod codecs;
pub use liftgate_http_transport::{error, sse, transport};

pub use codecs::{
    CONTENT_FILTER_STOP_REASON, DiscoveredHttpModel, NativeDriverInput, NativeStreamEvent,
    NativeWireTool, OpenedDriverSseStep, PreparedWireMetrics, build_driver_http_request,
    discover_http_models, execute_driver_sse_step, min_continuation_output_tokens,
    open_driver_sse_step, probe_http_provider, pump_opened_driver_sse_step,
};
pub use error::PlatformApiError;
pub use transport::{DefaultHttpTransport, HttpJsonResponse, HttpRequestSpec, HttpSseTransport};

#[cfg(test)]
mod tests;
