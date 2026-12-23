//! The browser that works for this gateway: the dashboard pairs it, and its extension asks for
//! jobs and reports on them.
#![expect(
    clippy::result_large_err,
    reason = "the handlers' error is the finished HTTP response, returned unchanged"
)]

use liftgate_browser_bridge::{Browser, EXTENSION_ID, Report, Unauthorized};

use super::*;

/// What the extension proves itself with.
const KEY: &str = "x-liftgate-browser";
/// One report. An answer with a large patch in it is far below this.
const MAX_REPORT: usize = 16 * 1024 * 1024;

pub(super) async fn handle_get_browser<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    guard(&state, &headers, false)?;
    let browser = state.telemetry.provider_registry().browser().connected();
    Ok(Json(json!({ "connected": browser.map(|browser| browser.name) })).into_response())
}

/// Puts the extension's files in place and hands the dashboard a new key to pair it with. The
/// extension that works now goes on until the new one takes over.
pub(super) async fn handle_pair_browser<B: AcpBackend>(
    State(state): State<AppState<B>>,
    http_req: Request,
) -> Result<Response, Response> {
    let _: (_, Value) = write_json(&state, http_req).await?;
    let bridge = Arc::clone(state.telemetry.provider_registry().browser());
    let installed = {
        let bridge = Arc::clone(&bridge);
        tokio::task::spawn_blocking(move || {
            bridge
                .install()
                .map(|dir| dir.map(|dir| dir.display().to_string()))
        })
        .await
    };
    match installed {
        Ok(Ok(folder)) => Ok(Json(json!({
            "extension": EXTENSION_ID,
            "key": bridge.issue_pairing(),
            "folder": folder,
        }))
        .into_response()),
        failed => {
            tracing::warn!(error = ?failed, "the browser extension could not be written");
            Err(error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                "extension_not_written",
                "the browser extension could not be written to the state directory".to_owned(),
                None,
            ))
        }
    }
}

pub(super) async fn handle_browser_next<B: AcpBackend>(
    State(state): State<AppState<B>>,
    http_req: Request,
) -> Response {
    let registry = state.telemetry.provider_registry();
    let (key, browser): (String, Browser) = match extension_body(&state, http_req).await {
        Ok(request) => request,
        Err(refused) => return refused.into_response(),
    };
    match registry.browser().next(&key, browser).await {
        Ok(Some(job)) => Json(job).into_response(),
        Ok(None) => StatusCode::NO_CONTENT.into_response(),
        Err(Unauthorized) => StatusCode::UNAUTHORIZED.into_response(),
    }
}

pub(super) async fn handle_browser_report<B: AcpBackend>(
    State(state): State<AppState<B>>,
    http_req: Request,
) -> Response {
    let registry = state.telemetry.provider_registry();
    match extension_body::<_, Report>(&state, http_req).await {
        Ok((key, report)) => match registry.browser().report(&key, report) {
            Ok(wanted) => Json(json!({ "wanted": wanted })).into_response(),
            Err(Unauthorized) => StatusCode::UNAUTHORIZED.into_response(),
        },
        Err(refused) => refused.into_response(),
    }
}

/// Ends the pairing: no extension works for the gateway until the dashboard pairs one.
pub(super) async fn handle_revoke_browser<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    guard(&state, &headers, true)?;
    match state.telemetry.provider_registry().browser().revoke() {
        Ok(()) => Ok(Json(json!({ "connected": null })).into_response()),
        Err(error) => {
            tracing::warn!(?error, "the browser pairing could not be removed");
            Err(error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                "pairing_not_removed",
                "the browser pairing could not be removed from the state directory".to_owned(),
                None,
            ))
        }
    }
}

/// The key of the paired extension and the body of its request. A gateway key does not stand in
/// for the pairing.
async fn extension_body<B: AcpBackend, T: serde::de::DeserializeOwned>(
    state: &AppState<B>,
    http_req: Request,
) -> Result<(String, T), StatusCode> {
    let registry = state.telemetry.provider_registry();
    let key = http_req
        .headers()
        .get(KEY)
        .and_then(|key| key.to_str().ok())
        .filter(|key| registry.browser().is_paired(key))
        .ok_or(StatusCode::UNAUTHORIZED)?
        .to_owned();
    let body = axum::body::to_bytes(http_req.into_body(), MAX_REPORT)
        .await
        .map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?;
    let body = serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    Ok((key, body))
}
