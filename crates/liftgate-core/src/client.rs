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

const MAX_RESPONSE_BYTES: u64 = 8 * 1024 * 1024;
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

impl GatewayClient {
    #[must_use]
    pub fn new(listen: SocketAddr, api_key: Option<String>) -> Self {
        Self::from_endpoint(GatewayEndpoint::from_socket_addr(listen), api_key)
    }

    #[must_use]
    pub fn from_endpoint(endpoint: GatewayEndpoint, api_key: Option<String>) -> Self {
        let clean_key = api_key
            .map(|k| k.trim().to_owned())
            .filter(|k| !k.is_empty())
            .filter(|k| endpoint.is_https() || !liftgate_web_access::is_device_token(k));
        Self {
            endpoint,
            api_key: clean_key,
        }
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
            return Err(CliError::GatewayHttpStatus {
                url,
                status,
                body: String::from_utf8_lossy(&body).into_owned(),
            });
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
        let encoded = percent_encode_query_component(default_model);
        let prefix = scope.to_owned();
        let path = match tool_mode.map(str::trim).filter(|s| !s.is_empty()) {
            Some(mode) => {
                let encoded_mode = percent_encode_query_component(mode);
                format!("{prefix}/v1/codex-models?default_model={encoded}&tool_mode={encoded_mode}")
            }
            None => format!("{prefix}/v1/codex-models?default_model={encoded}"),
        };
        let url = format!("{}{path}", self.base_url());
        let (status, body) = self.authed_get(&path, DEFAULT_TIMEOUT).await?;
        if !(200..300).contains(&status) {
            return Err(CliError::GatewayHttpStatus {
                url,
                status,
                body: String::from_utf8_lossy(&body).into_owned(),
            });
        }
        let _: serde::de::IgnoredAny = serde_json::from_slice(&body)
            .map_err(|source| CliError::GatewayBadJson { url, source })?;
        Ok(body)
    }

    pub async fn fetch_telemetry(&self) -> Result<GatewayTelemetrySnapshot, CliError> {
        self.fetch_report("/api/telemetry/snapshot").await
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
            return Err(CliError::GatewayHttpStatus {
                url,
                status,
                body: String::from_utf8_lossy(&body).into_owned(),
            });
        }
        serde_json::from_slice(&body).map_err(|source| CliError::GatewayBadJson { url, source })
    }

    pub async fn close_idle_session(&self, session_id: &str) -> Result<bool, CliError> {
        let encoded = percent_encode_query_component(session_id);
        let path = format!("/api/telemetry/sessions/{encoded}/close");
        let url = format!("{}{path}", self.base_url());
        let (status, body) = self.authed_request("POST", &path, DEFAULT_TIMEOUT).await?;
        if !(200..300).contains(&status) {
            return Err(CliError::GatewayHttpStatus {
                url,
                status,
                body: String::from_utf8_lossy(&body).into_owned(),
            });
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
            return Err(CliError::GatewayHttpStatus {
                url,
                status,
                body: String::from_utf8_lossy(&body).into_owned(),
            });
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
            return Err(CliError::GatewayHttpStatus {
                url,
                status,
                body: String::from_utf8_lossy(&body).into_owned(),
            });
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
            return Err(CliError::GatewayHttpStatus {
                url,
                status,
                body: String::from_utf8_lossy(&body).into_owned(),
            });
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
            _ => Err(CliError::GatewayHttpStatus {
                url,
                status,
                body: String::from_utf8_lossy(&body).into_owned(),
            }),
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
            _ => Err(CliError::GatewayHttpStatus {
                url: format!("{}{path}", self.base_url()),
                status,
                body: String::new(),
            }),
        }
    }

    pub async fn request_shutdown(&self, shutdown_token: &str) -> Result<(), CliError> {
        let path = "/api/admin/shutdown";
        let url = format!("{}{path}", self.base_url());
        let headers = [(ADMIN_SHUTDOWN_HEADER, shutdown_token)];
        let (status, body) = self
            .raw_request("POST", path, &headers, Duration::from_secs(3))
            .await?;
        if !(200..300).contains(&status) {
            return Err(CliError::GatewayHttpStatus {
                url,
                status,
                body: String::from_utf8_lossy(&body).into_owned(),
            });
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
            return Err(CliError::GatewayHttpStatus {
                url,
                status,
                body: String::from_utf8_lossy(&body).into_owned(),
            });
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
        timeout_dur: Duration,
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
        self.raw_request_with_body(method, path_and_query, &all, body, timeout_dur)
            .await
    }

    /// Opens the server-sent event stream at `path`, sending `headers` and the API key.
    pub async fn open_events(
        &self,
        path: &str,
        headers: &[(&str, &str)],
    ) -> Result<EventStream, CliError> {
        let url = format!("{}{path}", self.base_url());
        let mut req_buf = String::with_capacity(256);
        let _ = write!(
            req_buf,
            "GET {path} HTTP/1.1\r\nHost: {}\r\nAccept: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n",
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
        self.raw_request_with_body(method, path_and_query, extra_headers, None, timeout_dur)
            .await
    }

    async fn raw_request_with_body(
        &self,
        method: &str,
        path_and_query: &str,
        extra_headers: &[(&str, &str)],
        body: Option<&[u8]>,
        timeout_dur: Duration,
    ) -> Result<(u16, Vec<u8>), CliError> {
        let full_url = format!("{}{path_and_query}", self.base_url());
        let deadline = Instant::now() + timeout_dur;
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

        let io_fut = async {
            let mut stream = connect(&self.endpoint).await?;
            stream.write_all(req_buf.as_bytes()).await?;
            if !body_slice.is_empty() {
                stream.write_all(body_slice).await?;
            }
            let mut raw = Vec::with_capacity(4096);
            stream
                .take(MAX_RESPONSE_BYTES)
                .read_to_end(&mut raw)
                .await?;
            parse_http_response(&raw)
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

fn parse_http_response(raw: &[u8]) -> Result<(u16, Vec<u8>), GatewayTransportError> {
    let Some(header_end) = find_double_crlf(raw) else {
        return Err(GatewayTransportError::IncompleteHeaders);
    };
    let header_bytes = raw.get(..header_end).unwrap_or_default();
    let body_bytes = raw.get(header_end + 4..).unwrap_or_default();
    let header_str =
        std::str::from_utf8(header_bytes).map_err(|_| GatewayTransportError::NonUtf8Headers)?;

    let mut lines = header_str.split("\r\n");
    let status_line = lines
        .next()
        .ok_or(GatewayTransportError::MissingStatusLine)?;
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or(GatewayTransportError::InvalidStatusCode)?;

    let is_chunked = lines.any(|line| {
        line.split_once(':').is_some_and(|(k, v)| {
            k.trim().eq_ignore_ascii_case("transfer-encoding")
                && v.to_ascii_lowercase().contains("chunked")
        })
    });

    let decoded_body = if is_chunked {
        decode_chunked_body(body_bytes)?
    } else {
        body_bytes.to_vec()
    };
    Ok((status_code, decoded_body))
}

fn find_double_crlf(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn decode_chunked_body(mut rest: &[u8]) -> Result<Vec<u8>, GatewayTransportError> {
    let mut out = Vec::new();
    while let Some(crlf) = rest.windows(2).position(|w| w == b"\r\n") {
        let size_line = std::str::from_utf8(rest.get(..crlf).unwrap_or_default())
            .map_err(|_| GatewayTransportError::InvalidChunkHeader)?;
        let hex_part = size_line.split(';').next().unwrap_or_default().trim();
        let chunk_len = usize::from_str_radix(hex_part, 16)
            .map_err(|_| GatewayTransportError::InvalidChunkLength)?;
        rest = rest.get(crlf + 2..).unwrap_or_default();
        if chunk_len == 0 {
            break;
        }
        let Some(chunk_data) = rest.get(..chunk_len) else {
            return Err(GatewayTransportError::TruncatedChunk);
        };
        out.extend_from_slice(chunk_data);
        rest = rest.get(chunk_len + 2..).unwrap_or_default();
    }
    Ok(out)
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

        if !self.headers_parsed {
            let Some(hdr_end) = find_double_crlf(&self.raw_buf) else {
                return Ok(SseFeedOutcome::Continue(Vec::new()));
            };
            let header_bytes = self.raw_buf.get(..hdr_end).unwrap_or_default();
            let header_str =
                std::str::from_utf8(header_bytes).map_err(|_| CliError::GatewayUnreachable {
                    url: url.to_owned(),
                    source: GatewayTransportError::NonUtf8Headers,
                })?;
            let mut lines = header_str.split("\r\n");
            let status = lines
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|s| s.parse::<u16>().ok())
                .unwrap_or(0);
            self.is_chunked = lines.any(|line| {
                line.split_once(':').is_some_and(|(k, v)| {
                    k.trim().eq_ignore_ascii_case("transfer-encoding")
                        && v.to_ascii_lowercase().contains("chunked")
                })
            });
            self.raw_buf.drain(..hdr_end + 4);
            self.headers_parsed = true;
            if !(200..300).contains(&status) {
                return Err(CliError::GatewayHttpStatus {
                    url: url.to_owned(),
                    status,
                    body: String::from_utf8_lossy(&self.raw_buf).into_owned(),
                });
            }
        }

        let mut reached_eof = false;
        if self.is_chunked {
            while let Some(crlf) = self.raw_buf.windows(2).position(|w| w == b"\r\n") {
                let size_str = std::str::from_utf8(self.raw_buf.get(..crlf).unwrap_or_default())
                    .map_err(|_| CliError::GatewayUnreachable {
                        url: url.to_owned(),
                        source: GatewayTransportError::InvalidChunkHeader,
                    })?;
                let hex_part = size_str.split(';').next().unwrap_or_default().trim();
                let chunk_len = usize::from_str_radix(hex_part, 16).map_err(|_| {
                    CliError::GatewayUnreachable {
                        url: url.to_owned(),
                        source: GatewayTransportError::InvalidChunkLength,
                    }
                })?;
                if chunk_len == 0 {
                    reached_eof = true;
                    self.raw_buf.clear();
                    break;
                }
                let needed = crlf
                    .saturating_add(2)
                    .saturating_add(chunk_len)
                    .saturating_add(2);
                if self.raw_buf.len() < needed {
                    break;
                }
                if self.sse_buf.len().saturating_add(chunk_len) > MAX_SSE_BUFFER_BYTES {
                    return Err(CliError::GatewayUnreachable {
                        url: url.to_owned(),
                        source: GatewayTransportError::SseBufferExceeded {
                            max_bytes: MAX_SSE_BUFFER_BYTES,
                        },
                    });
                }
                if let Some(payload) = self.raw_buf.get(crlf + 2..crlf + 2 + chunk_len) {
                    self.sse_buf.extend_from_slice(payload);
                }
                self.raw_buf.drain(..needed);
            }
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
