//! Multi-provider runtime registry, credential vault, stateless native 0-RTT turn runner,
//! and stateful stdio dialect dispatcher.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, atomic::Ordering};
use std::time::{Duration, Instant};

use axum::http::{HeaderMap, StatusCode};
use liftgate_grok_bot_auth::GrokBotAuthCache;
use liftgate_provider_grok_bot::{
    GrokBotInstanceConfig, GrokBotInstancePool, GrokBotRuntimeError, GrokBotStreamEvent,
    GrokBotTurnRequest,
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
    harness_prompt::{detect_harness_by_tools, system_slot_bytes},
    model::{resolve_model_id, strip_model_effort_and_window_tags},
    provider::{
        ApiKeySource, OptimizationMode, OptimizationPolicy, PromptCacheSemantics,
        ProviderDriverKind, ProviderFamily, ProviderId, ProviderModelEntry, ProviderProfileConfig,
        ProviderRegistryConfig, build_codebuddy_acp_bridge_rules,
        build_codex_app_server_bridge_rules, build_grok_acp_bridge_rules,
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
/// The stop reason of a turn that ended at its output cap (a provider's `max_tokens`, or the
/// caller's `max_output_tokens` spent across the calls of one turn).
pub(crate) const OUTPUT_LIMIT_STOP_REASON: &str = "max_tokens";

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
    core: Arc<ProviderRegistry>,
    stateful_pool: StatefulSessionPool,
    grok_bot_pool: GrokBotInstancePool,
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
    match source {
        GrokBotRuntimeError::Auth { source } if source.is_missing_credentials() => {
            "missing_credentials"
        }
        GrokBotRuntimeError::InvalidEndpoint { .. } => "invalid_endpoint",
        _ => match source.error_class() {
            ErrorClass::AuthFailed => "authentication_failed",
            ErrorClass::RateLimited => "rate_limited",
            ErrorClass::QuotaExhausted => "quota_exhausted",
            ErrorClass::Timeout | ErrorClass::SlowStart => "timeout",
            ErrorClass::ModelUnavailable => "not_found",
            ErrorClass::InvalidRequest => "invalid_request",
            ErrorClass::ContextOverflow => "context_length_exceeded",
            ErrorClass::UpstreamUnavailable | ErrorClass::Any | ErrorClass::Unknown => {
                "upstream_error"
            }
            ErrorClass::Connection => "unreachable",
            ErrorClass::Protocol => "protocol_error",
        },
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
        Self {
            routing,
            traces,
            routing_events,
            core,
            scheduler: Default::default(),
            stateful_pool: StatefulSessionPool::default(),
            grok_bot_pool,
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

    /// Keeps the Grok Bot runtimes of enabled instances whose configuration is unchanged; the
    /// rest finish their running turns and stop.
    pub fn retain_live_grok_bot_runtimes(
        &self,
        profiles: &[(ProviderProfileConfig, Option<ProxyUrl>)],
    ) {
        let live = profiles
            .iter()
            .filter(|(profile, _)| profile.enabled && profile.driver == ProviderDriverKind::GrokBot)
            .filter_map(|(profile, proxy)| {
                let credential = self
                    .core
                    .probe_target(&profile.id)
                    .ok()
                    .and_then(|(_, key, _)| key);
                self.grok_bot_instance_config(profile, credential.as_deref(), proxy.clone())
                    .ok()
            })
            .collect::<Vec<_>>();
        self.grok_bot_pool.retain(&live);
    }

    /// Evicts all pooled stateful sessions for `provider_id`.
    pub fn evict_stateful_provider(&self, provider_id: &str) -> usize {
        self.stateful_pool.evict_provider(provider_id)
    }

    /// Evicts all pooled stateful sessions across every provider.
    pub fn evict_all_stateful_providers(&self) -> usize {
        self.stateful_pool.evict_all()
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
            ProviderDriverKind::CodexAppServer
            | ProviderDriverKind::GrokAcp
            | ProviderDriverKind::CodeBuddyAcp => {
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
                let (found, models) = self
                    .query_pi_rpc_models(&profile, api_key.as_deref(), proxy.as_ref())
                    .await?;
                if models.is_empty() {
                    return Err(ProviderProbeError::MissingCredentials {
                        provider_id: profile.id.as_str().to_owned(),
                        source_label:
                            "no Pi auth providers signed in (sign in via Web UI or `lg provider login pi`)"
                                .to_owned(),
                    });
                }
                let entries = pi_models_to_entries(&models);
                report.binary = Some(found.display().to_string());
                report.models_discovered = Some(entries.len());
                self.core.set_discovered_models(&profile.id, entries);

                // If the profile still carries the untouched factory default model (`gemini-4-carbon`)
                // and the user signed into a non-Google Pi subscription (e.g. OpenAI Codex, Claude,
                // Copilot, Kimi), automatically align default/fast models to their authenticated catalog.
                if profile.default_model.as_str()
                    == ProviderDriverKind::PiRpc.default_primary_model()
                    && !models
                        .iter()
                        .any(|m| m.id.eq_ignore_ascii_case(profile.default_model.as_str()))
                    && let Some((rec_primary, rec_fast)) =
                        liftgate_pi_catalog::recommend_default_and_fast_models(&models)
                    && let Ok(primary_id) = ModelId::try_new(&rec_primary.id)
                {
                    let mut updated = profile.clone();
                    updated.default_model = primary_id;
                    if let Ok(fast_id) = ModelId::try_new(&rec_fast.id) {
                        updated.fast_model = Some(fast_id.clone());
                        updated.title_model = Some(fast_id);
                    }
                    let _ = self.core.upsert_provider(updated, None);
                }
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
    /// Refreshes the live model catalog of every enabled HTTP or `PiRpc` provider whose credentials
    /// resolve (best effort; failures keep the previous catalog). Pass `only` to refresh one provider.
    pub async fn refresh_http_catalogs(&self, only: Option<&ProviderId>) {
        let targets: Vec<ProviderId> = self
            .core
            .config_snapshot()
            .providers
            .iter()
            .filter(|p| {
                p.enabled
                    && (p.driver.family() == ProviderFamily::StatelessHttp
                        || p.driver == ProviderDriverKind::PiRpc)
            })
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

    async fn query_pi_rpc_models(
        &self,
        profile: &ProviderProfileConfig,
        api_key: Option<&str>,
        proxy: Option<&ProxyUrl>,
    ) -> Result<(PathBuf, Vec<liftgate_pi_catalog::PiRpcModelDescriptor>), ProviderProbeError> {
        let binary_label = profile
            .command
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "pi".to_owned());
        let found = resolve_pi_executable(profile.command.as_deref()).ok_or_else(|| {
            ProviderProbeError::BinaryNotFound {
                provider_id: profile.id.as_str().to_owned(),
                binary: binary_label,
            }
        })?;
        let data_dir = self.core.resolved_data_dir(profile);
        let env = stateful_child_env(profile, api_key, proxy, data_dir.as_deref());
        let env_remove = dispatch::inherited_key_envs(profile, api_key, data_dir.as_deref());
        let mut args = liftgate_provider_stateful::adapters::pi_rpc_isolation_args(None);
        args.push("--offline".to_owned());
        let spawn_cfg = StdioSpawnConfig {
            program: found.clone(),
            args,
            cwd: std::env::temp_dir(),
            env,
            env_remove,
            max_line_bytes: 1024 * 1024,
        };
        let peer =
            StdioRpcPeer::spawn(&spawn_cfg).map_err(|err| ProviderProbeError::SessionFailed {
                provider_id: profile.id.as_str().to_owned(),
                detail: err.to_string(),
            })?;
        let data = tokio::time::timeout(
            Duration::from_secs(15),
            peer.pi_command("get_available_models", &json!({})),
        )
        .await
        .map_err(|_| ProviderProbeError::SessionFailed {
            provider_id: profile.id.as_str().to_owned(),
            detail: "timed out querying `pi --mode rpc` model catalog".to_owned(),
        })?
        .map_err(|err| ProviderProbeError::SessionFailed {
            provider_id: profile.id.as_str().to_owned(),
            detail: err.to_string(),
        })?;
        let raw_models = data
            .get("models")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        let parsed: Vec<liftgate_pi_catalog::PiRpcModelDescriptor> =
            serde_json::from_value(raw_models).unwrap_or_default();
        let filtered = parsed
            .into_iter()
            .filter(|m| !m.is_liftgate_loopback())
            .collect();
        Ok((found, filtered))
    }

    /// Lists distinct authenticated upstream providers inside a `PiRpc` instance's `PI_CODING_AGENT_DIR`.
    pub async fn inspect_pi_connected_providers(
        &self,
        provider_id: &ProviderId,
    ) -> Result<Vec<String>, ProviderProbeError> {
        let (profile, api_key, proxy) = self.core.probe_target(provider_id)?;
        if profile.driver != ProviderDriverKind::PiRpc {
            return Ok(Vec::new());
        }
        let (_, models) = self
            .query_pi_rpc_models(&profile, api_key.as_deref(), proxy.as_ref())
            .await?;
        let mut providers = Vec::new();
        for m in &models {
            if !providers.iter().any(|p: &String| p == &m.provider) {
                providers.push(m.provider.clone());
            }
        }
        providers.sort();
        Ok(providers)
    }

    /// Runs `pi auth logout <upstream_provider>` inside a `PiRpc` instance's agent directory and
    /// refreshes its discovered model catalog.
    pub async fn logout_pi_upstream_provider(
        &self,
        provider_id: &ProviderId,
        upstream_provider: &str,
    ) -> Result<Vec<String>, ProviderProbeError> {
        let (profile, api_key, proxy) = self.core.probe_target(provider_id)?;
        if profile.driver != ProviderDriverKind::PiRpc {
            return Err(ProviderProbeError::SessionFailed {
                provider_id: provider_id.as_str().to_owned(),
                detail: "instance is not a `pi_rpc` provider".to_owned(),
            });
        }
        if !liftgate_pi_catalog::is_valid_pi_provider_slug(upstream_provider) {
            return Err(ProviderProbeError::SessionFailed {
                provider_id: provider_id.as_str().to_owned(),
                detail: "invalid Pi upstream provider identifier".to_owned(),
            });
        }
        let found = resolve_pi_executable(profile.command.as_deref()).ok_or_else(|| {
            ProviderProbeError::BinaryNotFound {
                provider_id: profile.id.as_str().to_owned(),
                binary: "pi".to_owned(),
            }
        })?;
        let data_dir = self.core.resolved_data_dir(&profile);
        let env = stateful_child_env(
            &profile,
            api_key.as_deref(),
            proxy.as_ref(),
            data_dir.as_deref(),
        );
        let mut cmd = tokio::process::Command::new(&found);
        cmd.args(["auth", "logout", upstream_provider])
            .current_dir(std::env::temp_dir())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        for (k, v) in env {
            cmd.env(k, v);
        }
        liftgate_provider_stateful::job::configure_command_group(&mut cmd);
        let mut child = cmd
            .spawn()
            .map_err(|err| ProviderProbeError::SessionFailed {
                provider_id: profile.id.as_str().to_owned(),
                detail: format!("failed to spawn `pi auth logout`: {err}"),
            })?;
        let _guard = liftgate_provider_stateful::job::ProcessGroupGuard::attach(&child);
        let _ = tokio::time::timeout(Duration::from_secs(10), child.wait()).await;

        self.evict_stateful_provider(profile.id.as_str());
        let (_, models) = self
            .query_pi_rpc_models(&profile, api_key.as_deref(), proxy.as_ref())
            .await?;
        let entries = pi_models_to_entries(&models);
        self.core.set_discovered_models(&profile.id, entries);
        let mut providers = Vec::new();
        for m in &models {
            if !providers.iter().any(|p: &String| p == &m.provider) {
                providers.push(m.provider.clone());
            }
        }
        providers.sort();
        Ok(providers)
    }
}

fn pi_models_to_entries(
    models: &[liftgate_pi_catalog::PiRpcModelDescriptor],
) -> Vec<ProviderModelEntry> {
    let mut sorted: Vec<&liftgate_pi_catalog::PiRpcModelDescriptor> = models.iter().collect();
    // Place Google AI Ultra & subscription models ahead of pay-per-use duplicates so bare IDs map cleanly.
    sorted.sort_by(|a, b| {
        let rank = |p: &str| match p {
            "google-ai-ultra" => 0u8,
            "openai-codex" => 1,
            "anthropic" => 2,
            "github-copilot" => 3,
            "openai" => 4,
            "kimi-coding" => 5,
            "xai" => 6,
            _ => 10,
        };
        rank(&a.provider)
            .cmp(&rank(&b.provider))
            .then_with(|| a.provider.cmp(&b.provider))
            .then_with(|| a.id.cmp(&b.id))
    });

    let mut out: Vec<ProviderModelEntry> = Vec::with_capacity(sorted.len());
    for m in sorted {
        let bare_taken = out.iter().any(|e| e.id.eq_ignore_ascii_case(&m.id));
        let entry_id = if bare_taken {
            format!("{}:{}", m.provider, m.id)
        } else {
            m.id.clone()
        };
        if out.iter().any(|e| e.id.eq_ignore_ascii_case(&entry_id)) {
            continue;
        }
        let window = if m.context_window > 0 {
            m.context_window
        } else {
            context_limits_for_driver(&m.id, ProviderDriverKind::PiRpc).0
        };
        let compact = window.saturating_mul(85) / 100;
        let max_out = if m.max_tokens > 0 {
            m.max_tokens
        } else {
            32_768
        };
        let base_name = if m.name.trim().is_empty() {
            &m.id
        } else {
            m.name.trim()
        };
        out.push(ProviderModelEntry {
            id: entry_id,
            display_name: format!("{base_name} (Pi · {})", m.provider),
            context_window_tokens: window,
            auto_compact_token_limit: compact,
            max_output_tokens: max_out,
            supports_reasoning: m.reasoning,
            supports_vision: m.supports_images(),
            harness_context_window_tokens: None,
            harness_auto_compact_token_limit: None,
        });
    }
    out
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
