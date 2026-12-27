use std::fmt::Write as _;
use std::net::SocketAddr;
use std::time::Duration;

pub use liftgate_harness::DiscoveredModel;
use liftgate_remotes::{Connection, connect};
use liftgate_server::provider_runtime::ProviderProbeReport;
use liftgate_server::routes::ADMIN_SHUTDOWN_HEADER;
use liftgate_types::{
    config::GatewayEndpoint, provider::ProviderId, quota::QuotaReport,
    telemetry::GatewayTelemetrySnapshot,
};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::{Instant, timeout_at};

use crate::error::{CliError, GatewayTransportError};

mod framing;

const MAX_RESPONSE_BYTES: u64 = 8 * 1024 * 1024;

/// A full-resolution base64 image may exceed the control-plane response cap.
/// Only callers dispatching an image (directly or in an MCP batch) opt in.
pub struct RequestLimits {
    timeout: Duration,
    response_bytes: u64,
}

impl RequestLimits {
    pub const IMAGES: Self = Self {
        timeout: Duration::from_secs(liftgate_types::config::DEFAULT_TURN_TIMEOUT_SECS),
        response_bytes: liftgate_types::config::MAX_IMAGE_RESPONSE_BYTES as u64,
    };
}

impl From<Duration> for RequestLimits {
    fn from(timeout: Duration) -> Self {
        Self {
            timeout,
            response_bytes: MAX_RESPONSE_BYTES,
        }
    }
}

const MAX_SSE_BUFFER_BYTES: usize = 4 * 1024 * 1024;
/// How long an ordinary control-plane request may take.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
/// Provider probes can wait on a slow upstream `/models` call.
const PROBE_TIMEOUT: Duration = Duration::from_secs(45);
/// How long connecting to an event stream may take.
const EVENTS_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// The environment variable a launcher sets to the `<harness>/<launch>` scope of the harness it
/// starts.
pub const LAUNCH_ID_ENV: &str = "LIFTGATE_LAUNCH_ID";

/// Typed failure body of `POST /api/telemetry/providers/test`.
#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
pub struct ProviderProbeFailure {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub error: String,
}

#[derive(Debug, Deserialize)]
struct DiscoveredModelList {
    #[serde(default)]
    data: Vec<DiscoveredModel>,
}

#[derive(Debug, Deserialize)]
struct CloseSessionResponse {
    #[serde(default)]
    closed: bool,
}

/// Proxy-immune HTTP/1.1 client speaking directly over TCP or verified TLS to a local or remote `liftgate` instance.
#[derive(Clone)]
pub struct GatewayClient {
    pub(crate) ssh: Option<liftgate_codex_bridge::SshTarget>,
    endpoint: GatewayEndpoint,
    api_key: Option<String>,
}

impl std::fmt::Debug for GatewayClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GatewayClient")
            .field("endpoint", &self.endpoint)
            .finish_non_exhaustive()
    }
}

/// A device credential is valid only on a verified dashboard. Likewise, a
/// legacy gateway key (including a machine sign-in key) is never a TLS bearer.
pub(crate) fn accepts_gateway_key(endpoint: &GatewayEndpoint, key: &str) -> bool {
    !key.is_empty()
        && !key.contains(['\r', '\n'])
        && endpoint.is_https() == liftgate_web_access::is_device_token(key)
}

/// Says why a changed setting is not saved. Other bodies stay off the CLI.
fn setting_failure(url: String, status: u16, body: &[u8]) -> CliError {
    let body: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
    let error = &body["error"];
    match error["message"].as_str() {
        Some(message) if error["code"] == "settings_not_saved" => {
            CliError::SettingNotSaved(message.to_owned())
        }
        _ => CliError::gateway_http_status(url, status),
    }
}

impl GatewayClient {
    #[must_use]
    pub fn new(listen: SocketAddr, api_key: Option<String>) -> Self {
        Self::from_endpoint(GatewayEndpoint::from_socket_addr(listen), api_key)
    }

    #[must_use]
    pub fn from_endpoint(endpoint: GatewayEndpoint, api_key: Option<String>) -> Self {
        let clean_key = api_key
            .map(|k| k.trim().to_owned())
            .filter(|k| accepts_gateway_key(&endpoint, k));
        Self {
            endpoint,
            api_key: clean_key,
            ssh: None,
        }
    }

    pub(crate) fn profile(&self) -> liftgate_remotes::Profile {
        liftgate_remotes::Profile {
            endpoint: self.endpoint.clone(),
            credential: self.api_key.clone(),
        }
    }

    #[must_use]
    pub const fn has_credential(&self) -> bool {
        self.api_key.is_some()
    }

    #[must_use]
    pub fn permits_operator_key(&self) -> bool {
        if self.endpoint.is_https() {
            return self
                .api_key
                .as_ref()
                .is_some_and(|key| liftgate_web_access::is_device_token(key));
        }
        self.endpoint
            .socket_addr()
            .is_some_and(|addr| addr.ip().is_loopback())
    }

    #[must_use]
    pub const fn endpoint(&self) -> &GatewayEndpoint {
        &self.endpoint
    }

    #[must_use]
    pub fn base_url(&self) -> &str {
        self.endpoint.base_url()
    }

    /// Returns the gateway base URL optionally scoped to `/p/<route_spec>` for per-session routing.
    #[must_use]
    pub fn scoped_base_url(&self, route_spec: Option<&str>) -> String {
        match route_spec.map(str::trim).filter(|s| !s.is_empty()) {
            Some(spec) => format!("{}/p/{spec}", self.base_url()),
            None => self.base_url().to_owned(),
        }
    }

    pub async fn check_health(&self, timeout_dur: Duration) -> bool {
        self.require_health(timeout_dur).await.is_ok()
    }

    pub(crate) async fn require_health(&self, timeout_dur: Duration) -> Result<(), CliError> {
        let (status, _) = if self.endpoint.is_https() {
            self.authed_get("/healthz", timeout_dur).await?
        } else {
            self.raw_request("GET", "/healthz", &[], timeout_dur)
                .await?
        };
        match status {
            200..300 => Ok(()),
            401 if self.endpoint.is_https() => Err(CliError::PairingRequired {
                endpoint: self.base_url().to_owned(),
            }),
            _ => Err(CliError::RemoteRegistration {
                status,
                operation: "gateway health check",
            }),
        }
    }

    pub async fn fetch_models(&self) -> Result<Vec<DiscoveredModel>, CliError> {
        self.fetch_models_for_route(None).await
    }

    pub async fn fetch_models_for_route(
        &self,
        route_spec: Option<&str>,
    ) -> Result<Vec<DiscoveredModel>, CliError> {
        self.fetch_models_in(&route_prefix(route_spec)).await
    }

    /// The models of the graph requests under `scope` (a launch scope and/or `/p/<spec>`) use.
    pub async fn fetch_models_in(&self, scope: &str) -> Result<Vec<DiscoveredModel>, CliError> {
        let path = format!("{scope}/v1/models");
        let url = format!("{}{path}", self.base_url());
        let (status, body) = self.authed_get(&path, DEFAULT_TIMEOUT).await?;
        if !(200..300).contains(&status) {
            return Err(CliError::gateway_http_status(url, status));
        }
        let parsed: DiscoveredModelList = serde_json::from_slice(&body)
            .map_err(|source| CliError::GatewayBadJson { url, source })?;
        Ok(parsed.data)
    }

    pub async fn fetch_codex_catalog_json_with_mode(
        &self,
        default_model: &str,
        tool_mode: Option<&str>,
    ) -> Result<Vec<u8>, CliError> {
        self.fetch_codex_catalog_json_for_route(None, default_model, tool_mode)
            .await
    }

    pub async fn fetch_codex_catalog_json_for_route(
        &self,
        route_spec: Option<&str>,
        default_model: &str,
        tool_mode: Option<&str>,
    ) -> Result<Vec<u8>, CliError> {
        self.fetch_codex_catalog_json_in(&route_prefix(route_spec), default_model, tool_mode)
            .await
    }

    /// Codex's model catalog for requests under `scope` (a launch scope and/or `/p/<spec>`).
    pub async fn fetch_codex_catalog_json_in(
        &self,
        scope: &str,
        default_model: &str,
        tool_mode: Option<&str>,
    ) -> Result<Vec<u8>, CliError> {
        let path = codex_catalog_path(scope, default_model, tool_mode);
        let url = format!("{}{path}", self.base_url());
        // A low-memory gateway serializes cold CLI model probes.
        let deadline = Duration::from_secs(liftgate_resource_budget::limits().catalog_timeout_secs)
            + DEFAULT_TIMEOUT;
        let (status, body) = self.authed_get(&path, deadline).await?;
        if !(200..300).contains(&status) {
            return Err(CliError::gateway_http_status(url, status));
        }
        liftgate_codex_models::validate_catalog(&body)
            .map_err(|source| CliError::GatewayBadJson { url, source })?;
        Ok(body)
    }

    pub async fn fetch_telemetry(&self) -> Result<GatewayTelemetrySnapshot, CliError> {
        self.fetch_report("/api/telemetry/snapshot").await
    }

    /// The raw account catalog never includes the gateway's configured fallback.
    pub(crate) async fn fetch_agy_catalog(
        &self,
    ) -> Result<Vec<liftgate_types::acp::AvailableModel>, CliError> {
        let deadline = Duration::from_secs(liftgate_resource_budget::limits().catalog_timeout_secs)
            + DEFAULT_TIMEOUT;
        self.fetch_report_with_timeout("/api/telemetry/agy/models", deadline)
            .await
    }

    pub(crate) async fn fetch_launch_snapshot(
        &self,
    ) -> Result<liftgate_types::telemetry::LaunchSnapshot, CliError> {
        self.fetch_report("/api/telemetry/snapshot?view=launch")
            .await
    }

    pub(crate) async fn fetch_report<T: DeserializeOwned>(
        &self,
        path: &str,
    ) -> Result<T, CliError> {
        self.fetch_report_with_timeout(path, DEFAULT_TIMEOUT).await
    }

    pub async fn fetch_usage_series(
        &self,
        bounds: &[u64],
    ) -> Result<liftgate_types::pricing::UsageSeriesResponse, CliError> {
        let mut path = String::from("/api/telemetry/usage/series?bounds=");
        for (idx, bound) in bounds.iter().enumerate() {
            if idx > 0 {
                path.push(',');
            }
            let _ = write!(path, "{bound}");
        }
        self.fetch_report(&path).await
    }

    pub async fn fetch_quota_estimates(
        &self,
    ) -> Result<liftgate_types::quota::QuotaEstimateReport, CliError> {
        self.fetch_report("/api/telemetry/quota/estimates").await
    }

    pub async fn fetch_quota(
        &self,
        provider: Option<&ProviderId>,
        refresh: bool,
        cache_only: bool,
    ) -> Result<QuotaReport, CliError> {
        let mut path = format!("/api/telemetry/quota?refresh={refresh}&cache_only={cache_only}");
        if let Some(id) = provider {
            let _ = write!(
                path,
                "&provider={}",
                percent_encode_query_component(id.as_str())
            );
        }
        // Cover the server's whole read deadline, including a cold CLI launch.
        let deadline = liftgate_provider_quota::QuotaLimits::default().timeout + DEFAULT_TIMEOUT;
        self.fetch_report_with_timeout(&path, deadline).await
    }

    async fn fetch_report_with_timeout<T: DeserializeOwned>(
        &self,
        path: &str,
        deadline: Duration,
    ) -> Result<T, CliError> {
        let url = format!("{}{path}", self.base_url());
        let (status, body) = self
            .request("GET", path, &[("X-Liftgate-Client", "cli")], None, deadline)
            .await?;
        if status == 401 && self.endpoint.is_https() {
            return Err(CliError::PairingRequired {
                endpoint: self.base_url().to_owned(),
            });
        }
        if !(200..300).contains(&status) {
            return Err(CliError::gateway_http_status(url, status));
        }
        serde_json::from_slice(&body).map_err(|source| CliError::GatewayBadJson { url, source })
    }

    pub async fn close_idle_session(&self, session_id: &str) -> Result<bool, CliError> {
        let encoded = percent_encode_query_component(session_id);
        let path = format!("/api/telemetry/sessions/{encoded}/close");
        let url = format!("{}{path}", self.base_url());
        let (status, body) = self.authed_request("POST", &path, DEFAULT_TIMEOUT).await?;
        if !(200..300).contains(&status) {
            return Err(CliError::gateway_http_status(url, status));
        }
        let parsed: CloseSessionResponse = serde_json::from_slice(&body)
            .map_err(|source| CliError::GatewayBadJson { url, source })?;
        Ok(parsed.closed)
    }

    pub async fn set_vision_offload(&self, enabled: Option<bool>) -> Result<bool, CliError> {
        #[derive(serde::Deserialize)]
        struct VisionOffloadResponse {
            vision_offload_enabled: bool,
        }

        let path = match enabled {
            Some(true) => "/api/telemetry/vision-offload?enabled=true",
            Some(false) => "/api/telemetry/vision-offload?enabled=false",
            None => "/api/telemetry/vision-offload",
        };
        let url = format!("{}{path}", self.base_url());
        let (status, body) = self.authed_request("POST", path, DEFAULT_TIMEOUT).await?;
        if !(200..300).contains(&status) {
            return Err(setting_failure(url, status, &body));
        }
        let parsed: VisionOffloadResponse = serde_json::from_slice(&body)
            .map_err(|source| CliError::GatewayBadJson { url, source })?;
        Ok(parsed.vision_offload_enabled)
    }

    pub async fn set_mcp_tool_bridge(&self, enabled: Option<bool>) -> Result<bool, CliError> {
        #[derive(serde::Deserialize)]
        struct McpToolBridgeResponse {
            mcp_tool_bridge_enabled: bool,
        }

        let path = match enabled {
            Some(true) => "/api/telemetry/mcp-tool-bridge?enabled=true",
            Some(false) => "/api/telemetry/mcp-tool-bridge?enabled=false",
            None => "/api/telemetry/mcp-tool-bridge",
        };
        let url = format!("{}{path}", self.base_url());
        let (status, body) = self.authed_request("POST", path, DEFAULT_TIMEOUT).await?;
        if !(200..300).contains(&status) {
            return Err(setting_failure(url, status, &body));
        }
        let parsed: McpToolBridgeResponse = serde_json::from_slice(&body)
            .map_err(|source| CliError::GatewayBadJson { url, source })?;
        Ok(parsed.mcp_tool_bridge_enabled)
    }

    pub async fn reload_providers(&self) -> Result<(), CliError> {
        self.reload_provider_path("/api/admin/providers/reload")
            .await
            .map(drop)
    }

    /// A CLI login can replace an account in place with no profile edits.
    /// Older gateways acknowledge only the generic file reload.
    pub async fn reload_signed_in(&self, id: &ProviderId) -> Result<bool, CliError> {
        let body = self
            .reload_provider_path(&format!("/api/admin/providers/reload?signed_in={id}"))
            .await?;
        Ok(serde_json::from_slice::<serde_json::Value>(&body)
            .is_ok_and(|reply| reply["signed_in"].as_str() == Some(id.as_str())))
    }

    async fn reload_provider_path(&self, path: &str) -> Result<Vec<u8>, CliError> {
        let url = format!("{}{path}", self.base_url());
        let (status, body) = self.authed_request("POST", path, DEFAULT_TIMEOUT).await?;
        if !(200..300).contains(&status) {
            return Err(CliError::gateway_http_status(url, status));
        }
        Ok(body)
    }

    pub async fn set_active_provider(
        &self,
        provider_id: &str,
    ) -> Result<serde_json::Value, CliError> {
        self.post_json(
            "/api/telemetry/providers/active",
            &serde_json::json!({ "provider_id": provider_id }),
        )
        .await
    }

    pub async fn set_optimization_policy(
        &self,
        payload: &serde_json::Value,
    ) -> Result<serde_json::Value, CliError> {
        self.post_json("/api/telemetry/optimization", payload).await
    }

    /// Runs a live provider probe on the gateway. The outer `Err` is a transport/HTTP failure;
    /// the inner `Err` is the gateway's typed probe failure (`kind` + message).
    pub async fn probe_provider(
        &self,
        provider_id: &str,
    ) -> Result<Result<ProviderProbeReport, ProviderProbeFailure>, CliError> {
        let path = "/api/telemetry/providers/test";
        let url = format!("{}{path}", self.base_url());
        let payload = serde_json::to_vec(&serde_json::json!({ "provider_id": provider_id }))
            .map_err(|source| CliError::GatewayBadJson {
                url: url.clone(),
                source,
            })?;
        let (status, body) = self
            .request("POST", path, &[], Some(&payload), PROBE_TIMEOUT)
            .await?;
        if (200..300).contains(&status) {
            return serde_json::from_slice(&body)
                .map(Ok)
                .map_err(|source| CliError::GatewayBadJson { url, source });
        }
        match serde_json::from_slice::<ProviderProbeFailure>(&body) {
            Ok(failure) if status == 502 => Ok(Err(failure)),
            _ => Err(CliError::gateway_http_status(url, status)),
        }
    }

    pub(crate) async fn prepare_agy_login(&self, owner: &str) -> Result<(), CliError> {
        let path = "/api/admin/agy/prepare-login";
        let (status, _) = self
            .raw_request(
                "POST",
                path,
                &[(ADMIN_SHUTDOWN_HEADER, owner)],
                DEFAULT_TIMEOUT,
            )
            .await?;
        // Older daemons have no early release. The normal worker lock and
        // memory admission checks still apply before the CLI starts.
        match status {
            204 | 404 => Ok(()),
            409 => Err(CliError::AgyMemoryBusy),
            _ => Err(CliError::gateway_http_status(
                format!("{}{path}", self.base_url()),
                status,
            )),
        }
    }

    pub async fn request_shutdown(&self, shutdown_token: &str) -> Result<(), CliError> {
        let path = "/api/admin/shutdown";
        let url = format!("{}{path}", self.base_url());
        let headers = [(ADMIN_SHUTDOWN_HEADER, shutdown_token)];
        let (status, _) = self
            .raw_request("POST", path, &headers, Duration::from_secs(3))
            .await?;
        if !(200..300).contains(&status) {
            return Err(CliError::gateway_http_status(url, status));
        }
        Ok(())
    }

    async fn authed_get(
        &self,
        path_and_query: &str,
        timeout_dur: Duration,
    ) -> Result<(u16, Vec<u8>), CliError> {
        self.authed_request("GET", path_and_query, timeout_dur)
            .await
    }

    async fn authed_request(
        &self,
        method: &str,
        path_and_query: &str,
        timeout_dur: Duration,
    ) -> Result<(u16, Vec<u8>), CliError> {
        self.request(method, path_and_query, &[], None, timeout_dur)
            .await
    }

    async fn post_json(
        &self,
        path_and_query: &str,
        payload: &serde_json::Value,
    ) -> Result<serde_json::Value, CliError> {
        let url = format!("{}{path_and_query}", self.base_url());
        let body_bytes =
            serde_json::to_vec(payload).map_err(|source| CliError::GatewayBadJson {
                url: url.clone(),
                source,
            })?;
        let (status, body) = self
            .request(
                "POST",
                path_and_query,
                &[],
                Some(&body_bytes),
                DEFAULT_TIMEOUT,
            )
            .await?;
        if !(200..300).contains(&status) {
            return Err(CliError::gateway_http_status(url, status));
        }
        serde_json::from_slice(&body).map_err(|source| CliError::GatewayBadJson { url, source })
    }

    /// One request to the gateway, with its API key (when it has one), `headers` and a JSON
    /// `body` when given: the answer's status and body.
    pub async fn request(
        &self,
        method: &str,
        path_and_query: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
        limits: impl Into<RequestLimits>,
    ) -> Result<(u16, Vec<u8>), CliError> {
        let auth = self.api_key.as_ref().map(|key| format!("Bearer {key}"));
        let mut all: Vec<(&str, &str)> = Vec::with_capacity(headers.len() + 2);
        if let Some(auth) = &auth {
            all.push(("Authorization", auth));
        }
        if body.is_some() {
            all.push(("Content-Type", "application/json"));
        }
        all.extend_from_slice(headers);
        self.raw_request_with_body(method, path_and_query, &all, body, limits.into())
            .await
    }

    /// Opens the server-sent event stream at `path`, sending `headers` and the API key.
    pub async fn open_events(
        &self,
        path: &str,
        headers: &[(&str, &str)],
    ) -> Result<EventStream, CliError> {
        self.events(path, headers, None).await
    }

    /// One streaming JSON POST, using the same endpoint and authentication as GET.
    pub async fn post_events(&self, path: &str, json: &[u8]) -> Result<EventStream, CliError> {
        self.events(path, &[], Some(json)).await
    }

    async fn events(
        &self,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
    ) -> Result<EventStream, CliError> {
        let url = format!("{}{path}", self.base_url());
        let method = if body.is_some() { "POST" } else { "GET" };
        let mut req_buf = String::with_capacity(256);
        let _ = write!(
            req_buf,
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nAccept: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n",
            self.endpoint.host_header()
        );
        for (name, value) in headers {
            let clean: String = value.chars().filter(|&c| c != '\r' && c != '\n').collect();
            let _ = write!(req_buf, "{name}: {clean}\r\n");
        }
        if let Some(key) = &self.api_key {
            let clean_key: String = key.chars().filter(|&c| c != '\r' && c != '\n').collect();
            let _ = write!(req_buf, "Authorization: Bearer {clean_key}\r\n");
        }
        if let Some(json) = body {
            let _ = write!(
                req_buf,
                "Content-Type: application/json\r\nContent-Length: {}\r\n",
                json.len()
            );
        }
        req_buf.push_str("\r\n");
        let connect_deadline = Instant::now() + EVENTS_CONNECT_TIMEOUT;
        let mut stream = match timeout_at(connect_deadline, connect(&self.endpoint)).await {
            Ok(Ok(s)) => s,
            Ok(Err(source)) => {
                return Err(CliError::GatewayUnreachable {
                    url,
                    source: GatewayTransportError::Io(source),
                });
            }
            Err(_) => {
                return Err(CliError::GatewayUnreachable {
                    url,
                    source: GatewayTransportError::TimedOut,
                });
            }
        };
        stream
            .write_all(req_buf.as_bytes())
            .await
            .map_err(|source| CliError::GatewayUnreachable {
                url: url.clone(),
                source: GatewayTransportError::Io(source),
            })?;
        if let Some(json) = body {
            stream
                .write_all(json)
                .await
                .map_err(|source| CliError::GatewayUnreachable {
                    url: url.clone(),
                    source: GatewayTransportError::Io(source),
                })?;
        }
        Ok(EventStream {
            url,
            stream,
            decoder: IncrementalSseDecoder::new(),
            read_buf: vec![0; SSE_READ_CHUNK_BYTES].into_boxed_slice(),
            ended: false,
        })
    }

    async fn raw_request(
        &self,
        method: &str,
        path_and_query: &str,
        extra_headers: &[(&str, &str)],
        timeout_dur: Duration,
    ) -> Result<(u16, Vec<u8>), CliError> {
        self.raw_request_with_body(
            method,
            path_and_query,
            extra_headers,
            None,
            timeout_dur.into(),
        )
        .await
    }

    async fn raw_request_with_body(
        &self,
        method: &str,
        path_and_query: &str,
        extra_headers: &[(&str, &str)],
        body: Option<&[u8]>,
        limits: RequestLimits,
    ) -> Result<(u16, Vec<u8>), CliError> {
        let full_url = format!("{}{path_and_query}", self.base_url());
        let deadline = Instant::now() + limits.timeout;
        let body_slice = body.unwrap_or(&[]);

        let mut req_buf = String::with_capacity(256);
        let _ = write!(
            req_buf,
            "{method} {path_and_query} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nAccept: application/json\r\n",
            self.endpoint.host_header()
        );
        if method == "POST" || !body_slice.is_empty() {
            let _ = write!(req_buf, "Content-Length: {}\r\n", body_slice.len());
        }
        for (name, val) in extra_headers {
            let clean_val: String = val.chars().filter(|&c| c != '\r' && c != '\n').collect();
            let _ = write!(req_buf, "{name}: {clean_val}\r\n");
        }
        req_buf.push_str("\r\n");

        let max_response = limits.response_bytes;
        let io_fut = async {
            let (mut stream, _tunnel) =
                liftgate_codex_bridge::connect(&self.endpoint, self.ssh.as_ref()).await?;
            stream.write_all(req_buf.as_bytes()).await?;
            if !body_slice.is_empty() {
                stream.write_all(body_slice).await?;
            }
            let mut raw = Vec::with_capacity(4096);
            let bytes = stream.take(max_response + 1).read_to_end(&mut raw).await?;
            if bytes as u64 > max_response {
                return Err(GatewayTransportError::ResponseTooLarge {
                    max_bytes: max_response,
                });
            }
            framing::finish(raw, method)
        };

        match timeout_at(deadline, io_fut).await {
            Ok(Ok(res)) => Ok(res),
            Ok(Err(source)) => Err(CliError::GatewayUnreachable {
                url: full_url,
                source,
            }),
            Err(_) => Err(CliError::GatewayUnreachable {
                url: full_url,
                source: GatewayTransportError::TimedOut,
            }),
        }
    }
}

/// `/p/<spec>`, or nothing.
fn route_prefix(route_spec: Option<&str>) -> String {
    route_spec
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(String::new, |spec| format!("/p/{spec}"))
}

/// The native provider and launcher must query the same scoped model and tool settings.
pub(crate) fn codex_catalog_path(
    prefix: &str,
    default_model: &str,
    tool_mode: Option<&str>,
) -> String {
    let encoded = percent_encode_query_component(default_model);
    match tool_mode.map(str::trim).filter(|s| !s.is_empty()) {
        Some(mode) => {
            let encoded_mode = percent_encode_query_component(mode);
            format!("{prefix}/v1/codex-models?default_model={encoded}&tool_mode={encoded_mode}")
        }
        None => format!("{prefix}/v1/codex-models?default_model={encoded}"),
    }
}

#[must_use]
pub fn percent_encode_query_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// How much of an event stream is read at a time.
const SSE_READ_CHUNK_BYTES: usize = 16_384;

/// A server-sent event stream from the gateway ([`GatewayClient::open_events`]).
pub struct EventStream {
    url: String,
    stream: Connection,
    decoder: IncrementalSseDecoder,
    read_buf: Box<[u8]>,
    ended: bool,
}

impl EventStream {
    /// The frames that arrived next (possibly none yet); `None` once the stream has ended.
    /// Cancel-safe: a call dropped while it waits for data loses nothing.
    pub async fn next_frames(&mut self) -> Result<Option<Vec<SseFrame>>, CliError> {
        if self.ended {
            return Ok(None);
        }
        let n = self
            .stream
            .read(&mut self.read_buf)
            .await
            .map_err(|source| CliError::GatewayUnreachable {
                url: self.url.clone(),
                source: GatewayTransportError::Io(source),
            })?;
        let Some(bytes) = self.read_buf.get(..n).filter(|b| !b.is_empty()) else {
            self.ended = true;
            return Ok(None);
        };
        match self.decoder.push_bytes(bytes, &self.url)? {
            SseFeedOutcome::Continue(frames) => Ok(Some(frames)),
            SseFeedOutcome::EndOfStream(frames) => {
                self.ended = true;
                Ok(Some(frames))
            }
        }
    }
}

/// One server-sent event: its name and its (joined) data lines.
pub struct SseFrame {
    event: String,
    data: String,
}

impl SseFrame {
    /// The frame's data as `T`, when it is an `event` event that parses.
    #[must_use]
    pub fn parse<T: DeserializeOwned>(&self, event: &str) -> Option<T> {
        (self.event == event)
            .then(|| serde_json::from_str(&self.data).ok())
            .flatten()
    }
}

enum SseFeedOutcome {
    Continue(Vec<SseFrame>),
    EndOfStream(Vec<SseFrame>),
}

struct IncrementalSseDecoder {
    headers_parsed: bool,
    is_chunked: bool,
    raw_buf: Vec<u8>,
    sse_buf: Vec<u8>,
}

impl IncrementalSseDecoder {
    fn new() -> Self {
        Self {
            headers_parsed: false,
            is_chunked: false,
            raw_buf: Vec::with_capacity(8192),
            sse_buf: Vec::with_capacity(8192),
        }
    }

    fn push_bytes(&mut self, incoming: &[u8], url: &str) -> Result<SseFeedOutcome, CliError> {
        if self.raw_buf.len().saturating_add(incoming.len()) > MAX_SSE_BUFFER_BYTES {
            return Err(CliError::GatewayUnreachable {
                url: url.to_owned(),
                source: GatewayTransportError::SseBufferExceeded {
                    max_bytes: MAX_SSE_BUFFER_BYTES,
                },
            });
        }
        self.raw_buf.extend_from_slice(incoming);

        let unreachable = |source| CliError::GatewayUnreachable {
            url: url.to_owned(),
            source,
        };
        if !self.headers_parsed {
            let Some(head) = framing::head(&self.raw_buf).map_err(unreachable)? else {
                return Ok(SseFeedOutcome::Continue(Vec::new()));
            };
            if !(200..300).contains(&head.status) {
                return Err(CliError::gateway_http_status(url.to_owned(), head.status));
            }
            self.is_chunked = head.chunked;
            self.raw_buf.drain(..head.body_start);
            self.headers_parsed = true;
        }

        let mut reached_eof = false;
        if self.is_chunked {
            let mut consumed = 0;
            while let Some(rest) = self.raw_buf.get(consumed..) {
                match framing::chunk(rest).map_err(unreachable)? {
                    framing::Chunk::Incomplete => break,
                    framing::Chunk::End => {
                        reached_eof = true;
                        consumed = self.raw_buf.len();
                        break;
                    }
                    framing::Chunk::Data(range) => {
                        if self.sse_buf.len().saturating_add(range.len()) > MAX_SSE_BUFFER_BYTES {
                            return Err(unreachable(GatewayTransportError::SseBufferExceeded {
                                max_bytes: MAX_SSE_BUFFER_BYTES,
                            }));
                        }
                        consumed += range.end + 2;
                        self.sse_buf.extend_from_slice(
                            rest.get(range).ok_or_else(|| {
                                unreachable(GatewayTransportError::TruncatedChunk)
                            })?,
                        );
                    }
                }
            }
            self.raw_buf.drain(..consumed);
        } else {
            if self.sse_buf.len().saturating_add(self.raw_buf.len()) > MAX_SSE_BUFFER_BYTES {
                return Err(CliError::GatewayUnreachable {
                    url: url.to_owned(),
                    source: GatewayTransportError::SseBufferExceeded {
                        max_bytes: MAX_SSE_BUFFER_BYTES,
                    },
                });
            }
            self.sse_buf.append(&mut self.raw_buf);
        }

        let mut out = Vec::new();
        while let Some((frame_end, delim_len)) = find_sse_event_boundary(&self.sse_buf) {
            let frame_bytes = self.sse_buf.get(..frame_end).unwrap_or_default();
            if let Ok(frame_str) = std::str::from_utf8(frame_bytes)
                && let Some(frame) = parse_sse_frame(frame_str)
            {
                out.push(frame);
            }
            self.sse_buf.drain(..frame_end + delim_len);
        }

        if reached_eof {
            Ok(SseFeedOutcome::EndOfStream(out))
        } else {
            Ok(SseFeedOutcome::Continue(out))
        }
    }
}

fn find_sse_event_boundary(buf: &[u8]) -> Option<(usize, usize)> {
    for (idx, win) in buf.windows(2).enumerate() {
        if win == b"\n\n" {
            return Some((idx, 2));
        }
        if win == b"\r\n" && buf.get(idx + 2..idx + 4) == Some(b"\r\n") {
            return Some((idx, 4));
        }
    }
    None
}

fn parse_sse_frame(frame: &str) -> Option<SseFrame> {
    let mut event_type = "message";
    let mut data_lines: Vec<&str> = Vec::new();
    for raw_line in frame.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.starts_with(':') || line.is_empty() {
            continue;
        }
        if let Some(ev) = line.strip_prefix("event:") {
            event_type = ev.trim();
        } else if let Some(d) = line.strip_prefix("data:") {
            data_lines.push(d.strip_prefix(' ').unwrap_or(d));
        }
    }
    if data_lines.is_empty() {
        return None;
    }
    Some(SseFrame {
        event: event_type.to_owned(),
        data: data_lines.join("\n"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{LiftgateSettings, resolve_effective_target_mode};

    #[test]
    fn only_matching_credentials_reach_the_gateway_and_none_reach_diagnostics()
    -> Result<(), CliError> {
        let legacy = "fixture-api-key";
        let device = format!("lgc_{}", "a".repeat(43));
        for (address, valid, invalid) in [
            ("https://example.org", device.as_str(), legacy),
            ("http://127.0.0.1:8787", legacy, device.as_str()),
        ] {
            let endpoint = GatewayEndpoint::try_new(address)?;
            let mut settings = LiftgateSettings {
                remote_endpoint: Some(endpoint.clone()),
                remote_api_key: Some(valid.to_owned()),
                ..LiftgateSettings::default()
            };
            let resolve =
                |s: &LiftgateSettings| resolve_effective_target_mode(None, Some(address), None, s);
            let target = resolve(&settings)?;
            let client = GatewayClient::from_endpoint(endpoint.clone(), Some(valid.to_owned()));
            assert_eq!(client.api_key.as_deref(), Some(valid));
            assert!(!format!("{target:?} {settings:?} {client:?}").contains(valid));
            settings.remote_api_key = Some(invalid.to_owned());
            assert!(matches!(resolve(&settings), Err(CliError::RemoteKeyOption)));
            assert!(
                GatewayClient::from_endpoint(endpoint, Some(invalid.to_owned()))
                    .api_key
                    .is_none()
            );
        }
        let mut decoder = IncrementalSseDecoder::new();
        let response = format!("HTTP/1.1 401 Unauthorized\r\n\r\n{device}");
        let err = decoder
            .push_bytes(response.as_bytes(), "https://example.org/events")
            .err();
        assert!(matches!(
            err,
            Some(CliError::GatewayHttpStatus { status: 401, .. })
        ));
        assert!(!format!("{err:?}").contains(&device));
        Ok(())
    }
}
