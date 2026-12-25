//! `/api/settings/default-model` and `/api/settings/proxy`: the gateway's default model and the
//! outbound proxy instances without one of their own use. Both change at once, while the
//! gateway runs; the model is kept in `settings.json`, the proxy in `proxies.json`.
//! Reads need the gateway key when it has one; writes also keep the same-origin guard.
#![expect(
    clippy::result_large_err,
    reason = "the handlers' error is the finished HTTP response, returned unchanged"
)]

use std::sync::atomic::AtomicBool;

use liftgate_route_graph::InstanceDirectory as _;
use liftgate_state_file::StateFileError;
use liftgate_types::config::{ModelId, ProxyUrl, is_proxy_disable_keyword};
use liftgate_types::error::format_error_chain;

use super::*;
use crate::telemetry::{SettingValues, change_settings};

/// Changes settings as [`change_settings`] does, off the async workers: it waits for the changes
/// before it, and for other programs that write to the file.
pub(super) async fn change_settings_off_worker<B: AcpBackend, T: Send + 'static>(
    state: &AppState<B>,
    apply: impl FnOnce() -> (T, SettingValues) + Send + 'static,
) -> Result<T, Response> {
    let path = state.config.settings_path.clone();
    let changed = tokio::task::spawn_blocking(move || change_settings(path.as_deref(), apply));
    let (result, saved) = changed
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())?;
    state.telemetry.notify_change();
    saved.map_err(|err| settings_not_saved(&err))?;
    Ok(result)
}

/// The answer to a change that the gateway uses, but that a restart undoes.
pub(super) fn settings_not_saved(err: &StateFileError) -> Response {
    let reason = format_error_chain(err);
    error_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        "api_error",
        "settings_not_saved",
        format!("The change was not saved ({reason}). The gateway uses it until the next start."),
        None,
    )
}

/// Sets a switch and saves it as `name`. A request that does not say how turns it over.
pub(super) async fn set_switch<B: AcpBackend>(
    state: &AppState<B>,
    name: &'static str,
    switch: &Arc<AtomicBool>,
    wanted: Option<bool>,
) -> Result<bool, Response> {
    let switch = Arc::clone(switch);
    change_settings_off_worker(state, move || {
        let is_on = match wanted {
            Some(is_on) => {
                switch.store(is_on, Ordering::Release);
                is_on
            }
            None => !switch.fetch_xor(true, Ordering::AcqRel),
        };
        (is_on, vec![(name, is_on.into())])
    })
    .await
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
    let (live, next) = (state.config.default_model.clone(), model.clone());
    change_settings_off_worker(&state, move || {
        let value = json!(next.as_str());
        live.set(next);
        ((), vec![("default_model", value)])
    })
    .await?;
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

/// Makes the saved proxy with this address the default (saving it first when new), or leaves no
/// default. Requests from now on use it: an `agy` instance whose proxy changed starts a new
/// process at its next request.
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
    change_proxies(&state, move |r| r.set_default_proxy_url(next)).await?;
    let default = state.telemetry.provider_registry().default_proxy();
    Ok(Json(proxy_view(default.as_ref())).into_response())
}
