//! `/api/settings/default-model` and `/api/settings/proxy`: the gateway's default model and the
//! outbound proxy instances without one of their own use. Both change at once, while the
//! gateway runs, and are kept in `settings.json` (and the managed gateway's `daemon.json`).
//! Reads need the gateway key when it has one; writes also keep the same-origin guard.
#![expect(
    clippy::result_large_err,
    reason = "the handlers' error is the finished HTTP response, returned unchanged"
)]

use liftgate_route_graph::InstanceDirectory as _;
use liftgate_types::config::{ModelId, ProxyUrl, is_proxy_disable_keyword};

use super::*;

/// Writes `fields` into `settings.json` off the async workers.
pub(super) async fn persist_settings_fields<B: AcpBackend>(
    state: &AppState<B>,
    fields: Vec<(&'static str, Value)>,
) {
    let Some(path) = state.config.settings_path.clone() else {
        return;
    };
    let _ = tokio::task::spawn_blocking(move || {
        crate::telemetry::sync_settings_json_fields(&path, &fields);
    })
    .await;
}

pub(super) async fn handle_get_default_model<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    guard(&state, &headers, false)?;
    Ok(Json(json!({ "default_model": state.config.default_model.get() })).into_response())
}

#[derive(Deserialize)]
struct DefaultModelBody {
    model: String,
    /// Set it even when no ready instance serves it now.
    #[serde(default)]
    force: bool,
}

/// Changes the default model: requests that name no model use it from now on.
pub(super) async fn handle_set_default_model<B: AcpBackend>(
    State(state): State<AppState<B>>,
    http_req: Request,
) -> Result<Response, Response> {
    let (_, body): (_, DefaultModelBody) = write_json(&state, http_req).await?;
    let model = ModelId::try_new(body.model.trim()).map_err(|_| {
        error_response(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "invalid_model",
            "`model` is a model id".to_owned(),
            None,
        )
    })?;
    if !body.force {
        let served = state.with_directory(|registry, dir| {
            registry
                .instance_ids()
                .iter()
                .any(|id| dir.ready(id) && dir.models(id).iter().any(|m| m == model.as_str()))
        });
        if !served {
            return Err(error_response(
                StatusCode::NOT_FOUND,
                "invalid_request_error",
                "model_not_found",
                format!(
                    "no ready instance serves `{model}`; send \"force\": true to set it anyway"
                ),
                None,
            ));
        }
    }
    state.config.default_model.set(model.clone());
    persist_settings_fields(&state, vec![("default_model", json!(model.as_str()))]).await;
    state.telemetry.notify_change();
    Ok(Json(json!({ "default_model": model })).into_response())
}

fn proxy_view(proxy: Option<&ProxyUrl>) -> Value {
    json!({ "proxy": proxy.map(|p| p.redacted_display().into_owned()) })
}

pub(super) async fn handle_get_proxy<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    guard(&state, &headers, false)?;
    Ok(Json(proxy_view(
        state.telemetry.provider_registry().default_proxy().as_ref(),
    ))
    .into_response())
}

#[derive(Deserialize)]
struct ProxyBody {
    /// `http://…`, `socks5://…`, `host:port` or a port; `null`, `off` or `direct` connects
    /// directly.
    #[serde(default)]
    proxy: Option<String>,
}

/// Changes the outbound proxy. Requests from now on use it: an `agy` instance whose proxy
/// changed starts a new process at its next request, and turns already running finish as they
/// started.
pub(super) async fn handle_set_proxy<B: AcpBackend>(
    State(state): State<AppState<B>>,
    http_req: Request,
) -> Result<Response, Response> {
    let (_, body): (_, ProxyBody) = write_json(&state, http_req).await?;
    let next = match body
        .proxy
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None => None,
        Some(raw) if is_proxy_disable_keyword(raw) => None,
        // The value may carry credentials: it is not echoed back.
        Some(raw) => Some(ProxyUrl::try_new(raw).map_err(|_| {
            error_response(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                "invalid_proxy",
                "`proxy` is an http(s) or socks5 URL, host:port, a port, or null".to_owned(),
                None,
            )
        })?),
    };
    let registry = state.telemetry.provider_registry();
    let prev = snapshot_provider_revisions(&registry);
    let effective = write_off_workers(Arc::clone(&registry), move |r| {
        r.set_default_proxy_url(next)
    })
    .await?;
    reconcile_runtimes_after_proxy_mutation(&state, prev).await;
    Ok(Json(proxy_view(effective.as_ref())).into_response())
}
