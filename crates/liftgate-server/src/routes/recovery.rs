//! Local service receipts and operator-only recovery controls.
use super::*;
use axum::extract::Query;
use liftgate_recovery::{Failure, Policy, valid_id};
use liftgate_types::canonical::RecoveryLink;

const HANDOFF: &str = "x-lg-handoff";
const RECEIPT: &str = "x-lg-recovery";

pub(super) fn link(headers: &HeaderMap) -> Option<RecoveryLink> {
    liftgate_recovery::service_link(headers.get(HANDOFF)?.to_str().ok()?)
}

fn local(req: &Request) -> bool {
    req.extensions()
        .get::<LocalDashboard>()
        .is_some_and(|v| v.0)
}

fn service<B: AcpBackend>(state: &AppState<B>, req: &Request) -> bool {
    local(req)
        && state
            .config
            .api_key
            .as_deref()
            .is_some_and(|k| !k.is_empty())
        && !req.headers().contains_key(header::ORIGIN)
        && !req.headers().contains_key("sec-fetch-site")
        && check_auth(req.headers(), state.config.api_key.as_deref()).is_ok()
}

/// Only return the receipt to an explicitly authenticated loopback caller.
/// The payload, service scope, tokens and CLI session IDs never cross it.
pub(super) async fn handoff<B: AcpBackend>(
    State(state): State<AppState<B>>,
    req: Request,
    next: Next,
) -> Response {
    if !req.headers().contains_key(HANDOFF) {
        return next.run(req).await;
    }
    if !service(&state, &req)
        || req.method() != Method::POST
        || !matches!(
            req.uri().path(),
            "/p/claude-code/v1/messages" | "/p/claude-code/v1/responses"
        )
        || req.headers().get_all(HANDOFF).iter().count() != 1
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(link) = link(req.headers()) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let registry = state.telemetry.provider_registry();
    let store = registry.recovery();
    let messages = req.uri().path().ends_with("/messages");
    let Some(_admission) = store.admit(&link.id) else {
        return StatusCode::CONFLICT.into_response();
    };
    let mut response = next.run(req).await;
    let streamed = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|h| h.to_str().ok())
        .is_some_and(|s| s.starts_with("text/event-stream"));
    let record = if streamed && response.status().is_success() {
        store
            .receipt(&link.id, &link.usage_id, Duration::from_secs(45))
            .await
    } else {
        store.detail(&link.id)
    };
    if let Some(row) = record.filter(|r| r.usage_id.as_deref() == Some(&link.usage_id))
        && let Ok(encoded) = serde_json::to_vec(&row)
        && encoded.len() <= 4096
        && let Ok(value) = HeaderValue::from_bytes(&encoded)
    {
        let window = match row.failure {
            Some(Failure::FiveHourLimit) => Some("five_hour"),
            Some(Failure::SevenDayLimit) => Some("seven_day"),
            _ => None,
        };
        if let Some(window) = window {
            // No SSE bytes have left the handoff middleware yet. A cold
            // launch can lose its quota after the stream was constructed.
            // Never turn an uncertain or submitted attempt into a safe retry.
            if streamed
                && response.status().is_success()
                && row.acknowledged_ms.is_none()
                && row.transfer.submitted_ms.is_none()
                && !row
                    .transfer
                    .terminal
                    .is_some_and(|t| t.enter_sent || t.hook_received)
                && let Some(delay) = row
                    .transfer
                    .quota_reset_ms
                    .and_then(|t| t.checked_sub(crate::telemetry::unix_timestamp_ms()))
                    .filter(|ms| *ms > 0)
            {
                let error = GatewayError::Acp {
                    source: AcpError::UpstreamRateLimited {
                        model: row.model,
                        detail: "Claude Code subscription window exhausted before submission"
                            .into(),
                        retry_after_ms: Some(delay),
                        model_only: false,
                    },
                };
                response = if messages {
                    error.into_anthropic_response()
                } else {
                    error.into_openai_response()
                };
            }
            if response.status() == StatusCode::TOO_MANY_REQUESTS {
                response
                    .headers_mut()
                    .insert("x-lg-quota-window", HeaderValue::from_static(window));
            }
        }
        response.headers_mut().insert(RECEIPT, value);
    }
    response
}

fn operator<B: AcpBackend>(state: &AppState<B>, req: &Request) -> bool {
    if check_auth(req.headers(), state.config.api_key.as_deref()).is_err()
        || !dashboard_origin_ok(req.headers(), state.config.api_key.is_some())
    {
        return false;
    }
    instances::verified_dashboard(req)
        || (local(req)
            && if req.method() == Method::GET {
                req.headers()
                    .get("x-liftgate-client")
                    .is_some_and(|v| v == "dashboard")
            } else {
                instances::local_login_origin(req.headers())
            })
}

#[derive(serde::Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Filter {
    filter: String,
    offset: usize,
    limit: Option<usize>,
}

pub(super) async fn list<B: AcpBackend>(
    State(state): State<AppState<B>>,
    Query(filter): Query<Filter>,
    req: Request,
) -> Response {
    if !operator(&state, &req) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if filter.filter.len() > 160 {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let registry = state.telemetry.provider_registry();
    registry.stateful_pool().evict_expired();
    let store = registry.recovery().clone();
    match tokio::task::spawn_blocking(move || {
        store.page(
            filter.filter.trim(),
            filter.offset,
            filter.limit.unwrap_or(40),
        )
    })
    .await
    {
        Ok(page) => Json(page).into_response(),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

pub(super) async fn detail<B: AcpBackend>(
    State(state): State<AppState<B>>,
    Path(id): Path<String>,
    req: Request,
) -> Response {
    let operator = operator(&state, &req);
    if !operator && !service(&state, &req) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let registry = state.telemetry.provider_registry();
    registry.stateful_pool().evict_expired();
    let usage = req
        .headers()
        .get("x-lg-usage-id")
        .and_then(|v| v.to_str().ok());
    if valid_id(&id)
        && let Some(row) = registry.recovery().detail(&id)
        && (operator || (usage.is_some() && usage == row.usage_id.as_deref()))
    {
        return Json(row).into_response();
    }
    StatusCode::NOT_FOUND.into_response()
}

/// A stream's headers precede the MCP suspension and the final usage
/// sample. Collect only the counters for exact, service-issued pairs.
/// This read never refreshes a lease or touches the CLI or the ledger.
pub(super) async fn usage<B: AcpBackend>(
    State(state): State<AppState<B>>,
    req: Request,
) -> Response {
    if !service(&state, &req) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Ok(body) = axum::body::to_bytes(req.into_body(), 16 * 1024).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let Ok(keys) = serde_json::from_slice::<Vec<(&str, &str)>>(&body) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if !(1..=128).contains(&keys.len())
        || keys
            .iter()
            .any(|(id, usage)| !valid_id(id) || !liftgate_recovery::valid_usage_id(usage))
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let registry = state.telemetry.provider_registry();
    let rows: Vec<_> = keys
        .into_iter()
        .filter_map(|(id, usage)| {
            let row = registry.recovery().detail(id)?;
            if row.usage_id.as_deref() != Some(usage) || row.instance != "claude-code" {
                return None;
            }
            let sample = row.transfer.native_usage?;
            (sample.total_tokens > 0).then_some((
                id,
                usage,
                row.transfer.usage_shared,
                sample.input_tokens,
                sample.cached_read_tokens,
                sample.cached_write_tokens,
                sample.output_tokens,
            ))
        })
        .collect();
    ([(header::CACHE_CONTROL, "no-store")], Json(rows)).into_response()
}

fn result<T: serde::Serialize>(outcome: Result<T, Failure>) -> Response {
    match outcome {
        Ok(value) => Json(value).into_response(),
        Err(reason) => {
            let status = match reason {
                Failure::Interrupted => StatusCode::CONFLICT,
                Failure::Rejected => StatusCode::BAD_REQUEST,
                _ => StatusCode::SERVICE_UNAVAILABLE,
            };
            (status, Json(serde_json::json!({"error":reason}))).into_response()
        }
    }
}

pub(super) async fn policy<B: AcpBackend>(
    State(state): State<AppState<B>>,
    req: Request,
) -> Response {
    if !operator(&state, &req) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let policy: Policy = match read_authenticated_json_body(&state, req).await {
        Ok(p) => p,
        Err(err) => return err.into_openai_response(),
    };
    result(
        state
            .telemetry
            .provider_registry()
            .recovery()
            .set_policy(policy)
            .await
            .map(|()| policy),
    )
}

pub(super) async fn collect<B: AcpBackend>(
    State(state): State<AppState<B>>,
    req: Request,
) -> Response {
    if !operator(&state, &req) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let registry = state.telemetry.provider_registry();
    registry.stateful_pool().evict_expired();
    result(registry.recovery().collect(None).await)
}

pub(super) async fn release<B: AcpBackend>(
    State(state): State<AppState<B>>,
    Path(id): Path<String>,
    req: Request,
) -> Response {
    if !operator(&state, &req) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if !valid_id(&id) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let registry = state.telemetry.provider_registry();
    registry.stateful_pool().evict_expired();
    result(registry.recovery().collect(Some(id)).await)
}
