//! `/api/telemetry/routes*`: model orchestration routes, their members' cooldowns and the latest
//! fallbacks.

use liftgate_types::{
    config::ModelId,
    provider::ProviderId,
    route::{RouteConfig, RouteId},
};

use super::*;

#[derive(Deserialize)]
struct RemoveRoutePayload {
    route_id: String,
}

#[derive(Deserialize)]
struct SetRouteEnabledPayload {
    route_id: String,
    enabled: bool,
}

#[derive(Deserialize)]
struct ClearRouteCooldownPayload {
    provider_id: String,
    #[serde(default)]
    model: Option<String>,
}

pub(super) async fn handle_get_routes<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
) -> Response {
    if let Err(err) = check_auth(&headers, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    Json(state.telemetry.provider_registry().routes_overview()).into_response()
}

pub(super) async fn handle_get_route_detail<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    Path(route_id): Path<String>,
) -> Response {
    if let Err(err) = check_auth(&headers, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    let Ok(id) = RouteId::try_new(&route_id) else {
        return invalid_id_response("route");
    };
    match state.telemetry.provider_registry().route_detail(&id) {
        Some(detail) => Json(detail).into_response(),
        None => GatewayError::NotFound {
            resource: id.to_prefixed(),
        }
        .into_openai_response(),
    }
}

pub(super) async fn handle_upsert_route<B: AcpBackend>(
    State(state): State<AppState<B>>,
    http_req: Request,
) -> Response {
    if !dashboard_origin_ok(http_req.headers(), state.config.api_key.is_some()) {
        return forbidden_origin_response();
    }
    let route: RouteConfig = match read_authenticated_json_body(&state, http_req).await {
        Ok(route) => route,
        Err(err) => return err.into_openai_response(),
    };
    let id = route.id.clone();
    let registry = state.telemetry.provider_registry();
    if let Err(response) =
        write_off_workers(Arc::clone(&registry), move |r| r.upsert_route(route)).await
    {
        return response;
    }
    state.telemetry.notify_change();
    Json(json!({ "ok": true, "route": registry.route(&id) })).into_response()
}

pub(super) async fn handle_remove_route<B: AcpBackend>(
    State(state): State<AppState<B>>,
    http_req: Request,
) -> Response {
    if !dashboard_origin_ok(http_req.headers(), state.config.api_key.is_some()) {
        return forbidden_origin_response();
    }
    let payload: RemoveRoutePayload = match read_authenticated_json_body(&state, http_req).await {
        Ok(payload) => payload,
        Err(err) => return err.into_openai_response(),
    };
    let Ok(id) = RouteId::try_new(&payload.route_id) else {
        return invalid_id_response("route");
    };
    let registry = state.telemetry.provider_registry();
    match write_off_workers(registry, move |r| r.remove_route(&id)).await {
        Ok(removed) => {
            state.telemetry.notify_change();
            Json(json!({ "ok": true, "removed": removed })).into_response()
        }
        Err(response) => response,
    }
}

pub(super) async fn handle_set_route_enabled<B: AcpBackend>(
    State(state): State<AppState<B>>,
    http_req: Request,
) -> Response {
    if !dashboard_origin_ok(http_req.headers(), state.config.api_key.is_some()) {
        return forbidden_origin_response();
    }
    let payload: SetRouteEnabledPayload = match read_authenticated_json_body(&state, http_req).await
    {
        Ok(payload) => payload,
        Err(err) => return err.into_openai_response(),
    };
    let Ok(id) = RouteId::try_new(&payload.route_id) else {
        return invalid_id_response("route");
    };
    let enabled = payload.enabled;
    let registry = state.telemetry.provider_registry();
    let route_id = id.as_str().to_owned();
    match write_off_workers(registry, move |r| r.set_route_enabled(&id, enabled)).await {
        Ok(()) => {
            state.telemetry.notify_change();
            Json(json!({ "ok": true, "route_id": route_id, "enabled": enabled })).into_response()
        }
        Err(response) => response,
    }
}

/// Ends a provider's member cooldowns (every one, or only `model`'s); `cleared` says whether
/// any was active.
pub(super) async fn handle_clear_route_cooldown<B: AcpBackend>(
    State(state): State<AppState<B>>,
    http_req: Request,
) -> Response {
    if !dashboard_origin_ok(http_req.headers(), state.config.api_key.is_some()) {
        return forbidden_origin_response();
    }
    let payload: ClearRouteCooldownPayload =
        match read_authenticated_json_body(&state, http_req).await {
            Ok(payload) => payload,
            Err(err) => return err.into_openai_response(),
        };
    let Ok(provider_id) = ProviderId::try_new(&payload.provider_id) else {
        return invalid_provider_id_response();
    };
    let model = match payload.model.as_deref().map(str::trim) {
        Some(raw) if !raw.is_empty() => match ModelId::try_new(raw) {
            Ok(model) => Some(model),
            Err(_) => return invalid_id_response("model"),
        },
        _ => None,
    };
    let cleared = state
        .telemetry
        .provider_registry()
        .clear_route_cooldowns(&provider_id, model.as_ref());
    if cleared {
        state.telemetry.notify_change();
    }
    Json(json!({ "ok": true, "cleared": cleared })).into_response()
}
