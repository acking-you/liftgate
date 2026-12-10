use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex, RwLock,
    atomic::{AtomicU32, Ordering},
};
use std::time::{SystemTime, UNIX_EPOCH};

use liftgate_tool_virtualizer::strip_call_prefix;
use liftgate_types::{
    acp::{AcpPromptBlock, AcpUsage, AvailableModel, compute_cache_hit_bps},
    canonical::{
        AuxiliaryTaskKind, CanonicalMessage, CanonicalPart, CanonicalRole, CanonicalToolKind,
        CanonicalToolSpec, NormalizedTurnRequest, ProtocolDeveloperSlot, ReasoningEffort,
    },
    config::{
        CacheHitThresholdBps, ContextCaptureDiskMib, ContextCaptureRecordLimit, LowCacheRecordLimit,
    },
    harness_prompt::{DetectedHarness, explain_developer_slot_rewrites},
    pricing::{
        ModelPrice, PricingResponse, UsageResponse, UsageSeriesResponse, UsageSummary, UsageTokens,
    },
    provider::OptimizationMode,
    session_key::{WebToolBridgeConfig, truncate_head_tail_lines},
    telemetry::{
        AutoUpdateTelemetrySummary, CacheTelemetrySummary, CapturedAcpPromptBlock,
        CapturedForwardedTool, CapturedFullMessage, CapturedFullPart, CapturedInjectedBlock,
        CapturedMessageSummary, CapturedToolSpec, ContextCaptureDetailResponse,
        ContextCaptureRecord, ContextCaptureSummary, ContextCapturesResponse, ContextRewrite,
        ContextRewriteKind, ContextSegment, ContextSegmentKey, ElasticIoTelemetry,
        ForwardedToolKind, FullContextPayload, GatewayMetricsSummary, InjectedBlockKind,
        LowCacheDiagnosticCause, LowCacheFullRequestPayload, LowCacheHitReason, LowCacheHitRecord,
        LowCacheHitsResponse, LowCachePayloadDetailResponse, LowCacheRequestCapture,
        LowCacheRequestMetrics, LowCacheRoutingStrategy, ProviderHostPromptTrace, TaskPhase,
        TaskProtocol, TaskSnapshot, ToolCallDetail, ToolCallTelemetrySummary, ToolCallsResponse,
        UpstreamWireSummary,
    },
};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, broadcast, watch};
use uuid::Uuid;

use crate::context_capture::{
    CaptureCommit, CaptureTicket, ContextCaptureConfig, ContextCaptureIoError, ContextCaptureStore,
    ContextCaptureUpdate, encode_payload, payload_file_name, read_payload,
};
use crate::provider_runtime::ProviderRuntimeRegistry;
use crate::tool_calls::{
    PendingLedgerFlush, ToolCallLimits, ToolCallOutcome, ToolCallStart, ToolCallStore,
    ToolCallTaskContext, ToolFailureEntry, ToolFailureLedgerLimits,
};
use crate::usage_ledger::{PreparedLedger, PriceBook, PriceUpdate, UsageLedger};
use liftgate_quota_ledger::{PreparedQuotaLedger, QuotaLedger};

const MAX_RECENT_TASKS: usize = 100;
const MAX_PROMPT_PREVIEW_CHARS: usize = 180;
const MAX_OUTPUT_PREVIEW_CHARS: usize = 240;
/// Bytes of a running turn's latest answer kept for the dashboard (`TaskSnapshot::output_tail`).
const MAX_OUTPUT_TAIL_BYTES: usize = 2048;
const PERSISTED_CACHE_SCHEMA_VERSION: u32 = 1;
const MAX_INLINE_SYSTEM_APPEND_BYTES: usize = 16 * 1024;
const MAX_INLINE_TOOLS_DELTA_BYTES: usize = 8 * 1024;
const MAX_INLINE_OUTBOUND_PROMPT_BYTES: usize = 24 * 1024;
const MAX_INLINE_MESSAGE_DIGESTS: usize = 24;
const MAX_INLINE_MESSAGE_EXCERPT_CHARS: usize = 600;
/// Bounds applied while materializing a request payload for disk.
#[derive(Clone, Copy, Debug)]
struct PayloadBudget {
    per_part: usize,
    total: usize,
    /// Largest single base64 image kept as a preview.
    per_image: usize,
    /// Base64 image bytes kept per payload, separate from the text budget.
    images_total: usize,
}

const LOW_CACHE_PAYLOAD_BUDGET: PayloadBudget = PayloadBudget {
    per_part: 256 * 1024,
    total: 2 * 1024 * 1024,
    per_image: 256 * 1024,
    images_total: 1024 * 1024,
};
const CONTEXT_CAPTURE_PAYLOAD_BUDGET: PayloadBudget = PayloadBudget {
    per_part: 1024 * 1024,
    total: 16 * 1024 * 1024,
    per_image: 2 * 1024 * 1024,
    images_total: 8 * 1024 * 1024,
};
/// Bounds for the before / after texts kept per gateway context rewrite.
const CONTEXT_REWRITE_BUDGET: PayloadBudget = PayloadBudget {
    per_part: 256 * 1024,
    total: 4 * 1024 * 1024,
    per_image: 0,
    images_total: 0,
};
/// Bounds for forwarded tool definitions and injected system blocks kept per capture.
const CONTEXT_STRUCTURE_BUDGET: PayloadBudget = PayloadBudget {
    per_part: 256 * 1024,
    total: 4 * 1024 * 1024,
    per_image: 0,
    images_total: 0,
};
/// Error text kept in a failed turn's capture payload, and its preview on the index row.
const MAX_CAPTURED_ERROR_BYTES: usize = 16 * 1024;
const MAX_CAPTURED_ERROR_PREVIEW_CHARS: usize = 240;
/// Request body kept verbatim when the gateway could not parse or normalize it.
const MAX_CAPTURED_RAW_REQUEST_BYTES: usize = 8 * 1024 * 1024;
/// Tool-call details attached to a failed turn's capture.
const MAX_FAILURE_TOOL_CALLS: usize = 64;
const MAX_FAILURE_TOOL_CALL_BYTES: usize = 4 * 1024 * 1024;
/// Reasoning / output text retained per turn for full-context capture.
const MAX_CAPTURED_TURN_TEXT_BYTES: usize = 1024 * 1024;
/// Sessions whose latest context composition is kept for the tool catalog view.
const MAX_SESSION_CONTEXT_SAMPLES: usize = 256;
/// Rough token cost charged per image when estimating context composition.
const IMAGE_TOKENS_ESTIMATE: u64 = 1_000;

const _: () = assert!(
    LOW_CACHE_PAYLOAD_BUDGET.per_part <= LOW_CACHE_PAYLOAD_BUDGET.total
        && CONTEXT_CAPTURE_PAYLOAD_BUDGET.per_part <= CONTEXT_CAPTURE_PAYLOAD_BUDGET.total
        && CONTEXT_REWRITE_BUDGET.per_part <= CONTEXT_REWRITE_BUDGET.total
        && CONTEXT_STRUCTURE_BUDGET.per_part <= CONTEXT_STRUCTURE_BUDGET.total
        && LOW_CACHE_PAYLOAD_BUDGET.per_image <= LOW_CACHE_PAYLOAD_BUDGET.images_total
        && CONTEXT_CAPTURE_PAYLOAD_BUDGET.per_image <= CONTEXT_CAPTURE_PAYLOAD_BUDGET.images_total,
    "a single payload part must fit inside its payload budget"
);

const fn default_persisted_schema_version() -> u32 {
    PERSISTED_CACHE_SCHEMA_VERSION
}

const fn default_true() -> bool {
    true
}

/// Configuration for cumulative prompt-cache accounting and persisted low-cache-hit diagnostics.
#[derive(Clone, Debug)]
pub struct CacheTelemetryConfig {
    /// Optional path to `~/.liftgate/cache-telemetry.json` for durable persistence across restarts.
    pub persist_path: Option<PathBuf>,
    /// Optional path to `~/.liftgate/settings.json` so live Web UI config edits survive restarts.
    pub settings_path: Option<PathBuf>,
    /// Maximum number of low-cache-hit records retained (`1_000` by default; `0` disables recording).
    pub max_low_cache_records: LowCacheRecordLimit,
    /// Basis-point threshold (`5_000` = `50.00%` by default) below which a turn is recorded.
    pub low_cache_threshold_bps: CacheHitThresholdBps,
    /// Persist full request payload details & message breakdown for low-cache turns (`true` by default).
    pub capture_request_details: bool,
}

impl Default for CacheTelemetryConfig {
    fn default() -> Self {
        Self {
            persist_path: None,
            settings_path: None,
            max_low_cache_records: LowCacheRecordLimit::default(),
            low_cache_threshold_bps: CacheHitThresholdBps::default(),
            capture_request_details: true,
        }
    }
}

/// Complete [`TelemetryHub`] configuration.
#[derive(Clone, Debug, Default)]
pub struct TelemetryConfig {
    pub cache: CacheTelemetryConfig,
    /// Bounds of the per-call tool I/O ring buffer (enabled by default).
    pub tool_calls: ToolCallLimits,
    /// Optional durable `tool-failures.jsonl` ledger path (`None` keeps failures in memory only).
    pub tool_failures_path: Option<PathBuf>,
    /// Bounds for the durable `tool-failures.jsonl` ledger.
    pub tool_failure_limits: ToolFailureLedgerLimits,
    /// Opt-in full-context capture (disabled by default).
    pub context_capture: ContextCaptureConfig,
    /// Where custom model prices persist (`~/.liftgate/model-pricing.json`); `None` keeps them in
    /// memory only.
    pub pricing_path: Option<PathBuf>,
    /// Where per-model usage and its quarter-hour history persist
    /// (`~/.liftgate/usage-ledger.json`); `None` keeps them in memory only.
    pub usage_path: Option<PathBuf>,
    /// Where plan-quota samples persist for the USD window estimates
    /// (`~/.liftgate/quota-samples.json`); `None` keeps them in memory only.
    pub quota_samples_path: Option<PathBuf>,
}

/// Latest context composition observed for a session, used by the tool catalog view.
#[derive(Clone, Debug)]
pub struct SessionContextSample {
    pub model_id: String,
    pub captured_at_unix_ms: u64,
    /// Message-derived segments plus `<client_tools_update>`; wire-tool and bridge-prompt
    /// segments are added from the live MCP handle when the catalog is built.
    pub segments: Vec<ContextSegment>,
}

/// Borrowed zero-copy turn context passed to [`ActiveTaskGuard::complete_with_diagnostics`]
/// so full request metrics and payloads are materialized ONLY when a turn actually falls
/// below the low-cache-hit threshold.
pub struct TurnCompletionDiagnostics<'a> {
    pub routing_strategy: LowCacheRoutingStrategy,
    pub delta_start_index: usize,
    pub session_turn_index: u64,
    pub session_idle_ms: Option<u64>,
    pub previous_session_context_tokens: u64,
    pub model_switched: bool,
    pub previous_model: Option<&'a str>,
    pub previous_response_id: Option<&'a str>,
    pub prefix_hash_hex: Option<&'a str>,
    pub base_state_hash_hex: &'a str,
    pub reasoning_effort: Option<ReasoningEffort>,
    pub web_cfg: WebToolBridgeConfig,
    pub acp_system_append: Option<&'a str>,
    pub tools_delta_xml: Option<&'a str>,
    pub outbound_acp_blocks: &'a [AcpPromptBlock],
    pub messages: &'a [CanonicalMessage],
    pub client_tools: &'a [CanonicalToolSpec],
    /// Harness whose developer slots were distilled on the way out; `None` forwards them verbatim.
    pub distill_harness: Option<DetectedHarness>,
    /// Protocol developer slots indexing into `messages`.
    pub developer_slots: &'a [ProtocolDeveloperSlot],
}

impl<'a> TurnCompletionDiagnostics<'a> {
    /// Context of a turn that failed before completing: the whole request as the harness sent
    /// it, plus the bridge prompt the gateway appended (`acp_system_append`).
    #[must_use]
    pub fn for_failure(req: &'a NormalizedTurnRequest, acp_system_append: Option<&'a str>) -> Self {
        Self {
            routing_strategy: LowCacheRoutingStrategy::ColdNewSession,
            delta_start_index: 0,
            session_turn_index: 0,
            session_idle_ms: None,
            previous_session_context_tokens: 0,
            model_switched: false,
            previous_model: None,
            previous_response_id: req.previous_response_id.as_deref(),
            prefix_hash_hex: None,
            base_state_hash_hex: "",
            reasoning_effort: req.reasoning_effort,
            web_cfg: WebToolBridgeConfig {
                enable_native_web_search: req.enable_native_web_search,
                force_native_web_search: req.force_native_web_search,
                enable_native_web_fetch: req.enable_native_web_fetch,
                force_native_web_fetch: req.force_native_web_fetch,
            },
            acp_system_append,
            tools_delta_xml: None,
            outbound_acp_blocks: &[],
            messages: &req.messages,
            client_tools: &req.client_tools,
            distill_harness: req.distillation_harness(),
            developer_slots: &req.developer_slots,
        }
    }

    fn clamped_delta_start(&self) -> usize {
        self.delta_start_index.min(self.messages.len())
    }
}

#[cfg(test)]
mod tests;

mod persistence;
pub use persistence::*;

mod hub;
pub use hub::*;

mod rewrites;
pub use rewrites::*;

mod tasks;

mod metrics;
pub use metrics::*;

mod capture;
use capture::*;
