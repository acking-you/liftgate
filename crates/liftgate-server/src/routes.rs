use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::convert::Infallible;
use std::path::{Component, Path as StdPath, PathBuf};
use std::sync::{Arc, atomic::Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use liftgate_types::{
    acp::AcpUsage,
    anthropic::{
        ANTHROPIC_THOUGHT_SIGNATURE, AnthropicCountTokensResponse, AnthropicMessagesRequest,
        AnthropicMessagesResponse, AnthropicOutputBlock, AnthropicServerToolUsage, AnthropicUsage,
        AnthropicWebSearchResultItem, estimate_anthropic_tokens,
        extract_anthropic_body_session_keys, normalize_anthropic_request,
        normalize_anthropic_request_with_policy,
    },
    canonical::{NormalizedTurnRequest, extract_markdown_links, extract_search_query_hint},
    config::{
        CacheHitThresholdBps, ContextCaptureDiskMib, ContextCaptureRecordLimit, LowCacheRecordLimit,
    },
    error::{ProtocolError, ValidationError},
    openai::{
        CodexCatalogLimits, CodexCatalogModel, CreateResponseRequest, LocalShellAction, ModelCard,
        ModelChatMetadata, ModelListResponse, ModelModalities, ReasoningSummaryPart,
        ResponseInlineError, ResponseInput, ResponseObject, ResponseOutputItem, ResponsesUsage,
        WebSearchAction, WebSearchSource, build_codex_model_catalog_with_limits,
        normalize_responses_request_with_options, split_namespaced_tool_name,
    },
    pricing::{MAX_PRICING_KEY_BYTES, ModelPrice},
    provider::{ModelContextLimits, ProviderDriverKind, ProviderModelEntry, ProviderProfileConfig},
    session_key::{INTERNAL_CODEX_LOCAL_SHELL_TOOL, INTERNAL_CODEX_TOOL_SEARCH_TOOL},
    telemetry::{GatewayTelemetrySnapshot, TaskProtocol},
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

use crate::{
    acp_client::AcpBackend,
    agy_instances::AgyBackendPool,
    codex_rollover::CodexRollover,
    context_capture::{ContextCaptureIoError, ContextCaptureUpdate},
    error::{AcpError, GatewayError, RequestBodyError},
    provider_runtime::{
        ProviderRuntimeRegistry, RequestScope, TurnKeys, compute_conversation_anchor_key,
        execute_provider_aware_turn_with_affinity, starts_user_turn,
    },
    session_pool::SessionPool,
    telemetry::{TelemetryHub, unix_timestamp_ms},
    tool_catalog::build_session_tool_catalog,
    turn_runner::{ActiveTurnStream, GatewayRuntimeConfig, TurnEvent, generate_short_nonce},
    usage_ledger::{MAX_SERIES_BOUNDS, PriceUpdate},
    web_fetch::WebFetchOutcome,
};

/// Owner capability for managed-daemon lifecycle operations. Keep the
/// original header name for older clients.
pub const ADMIN_SHUTDOWN_HEADER: &str = "x-liftgate-shutdown-token";

const CONTROL_ROUTE_BODY_LIMIT_BYTES: usize = 256 * 1024;
const INITIAL_BODY_ALLOC_CAP_BYTES: usize = 4 * 1024 * 1024;
const MAX_BODY_READ_TIMEOUT: Duration = Duration::from_secs(60);

/// Compile-time `(relative_slash_path, bytes)` entry for embedded companion web assets.
pub type EmbeddedUiAsset = (&'static str, &'static [u8]);

/// Token-authenticated graceful shutdown trigger exposed to the local `liftgate` CLI.
#[derive(Clone)]
pub struct AdminShutdownHandle {
    token: Arc<str>,
    trigger: tokio::sync::watch::Sender<bool>,
}

impl std::fmt::Debug for AdminShutdownHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AdminShutdownHandle")
            .finish_non_exhaustive()
    }
}

impl AdminShutdownHandle {
    /// Creates a new shutdown handle paired with a `watch::Receiver<bool>` that resolves to `true`
    /// once an authenticated `POST /api/admin/shutdown` request arrives.
    #[must_use]
    pub fn new(token: Arc<str>) -> (Self, tokio::sync::watch::Receiver<bool>) {
        let (trigger, rx) = tokio::sync::watch::channel(false);
        (Self { token, trigger }, rx)
    }

    fn authorized(&self, headers: &HeaderMap) -> bool {
        !self.token.is_empty()
            && headers
                .get(ADMIN_SHUTDOWN_HEADER)
                .is_some_and(|v| constant_time_eq(self.token.as_bytes(), v.as_bytes()))
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (&lhs, &rhs) in a.iter().zip(b.iter()) {
        diff |= lhs ^ rhs;
    }
    diff == 0
}

/// Shared application state parameterized statically over `B: AcpBackend`.
pub struct AppState<B: AcpBackend> {
    pub backend: Arc<B>,
    pub agy_backends: Arc<AgyBackendPool<B>>,
    pub pool: Arc<SessionPool>,
    pub telemetry: Arc<TelemetryHub>,
    pub config: GatewayRuntimeConfig,
    pub ui_dist_dir: Option<PathBuf>,
    pub embedded_ui: &'static [EmbeddedUiAsset],
    pub admin_shutdown: Option<AdminShutdownHandle>,
}

impl<B: AcpBackend> AppState<B> {
    /// Runs `f` with the instances as the gateway sees them now (memoized for the call).
    pub fn with_directory<R>(
        &self,
        f: impl FnOnce(
            &crate::provider_runtime::ProviderRuntimeRegistry,
            &crate::provider_runtime::GatewayDirectory<'_>,
        ) -> R,
    ) -> R {
        let registry = self.telemetry.provider_registry();
        let live: &dyn crate::provider_runtime::LiveCatalogs = &*self.agy_backends;
        let dir = crate::provider_runtime::GatewayDirectory::current(
            &registry,
            Some(live),
            &self.telemetry,
        );
        f(&registry, &dir)
    }

    /// Resolves the `agy acp` backend for `profile`, spawning an isolated instance when needed.
    pub async fn resolve_agy_backend(
        &self,
        profile: &ProviderProfileConfig,
    ) -> Result<Arc<B>, AcpError> {
        let registry = self.telemetry.provider_registry();
        let proxy = registry.effective_proxy_for(profile);
        crate::provider_runtime::resolve_agy_instance(
            &self.agy_backends,
            &registry,
            profile,
            proxy.as_ref(),
        )
        .await
    }
}

impl<B: AcpBackend> Clone for AppState<B> {
    fn clone(&self) -> Self {
        Self {
            backend: Arc::clone(&self.backend),
            agy_backends: Arc::clone(&self.agy_backends),
            pool: Arc::clone(&self.pool),
            telemetry: Arc::clone(&self.telemetry),
            config: self.config.clone(),
            ui_dist_dir: self.ui_dist_dir.clone(),
            embedded_ui: self.embedded_ui,
            admin_shutdown: self.admin_shutdown.clone(),
        }
    }
}

type InspectLaunchers =
    Arc<dyn Fn(bool) -> Option<liftgate_launcher_history::LauncherInventory> + Send + Sync>;

/// Install the local CLI explicitly. Embedded HTTP servers do not automatically
/// inherit permission to execute their own program as a Liftgate CLI.
pub fn with_assistant_launcher(
    router: Router,
    program: std::path::PathBuf,
    root: std::path::PathBuf,
) -> Router {
    router.layer(axum::Extension(liftgate_assistant::Launcher {
        program,
        root,
    }))
}

#[derive(Clone, Copy)]
struct DashboardEndpoint(std::net::SocketAddr);

/// Only a loopback-bound listener serves local conversation titles or runs the assistant.
#[derive(Clone, Copy)]
struct LocalDashboard(bool);

/// Adds the control plane's local launcher inspection to the web dashboard.
pub fn build_router_with_launchers<B: AcpBackend>(
    state: AppState<B>,
    inventory: impl Fn(bool) -> Option<liftgate_launcher_history::LauncherInventory>
    + Send
    + Sync
    + 'static,
) -> Router {
    build_router(state).layer(axum::Extension(Arc::new(inventory) as InspectLaunchers))
}

/// Builds the complete HTTP gateway `Router` exposing OpenAI Responses and Chat Completions,
/// Anthropic `/v1/messages`, `/v1/models`, `/healthz`, real-time `/api/telemetry/*`,
/// and optional companion web UI static hosting.
pub fn build_router<B: AcpBackend>(state: AppState<B>) -> Router {
    state
        .telemetry
        .provider_registry()
        .watch_agy(crate::provider_runtime::online::AgyHost {
            backends: Arc::clone(&state.agy_backends),
            pool: Arc::clone(&state.pool),
        });
    let _ = state.telemetry.provider_registry().recovery();
    let responses = post(handle_create_response::<B>).get(handle_responses_transport::<B>);
    let chat = post(chat_completions::handle_chat_completions::<B>);
    let mut turn_routes = Router::new()
        .route(
            "/api/translation",
            get(translation::catalog::<B>).post(translation::catalog::<B>),
        )
        .route("/api/translation/reset", post(translation::reset::<B>))
        .route(
            "/p/{provider_spec}/v1/translate",
            post(translation::translate::<B>),
        )
        .layer(axum::Extension(translation::sessions::<B>(&state)))
        .route("/v1/responses", responses.clone())
        .route(
            "/delegate/{owner}/v1/responses",
            post(handle_create_response::<B>),
        )
        .route(
            "/p/{provider_spec}/delegate/{owner}/v1/responses",
            post(handle_create_response::<B>),
        )
        .route("/responses", responses.clone())
        .route("/p/{provider_spec}/v1/responses", responses.clone())
        .route("/p/{provider_spec}/responses", responses)
        .route("/v1/chat/completions", chat.clone())
        .route("/chat/completions", chat.clone())
        .route("/p/{provider_spec}/v1/chat/completions", chat.clone())
        .route("/p/{provider_spec}/chat/completions", chat)
        .route("/v1/messages", post(handle_anthropic_messages::<B>))
        .route("/messages", post(handle_anthropic_messages::<B>))
        .route(
            "/p/{provider_spec}/v1/messages",
            post(handle_anthropic_messages::<B>),
        )
        .route(
            "/p/{provider_spec}/messages",
            post(handle_anthropic_messages::<B>),
        )
        .route(
            "/v1/messages/count_tokens",
            post(handle_anthropic_count_tokens::<B>),
        )
        .route(
            "/messages/count_tokens",
            post(handle_anthropic_count_tokens::<B>),
        )
        .route(
            "/p/{provider_spec}/v1/messages/count_tokens",
            post(handle_anthropic_count_tokens::<B>),
        )
        .route(
            "/p/{provider_spec}/messages/count_tokens",
            post(handle_anthropic_count_tokens::<B>),
        );

    for prefix in [
        "",
        "/v1",
        "/p/{provider_spec}",
        "/p/{provider_spec}/v1",
        "/delegate/{owner}/v1",
        "/p/{provider_spec}/delegate/{owner}/v1",
    ] {
        turn_routes = turn_routes
            .route(
                &format!("{prefix}/images/generations"),
                post(images::generate::<B>),
            )
            .route(&format!("{prefix}/images/models"), get(images::models::<B>));
    }
    let mut control_routes = Router::new()
        .route("/healthz", get(handle_healthz))
        .route(
            "/api/web/session",
            get(async || Json(json!({"mode": "local"}))),
        )
        .route("/p/{provider_spec}/healthz", get(handle_healthz))
        .route("/v1/models", get(handle_list_models::<B>))
        .route("/models", get(handle_list_models::<B>))
        .route("/p/{provider_spec}/v1/models", get(handle_list_models::<B>))
        .route("/p/{provider_spec}/models", get(handle_list_models::<B>))
        .route("/v1/codex-models", get(handle_codex_model_catalog::<B>))
        .route("/codex-models", get(handle_codex_model_catalog::<B>))
        .route(
            "/p/{provider_spec}/v1/codex-models",
            get(handle_codex_model_catalog::<B>),
        )
        .route(
            "/p/{provider_spec}/codex-models",
            get(handle_codex_model_catalog::<B>),
        )
        .route("/v1/models/{model_id}", get(handle_get_model::<B>))
        .route("/models/{model_id}", get(handle_get_model::<B>))
        .route(
            "/p/{provider_spec}/v1/models/{model_id}",
            get(handle_get_model::<B>),
        )
        .route(
            "/p/{provider_spec}/models/{model_id}",
            get(handle_get_model::<B>),
        )
        .route("/v1/responses/{response_id}", get(handle_get_response::<B>))
        .route("/responses/{response_id}", get(handle_get_response::<B>))
        .route(
            "/p/{provider_spec}/v1/responses/{response_id}",
            get(handle_get_provider_response::<B>),
        )
        .route(
            "/p/{provider_spec}/responses/{response_id}",
            get(handle_get_provider_response::<B>),
        )
        .route("/user/bootstrap", get(handle_claude_desktop_bootstrap::<B>))
        .route(
            "/p/{provider_spec}/user/bootstrap",
            get(handle_claude_desktop_bootstrap::<B>),
        )
        .route("/api/event_logging/batch", post(handle_event_logging_noop))
        .route(
            "/p/{provider_spec}/api/event_logging/batch",
            post(handle_event_logging_noop),
        )
        .route(
            "/api/telemetry/snapshot",
            get(handle_telemetry_snapshot::<B>),
        )
        .route("/api/telemetry/agy/models", get(handle_agy_catalog::<B>))
        .route(
            "/api/telemetry/resources",
            get(resources::handle::<B>).put(resources::handle::<B>),
        )
        .route("/api/telemetry/events", get(handle_telemetry_events::<B>))
        .route(
            "/api/telemetry/sessions/{session_id}/close",
            post(handle_close_idle_session::<B>),
        )
        .route(
            "/api/telemetry/vision-offload",
            post(handle_set_vision_offload::<B>),
        )
        .route(
            "/api/telemetry/mcp-tool-bridge",
            post(handle_set_mcp_tool_bridge::<B>),
        )
        .route(
            "/api/telemetry/low-cache-hits",
            get(handle_get_low_cache_hits::<B>),
        )
        .route(
            "/api/telemetry/low-cache-hits/{task_id}",
            get(handle_get_low_cache_hit_detail::<B>),
        )
        .route(
            "/api/telemetry/low-cache-hits/clear",
            post(handle_clear_low_cache_hits::<B>),
        )
        .route(
            "/api/telemetry/cache-config",
            post(handle_set_cache_config::<B>),
        )
        .route("/api/telemetry/tool-calls", get(handle_get_tool_calls::<B>))
        .route(
            "/api/telemetry/tool-calls/{call_id}",
            get(handle_get_tool_call_detail::<B>),
        )
        .route(
            "/api/telemetry/tool-failures",
            get(handle_get_tool_failures::<B>),
        )
        .route(
            "/api/telemetry/tool-failures/clear",
            post(handle_clear_tool_failures::<B>),
        )
        .route(
            "/api/telemetry/sessions/{session_id}/tool-catalog",
            get(handle_get_session_tool_catalog::<B>),
        )
        .route(
            "/api/telemetry/context-captures",
            get(handle_get_context_captures::<B>),
        )
        .route(
            "/api/telemetry/context-captures/clear",
            post(handle_clear_context_captures::<B>),
        )
        .route(
            "/api/telemetry/context-captures/{task_id}",
            get(handle_get_context_capture_detail::<B>),
        )
        .route(
            "/api/telemetry/context-capture",
            post(handle_set_context_capture::<B>),
        )
        .route(
            "/api/telemetry/live-conversations",
            get(handle_get_live_conversations::<B>),
        )
        .route(
            "/api/telemetry/live-conversations/{task_id}",
            get(handle_get_live_conversation::<B>),
        )
        .route("/api/telemetry/usage", get(handle_get_usage::<B>))
        .route(LAUNCHERS_PATH, get(handle_get_launchers::<B>))
        .route(QUOTA_PATH, get(handle_get_quota::<B>))
        .route(QUOTA_ESTIMATES_PATH, get(handle_get_quota_estimates::<B>))
        .route(
            SCHEDULER_PATH,
            get(handle_scheduler::<B>).post(handle_scheduler::<B>),
        )
        .route(
            "/api/telemetry/scheduler/run",
            post(handle_scheduler_run::<B>),
        )
        .route("/api/telemetry/auto-update", post(handle_auto_update::<B>))
        .route(
            "/api/telemetry/usage/series",
            get(handle_get_usage_series::<B>),
        )
        .route("/api/telemetry/usage/reset", post(handle_reset_usage::<B>))
        .route(
            "/api/telemetry/pricing",
            get(handle_get_pricing::<B>).post(handle_set_model_price::<B>),
        )
        .route("/api/telemetry/providers", get(handle_get_providers::<B>))
        .route(
            "/api/telemetry/accounts",
            get(accounts::list::<B>).post(accounts::change::<B>),
        )
        .route(
            "/api/telemetry/providers/active",
            post(handle_set_active_provider::<B>),
        )
        .route(
            "/api/telemetry/providers/test",
            post(handle_test_provider::<B>),
        )
        .route(
            "/api/telemetry/optimization",
            post(handle_set_optimization_policy::<B>),
        )
        .route(
            "/api/telemetry/provider-templates",
            get(handle_get_provider_templates::<B>),
        )
        .route(
            "/api/telemetry/providers/instances",
            post(handle_add_driver_instance::<B>),
        )
        .route(
            "/api/telemetry/browser",
            get(handle_get_browser::<B>)
                .post(handle_pair_browser::<B>)
                .delete(handle_revoke_browser::<B>),
        )
        .route("/api/browser/next", post(handle_browser_next::<B>))
        .route("/api/browser/report", post(handle_browser_report::<B>))
        .route(
            "/api/telemetry/providers/login",
            post(handle_native_login::<B>),
        )
        .route(
            "/api/telemetry/providers/login-metrics",
            get(handle_login_metrics::<B>),
        )
        .route(
            "/api/telemetry/providers/login/{session}",
            get(handle_login_status::<B>).delete(handle_cancel_login::<B>),
        )
        .route(
            "/api/telemetry/providers/login/{session}/input",
            post(handle_login_input::<B>),
        )
        .route(
            "/api/telemetry/providers/cli-setup",
            get(handle_cli_setup::<B>),
        )
        .route(
            "/api/telemetry/providers/cli-install",
            get(handle_cli_install_status::<B>)
                .post(handle_start_cli_install::<B>)
                .delete(handle_cancel_cli_install::<B>),
        )
        .route(
            "/api/telemetry/providers/pi-catalog",
            get(handle_pi_catalog::<B>),
        )
        .route(
            "/api/telemetry/providers/pi-logout",
            post(handle_pi_logout::<B>),
        )
        .route(
            "/api/telemetry/providers/omp-catalog",
            get(handle_omp_catalog::<B>),
        )
        .route(
            "/api/telemetry/providers/omp-logout",
            post(handle_omp_logout::<B>),
        )
        .route(
            "/api/telemetry/providers/upsert",
            post(handle_upsert_provider::<B>),
        )
        .route(
            "/api/telemetry/providers/remove",
            post(handle_remove_provider::<B>),
        )
        .route(
            "/api/telemetry/providers/enabled",
            post(handle_set_provider_enabled::<B>),
        )
        .route(
            "/api/telemetry/providers/{provider_id}",
            get(handle_get_provider_detail::<B>),
        )
        .route("/api/guide", get(handle_guide::<B>))
        .route("/api/guide/{topic}", get(handle_guide_topic))
        .route("/api/openapi.json", get(handle_openapi::<B>))
        .route("/llms.txt", get(handle_llms_txt))
        .route("/api/routing", get(handle_routing_overview::<B>))
        .route("/api/routing/history", get(handle_routing_history::<B>))
        .route(
            "/api/routing/settings",
            get(handle_routing_settings::<B>).put(handle_set_routing_settings::<B>),
        )
        .route("/api/routing/events", get(handle_routing_events::<B>))
        .route(
            "/api/settings/default-model",
            get(handle_get_default_model::<B>).put(handle_set_default_model::<B>),
        )
        .route(
            "/api/settings/proxy",
            get(handle_get_proxy::<B>).put(handle_set_proxy::<B>),
        )
        .route(
            "/api/proxies",
            get(handle_get_proxies::<B>).post(handle_create_proxy::<B>),
        )
        .route("/api/proxies/default", put(handle_set_default_proxy::<B>))
        .route("/api/proxies/test", post(handle_test_proxy::<B>))
        .route(
            "/api/proxies/{proxy_id}",
            put(handle_update_proxy::<B>).delete(handle_delete_proxy::<B>),
        )
        .route(
            "/api/proxies/providers/{provider_id}",
            put(handle_set_provider_proxy::<B>),
        )
        .route("/api/fragments", get(handle_list_fragments::<B>))
        .route(
            "/api/fragments/{name}",
            get(handle_get_fragment::<B>)
                .put(handle_put_fragment::<B>)
                .delete(handle_delete_fragment::<B>),
        )
        .route("/api/routes", get(handle_list_routes::<B>))
        .route("/api/routes/{route_id}", get(handle_get_route::<B>))
        .route(
            "/api/routes/{route_id}/catalog",
            get(handle_route_catalog::<B>),
        )
        .route(
            "/api/routes/{route_id}/revisions",
            get(handle_route_revisions::<B>),
        )
        .route(
            "/api/routes/{route_id}/revisions/{revision}",
            get(handle_route_revision::<B>),
        )
        .route("/api/routes/{route_id}/diff", get(handle_route_diff::<B>))
        .route(
            "/api/changesets",
            get(handle_list_changesets::<B>).post(handle_open_changeset::<B>),
        )
        .route(
            "/api/changesets/{changeset_id}",
            get(handle_get_changeset::<B>).delete(handle_discard_changeset::<B>),
        )
        .route(
            "/api/changesets/{changeset_id}/ops",
            post(handle_changeset_ops::<B>),
        )
        .route(
            "/api/changesets/{changeset_id}/undo",
            post(handle_changeset_undo::<B>),
        )
        .route(
            "/api/changesets/{changeset_id}/redo",
            post(handle_changeset_redo::<B>),
        )
        .route(
            "/api/changesets/{changeset_id}/diff",
            get(handle_changeset_diff::<B>),
        )
        .route(
            "/api/changesets/{changeset_id}/catalog",
            get(handle_changeset_catalog::<B>),
        )
        .route(
            "/api/changesets/{changeset_id}/validate",
            post(handle_changeset_validate::<B>),
        )
        .route(
            "/api/changesets/{changeset_id}/simulate",
            post(handle_changeset_simulate::<B>),
        )
        .route(
            "/api/changesets/{changeset_id}/commit",
            post(handle_changeset_commit::<B>),
        )
        .route(
            "/api/changesets/{changeset_id}/save-as",
            post(handle_changeset_save_as::<B>),
        )
        .route("/api/recovery", get(recovery::list::<B>))
        .route("/api/recovery/usage", post(recovery::usage::<B>))
        .route("/api/recovery/policy", put(recovery::policy::<B>))
        .route("/api/recovery/gc", post(recovery::collect::<B>))
        .route("/api/recovery/{id}", get(recovery::detail::<B>))
        .route("/api/recovery/{id}/release", post(recovery::release::<B>))
        .route("/api/sessions", get(handle_list_sessions::<B>))
        .route("/api/sessions/self", get(handle_session_self::<B>))
        .route("/api/sessions/{session_id}", get(handle_get_session::<B>))
        .route(
            "/api/sessions/{session_id}/traces",
            get(handle_session_traces::<B>),
        )
        .route(
            "/api/sessions/{session_id}/end",
            post(handle_end_session::<B>),
        )
        .route("/api/traces", get(handle_list_traces::<B>))
        .route("/api/traces/stream", get(handle_trace_stream::<B>))
        .route("/api/traces/stats", get(handle_trace_stats::<B>))
        .route("/api/traces/{trace_id}", get(handle_get_trace::<B>))
        .route("/api/instances", get(handle_list_instances::<B>))
        .route(
            "/api/instances/{instance_id}/cooldowns",
            axum::routing::delete(handle_clear_cooldowns::<B>),
        )
        .route("/api/harnesses", get(handle_list_harnesses::<B>))
        .route(
            "/api/telemetry/providers/{provider_id}/fork",
            post(handle_fork_provider::<B>),
        )
        .route(
            "/api/admin/providers/reload",
            post(handle_reload_providers::<B>),
        )
        .route(
            "/api/admin/agy/prepare-login",
            post(handle_prepare_agy_login::<B>),
        )
        .route("/api/admin/shutdown", post(handle_admin_shutdown::<B>))
        .fallback(handle_ui_static::<B>);
    for prefix in [
        "/claude-desktop",
        "/p/{provider_spec}/claude-desktop",
        "/claude-desktop/s/{slot_plan}",
        "/p/{provider_spec}/claude-desktop/s/{slot_plan}",
    ] {
        for version in ["", "/v1"] {
            let base = format!("{prefix}{version}");
            turn_routes = turn_routes
                .route(
                    &format!("{base}/messages"),
                    post(handle_anthropic_messages::<B>),
                )
                .route(
                    &format!("{base}/messages/count_tokens"),
                    post(handle_anthropic_count_tokens::<B>),
                );
            control_routes = control_routes
                .route(
                    &format!("{base}/models"),
                    get(handle_claude_desktop_models::<B>),
                )
                .route(
                    &format!("{base}/models/{{model_id}}"),
                    get(handle_get_model::<B>),
                );
        }
        control_routes = control_routes
            .route(
                &format!("{prefix}/api/event_logging/batch"),
                post(handle_event_logging_noop),
            )
            .route(
                &format!("{prefix}/user/bootstrap"),
                get(handle_claude_desktop_bootstrap::<B>),
            );
    }
    let control_routes =
        control_routes.layer(DefaultBodyLimit::max(CONTROL_ROUTE_BODY_LIMIT_BYTES));
    // Scoped launcher routes re-enter this router and share its request budget.
    // Omit the admission layer when the operator explicitly removes the cap.
    if liftgate_resource_budget::limits().max_inflight_requests > 0 {
        turn_routes = turn_routes.layer(middleware::from_fn_with_state(
            state.config.api_key.clone(),
            bound_turn_requests,
        ));
    }
    let turn_routes = turn_routes
        .layer(middleware::from_fn_with_state(
            state.clone(),
            recovery::handoff::<B>,
        ))
        .layer(DefaultBodyLimit::disable());

    let assistant_key = state.config.api_key.clone();
    let assistant_telemetry = state.telemetry.clone();
    let mcp_state = state.clone();
    let app = control_routes
        .merge(host::router(&state.config))
        .merge(turn_routes)
        .layer(middleware::from_fn(cors_middleware))
        .layer(middleware::from_fn(no_store_for_private_dashboard_reads))
        .with_state(state);
    let scoped = app.clone();
    let operations = app.clone();
    let gateway = app
        .route(
            "/l/{harness}/{launch}/{*rest}",
            axum::routing::any(move |req: Request| forward_launch_scope(scoped.clone(), req)),
        )
        .route(
            "/mcp",
            axum::routing::any(move |req: Request| {
                handle_mcp(mcp_state.clone(), operations.clone(), req)
            }),
        );
    let assistant = liftgate_assistant::Assistant::new(
        gateway.clone(),
        assistant_key.clone(),
        move |launch, at| {
            assistant_telemetry
                .provider_registry()
                .routing()
                .failed_launch_tasks(launch, at)
        },
    );
    gateway.route(
        "/api/assistant",
        post(move |req: Request| {
            let assistant = assistant.clone();
            let key = assistant_key.clone();
            async move {
                let mut response = local_assistant(assistant, key.as_deref(), req).await;
                response
                    .headers_mut()
                    .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
                response
            }
        }),
    )
}

/// Launching a local process requires the embedded dashboard on this exact loopback
/// origin. In particular a separately hosted UI cannot opt itself in via CORS.
async fn local_assistant(
    assistant: liftgate_assistant::Assistant,
    key: Option<&str>,
    req: Request,
) -> Response {
    let headers = req.headers();
    let host = headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or_default();
    let origin = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok());
    if !req
        .extensions()
        .get::<LocalDashboard>()
        .is_some_and(|local| local.0)
        || !is_loopback_host(&authority_host(host))
        || !dashboard_origin_ok(headers, key.is_some())
        || origin != Some(format!("http://{host}").as_str())
        || !headers
            .get("x-liftgate-client")
            .is_some_and(|v| v == "dashboard-assistant")
    {
        return forbidden_origin_response();
    }
    if let Err(error) = check_auth(headers, key) {
        return error.into_openai_response();
    }
    let Some(launcher) = req
        .extensions()
        .get::<liftgate_assistant::Launcher>()
        .cloned()
    else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Some(DashboardEndpoint(endpoint)) = req.extensions().get::<DashboardEndpoint>().copied()
    else {
        return forbidden_origin_response();
    };
    assistant.handle(launcher, endpoint, req.into_body()).await
}

/// `/l/<harness>/<launch>/<rest>`: the launch scope a launcher gives the harness it starts. The
/// request continues as `/<rest>` with `x-liftgate-launch: <harness>/<launch>`, so routing knows
/// the harness and the launch without guessing.
async fn forward_launch_scope(router: Router, mut req: Request) -> Response {
    use tower::ServiceExt as _;

    let path = req.uri().path().to_owned();
    let Some(rest) = path.strip_prefix("/l/") else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut parts = rest.splitn(3, '/');
    let (Some(harness), Some(launch), Some(tail)) = (parts.next(), parts.next(), parts.next())
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(scope) = crate::provider_runtime::LaunchScope::parse(&format!("{harness}/{launch}"))
    else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let target = match req.uri().query() {
        Some(query) => format!("/{tail}?{query}"),
        None => format!("/{tail}"),
    };
    let Ok(uri) = target.parse::<Uri>() else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    *req.uri_mut() = uri;
    let value = format!(
        "{}/{}",
        scope.harness.as_deref().unwrap_or("other"),
        scope.launch
    );
    if let Ok(value) = HeaderValue::from_str(&value) {
        req.headers_mut()
            .insert(crate::provider_runtime::HEADER_LAUNCH, value);
    }
    match router.oneshot(req).await {
        Ok(response) => response,
        Err(never) => match never {},
    }
}

/// The TLS proxy connects from loopback, but its browser is remote. Do not
/// give it the assistant launcher or any local-only install capability.
pub fn protected_dashboard(router: Router, access: liftgate_web_access::WebAccess) -> Router {
    access.protect(router.layer(axum::Extension(LocalDashboard(false))))
}

/// Serves `router` over `listener` with graceful shutdown without exposing `axum`
/// directly to the thin binary crate.
pub async fn serve_router(
    listener: tokio::net::TcpListener,
    router: Router,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    use axum::serve::ListenerExt;

    let endpoint = listener.local_addr()?;
    let router = router
        .layer(axum::Extension(LocalDashboard(endpoint.ip().is_loopback())))
        .layer(axum::Extension(DashboardEndpoint(endpoint)));
    let listener = listener.tap_io(|tcp_stream| {
        let _ = tcp_stream.set_nodelay(true);
    });
    axum::serve(listener, router)
        .with_graceful_shutdown(shutdown)
        .await
}

async fn handle_healthz() -> impl IntoResponse {
    Json(json!({ "status": "ok" }))
}

async fn handle_event_logging_noop() -> impl IntoResponse {
    Json(json!({ "status": "ok" }))
}

mod desktop_catalog;
use desktop_catalog::*;

mod models;
use models::*;

mod images;
mod responses;
mod translation;
use responses::*;

mod chat_completions;

mod responses_stream;
use responses_stream::*;

mod recovery;
mod response_images;
mod response_items;
use response_items::*;

mod messages;
use messages::*;

mod routing_api;
use routing_api::*;

mod agent_api;
mod browser;
use agent_api::*;
use browser::*;

mod settings_api;
use settings_api::*;

mod proxies_api;
use proxies_api::*;

mod messages_stream;
use messages_stream::*;

mod message_items;
use message_items::*;

mod wire;
use wire::*;

mod host;
mod resources;
mod telemetry_api;
use telemetry_api::*;

mod inspection;
use inspection::*;

mod dashboard;
use dashboard::*;

mod accounts;
mod instances;
pub use accounts::with_account_launcher;
pub use instances::{DashboardLogin, LoginLaunch};
use instances::{
    handle_add_driver_instance, handle_cancel_login, handle_fork_provider, handle_login_input,
    handle_login_metrics, handle_login_status, handle_native_login, handle_omp_catalog,
    handle_omp_logout, handle_pi_catalog, handle_pi_logout,
};
mod cli_install;
use cli_install::{
    handle_cancel_cli_install, handle_cli_install_status, handle_cli_setup,
    handle_start_cli_install,
};
mod providers;
use providers::*;
