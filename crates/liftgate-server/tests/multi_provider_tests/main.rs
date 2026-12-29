//! End-to-end integration tests for multi-provider routing, native 0-RTT tool virtualization,
//! cross-protocol translation, Passthrough observe-only mode, and per-provider usage & 3-stage telemetry.

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use liftgate_server::{
    acp_client::AcpBackend,
    context_capture::ContextCaptureConfig,
    error::AcpError,
    provider_runtime::ProviderRuntimeRegistry,
    routes::{AppState, build_router},
    session_pool::SessionPool,
    telemetry::{CacheTelemetryConfig, TelemetryConfig, TelemetryHub},
    tool_calls::ToolCallLimits,
    turn_runner::GatewayRuntimeConfig,
};
use liftgate_types::{
    acp::{
        AcpPromptBlock, AvailableModel, ModelsCatalog, ModesCatalog, PromptTurnResult,
        SessionNewResult, SessionUpdatePayload,
    },
    config::{AcpModeId, GatewayLimits, ModelId, SessionId},
    provider::{
        ApiKeySource, ProviderDriverKind, ProviderId, ProviderProfileConfig, ProviderRegistryConfig,
    },
    telemetry::AcpProcessTelemetry,
};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tower::ServiceExt;

/// One API call with `headers`: status, response headers and the JSON answer (`null` when not
/// JSON).
#[cfg(unix)]
async fn api_with(
    router: &axum::Router,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, axum::http::HeaderMap, Value) {
    let mut req = Request::builder()
        .method(method)
        .uri(uri)
        .header("host", "127.0.0.1:8787");
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    let req = match body {
        Some(body) => req
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap(),
        None => req.body(Body::empty()).unwrap(),
    };
    let resp = router.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = to_bytes(resp.into_body(), 4 << 20).await.unwrap();
    (
        status,
        headers,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

/// One API call, from `origin` when given: status and the JSON answer.
#[cfg(unix)]
async fn api(
    router: &axum::Router,
    method: &str,
    uri: &str,
    origin: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let headers: Vec<(&str, &str)> = origin.map(|o| ("origin", o)).into_iter().collect();
    let (status, _, answer) = api_with(router, method, uri, &headers, body).await;
    (status, answer)
}

/// Opens a config changeset, applies `ops` and commits it; the commit's answer.
#[cfg(unix)]
async fn commit_ops(router: &axum::Router, ops: Value) -> Value {
    let (status, opened) = api(
        router,
        "POST",
        "/api/changesets",
        None,
        Some(json!({"scope": "config"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{opened}");
    let id = opened["id"].as_str().unwrap().to_owned();
    let (status, applied) = api(
        router,
        "POST",
        &format!("/api/changesets/{id}/ops"),
        None,
        Some(json!({ "ops": ops })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{applied}");
    let (status, committed) = api(
        router,
        "POST",
        &format!("/api/changesets/{id}/commit"),
        None,
        Some(json!({ "message": "test" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{committed}");
    committed
}

struct DummyAcpBackend;

impl liftgate_server::agy_instances::ManagedAgyBackend for DummyAcpBackend {}

impl AcpBackend for DummyAcpBackend {
    fn available_models(&self) -> Vec<AvailableModel> {
        vec![AvailableModel {
            model_id: "gemini-4-carbon-high".to_owned(),
            name: "Gemini 4 Carbon (High)".to_owned(),
        }]
    }

    async fn create_session(&self, _system_append: &str) -> Result<SessionNewResult, AcpError> {
        Ok(SessionNewResult {
            tier_name: None,
            session_id: SessionId::try_new("dummy_sess").unwrap(),
            modes: ModesCatalog::default(),
            models: ModelsCatalog {
                available_models: Vec::new(),
                current_model_id: None,
            },
        })
    }

    async fn set_session_mode(
        &self,
        _session_id: &SessionId,
        _mode_id: &AcpModeId,
    ) -> Result<(), AcpError> {
        Ok(())
    }

    async fn set_session_model(
        &self,
        _session_id: &SessionId,
        _model_id: &ModelId,
    ) -> Result<(), AcpError> {
        Ok(())
    }

    async fn start_prompt(
        &self,
        _session_id: &SessionId,
        _prompt: &[AcpPromptBlock],
        _updates_tx: mpsc::Sender<SessionUpdatePayload>,
    ) -> Result<PromptTurnResult, AcpError> {
        Err(AcpError::Rpc {
            method: "dummy",
            code: -1,
            message: "dummy ACP backend should not be called on native HTTP provider routes"
                .to_owned(),
        })
    }

    fn abort_session_nonblocking(&self, _session_id: &SessionId) {}

    async fn close_session(&self, _session_id: &SessionId) -> Result<(), AcpError> {
        Ok(())
    }

    fn process_telemetry(&self, default_model: &str, acp_mode: &str) -> AcpProcessTelemetry {
        AcpProcessTelemetry {
            connected: true,
            standby: false,
            pid: None,
            binary_path: "dummy".to_owned(),
            session_cwd: ".".to_owned(),
            os: "test".into(),
            arch: "test".into(),
            supervision_strategy: "test".into(),
            protocol_version: 1,
            agent_name: None,
            agent_version: None,
            started_at_unix_ms: 1,
            uptime_secs: 1,
            default_model: default_model.to_owned(),
            acp_mode: acp_mode.to_owned(),
            rpc_requests_sent: 0,
            rpc_responses_received: 0,
            rpc_notifications_received: 0,
            rpc_pending_in_flight: 0,
            active_prompt_streams: 0,
            recent_stderr: Vec::new(),
            agy_proxy: None,
            auto_update_enabled: false,
            latest_known_version: None,
            last_update_check_unix_ms: None,
            last_auto_update_unix_ms: None,
            last_auto_updated_from: None,
            auto_update_note: None,
        }
    }
}

async fn read_raw_http_body(stream: &mut tokio::net::TcpStream) -> Value {
    let mut buf = Vec::with_capacity(8192);
    let mut tmp = [0u8; 4096];
    let mut expected_total: Option<usize> = None;
    loop {
        let n = stream.read(&mut tmp).await.unwrap_or(0);
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
        if expected_total.is_none()
            && let Some(hdr_end) = buf.windows(4).position(|w| w == b"\r\n\r\n")
        {
            let body_start = hdr_end + 4;
            let hdr = String::from_utf8_lossy(&buf[..hdr_end]);
            let cl = hdr
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    if k.trim().eq_ignore_ascii_case("content-length") {
                        v.trim().parse::<usize>().ok()
                    } else {
                        None
                    }
                })
                .unwrap_or(0);
            expected_total = Some(body_start + cl);
        }
        if let Some(tot) = expected_total
            && buf.len() >= tot
        {
            let hdr_end = buf.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
            return serde_json::from_slice(&buf[hdr_end + 4..tot]).unwrap_or_else(|_| json!({}));
        }
    }
    json!({})
}

fn build_test_router(
    registry: ProviderRuntimeRegistry,
    capture_dir: Option<std::path::PathBuf>,
) -> (axum::Router, Arc<TelemetryHub>) {
    build_router_with_mcp(registry, capture_dir, None)
}

fn build_router_with_mcp(
    registry: ProviderRuntimeRegistry,
    capture_dir: Option<std::path::PathBuf>,
    mcp_server: Option<Arc<liftgate_server::mcp_bridge::LoopbackMcpServer>>,
) -> (axum::Router, Arc<TelemetryHub>) {
    let state = state_with_mcp(registry, capture_dir, mcp_server);
    let telemetry = state.telemetry.clone();
    (build_router(state), telemetry)
}

fn state_with_mcp(
    registry: ProviderRuntimeRegistry,
    capture_dir: Option<std::path::PathBuf>,
    mcp_server: Option<Arc<liftgate_server::mcp_bridge::LoopbackMcpServer>>,
) -> AppState<DummyAcpBackend> {
    let spill_dir = capture_dir.as_ref().map(|dir| dir.join("spills"));
    let mut ctx_cfg = ContextCaptureConfig::default();
    if let Some(dir) = capture_dir {
        ctx_cfg.enabled = true;
        ctx_cfg.dir = Some(dir);
    }
    let telemetry = Arc::new(TelemetryHub::with_telemetry_config(TelemetryConfig {
        cache: CacheTelemetryConfig::default(),
        tool_calls: ToolCallLimits::default(),
        context_capture: ctx_cfg,
        pricing_path: None,
        usage_path: None,
        ..Default::default()
    }));
    telemetry.set_provider_registry(Arc::new(registry));
    let limits = GatewayLimits::default();
    let pool = Arc::new(SessionPool::new(limits));
    let backend = Arc::new(DummyAcpBackend);
    AppState {
        backend: Arc::clone(&backend),
        agy_backends: Arc::new(liftgate_server::agy_instances::AgyBackendPool::single(
            Arc::clone(&backend),
        )),
        pool,
        telemetry: Arc::clone(&telemetry),
        config: GatewayRuntimeConfig {
            resources: None,
            title_model_file: None,
            spill_dir,
            settings_path: None,
            default_model: ModelId::fallback_primary().into(),
            acp_mode: AcpModeId::try_new("agent").unwrap(),
            api_key: None,
            limits,
            vision_offload: Arc::new(AtomicBool::new(false)),
            mcp_tool_bridge: Arc::new(AtomicBool::new(true)),
            mcp_server,
            isolated_session_cwd: None,
        },
        ui_dist_dir: None,
        embedded_ui: &[],
        admin_shutdown: None,
    }
}

mod native_http;

mod upstream_errors;

#[cfg(unix)]
mod session_affinity;

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod claude_code;

mod provider_admin;

#[cfg(unix)]
mod route_orchestration;

mod gemini_app;
mod grok_bot;
