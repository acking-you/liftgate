//! Host operations have a narrower trust boundary than the model endpoints. Only a
//! local listener or a verified HTTPS device can reach them. Shells also require
//! an independent operator grant that is never passed through tool arguments.
use axum::{Extension, extract::Query};
use liftgate_host_metrics::{HostMetrics, Sample};
use liftgate_host_terminal::{HEADER, Opened, Page, Proof, Size, TerminalError, Terminals};
use liftgate_web_access::VerifiedAccess;

use super::*;

#[derive(Clone)]
pub(super) struct Caller {
    device: Option<VerifiedAccess>,
    proof: Option<Proof>,
}

impl Caller {
    pub(super) fn from_request(req: &Request) -> Option<Self> {
        let device = req.extensions().get::<VerifiedAccess>().cloned();
        let headers = req.headers();
        if device.is_none() {
            let host = headers.get(header::HOST)?.to_str().ok()?;
            if !req
                .extensions()
                .get::<LocalDashboard>()
                .is_some_and(|local| local.0)
                || host.parse::<axum::http::uri::Authority>().is_err()
                || !is_loopback_host(&authority_host(host))
                || headers.get(header::ORIGIN).is_some_and(|origin| {
                    origin.to_str().ok().and_then(|s| s.strip_prefix("http://")) != Some(host)
                })
                || headers
                    .get("sec-fetch-site")
                    .is_some_and(|v| v != "same-origin")
                || [
                    "forwarded",
                    "x-forwarded-host",
                    "x-forwarded-for",
                    "x-forwarded-proto",
                ]
                .iter()
                .any(|h| headers.contains_key(*h))
            {
                return None;
            }
        }
        let mut values = headers.get_all(HEADER).iter();
        let proof = values
            .next()
            .filter(|_| {
                values.next().is_none()
                    && !headers.contains_key(crate::provider_runtime::HEADER_LAUNCH)
            })
            .and_then(|v| {
                Proof::new(v.as_bytes(), device.as_ref().map(VerifiedAccess::binding)).ok()
            });
        Some(Self { device, proof })
    }

    pub(super) async fn can_list_terminals(&self, config: &GatewayRuntimeConfig) -> bool {
        let (Some(proof), Some(root)) = (self.proof, terminal_root(config)) else {
            return false;
        };
        self.active() && proof.valid_until(Arc::new(root.to_owned())).await.is_some()
    }

    pub(super) fn has_proof(&self) -> bool {
        self.proof.is_some()
    }

    pub(super) fn device(&self) -> Option<&VerifiedAccess> {
        self.device.as_ref()
    }

    fn active(&self) -> bool {
        self.device.as_ref().is_none_or(VerifiedAccess::active)
    }
}

#[derive(Clone)]
struct Host {
    metrics: HostMetrics,
    terminals: Option<Terminals>,
}

fn limits(config: &GatewayRuntimeConfig) -> &liftgate_resource_budget::Limits {
    config
        .resources
        .as_ref()
        .map(|r| &r.effective)
        .unwrap_or_else(|| liftgate_resource_budget::limits())
}

fn terminal_root(config: &GatewayRuntimeConfig) -> Option<&StdPath> {
    config
        .settings_path
        .as_deref()
        .and_then(StdPath::parent)
        .filter(|_| limits(config).terminal_sessions != 0)
}

/// Advertise the terminal entry point only on the dashboard that can open it.
/// Actual PTY requests still need their own operator grant.
pub(super) fn terminal_available(config: &GatewayRuntimeConfig, req: &Request) -> bool {
    terminal_root(config).is_some()
        && !req
            .headers()
            .contains_key(crate::provider_runtime::HEADER_LAUNCH)
        && Caller::from_request(req).is_some_and(|caller| {
            caller.active() && caller.device().is_none_or(VerifiedAccess::is_browser)
        })
}

pub(super) fn router<S: Clone + Send + Sync + 'static>(config: &GatewayRuntimeConfig) -> Router<S> {
    let limits = limits(config);
    let terminals = terminal_root(config).map(|root| {
        Terminals::new(
            root.to_owned(),
            limits.terminal_sessions,
            limits.terminal_scrollback_kib,
            Duration::from_secs(limits.terminal_idle_secs),
        )
    });
    let host = Host {
        metrics: HostMetrics::new(Duration::from_millis(limits.host_sample_ms)),
        terminals,
    };
    Router::new()
        .route("/api/host/metrics", get(metrics))
        .route("/api/host/terminal", post(open))
        .route("/api/host/terminal/{terminal_id}", get(read).delete(close))
        .route("/api/host/terminal/{terminal_id}/input", post(input))
        .route("/api/host/terminal/{terminal_id}/resize", post(resize))
        .route_layer(middleware::from_fn_with_state(
            config.api_key.clone(),
            authorize,
        ))
        .with_state(host)
}

async fn authorize(State(key): State<Option<Arc<str>>>, mut req: Request, next: Next) -> Response {
    if let Err(err) = check_auth(req.headers(), key.as_deref()) {
        return err.into_openai_response();
    }
    let Some(caller) = req
        .extensions_mut()
        .remove::<Caller>()
        .or_else(|| Caller::from_request(&req))
    else {
        return forbidden_origin_response();
    };
    if !caller.active() {
        return forbidden_origin_response();
    }
    req.headers_mut().remove(HEADER);
    if req.uri().path() != "/api/host/metrics" {
        let Some(proof) = caller.proof else {
            return Failure::from(TerminalError::Denied).into_response();
        };
        req.extensions_mut().insert(proof);
        req.extensions_mut().insert(caller.clone());
    }
    let response = next.run(req).await;
    // A pending long poll may finish after the browser signed out.
    if !caller.active() {
        return forbidden_origin_response();
    }
    response
}

enum Failure {
    Sampling,
    Invalid,
    Disabled,
    Terminal(TerminalError),
}

impl From<TerminalError> for Failure {
    fn from(err: TerminalError) -> Self {
        Self::Terminal(err)
    }
}

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        use TerminalError::*;
        let (status, code, message) = match self {
            Self::Sampling => (503, "sample_unavailable", "Host counters unavailable"),
            Self::Invalid | Self::Terminal(Size | Input | Cursor) => {
                (400, "invalid_terminal_request", "Invalid terminal request")
            }
            Self::Disabled => (
                403,
                "terminal_disabled",
                "Terminal access disabled on this machine",
            ),
            Self::Terminal(Denied) => (
                403,
                "terminal_grant_required",
                "A valid operator grant is required",
            ),
            Self::Terminal(Missing) => (404, "terminal_unavailable", "Terminal unavailable"),
            Self::Terminal(Reading) => (
                409,
                "terminal_read_pending",
                "A terminal read is already pending",
            ),
            Self::Terminal(Busy) => (429, "terminal_limit", "Terminal session limit reached"),
            Self::Terminal(Backpressure) => {
                (429, "terminal_backpressure", "Terminal input queue full")
            }
            Self::Terminal(err) => {
                tracing::warn!(error = %err, "terminal operation failed");
                (503, "terminal_failure", "Terminal operation failed")
            }
        };
        error_response(
            StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            "host_error",
            code,
            message.into(),
            None,
        )
    }
}

impl Host {
    fn terminals(&self) -> Result<&Terminals, Failure> {
        self.terminals.as_ref().ok_or(Failure::Disabled)
    }
}

async fn metrics(State(host): State<Host>) -> Result<Json<Sample>, Failure> {
    host.metrics.sample().await.map(Json).map_err(|err| {
        tracing::warn!(error = %err, "could not sample host");
        Failure::Sampling
    })
}

// Typed characters and grants must never be echoed in a JSON rejection or a trace.
async fn payload<T: serde::de::DeserializeOwned>(req: Request) -> Result<T, Failure> {
    let bytes = tokio::time::timeout(
        Duration::from_secs(10),
        axum::body::to_bytes(req.into_body(), 50 * 1024),
    )
    .await
    .map_err(|_| Failure::Invalid)?
    .map_err(|_| Failure::Invalid)?;
    serde_json::from_slice(&bytes).map_err(|_| Failure::Invalid)
}

async fn open(
    State(host): State<Host>,
    Extension(caller): Extension<Caller>,
    Extension(proof): Extension<Proof>,
    req: Request,
) -> Result<Json<Opened>, Failure> {
    let size: Size = payload(req).await?;
    Ok(Json(
        host.terminals()?
            .open(proof, size, move || caller.active())
            .await?,
    ))
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Read {
    after: u64,
    wait_ms: u64,
}

async fn read(
    State(host): State<Host>,
    Extension(proof): Extension<Proof>,
    Path(id): Path<String>,
    query: Result<Query<Read>, axum::extract::rejection::QueryRejection>,
) -> Result<Json<Page>, Failure> {
    let Query(params) = query.map_err(|_| Failure::Invalid)?;
    Ok(Json(
        host.terminals()?
            .read(
                proof,
                &id,
                params.after,
                Duration::from_millis(params.wait_ms),
            )
            .await?,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    data: String,
}

async fn input(
    State(host): State<Host>,
    Extension(proof): Extension<Proof>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, Failure> {
    let Input { data } = payload(req).await?;
    host.terminals()?.input(proof, &id, data).await?;
    Ok(Json(json!({"ok": true})))
}

async fn resize(
    State(host): State<Host>,
    Extension(proof): Extension<Proof>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, Failure> {
    host.terminals()?
        .resize(proof, &id, payload(req).await?)
        .await?;
    Ok(Json(json!({"ok": true})))
}

async fn close(
    State(host): State<Host>,
    Extension(proof): Extension<Proof>,
    Path(id): Path<String>,
) -> Result<Json<Value>, Failure> {
    host.terminals()?.close(proof, &id).await?;
    Ok(Json(json!({"ok": true})))
}
