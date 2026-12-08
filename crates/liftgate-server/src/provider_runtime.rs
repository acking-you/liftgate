//! Multi-provider runtime registry, credential vault, stateless native 0-RTT turn runner,
//! and stateful stdio dialect dispatcher.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, atomic::Ordering};
use std::time::{Duration, Instant};

use axum::http::{HeaderMap, StatusCode};
use liftgate_grok_bot_auth::{GrokBotAuthCache, GrokBotAuthError, GrokBotAuthSource};
use liftgate_provider_grok_bot::{
    GrokBotInstanceConfig, GrokBotInstancePool, GrokBotRuntimeError, GrokBotStreamEvent,
    GrokBotToolHandler, GrokBotTurnRequest,
};
use liftgate_provider_http::{
    DefaultHttpTransport, DiscoveredHttpModel, NativeDriverInput, NativeStreamEvent,
    NativeWireTool, PlatformApiError, discover_http_models, open_driver_sse_step,
    pump_opened_driver_sse_step,
};
use liftgate_provider_registry::{normalize_tool_call_stem, push_affinity_key, which_in_path};
use liftgate_provider_stateful::{
    adapters::{
        DialectTurnOutcome, DynamicToolDisposition, HostedWebActivity, ResumedToolOutput,
        StatefulClientToolSpec, StatefulDialect, StatefulInputImage, StatefulStreamEvent,
        StatefulTurnInput, alias_reserved_codex_tool_names, codex_tool_alias_note,
        execute_session_turn_step, is_grok_cli_program, resume_suspended_session_step,
        start_dialect_session_with_auth,
    },
    pool::{
        PooledDialectSession, StatefulCheckout, StatefulSessionPool, hash_conversation_prefix,
        hash_system_instructions, hash_tool_specs,
    },
    stdio_rpc::{StatefulRpcError, StdioRpcPeer, StdioSpawnConfig},
};
use liftgate_route_graph::ErrorClass;
use liftgate_routing::{Pick, Remember, Routed, SessionOutcome};
use liftgate_tool_virtualizer::{
    LocalReplyKind, McpSessionCatalog, McpSessionOptions, ProtocolHint, VirtualizationTargetMode,
    VirtualizedCallDecision, VirtualizerBudget, VirtualizerPlanConfig, normalize_mcp_object_schema,
    partition_tools_with_config,
};
use liftgate_types::{
    acp::{AcpUsage, AvailableModel},
    canonical::{
        AuxiliaryTaskKind, CanonicalMessage, CanonicalPart, CanonicalRole, CanonicalToolKind,
        CanonicalToolSpec, NormalizedTurnRequest, ReasoningEffort,
    },
    config::{ModelId, ProxyUrl},
    error::ProtocolError,
    harness_prompt::detect_harness_by_tools,
    model::{resolve_model_id, strip_model_effort_and_window_tags},
    provider::{
        ApiKeySource, OptimizationMode, OptimizationPolicy, PromptCacheSemantics,
        ProviderDriverKind, ProviderFamily, ProviderId, ProviderModelEntry, ProviderProfileConfig,
        ProviderRegistryConfig, build_codex_app_server_bridge_rules, build_grok_acp_bridge_rules,
        build_grok_bot_bridge_rules, build_native_api_bridge_rules, context_limits_for_driver,
    },
    session_key::{
        NoopSpillSink, WebToolBridgeConfig, format_conversation_hash_hex, hash_conversation_state,
        is_code_mode_orchestrator_tool, scrub_terminal_control_noise, strip_billing_noise,
    },
    telemetry::{
        CapturedForwardedTool, CatalogWireRole, ForwardedToolKind, LowCacheRoutingStrategy,
        ProviderReadiness, TaskProtocol, ToolCallErrorKind, ToolCallRoute, ToolCallStatus,
        UpstreamWireSummary,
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

pub use liftgate_provider_registry::{
    ProviderRegistry, ProviderRegistryError, ProviderSnapshot, RemovedStateDir,
    ResolvedProvider as ResolvedRequestProvider, StoredResponseContinuation,
    resolve_data_dir_against,
};

/// Dashboard sign-in sessions, shared with `lg provider login`.
pub use liftgate_login_sessions as login;

/// Gateway-side provider registry: the persisted [`ProviderRegistry`] (profiles, credentials,
/// session pins, continuation stores) plus runtime-only resources owned by this process — the
/// warm stateful-dialect session pool — and live connectivity probes.
///
/// Dereferences to [`ProviderRegistry`] so control-plane calls read the same either way.
pub struct ProviderRuntimeRegistry {
    pub(crate) scheduler: std::sync::OnceLock<crate::scheduler::Service>,
    core: ProviderRegistry,
    stateful_pool: StatefulSessionPool,
    grok_bot_auth: Arc<GrokBotAuthCache>,
    grok_bot_pool: GrokBotInstancePool,
    /// Bounded reverse map (`toolu_*` wire ID -> original Grok Bot `call_id`) so Anthropic
    /// `/v1/messages` tool-result continuations match suspended `desktop_mcp_op` calls verbatim.
    grok_bot_call_ids: Mutex<std::collections::VecDeque<(String, String)>>,
    quota_cache: liftgate_provider_quota::QuotaCache,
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

    #[error("provider `{provider_id}` has no HTTP endpoint configured")]
    MissingEndpoint { provider_id: String },

    #[error("executable `{binary}` for provider `{provider_id}` was not found in PATH")]
    BinaryNotFound { provider_id: String, binary: String },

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
}

fn grok_bot_probe_error_kind(source: &GrokBotRuntimeError) -> &'static str {
    if matches!(source, GrokBotRuntimeError::MissingEndpoint { .. }) {
        return "missing_endpoint";
    }
    if matches!(
        source,
        GrokBotRuntimeError::Auth {
            source: GrokBotAuthError::MissingCredentials { .. }
                | GrokBotAuthError::DesktopSignInNotFound { .. }
        }
    ) {
        return "missing_credentials";
    }
    if matches!(
        source,
        GrokBotRuntimeError::Auth {
            source: GrokBotAuthError::InvalidUrl { .. } | GrokBotAuthError::UnsupportedUrl { .. }
        }
    ) {
        return "invalid_endpoint";
    }
    match source.error_class() {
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
            Self::MissingEndpoint { .. } => "missing_endpoint",
            Self::MissingCredentials { .. } => "missing_credentials",
            Self::BinaryNotFound { .. } => "binary_not_found",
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
            Self::GrokBot { source, .. } => grok_bot_probe_error_kind(source),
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
        let grok_bot_auth = Arc::new(GrokBotAuthCache::new());
        let grok_bot_pool = GrokBotInstancePool::with_auth_cache(Arc::clone(&grok_bot_auth));
        Self {
            routing,
            traces,
            routing_events,
            core,
            scheduler: Default::default(),
            stateful_pool: StatefulSessionPool::default(),
            grok_bot_auth,
            grok_bot_pool,
            grok_bot_call_ids: Mutex::new(std::collections::VecDeque::new()),
            quota_cache: liftgate_provider_quota::QuotaCache::default(),
            grounding_redirects: Arc::new(
                liftgate_grounding_redirect::GroundingRedirectResolver::new(),
            ),
            claude_desktop_slots: Default::default(),
        }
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
    pub const fn stateful_pool(&self) -> &StatefulSessionPool {
        &self.stateful_pool
    }

    /// Shared authentication cache for Grok Bot Connect RPC instances.
    #[must_use]
    pub const fn grok_bot_auth(&self) -> &Arc<GrokBotAuthCache> {
        &self.grok_bot_auth
    }

    /// Multiplexed per-instance Connect RPC runtime pool for Grok Bot profiles.
    #[must_use]
    pub const fn grok_bot_pool(&self) -> &GrokBotInstancePool {
        &self.grok_bot_pool
    }

    pub(crate) fn remember_grok_bot_call_id(&self, wire_id: String, original_id: String) {
        const MAX_REMEMBERED_CALL_IDS: usize = 512;
        if wire_id == original_id {
            return;
        }
        let mut guard = self
            .grok_bot_call_ids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.retain(|(w, _)| w != &wire_id);
        while guard.len() >= MAX_REMEMBERED_CALL_IDS {
            let _ = guard.pop_front();
        }
        guard.push_back((wire_id, original_id));
    }

    pub(crate) fn resolve_grok_bot_call_id(&self, wire_id: &str) -> Option<String> {
        let guard = self
            .grok_bot_call_ids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .iter()
            .rev()
            .find(|(w, _)| w == wire_id)
            .map(|(_, orig)| orig.clone())
    }

    /// Resolves a `GrokBot` [`ProviderProfileConfig`] (together with its resolved secret and
    /// effective proxy) into `(GrokBotInstanceConfig, GrokBotAuthSource)`.
    ///
    /// - `ApiKeySource::None` maps to `GrokBotAuthSource::Desktop` using `self.resolved_data_dir(profile)`.
    /// - `ApiKeySource::Stored` / `ApiKeySource::Env` map to `GrokBotAuthSource::Vault` using the
    ///   resolved credential string from `ProviderRegistry`.
    pub fn grok_bot_instance_config(
        &self,
        profile: &ProviderProfileConfig,
        resolved_credential: Option<&str>,
        effective_proxy: Option<ProxyUrl>,
    ) -> Result<(GrokBotInstanceConfig, GrokBotAuthSource), GrokBotRuntimeError> {
        let mut cfg =
            GrokBotInstanceConfig::from_profile(profile, resolved_credential, effective_proxy)?;
        if matches!(profile.auth, ApiKeySource::None) {
            cfg.auth_source = GrokBotAuthSource::Desktop {
                user_data_dir: self.core.resolved_data_dir(profile),
            };
        }
        let auth_source = cfg.auth_source.clone();
        Ok((cfg, auth_source))
    }

    /// Evicts any cached Grok Bot worker and auth slot for `provider_id`, shutting down its
    /// background multiplexers asynchronously when inside a Tokio runtime.
    pub fn evict_grok_bot_provider(&self, provider_id: &str) -> bool {
        self.grok_bot_auth.invalidate(provider_id);
        if let Some(worker) = self.grok_bot_pool.evict(provider_id) {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    worker.shutdown().await;
                });
            }
            true
        } else {
            false
        }
    }

    /// Evicts `provider_id` from the Grok Bot pool and auth cache, awaiting graceful shutdown.
    pub async fn evict_grok_bot_provider_and_shutdown(&self, provider_id: &str) -> bool {
        self.grok_bot_auth.invalidate(provider_id);
        self.grok_bot_pool.evict_and_shutdown(provider_id).await
    }

    /// Evicts stale, disabled, or removed Grok Bot workers and auth entries against `profiles`.
    pub fn retain_live_grok_bot_runtimes(
        &self,
        profiles: &[(ProviderProfileConfig, Option<ProxyUrl>)],
    ) {
        let mut live_revisions: HashMap<String, String> = HashMap::new();
        for (profile, proxy) in profiles {
            if !profile.enabled || profile.driver != ProviderDriverKind::GrokBot {
                continue;
            }
            let api_key = self
                .core
                .probe_target(&profile.id)
                .ok()
                .and_then(|(_, key, _)| key);
            if let Ok((cfg, _)) =
                self.grok_bot_instance_config(profile, api_key.as_deref(), proxy.clone())
            {
                live_revisions.insert(profile.id.as_str().to_owned(), cfg.revision());
            }
        }
        self.grok_bot_auth
            .retain(|id| live_revisions.contains_key(id));
        let evicted = self.grok_bot_pool.retain_matching(&live_revisions);
        for (id, worker) in evicted {
            self.grok_bot_auth.invalidate(&id);
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    worker.shutdown().await;
                });
            }
        }
    }

    /// Evicts all pooled stateful sessions and Grok Bot workers for `provider_id`.
    pub fn evict_stateful_provider(&self, provider_id: &str) -> usize {
        let removed_stdio = self.stateful_pool.evict_provider(provider_id);
        let removed_grok_bot = usize::from(self.evict_grok_bot_provider(provider_id));
        removed_stdio.saturating_add(removed_grok_bot)
    }

    /// Evicts all pooled stateful sessions and Grok Bot workers across every provider.
    pub fn evict_all_stateful_providers(&self) -> usize {
        let removed_stdio = self.stateful_pool.evict_all();
        self.grok_bot_auth.retain(|_| false);
        let drained = self.grok_bot_pool.drain_all();
        let removed_grok_bot = drained.len();
        if !drained.is_empty()
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            for worker in drained {
                handle.spawn(async move {
                    worker.shutdown().await;
                });
            }
        }
        removed_stdio.saturating_add(removed_grok_bot)
    }

    /// Upserts a provider profile and optional credential, immediately invalidating any cached
    /// Grok Bot worker and auth session for that instance.
    pub fn upsert_provider(
        &self,
        profile: ProviderProfileConfig,
        secret: Option<String>,
    ) -> Result<(), ProviderRegistryError> {
        let id = profile.id.clone();
        self.core.upsert_provider(profile, secret)?;
        self.evict_grok_bot_provider(id.as_str());
        Ok(())
    }

    /// Creates a new provider profile and optional credential, invalidating any stale auth slot.
    pub fn create_provider(
        &self,
        profile: ProviderProfileConfig,
        secret: Option<String>,
    ) -> Result<bool, ProviderRegistryError> {
        let id = profile.id.clone();
        let created = self.core.create_provider(profile, secret)?;
        if created {
            self.evict_grok_bot_provider(id.as_str());
        }
        Ok(created)
    }

    /// Removes a provider profile and credential, immediately stopping its Grok Bot worker and
    /// clearing cached auth tokens.
    pub fn remove_provider(&self, id: &ProviderId) -> Result<bool, ProviderRegistryError> {
        let removed = self.core.remove_provider(id)?;
        self.evict_grok_bot_provider(id.as_str());
        Ok(removed)
    }

    /// Enables or disables a provider profile; disabling immediately stops its Grok Bot worker
    /// and clears cached auth tokens.
    pub fn set_provider_enabled(
        &self,
        id: &ProviderId,
        enabled: bool,
    ) -> Result<(), ProviderRegistryError> {
        self.core.set_provider_enabled(id, enabled)?;
        if !enabled {
            self.evict_grok_bot_provider(id.as_str());
        }
        Ok(())
    }

    /// Reloads `providers.json` / `credentials.json` from disk and evicts stale Grok Bot workers
    /// and cached auth tokens.
    pub fn reload_from_disk(&self) -> Result<bool, ProviderRegistryError> {
        let reloaded = self.core.reload_from_disk()?;
        if reloaded {
            self.grok_bot_auth.retain(|_| false);
            let profiles = self.core.profiles_with_effective_proxy();
            self.retain_live_grok_bot_runtimes(&profiles);
        }
        Ok(reloaded)
    }

    /// Updates the gateway-wide default outbound proxy and recycles Grok Bot workers whose
    /// effective proxy changed.
    pub fn set_default_proxy(&self, proxy: Option<ProxyUrl>) {
        self.core.set_default_proxy(proxy);
        let profiles = self.core.profiles_with_effective_proxy();
        self.retain_live_grok_bot_runtimes(&profiles);
    }

    /// Live connectivity check behind `POST /api/telemetry/providers/test` and `lg provider test`.
    pub async fn probe_provider<B: AcpBackend>(
        &self,
        provider_id: &ProviderId,
        agy_backend: &B,
    ) -> Result<ProviderProbeReport, ProviderProbeError> {
        let (profile, api_key, proxy) = self.core.probe_target(provider_id)?;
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
                        detail: err.to_string(),
                    }
                })?;
                let _ = agy_backend.close_session(&session.session_id).await;
                report.models_discovered = Some(agy_backend.available_models().len());
            }
            ProviderDriverKind::CodexAppServer | ProviderDriverKind::GrokAcp => {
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
            }
            ProviderDriverKind::GrokBot => {
                let (cfg, _) = self
                    .grok_bot_instance_config(&profile, api_key.as_deref(), proxy)
                    .map_err(|source| ProviderProbeError::GrokBot {
                        provider_id: profile.id.as_str().to_owned(),
                        source,
                    })?;
                let probed = self
                    .grok_bot_pool
                    .probe_instance(&cfg)
                    .await
                    .map_err(|source| ProviderProbeError::GrokBot {
                        provider_id: profile.id.as_str().to_owned(),
                        source,
                    })?;
                report.endpoint = Some(probed.endpoint);
                report.models_discovered = Some(probed.models.len());
                self.core.set_discovered_models(&profile.id, probed.models);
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
                self.core.set_discovered_models(
                    &profile.id,
                    discovered_to_entries(profile.driver, models),
                );
            }
        }
        report.latency_ms = elapsed_ms();
        Ok(report)
    }
}

impl ProviderRuntimeRegistry {
    /// Refreshes the live model catalog of every enabled HTTP provider whose credentials resolve
    /// (best effort; failures keep the previous catalog). Pass `only` to refresh one provider.
    pub async fn refresh_http_catalogs(&self, only: Option<&ProviderId>) {
        let targets: Vec<ProviderId> = self
            .core
            .config_snapshot()
            .providers
            .iter()
            .filter(|p| p.enabled && p.driver.family() == ProviderFamily::StatelessHttp)
            .filter(|p| only.is_none_or(|id| id == &p.id))
            .map(|p| p.id.clone())
            .collect();
        for id in targets {
            if self.core.readiness(&id) != Some(ProviderReadiness::Ready) {
                continue;
            }
            let no_agy: Option<Arc<crate::acp_client::LiveAcpClient>> = None;
            if let Err(err) = self.probe_provider(&id, &no_agy).await {
                tracing::debug!(provider = %id, error = ?err, "model catalog refresh failed");
            }
        }
    }
}

#[cfg(test)]
mod tests;

mod dispatch;
pub use dispatch::*;

mod routing;
pub use routing::*;

mod request;
pub(crate) use request::*;

mod http_turn;
use http_turn::*;

mod stateful_turn;
use stateful_turn::*;

mod stateful_steps;
use stateful_steps::*;

mod grok_bot_turn;
use grok_bot_turn::*;
