//! Multi-provider runtime registry, credential vault, stateless native 0-RTT turn runner,
//! and stateful stdio dialect dispatcher.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak, atomic::Ordering};
use std::time::{Duration, Instant};

use axum::http::{HeaderMap, StatusCode};
use liftgate_browser_bridge::BrowserBridge;
use liftgate_grok_bot_auth::GrokBotAuthCache;
use liftgate_provider_activity::Report as ToolReport;
use liftgate_provider_chat::ChatError as _;
use liftgate_provider_gemini_app::{GeminiAppError, GeminiAppRuntime};
use liftgate_provider_grok_bot::{GrokBotInstanceConfig, GrokBotInstancePool, GrokBotRuntimeError};
use liftgate_provider_http::{
    DefaultHttpTransport, DiscoveredHttpModel, NativeDriverInput, NativeStreamEvent,
    NativeWireTool, PlatformApiError, discover_http_models, open_driver_sse_step,
    pump_opened_driver_sse_step,
};
use liftgate_provider_registry::{push_affinity_key, which_in_path};
use liftgate_provider_stateful::{
    adapters::{
        DialectTurnOutcome, DynamicToolDisposition, HostedWebActivity, ResumedToolOutput,
        SessionCredentials, StatefulClientToolSpec, StatefulDialect, StatefulInputImage,
        StatefulStreamEvent, StatefulTurnInput, alias_reserved_codex_tool_names,
        codex_tool_alias_note, execute_session_turn_step, is_grok_cli_program,
        open_dialect_session, resume_suspended_session_step, start_dialect_session_with_auth,
    },
    pool::{
        ConversationHashes, PooledDialectSession, StatefulCheckout, StatefulLookup,
        StatefulSessionPool, hash_system_instructions, hash_tool_specs,
    },
    shared::{ProcessKey, SharedPeer},
    stdio_rpc::{RpcFraming, StatefulRpcError, StdioRpcPeer, StdioSpawnConfig, UpstreamFailure},
};
use liftgate_response_history::{Conversation, ResponseHistory};
use liftgate_route_graph::ErrorClass;
use liftgate_routing::{Pick, Remember, Routed, SessionOutcome};
use liftgate_tool_virtualizer::{
    LocalReplyKind, McpSessionCatalog, McpSessionOptions, ProtocolHint, VirtualizationTargetMode,
    VirtualizedCallDecision, VirtualizerBudget, VirtualizerPlanConfig, normalize_mcp_object_schema,
    partition_tools_with_config,
};
use liftgate_types::canonical::normalize_tool_call_stem;
use liftgate_types::telemetry::ClientToolTransport;
use liftgate_types::{
    acp::{AcpUsage, AvailableModel},
    canonical::{
        AuxiliaryTaskKind, CanonicalMessage, CanonicalPart, CanonicalRole, CanonicalToolKind,
        CanonicalToolSpec, HistoryScope, NormalizedTurnRequest, ReasoningEffort,
    },
    config::{ModelId, ProxyUrl},
    error::ProtocolError,
    harness_prompt::detect_harness_by_tools,
    model::{resolve_model_id, strip_model_effort_and_window_tags},
    provider::{
        ApiKeySource, OptimizationMode, OptimizationPolicy, PromptCacheSemantics,
        ProviderDriverKind, ProviderFamily, ProviderId, ProviderModelEntry, ProviderProfileConfig,
        ProviderRegistryConfig, build_codebuddy_acp_bridge_rules,
        build_codex_app_server_bridge_rules, build_gemini_app_bridge_rules,
        build_grok_acp_bridge_rules, build_grok_bot_bridge_rules, build_native_api_bridge_rules,
        context_limits_for_driver,
    },
    session_key::{
        NoopSpillSink, ResentHistory, WebToolBridgeConfig, format_conversation_hash_hex,
        hash_conversation_state, hash_dialogue_excerpt, is_code_mode_orchestrator_tool,
        scrub_terminal_control_noise, strip_billing_noise,
    },
    telemetry::{
        CapturedForwardedTool, CatalogWireRole, ForwardedToolKind, LowCacheRoutingStrategy,
        ProviderReadiness, TaskProtocol, ToolCallRoute, UpstreamWireSummary,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;

use crate::{
    acp_client::AcpBackend,
    error::{AcpError, GatewayError},
    mcp_bridge::{McpContentItem, McpSessionHandle, McpToolCallReply, ResolvedMcpIncoming},
    session_pool::SessionPool,
    telemetry::{
        TelemetryHub, TurnCompletionDiagnostics, forwarded_tools_from_description,
        unix_timestamp_ms,
    },
    tool_calls::{ToolCallOutcome, ToolCallStart},
    turn_runner::{
        ActiveTurnStream, GatewayRuntimeConfig, TurnEvent, execute_normalized_turn_with_provider,
    },
    web_fetch::WebFetchOutcome,
};

pub const HEADER_PROVIDER_ID: &str = "x-liftgate-provider";
pub const HEADER_OPTIMIZATION_MODE: &str = "x-liftgate-optimization";
const MAX_LOCAL_CONTINUATION_STEPS: usize = 8;
/// The stop reason of a turn that ended at its output cap (a provider's `max_tokens`, or the
/// caller's `max_output_tokens` spent across the calls of one turn).
pub(crate) const OUTPUT_LIMIT_STOP_REASON: &str = "max_tokens";

pub use liftgate_provider_registry::{
    ProviderRegistry, ProviderRegistryError, ProviderSnapshot, RemovedStateDir,
    ResolvedProvider as ResolvedRequestProvider, resolve_data_dir_against,
};

/// Dashboard sign-in sessions, shared with `lg provider login`.
pub use liftgate_login_sessions as login;

// A manual test and a background refresh can overlap. Share their result
// only while callers are waiting for this instance and account generation.
type ProbeResult = Result<ProviderProbeReport, Arc<ProviderProbeError>>;
type TestResult = Result<ProviderProbeReport, ProviderTestFailure>;

/// The public error tag and message for a manual connectivity test.
#[derive(Clone, Debug)]
pub struct ProviderTestFailure {
    pub kind: &'static str,
    pub error: String,
}

#[derive(Default)]
struct ProbeCell {
    catalog: tokio::sync::OnceCell<ProbeResult>,
    test: tokio::sync::OnceCell<TestResult>,
}

pub(crate) struct CatalogProbe {
    pub(crate) generation: u64,
    checks: Arc<ProbeCell>,
}

/// Gateway-side provider registry: the persisted [`ProviderRegistry`] (profiles, credentials,
/// session pins, continuation stores) plus runtime-only resources owned by this process — the
/// warm stateful-dialect session pool — and live connectivity probes.
///
/// Dereferences to [`ProviderRegistry`] so control-plane calls read the same either way.
pub struct ProviderRuntimeRegistry {
    pub(crate) scheduler: std::sync::OnceLock<crate::scheduler::Service>,
    core: Arc<ProviderRegistry>,
    // First launch can race the background discovery pass. Dropping the
    // sender releases all readers, including on probe failure or cancellation.
    cold_catalogs: std::sync::OnceLock<HashMap<ProviderId, tokio::sync::watch::Receiver<()>>>,
    probes: Mutex<HashMap<(ProviderId, u64), Weak<ProbeCell>>>,
    responses: ResponseHistory,
    stateful_pool: StatefulSessionPool,
    /// The turns in progress on each account.
    online: liftgate_online_accounts::OnlineAccounts,
    agy_accounts: std::sync::OnceLock<Box<dyn online::AgyAccounts>>,
    recovery: std::sync::OnceLock<liftgate_recovery::Store>,
    grok_bot_pool: GrokBotInstancePool,
    browser: Arc<BrowserBridge>,
    gemini_app: GeminiAppRuntime,
    quota_cache: liftgate_provider_quota::QuotaCache,
    pub(crate) claude_windows: crate::quota::ClaudeWindows,
    grounding_redirects: Arc<liftgate_grounding_redirect::GroundingRedirectResolver>,
    /// Monotonic per-provider canonical Claude Desktop slot bindings so bare `/claude-desktop/*`
    /// requests never silently shift previously advertised slots after background catalog refreshes.
    claude_desktop_slots:
        std::sync::Mutex<HashMap<String, liftgate_desktop_catalog::ClaudeDesktopSlotPlan>>,
    /// Route graphs, sessions, cooldowns and traces.
    routing: liftgate_routing::Routing,
    /// Every route trace as it is kept (`GET /api/traces/stream`).
    traces: tokio::sync::broadcast::Sender<Arc<liftgate_route_graph::RouteTrace>>,
    /// Commits, drafts, settings and fragments as they change (`GET /api/routing/events`).
    routing_events: tokio::sync::broadcast::Sender<Arc<liftgate_routing::RoutingEvent>>,
}

impl std::fmt::Debug for ProviderRuntimeRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderRuntimeRegistry")
            .finish_non_exhaustive()
    }
}

impl Default for ProviderRuntimeRegistry {
    fn default() -> Self {
        Self::from_registry(ProviderRegistry::default())
    }
}

impl std::ops::Deref for ProviderRuntimeRegistry {
    type Target = ProviderRegistry;

    fn deref(&self) -> &ProviderRegistry {
        &self.core
    }
}

/// Outcome of a live provider connectivity probe (`lg provider test`, dashboard "Test").
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProviderProbeReport {
    pub ok: bool,
    pub provider_id: String,
    pub driver: ProviderDriverKind,
    pub latency_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models_discovered: Option<usize>,
}

/// Why a provider connectivity probe failed.
#[derive(Debug, thiserror::Error)]
pub enum ProviderProbeError {
    #[error(transparent)]
    Registry(#[from] ProviderRegistryError),

    #[error("provider `{provider_id}` changed during the probe")]
    Changed { provider_id: String },

    #[error("provider `{provider_id}` has no HTTP endpoint configured")]
    MissingEndpoint { provider_id: String },

    #[error("executable `{binary}` for provider `{provider_id}` was not found in PATH")]
    BinaryNotFound { provider_id: String, binary: String },

    /// `pi` or `omp` cannot run on this host; `setup` says what the host has, for the hint.
    #[error("provider `{provider_id}`: {}", .setup.problem(*.cli))]
    CliUnusable {
        provider_id: String,
        cli: liftgate_pi_setup::PiCli,
        setup: Box<liftgate_pi_setup::PiSetup>,
    },

    #[error("provider `{provider_id}` has no API key ({source_label})")]
    MissingCredentials {
        provider_id: String,
        source_label: String,
    },

    #[error("provider `{provider_id}` could not start a session: {detail}")]
    SessionFailed { provider_id: String, detail: String },

    #[error("provider `{provider_id}` failed the connectivity probe")]
    Upstream {
        provider_id: String,
        #[source]
        source: PlatformApiError,
    },

    #[error("provider `{provider_id}` failed the Grok Bot connectivity probe")]
    GrokBot {
        provider_id: String,
        #[source]
        source: GrokBotRuntimeError,
    },

    #[error("provider `{provider_id}` failed the Gemini App connectivity probe")]
    GeminiApp {
        provider_id: String,
        #[source]
        source: GeminiAppError,
    },

    #[error("`pi` of provider `{provider_id}` failed")]
    Pi {
        provider_id: String,
        #[source]
        source: StatefulRpcError,
    },

    #[error("provider `{provider_id}` is signed in to no provider in Pi")]
    PiSignedOut { provider_id: String },

    #[error("provider `{provider_id}` is not a Pi instance")]
    NotPi { provider_id: String },

    #[error("not a Pi sign-in provider for `{provider_id}`")]
    InvalidPiProvider { provider_id: String },

    #[error("`pi auth logout` of provider `{provider_id}` could not run")]
    PiLogout {
        provider_id: String,
        #[source]
        source: std::io::Error,
    },

    #[error("`pi auth logout` of provider `{provider_id}` failed (exit status {exit_code:?})")]
    PiLogoutFailed {
        provider_id: String,
        exit_code: Option<i32>,
    },

    #[error("`omp` of provider `{provider_id}` failed")]
    Omp {
        provider_id: String,
        #[source]
        source: StatefulRpcError,
    },

    #[error("provider `{provider_id}` is signed in to no provider in Oh My Pi")]
    OmpSignedOut { provider_id: String },

    #[error("provider `{provider_id}` is not an Oh My Pi instance")]
    NotOmp { provider_id: String },

    #[error("not an Oh My Pi sign-in provider for `{provider_id}`")]
    InvalidOmpProvider { provider_id: String },

    #[error("Oh My Pi of provider `{provider_id}` stores no sign-in of `{upstream}` to remove")]
    OmpNoStoredSignIn {
        provider_id: String,
        upstream: String,
    },

    #[error("the ACP model probe for provider {provider_id} failed")]
    Acp {
        provider_id: String,
        #[source]
        source: StatefulRpcError,
    },

    #[error("provider {provider_id} is not signed in to its ACP client")]
    AcpSignedOut { provider_id: String },

    #[error("`codebuddy` of provider `{provider_id}` failed")]
    CodeBuddy {
        provider_id: String,
        #[source]
        source: StatefulRpcError,
    },

    #[error("provider `{provider_id}` is not signed in to CodeBuddy")]
    CodeBuddySignedOut { provider_id: String },
}

/// The tag of a chat provider's failure of `class`.
const fn class_kind(class: ErrorClass) -> &'static str {
    match class {
        ErrorClass::AuthFailed => "authentication_failed",
        ErrorClass::RateLimited => "rate_limited",
        ErrorClass::QuotaExhausted => "quota_exhausted",
        ErrorClass::Timeout | ErrorClass::SlowStart => "timeout",
        ErrorClass::ModelUnavailable => "not_found",
        ErrorClass::InvalidRequest => "invalid_request",
        ErrorClass::ContextOverflow => "context_length_exceeded",
        ErrorClass::UpstreamUnavailable | ErrorClass::Any | ErrorClass::Unknown => "upstream_error",
        ErrorClass::Connection => "unreachable",
        ErrorClass::Protocol => "protocol_error",
    }
}

impl ProviderProbeError {
    /// What a client is told: the failure and its causes, and for a host that cannot run the
    /// instance's CLI what to run so that it can (`bin` being the `lg` command to name).
    #[must_use]
    pub fn client_message(&self, bin: &str) -> String {
        let failure = liftgate_types::error::format_error_chain(self);
        match self {
            Self::CliUnusable {
                provider_id,
                cli,
                setup,
            } => format!("{failure}. {}", setup.hint(*cli, bin, provider_id)),
            _ => failure,
        }
    }

    /// Stable machine-readable tag for API clients and the dashboard.
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Registry(ProviderRegistryError::UnknownProvider { .. }) => "unknown_provider",
            Self::Registry(
                ProviderRegistryError::ProviderDisabled { .. }
                | ProviderRegistryError::ActiveProviderCannotBeDisabled { .. },
            ) => "provider_disabled",
            Self::Registry(_) => "provider_state_error",
            Self::Changed { .. } => "provider_changed",
            Self::MissingEndpoint { .. } => "missing_endpoint",
            Self::MissingCredentials { .. } => "missing_credentials",
            Self::BinaryNotFound { .. } | Self::CliUnusable { .. } => "binary_not_found",
            Self::SessionFailed { .. } => "session_failed",
            Self::Upstream { source, .. } => match source {
                PlatformApiError::MissingCredentials { .. } => "missing_credentials",
                PlatformApiError::AuthenticationFailed { .. } => "authentication_failed",
                PlatformApiError::RateLimited { .. } => "rate_limited",
                PlatformApiError::QuotaExhausted { .. } => "quota_exhausted",
                PlatformApiError::Timeout { .. } => "timeout",
                PlatformApiError::NotFound { .. } => "not_found",
                PlatformApiError::InvalidUrl { .. } => "invalid_endpoint",
                PlatformApiError::InvalidRequest { .. } => "invalid_request",
                PlatformApiError::ContextLengthExceeded { .. } => "context_length_exceeded",
                PlatformApiError::UpstreamServer { .. } => "upstream_error",
                PlatformApiError::Transport { .. } => "unreachable",
                PlatformApiError::Protocol { .. } => "protocol_error",
            },
            Self::GrokBot { source, .. } => match source {
                GrokBotRuntimeError::Auth { source } if source.is_missing_credentials() => {
                    "missing_credentials"
                }
                GrokBotRuntimeError::InvalidEndpoint { .. } => "invalid_endpoint",
                source => class_kind(source.error_class()),
            },
            Self::GeminiApp { source, .. } => class_kind(source.error_class()),
            Self::Pi { source, .. }
            | Self::Omp { source, .. }
            | Self::Acp { source, .. }
            | Self::CodeBuddy { source, .. } => match source {
                StatefulRpcError::Spawn { .. } => "binary_not_found",
                StatefulRpcError::Timeout { .. } => "timeout",
                StatefulRpcError::RateLimited { .. } => "rate_limited",
                StatefulRpcError::Upstream { kind, .. } => match kind {
                    UpstreamFailure::AuthRequired => "authentication_failed",
                    UpstreamFailure::QuotaExhausted => "quota_exhausted",
                    UpstreamFailure::RateLimited => "rate_limited",
                    UpstreamFailure::ContextOverflow | UpstreamFailure::InvalidRequest => {
                        "invalid_request"
                    }
                    UpstreamFailure::Unavailable | UpstreamFailure::Connection => "upstream_error",
                    UpstreamFailure::ModelUnavailable => "not_found",
                },
                StatefulRpcError::ProcessGroup(_)
                | StatefulRpcError::ChannelClosed
                | StatefulRpcError::CodeBuddyMcp { .. }
                | StatefulRpcError::OutputTooLarge { .. }
                | StatefulRpcError::Json(_)
                | StatefulRpcError::Rpc { .. } => "session_failed",
            },
            Self::PiSignedOut { .. }
            | Self::OmpSignedOut { .. }
            | Self::AcpSignedOut { .. }
            | Self::CodeBuddySignedOut { .. } => "signed_out",
            Self::NotPi { .. }
            | Self::InvalidPiProvider { .. }
            | Self::NotOmp { .. }
            | Self::InvalidOmpProvider { .. } => "invalid_request",
            Self::PiLogout { .. }
            | Self::PiLogoutFailed { .. }
            | Self::OmpNoStoredSignIn { .. } => "logout_failed",
        }
    }
}

impl ProviderRuntimeRegistry {
    #[must_use]
    pub fn in_memory(config: ProviderRegistryConfig, default_proxy: Option<ProxyUrl>) -> Self {
        Self::from_registry(ProviderRegistry::in_memory(config, default_proxy))
    }

    /// Loads `providers.json` / `credentials.json` from `state_dir`; a corrupt file is an error.
    pub fn load_from_dir(
        state_dir: &Path,
        fallback_agy_model: &ModelId,
        default_proxy: Option<ProxyUrl>,
    ) -> Result<Self, ProviderRegistryError> {
        ProviderRegistry::load_from_dir(state_dir, fallback_agy_model, default_proxy)
            .map(Self::from_registry)
    }

    #[must_use]
    pub fn from_registry(core: ProviderRegistry) -> Self {
        let core = Arc::new(core);
        let routing = liftgate_routing::Routing::open(
            core.state_root().as_deref(),
            &GatewayDirectory::new(&core, None, None),
            crate::telemetry::unix_timestamp_ms(),
        );
        let (traces, _) = tokio::sync::broadcast::channel(256);
        let sender = traces.clone();
        routing.set_trace_listener(Arc::new(move |trace| {
            let _ = sender.send(Arc::new(trace.clone()));
        }));
        let (routing_events, _) = tokio::sync::broadcast::channel(256);
        let sender = routing_events.clone();
        routing.set_event_listener(Arc::new(move |event| {
            let _ = sender.send(Arc::new(event.clone()));
        }));
        // A refreshed Cursor sign-in goes back to the vault, so a restart keeps it.
        let vault = Arc::downgrade(&core);
        let on_refresh: liftgate_grok_bot_auth::VaultRefreshHook = Arc::new(
            move |id: &str, old: &str, new: String| {
                let (Some(core), Ok(id)) = (vault.upgrade(), ProviderId::try_new(id)) else {
                    return false;
                };
                core.replace_stored_secret(&id, old, new)
                    .unwrap_or_else(|err| {
                        tracing::warn!(provider = %id, error = %err, "saving a refreshed Grok Bot sign-in failed");
                        false
                    })
            },
        );
        let grok_bot_pool =
            GrokBotInstancePool::new(Arc::new(GrokBotAuthCache::new(Some(on_refresh))));
        let browser = BrowserBridge::open(core.state_root().as_deref()).unwrap_or_else(|err| {
            tracing::warn!(error = %err, "the browser pairing could not be saved; browsers pair again after a restart");
            BrowserBridge::unsaved()
        });
        let browser = Arc::new(browser);
        let responses = core
            .state_root()
            .map(|dir| ResponseHistory::open(dir.join(liftgate_response_history::FILE)))
            .unwrap_or_default();
        let claude_windows = crate::quota::ClaudeWindows::open(core.state_root().as_deref());
        Self {
            claude_windows,
            routing,
            traces,
            routing_events,
            core,
            scheduler: Default::default(),
            cold_catalogs: Default::default(),
            probes: Mutex::default(),
            responses,
            online: liftgate_online_accounts::OnlineAccounts::default(),
            agy_accounts: std::sync::OnceLock::new(),
            stateful_pool: {
                let pool = StatefulSessionPool::default();
                let budget = liftgate_resource_budget::limits();
                pool.configure_claude_timeouts(
                    budget.claude_slots,
                    budget.claude_idle_secs,
                    budget.claude_tool_wait_secs,
                );
                pool
            },
            recovery: Default::default(),
            grok_bot_pool,
            gemini_app: GeminiAppRuntime::new(Arc::clone(&browser)),
            browser,
            quota_cache: liftgate_provider_quota::QuotaCache::default(),
            grounding_redirects: Arc::new(
                liftgate_grounding_redirect::GroundingRedirectResolver::new(),
            ),
            claude_desktop_slots: Default::default(),
        }
    }

    /// The conversations and output items that Responses clients name instead of sending them.
    #[must_use]
    pub const fn responses(&self) -> &ResponseHistory {
        &self.responses
    }

    /// Shared `Location`-only resolver for Google Search grounding redirect tokens.
    #[must_use]
    pub const fn grounding_redirects(
        &self,
    ) -> &Arc<liftgate_grounding_redirect::GroundingRedirectResolver> {
        &self.grounding_redirects
    }

    /// Replaces the grounding redirect resolver (used by integration tests with loopback fixtures).
    #[must_use]
    pub fn with_grounding_redirects(
        mut self,
        resolver: Arc<liftgate_grounding_redirect::GroundingRedirectResolver>,
    ) -> Self {
        self.grounding_redirects = resolver;
        self
    }

    pub(crate) fn proxy_config_for(&self, provider_id: &str) -> (Option<ProxyUrl>, bool) {
        let Ok(id) = ProviderId::try_new(provider_id) else {
            return (None, false);
        };
        match self.core.probe_target(&id) {
            Ok((profile, _, proxy)) => (proxy, profile.force_direct_proxy),
            Err(_) => (None, false),
        }
    }

    pub(crate) fn desktop_binding(&self, provider: &ProviderId, slot: &str) -> Option<String> {
        self.claude_desktop_slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(provider.as_str())?
            .resolve(slot)
            .map(str::to_owned)
    }

    pub(crate) fn desktop_families(
        &self,
        provider: &ProviderId,
        inputs: &[liftgate_desktop_catalog::ClaudeDesktopModelInput],
    ) -> Vec<liftgate_desktop_catalog::ClaudeDesktopModelFamily> {
        let mut slots = self
            .claude_desktop_slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let bindings = slots.entry(provider.as_str().to_owned()).or_default();
        let families =
            liftgate_desktop_catalog::plan_claude_desktop_models_with_pinned(inputs, bindings);
        bindings.remember(&families);
        families
    }

    /// Frontends also cache by the opaque launch revision. A CLI sign-in
    /// can change the account without changing the command or state path.
    #[must_use]
    pub fn snapshot(&self) -> ProviderSnapshot {
        let mut snapshot = self.core.snapshot();
        let browser = self.browser.connected().is_some();
        for provider in &mut snapshot.providers {
            // It works in a browser, which comes and goes.
            if provider.driver == ProviderDriverKind::GeminiApp {
                provider.auth_configured = browser;
                provider.status = ProviderReadiness::derive(provider.enabled, browser);
                if self.browser.has_pairing() {
                    "browser".clone_into(&mut provider.auth_source);
                }
            }
            if let Some(revision) = &mut provider.launch_revision {
                self.stamp_account(&provider.id, revision);
            }
        }
        snapshot
    }

    pub(crate) fn stamp_account(&self, id: &str, revision: &mut String) -> u64 {
        use std::fmt::Write;
        let generation = self.quota_cache.generation(id);
        if generation != 0 {
            let _ = write!(revision, "-{generation:x}");
        }
        generation
    }

    /// Short-lived per-provider plan-quota answers (`GET /api/telemetry/quota`).
    #[must_use]
    pub const fn quota_cache(&self) -> &liftgate_provider_quota::QuotaCache {
        &self.quota_cache
    }

    /// Forgets the quota answers and reads of providers that are not in `profiles` (removed
    /// from `providers.json`), keeping only the permit of a CLI still running. Called when a
    /// provider is removed or the file is reloaded, so one added back starts with nothing.
    pub fn forget_removed_quota(&self, profiles: &[(ProviderProfileConfig, Option<ProxyUrl>)]) {
        self.quota_cache.retain(|id| {
            profiles
                .iter()
                .any(|(profile, _)| profile.id.as_str() == id)
        });
        if let Ok(mut slots) = self.claude_desktop_slots.lock() {
            slots.retain(|id, _| {
                profiles
                    .iter()
                    .any(|(profile, _)| profile.id.as_str() == id)
            });
        }
    }

    #[must_use]
    pub fn recovery(&self) -> &liftgate_recovery::Store {
        self.recovery
            .get_or_init(|| liftgate_recovery::Store::open(self.core.state_root().as_deref()))
    }

    #[must_use]
    pub const fn stateful_pool(&self) -> &StatefulSessionPool {
        &self.stateful_pool
    }

    /// The runtime of every Gemini App instance.
    #[must_use]
    pub const fn gemini_app(&self) -> &GeminiAppRuntime {
        &self.gemini_app
    }

    /// The browser that works for this gateway.
    #[must_use]
    pub const fn browser(&self) -> &Arc<BrowserBridge> {
        &self.browser
    }

    /// The runtime of every Grok Bot instance.
    #[must_use]
    pub const fn grok_bot_pool(&self) -> &GrokBotInstancePool {
        &self.grok_bot_pool
    }

    /// A Grok Bot profile's runtime configuration, from its resolved credential and proxy. Only
    /// the built-in instance and its forks sign in with Grok Bot.app's own sign-in.
    pub fn grok_bot_instance_config(
        &self,
        profile: &ProviderProfileConfig,
        credential: Option<&str>,
        proxy: Option<ProxyUrl>,
    ) -> Result<GrokBotInstanceConfig, GrokBotRuntimeError> {
        if profile.auth == ApiKeySource::None
            && !liftgate_provider_instances::grok_bot_uses_desktop_sign_in(profile)
        {
            return Err(
                liftgate_grok_bot_auth::GrokBotAuthError::MissingCredentials {
                    instance_id: profile.id.as_str().to_owned(),
                }
                .into(),
            );
        }
        GrokBotInstanceConfig::from_profile(
            profile,
            credential,
            proxy,
            self.core.resolved_data_dir(profile),
        )
    }

    /// Keeps the chat runtimes of enabled instances whose configuration is unchanged; the rest
    /// finish their running turns and stop.
    pub fn retain_live_chat_runtimes(
        &self,
        profiles: &[(ProviderProfileConfig, Option<ProxyUrl>)],
    ) {
        let mut grok_bot = Vec::new();
        for (profile, proxy) in profiles.iter().filter(|(profile, _)| profile.enabled) {
            let credential = || {
                let (_, key, _) = self.core.probe_target(&profile.id).ok()?;
                key
            };
            match profile.driver {
                ProviderDriverKind::GrokBot => grok_bot.extend(self.grok_bot_instance_config(
                    profile,
                    credential().as_deref(),
                    proxy.clone(),
                )),
                ProviderDriverKind::GeminiApp
                | ProviderDriverKind::AgyAcp
                | ProviderDriverKind::CodexAppServer
                | ProviderDriverKind::GrokAcp
                | ProviderDriverKind::ClaudeCode
                | ProviderDriverKind::CodeBuddyAcp
                | ProviderDriverKind::PiRpc
                | ProviderDriverKind::OmpRpc
                | ProviderDriverKind::OpenAiResponses
                | ProviderDriverKind::AnthropicMessages
                | ProviderDriverKind::GoogleGemini => {}
            }
        }
        self.grok_bot_pool.retain(&grok_bot);
    }

    /// Ends the turns of every chat runtime, waiting for their cleanup.
    pub async fn shutdown_chat_runtimes(&self) {
        // Release parked handles before the runtime stops the PTY pumps.
        // A telemetry snapshot can keep this registry alive past shutdown.
        self.stateful_pool.evict_all();
        tokio::join!(self.grok_bot_pool.shutdown(), self.gemini_app.shutdown());
    }

    /// Evicts all pooled stateful sessions for `provider_id`.
    pub fn evict_stateful_provider(&self, provider_id: &str) -> usize {
        self.stateful_pool.evict_provider(provider_id)
    }

    /// An unrelated configuration edit must not terminate a live session
    /// or discard a tool call awaiting its result.
    pub(crate) fn reload_instances(&self) -> Result<bool, ProviderRegistryError> {
        let Some(retired) = self.core.reload_changes()? else {
            return Ok(false);
        };
        for id in retired {
            self.evict_stateful_provider(id.as_str());
        }
        Ok(true)
    }

    // Reserve before queuing for a worker. On a small host the first probe
    // can already have finished by the time the second gets the permit.
    fn catalog_probe(&self, id: &ProviderId) -> CatalogProbe {
        let generation = self.core.catalog_generation(id);
        let mut probes = self
            .probes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        probes.retain(|_, cell| cell.strong_count() != 0);
        let slot = probes.entry((id.clone(), generation)).or_default();
        let checks = slot.upgrade().unwrap_or_else(|| {
            let cell = Arc::new(ProbeCell::default());
            *slot = Arc::downgrade(&cell);
            cell
        });
        CatalogProbe { generation, checks }
    }

    /// Only explicit tests verify a sign-in and enroll an instance in automatic
    /// routing. Share that work with other tests, never with a catalog reader.
    pub(crate) async fn share_provider_test(
        &self,
        id: &ProviderId,
        run: impl AsyncFnOnce(&CatalogProbe) -> TestResult,
    ) -> TestResult {
        let probe = self.catalog_probe(id);
        probe.checks.test.get_or_init(|| run(&probe)).await.clone()
    }

    /// Live connectivity check behind `POST /api/telemetry/providers/test` and `lg provider test`.
    pub async fn probe_provider<B: AcpBackend>(
        &self,
        provider_id: &ProviderId,
        agy_backend: &B,
    ) -> ProbeResult {
        let probe = self.catalog_probe(provider_id);
        self.run_probe(provider_id, agy_backend, &probe).await
    }

    pub(crate) async fn run_probe<B: AcpBackend>(
        &self,
        id: &ProviderId,
        agy_backend: &B,
        probe: &CatalogProbe,
    ) -> ProbeResult {
        // A cancelled initializer leaves the cell empty for a waiting caller.
        let result = probe
            .checks
            .catalog
            .get_or_init(|| async {
                self.probe_current(id, agy_backend, probe.generation)
                    .await
                    .map_err(Arc::new)
            })
            .await;
        if self.core.catalog_generation(id) != probe.generation {
            return Err(Arc::new(ProviderProbeError::Changed {
                provider_id: id.as_str().to_owned(),
            }));
        }
        result.clone()
    }

    async fn probe_current<B: AcpBackend>(
        &self,
        provider_id: &ProviderId,
        agy_backend: &B,
        generation: u64,
    ) -> Result<ProviderProbeReport, ProviderProbeError> {
        let (profile, api_key, proxy) = self.core.probe_target(provider_id)?;
        if self.core.catalog_generation(provider_id) != generation {
            return Err(ProviderProbeError::Changed {
                provider_id: provider_id.as_str().to_owned(),
            });
        }
        let started = Instant::now();
        let elapsed_ms = || u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let mut report = ProviderProbeReport {
            ok: true,
            provider_id: profile.id.as_str().to_owned(),
            driver: profile.driver,
            latency_ms: 0,
            endpoint: None,
            binary: None,
            models_discovered: None,
        };
        match profile.driver {
            ProviderDriverKind::AgyAcp => {
                // agy has no sign-in status command and a cached model list proves nothing about
                // the login: a session must start.
                let session = agy_backend.create_session("").await.map_err(|err| {
                    ProviderProbeError::SessionFailed {
                        provider_id: profile.id.as_str().to_owned(),
                        detail: liftgate_types::error::format_error_chain(&err),
                    }
                })?;
                let _ = agy_backend.close_session(&session.session_id).await;
                report.models_discovered = Some(agy_backend.available_models().len());
            }
            ProviderDriverKind::ClaudeCode => {
                let id = profile.id.as_str();
                let binary = profile
                    .command
                    .as_deref()
                    .unwrap_or_else(|| Path::new("claude"));
                let found = which_in_path(&binary.to_string_lossy()).ok_or_else(|| {
                    ProviderProbeError::BinaryNotFound {
                        provider_id: id.into(),
                        binary: binary.display().to_string(),
                    }
                })?;
                report.binary = Some(found.display().to_string());
                let home = self.core.checked_data_dir(&profile)?;
                let check = async {
                    let _slot = liftgate_resource_budget::WorkerPermit::acquire()?;
                    let cli = liftgate_claude_tui::Installation::new(
                        found,
                        home.as_deref(),
                        proxy.as_ref().map(|p| p.as_str()),
                    )?;
                    cli.catalog_support().await
                };
                let support = check
                    .await
                    .map_err(|err| ProviderProbeError::SessionFailed {
                        provider_id: id.into(),
                        detail: err.to_string(),
                    })?;
                let models = liftgate_types::provider::claude_code_models(
                    support.current_pair,
                    support.includes_fable,
                );
                report.models_discovered = Some(models.len());
                self.core.publish_catalog(&profile.id, generation, models);
            }
            ProviderDriverKind::CodexAppServer => {
                let binary = profile
                    .command
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .or_else(|| profile.driver.default_binary_name().map(str::to_owned))
                    .unwrap_or_default();
                let found =
                    which_in_path(&binary).ok_or_else(|| ProviderProbeError::BinaryNotFound {
                        provider_id: profile.id.as_str().to_owned(),
                        binary: binary.clone(),
                    })?;
                report.binary = Some(found.display().to_string());
                if let Some(base_url) = profile.codex_base_url() {
                    let provider_id = profile.id.as_str().to_owned();
                    if api_key.is_none() {
                        return Err(ProviderProbeError::MissingCredentials {
                            provider_id,
                            source_label: profile.auth.summary_label(),
                        });
                    }
                    let models = discover_http_models(
                        &DefaultHttpTransport,
                        ProviderDriverKind::OpenAiResponses,
                        &base_url,
                        api_key.as_deref(),
                        proxy.clone(),
                        profile.force_direct_proxy,
                    )
                    .await
                    .map_err(|source| ProviderProbeError::Upstream {
                        provider_id,
                        source,
                    })?;
                    report.endpoint = Some(base_url.into_owned());
                    report.models_discovered = Some(models.len());
                }
                // A key-backed instance must not borrow the desktop subscription's
                // catalog. The normal turn signs it in with its own ephemeral key.
                if profile.auth == ApiKeySource::None && api_key.is_none() {
                    let home = self.core.checked_data_dir(&profile)?;
                    let query =
                        discover_codex_models(&profile, &found, proxy.as_ref(), home.as_deref());
                    if let Ok(Ok(models)) =
                        tokio::time::timeout(Duration::from_secs(6), query).await
                        && !models.is_empty()
                    {
                        report.models_discovered = Some(models.len());
                        self.core.publish_catalog(&profile.id, generation, models);
                    }
                }
            }
            ProviderDriverKind::CodeBuddyAcp | ProviderDriverKind::GrokAcp => {
                self.probe_acp(
                    &profile,
                    generation,
                    api_key.as_deref(),
                    proxy.as_ref(),
                    &mut report,
                )
                .await?;
            }
            ProviderDriverKind::GeminiApp => {
                let models = self.gemini_app.models().await.map_err(|source| {
                    ProviderProbeError::GeminiApp {
                        provider_id: profile.id.as_str().to_owned(),
                        source,
                    }
                })?;
                report.models_discovered = Some(models.len());
            }
            ProviderDriverKind::GrokBot => {
                let probed =
                    match self.grok_bot_instance_config(&profile, api_key.as_deref(), proxy) {
                        Ok(cfg) => self.grok_bot_pool.probe(&cfg).await,
                        Err(err) => Err(err),
                    }
                    .map_err(|source| ProviderProbeError::GrokBot {
                        provider_id: profile.id.as_str().to_owned(),
                        source,
                    })?;
                report.endpoint = Some(probed.endpoint);
                report.models_discovered = Some(probed.models.len());
                self.core.set_discovered_models(&profile.id, probed.models);
            }
            ProviderDriverKind::PiRpc => {
                self.probe_pi(
                    &profile,
                    generation,
                    api_key.as_deref(),
                    proxy.as_ref(),
                    &mut report,
                )
                .await?;
            }
            ProviderDriverKind::OmpRpc => {
                self.probe_omp(
                    &profile,
                    generation,
                    api_key.as_deref(),
                    proxy.as_ref(),
                    &mut report,
                )
                .await?;
            }
            ProviderDriverKind::OpenAiResponses
            | ProviderDriverKind::AnthropicMessages
            | ProviderDriverKind::GoogleGemini => {
                // A configured key source that resolves to nothing would only earn a 401/403.
                if api_key.is_none() && !matches!(profile.auth, ApiKeySource::None) {
                    return Err(ProviderProbeError::MissingCredentials {
                        provider_id: profile.id.as_str().to_owned(),
                        source_label: profile.auth.summary_label(),
                    });
                }
                let endpoint = profile.effective_endpoint().ok_or_else(|| {
                    ProviderProbeError::MissingEndpoint {
                        provider_id: profile.id.as_str().to_owned(),
                    }
                })?;
                let models = discover_http_models(
                    &DefaultHttpTransport,
                    profile.driver,
                    endpoint,
                    api_key.as_deref(),
                    proxy,
                    profile.force_direct_proxy,
                )
                .await
                .map_err(|source| ProviderProbeError::Upstream {
                    provider_id: profile.id.as_str().to_owned(),
                    source,
                })?;
                report.endpoint = Some(endpoint.to_owned());
                report.models_discovered = Some(models.len());
                self.core.publish_catalog(
                    &profile.id,
                    generation,
                    discovered_to_entries(profile.driver, models),
                );
            }
        }
        report.latency_ms = elapsed_ms();
        Ok(report)
    }
}

impl ProviderRuntimeRegistry {
    /// Cold readers share a single bounded wait for their providers only.
    /// No provider process is started by reading a model picker.
    pub(crate) async fn await_cli_catalogs(&self, relevant: impl Fn(&ProviderId) -> bool) {
        let Some(initial) = self.cold_catalogs.get() else {
            return;
        };
        let wait = async {
            for (id, ready) in initial {
                if ready.has_changed().is_ok() && relevant(id) {
                    let _ = ready.clone().changed().await;
                }
            }
        };
        // Leave room for transport and model serialization within the
        // launcher's ten-second request timeout.
        let _ = tokio::time::timeout(Duration::from_secs(7), wait).await;
    }

    /// Stateful CLIs and Antigravity share one foreground turn on small
    /// machines. Only hand off completed sessions when switching workers.
    pub(crate) fn single_cli() -> bool {
        let limits = liftgate_resource_budget::limits();
        limits.low_memory && limits.max_active_turns == 1
    }

    pub(crate) fn cli_under_pressure() -> bool {
        let threshold = liftgate_resource_budget::limits().pressure_mib;
        threshold > 0
            && liftgate_resource_budget::available_mib().is_some_and(|mib| mib < threshold)
    }

    /// `keep` names the process that the next session runs in.
    pub(crate) async fn release_idle_cli(&self, keep: Option<&ProcessKey>) {
        if Self::single_cli() && self.stateful_pool.retire_idle(keep) != 0 {
            Self::wait_for_cli_exit().await;
        }
    }

    /// Killing a process group releases its memory asynchronously. A probe
    /// immediately after a handoff must not mistake those pages for a
    /// permanent shortage. The actual reservation still enforces the limit.
    async fn wait_for_cli_exit() {
        let limits = liftgate_resource_budget::limits();
        if !Self::single_cli() || limits.min_start_mib == 0 {
            return;
        }
        let deadline = Instant::now() + Duration::from_secs(limits.worker_stop_secs.min(2));
        while Instant::now() < deadline
            && liftgate_resource_budget::available_mib()
                .is_some_and(|mib| mib < limits.min_start_mib)
        {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    /// Background passes skip untouched templates. A sign-in or an explicit
    /// edit may request discovery before the instance has passed its first test.
    pub async fn refresh_http_catalogs(&self, only: Option<&ProviderId>) {
        self.refresh_catalogs(only.is_none(), |profile| match only {
            Some(id) => id == &profile.id,
            None => self.may_probe_in_background(profile),
        })
        .await;
    }

    /// Discover a newly selected instance as soon as the graph is committed.
    /// Drafts and other edits must not relaunch already configured providers.
    pub(crate) async fn refresh_new_routes(&self, before: &liftgate_route_graph::RoutingConfig) {
        self.refresh_catalogs(false, |profile| {
            !self.may_probe_with_routes(profile, before) && self.may_probe_in_background(profile)
        })
        .await;
    }

    async fn refresh_catalogs(
        &self,
        full: bool,
        selected: impl Fn(&ProviderProfileConfig) -> bool,
    ) {
        let cold = full && self.cold_catalogs.get().is_none();
        let mut initial = HashMap::new();
        let mut targets: Vec<_> = self
            .core
            .config_snapshot()
            .providers
            .iter()
            .filter(|p| {
                p.enabled
                    && (p.driver.family() == ProviderFamily::StatelessHttp
                        || (p.driver == ProviderDriverKind::ClaudeCode
                            && p.verified_ms.is_some()
                            && (cold || !full))
                        || (p.driver == ProviderDriverKind::CodexAppServer
                            && p.auth == ApiKeySource::None
                            && p.verified_ms.is_some())
                        || matches!(
                            p.driver,
                            ProviderDriverKind::PiRpc
                                | ProviderDriverKind::OmpRpc
                                | ProviderDriverKind::CodeBuddyAcp
                                | ProviderDriverKind::GrokAcp
                        ))
            })
            .filter(|p| selected(p))
            .map(|p| {
                let family = p.driver.family();
                let done = (cold && family != ProviderFamily::StatelessHttp).then(|| {
                    let (tx, rx) = tokio::sync::watch::channel(());
                    initial.insert(p.id.clone(), rx);
                    tx
                });
                (
                    p.id.clone(),
                    family,
                    done,
                    p.verified_ms.is_some(),
                    self.catalog_probe(&p.id),
                )
            })
            .collect();
        if cold {
            let _ = self.cold_catalogs.set(initial);
            // Prefer verified CLIs over other instances and remote HTTP probes.
            targets.sort_by_key(|(_, family, _, verified, _)| {
                (*family == ProviderFamily::StatelessHttp, !verified)
            });
        }
        let guarded = liftgate_resource_budget::limits().quota_guard;
        let refresh = async |id: ProviderId,
                             family: ProviderFamily,
                             _done: Option<tokio::sync::watch::Sender<()>>,
                             probe: CatalogProbe| {
            if self.core.readiness(&id) != Some(ProviderReadiness::Ready) {
                return;
            }
            let _serial = if family != ProviderFamily::StatelessHttp && guarded {
                Some(liftgate_resource_budget::worker_probe().await)
            } else {
                None
            };
            let slot = if family != ProviderFamily::StatelessHttp && Self::single_cli() {
                let Some(slot) = liftgate_resource_budget::Permit::try_turn() else {
                    return;
                };
                Some(slot)
            } else {
                None
            };
            let no_agy: Option<Arc<crate::acp_client::LiveAcpClient>> = None;
            if !self.core.profile(&id).as_ref().is_some_and(&selected) {
                return;
            }
            if let Err(err) = self.run_probe(&id, &no_agy, &probe).await {
                tracing::debug!(provider = %id, error = ?err, "model catalog refresh failed");
            }
            if slot.is_some() {
                Self::wait_for_cli_exit().await;
            }
        };
        // Two cold probes at most, only on hosts with spare capacity. The
        // sender lives inside its own future so the corresponding picker is
        // released as soon as that provider finishes, even if its peer hangs.
        let mut pending = targets.into_iter();
        while let Some((id, family, done, _, probe)) = pending.next() {
            let first = refresh(id, family, done, probe);
            if cold
                && !guarded
                && family != ProviderFamily::StatelessHttp
                && pending
                    .as_slice()
                    .first()
                    .is_some_and(|next| next.1 != ProviderFamily::StatelessHttp)
                && let Some((other, family, done, _, probe)) = pending.next()
            {
                tokio::join!(first, refresh(other, family, done, probe));
            } else {
                first.await;
            }
        }
    }
}

#[cfg(test)]
mod tests;

mod dispatch;
pub(crate) mod images;
pub(crate) mod online;
pub use dispatch::*;

mod routing;
pub use routing::*;

mod request;
pub(crate) use request::*;

mod http_turn;
use http_turn::*;

mod stateful_turn;
use stateful_turn::*;

mod claude_input;
mod stateful_steps;

mod acp;
mod grok;
mod omp;
mod pi;
use stateful_steps::*;

mod chat;
use chat::{GeminiApp, GrokBot, execute_chat_turn};
