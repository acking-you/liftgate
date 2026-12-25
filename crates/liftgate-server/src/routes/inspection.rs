use super::*;

pub(super) async fn handle_get_tool_calls<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if let Err(err) = check_auth_with_query(&headers, &uri, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    let since = match query_param(&uri, "since").map(str::parse::<u64>) {
        None => None,
        Some(Ok(rev)) => Some(rev),
        Some(Err(_)) => {
            return telemetry_error(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                "`since` must be a non-negative integer revision".to_owned(),
            );
        }
    };
    Json(state.telemetry.tool_calls(since)).into_response()
}

pub(super) async fn handle_get_tool_failures<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if !dashboard_origin_ok(&headers, state.config.api_key.is_some()) {
        return forbidden_origin_response();
    }
    if let Err(err) = check_auth_with_query(&headers, &uri, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    let limit = match query_param(&uri, "limit").map(str::parse::<usize>) {
        None => 100usize,
        Some(Ok(n)) => n.clamp(1, 500),
        Some(Err(_)) => {
            return telemetry_error(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                "`limit` must be a positive integer".to_owned(),
            );
        }
    };
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(state.telemetry.persisted_tool_failures(limit)),
    )
        .into_response()
}

pub(super) async fn handle_clear_tool_failures<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if !dashboard_origin_ok(&headers, state.config.api_key.is_some()) {
        return forbidden_origin_response();
    }
    if let Err(err) = check_auth_with_query(&headers, &uri, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    Json(state.telemetry.clear_persisted_tool_failures()).into_response()
}

pub(super) async fn handle_get_tool_call_detail<B: AcpBackend>(
    State(state): State<AppState<B>>,
    Path(call_id): Path<String>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if let Err(err) = check_auth_with_query(&headers, &uri, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    match state.telemetry.tool_call_detail(call_id.trim()) {
        Some(detail) => Json(detail).into_response(),
        None => telemetry_error(
            StatusCode::NOT_FOUND,
            "not_found_error",
            format!("tool call `{}` is not in the buffer", call_id.trim()),
        ),
    }
}

pub(super) async fn handle_get_session_tool_catalog<B: AcpBackend>(
    State(state): State<AppState<B>>,
    Path(session_id): Path<String>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if let Err(err) = check_auth_with_query(&headers, &uri, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    let session_id = session_id.trim();
    let Some((handle, model_id)) = state.pool.mcp_handle_for(session_id) else {
        return telemetry_error(
            StatusCode::NOT_FOUND,
            "not_found_error",
            format!("session `{session_id}` is not in the pool or has no MCP tool bridge"),
        );
    };
    let sample = state.telemetry.session_context_sample(session_id);
    Json(build_session_tool_catalog(
        session_id, &handle, model_id, sample,
    ))
    .into_response()
}

pub(super) async fn handle_get_context_captures<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if let Err(err) = check_auth_with_query(&headers, &uri, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    Json(state.telemetry.context_captures()).into_response()
}

pub(super) async fn handle_get_context_capture_detail<B: AcpBackend>(
    State(state): State<AppState<B>>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if let Err(err) = check_auth_with_query(&headers, &uri, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    let task_id = task_id.trim().to_owned();
    let telemetry = Arc::clone(&state.telemetry);
    let lookup_id = task_id.clone();
    let loaded =
        tokio::task::spawn_blocking(move || telemetry.context_capture_detail(&lookup_id)).await;
    let not_found = || {
        telemetry_error(
            StatusCode::NOT_FOUND,
            "not_found_error",
            format!("no full-context capture for `{task_id}`"),
        )
    };
    match loaded {
        Ok(Ok(Some(detail))) => Json(detail).into_response(),
        Ok(Ok(None)) => not_found(),
        Ok(Err(ContextCaptureIoError::Read { source, .. }))
            if source.kind() == std::io::ErrorKind::NotFound =>
        {
            not_found()
        }
        Ok(Err(err)) => {
            tracing::warn!(error = ?err, "failed to load full-context capture");
            telemetry_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "api_error",
                "the capture file could not be read".to_owned(),
            )
        }
        Err(err) => {
            tracing::warn!(error = ?err, "full-context capture loader task failed");
            telemetry_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "api_error",
                "the capture file could not be read".to_owned(),
            )
        }
    }
}

/// Lists the live conversations kept now and keeps the gateway copying new turns for a while
/// (the dashboard calls it while its live conversation page is open).
pub(super) async fn handle_get_live_conversations<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if !dashboard_origin_ok(&headers, state.config.api_key.is_some()) {
        return forbidden_origin_response();
    }
    if let Err(err) = check_auth_with_query(&headers, &uri, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(state.telemetry.watch_live_conversations()),
    )
        .into_response()
}

/// One kept live conversation; `?history=false` leaves its messages out.
pub(super) async fn handle_get_live_conversation<B: AcpBackend>(
    State(state): State<AppState<B>>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if !dashboard_origin_ok(&headers, state.config.api_key.is_some()) {
        return forbidden_origin_response();
    }
    if let Err(err) = check_auth_with_query(&headers, &uri, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    let with_history = match query_param(&uri, "history") {
        None | Some("true") => true,
        Some("false") => false,
        Some(_) => {
            return telemetry_error(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                "`history` must be `true` or `false`".to_owned(),
            );
        }
    };
    let task_id = task_id.trim();
    match state.telemetry.live_conversation(task_id, with_history) {
        Some(conversation) => {
            ([(header::CACHE_CONTROL, "no-store")], Json(conversation)).into_response()
        }
        None => telemetry_error(
            StatusCode::NOT_FOUND,
            "not_found_error",
            format!("the conversation of `{task_id}` is not kept"),
        ),
    }
}

pub(super) async fn handle_get_usage<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if let Err(err) = check_auth_with_query(&headers, &uri, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    let range = match (query_param(&uri, "from"), query_param(&uri, "to")) {
        (None, None) => None,
        (Some(from), Some(to)) => match (from.parse::<u64>(), to.parse::<u64>()) {
            (Ok(from), Ok(to)) if from < to => Some((from, to)),
            _ => {
                return telemetry_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_request_error",
                    "`from` and `to` must be unix-ms instants with `from` before `to`".to_owned(),
                );
            }
        },
        _ => {
            return telemetry_error(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                "`from` and `to` must be given together".to_owned(),
            );
        }
    };
    Json(state.telemetry.usage_report(range)).into_response()
}

/// Parses `bounds` (`t0,t1,…` in unix ms, commas optionally percent-encoded): two to
/// [`MAX_SERIES_BOUNDS`] strictly ascending instants.
fn parse_series_bounds(raw: &str) -> Result<Vec<u64>, String> {
    let raw = raw.replace("%2C", ",").replace("%2c", ",");
    let mut bounds: Vec<u64> = Vec::new();
    for part in raw.split(',') {
        if bounds.len() >= MAX_SERIES_BOUNDS {
            return Err(format!(
                "`bounds` takes at most {MAX_SERIES_BOUNDS} instants"
            ));
        }
        let Ok(bound) = part.trim().parse::<u64>() else {
            return Err("`bounds` must be comma-separated unix-ms instants".to_owned());
        };
        if bounds.last().is_some_and(|last| *last >= bound) {
            return Err("`bounds` must be strictly ascending".to_owned());
        }
        bounds.push(bound);
    }
    if bounds.len() < 2 {
        return Err("`bounds` needs at least two instants".to_owned());
    }
    Ok(bounds)
}

pub(super) async fn handle_get_usage_series<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if let Err(err) = check_auth_with_query(&headers, &uri, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    match query_param(&uri, "bounds").map(parse_series_bounds) {
        Some(Ok(bounds)) => Json(state.telemetry.usage_series(&bounds)).into_response(),
        Some(Err(message)) => {
            telemetry_error(StatusCode::BAD_REQUEST, "invalid_request_error", message)
        }
        None => telemetry_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "`bounds` is required: comma-separated, ascending unix-ms instants".to_owned(),
        ),
    }
}

pub(super) async fn handle_reset_usage<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if let Err(err) = check_auth_with_query(&headers, &uri, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    let telemetry = Arc::clone(&state.telemetry);
    match tokio::task::spawn_blocking(move || telemetry.reset_usage()).await {
        Ok(summary) => Json(summary).into_response(),
        Err(err) => {
            tracing::warn!(error = ?err, "usage reset task failed");
            telemetry_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "api_error",
                "usage could not be reset".to_owned(),
            )
        }
    }
}

pub(super) async fn handle_get_pricing<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if let Err(err) = check_auth_with_query(&headers, &uri, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    let catalog = state.backend.available_models();
    Json(state.telemetry.pricing_report(&catalog)).into_response()
}

/// `POST /api/telemetry/pricing`: `price: null` restores the default price of `key`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ModelPriceUpdatePayload {
    pub(super) key: String,
    #[serde(default)]
    price: Option<ModelPrice>,
}

pub(super) async fn handle_set_model_price<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Response {
    if let Err(err) = check_auth_with_query(&headers, &uri, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    let parsed: ModelPriceUpdatePayload = match serde_json::from_slice(&body) {
        Ok(p) => p,
        Err(err) => {
            return GatewayError::from(RequestBodyError::from(err)).into_openai_response();
        }
    };
    let key = parsed.key.trim().to_owned();
    if key.is_empty() || key.len() > MAX_PRICING_KEY_BYTES {
        return telemetry_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            format!("`key` must be 1 to {MAX_PRICING_KEY_BYTES} bytes"),
        );
    }
    if let Some(Err(err)) = parsed.price.as_ref().map(ModelPrice::validate) {
        return telemetry_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            err.to_string(),
        );
    }
    let telemetry = Arc::clone(&state.telemetry);
    let price = parsed.price;
    let expected = if let Some(header) = headers.get(header::IF_MATCH) {
        let Some(revision) = header
            .to_str()
            .ok()
            .and_then(|raw| raw.strip_prefix("\"v"))
            .and_then(|value| value.strip_suffix('"'))
            .and_then(|value| value.parse::<u64>().ok())
        else {
            return telemetry_error(
                StatusCode::PRECONDITION_FAILED,
                "invalid_revision",
                "Expected a price book revision".to_owned(),
            );
        };
        Some(revision)
    } else {
        None
    };
    let outcome =
        tokio::task::spawn_blocking(move || telemetry.set_custom_price(&key, price, expected))
            .await;
    match outcome {
        Ok(None) => telemetry_error(
            StatusCode::PRECONDITION_FAILED,
            "stale_revision",
            "Price book changed during review".to_owned(),
        ),
        Ok(Some(PriceUpdate::Changed | PriceUpdate::Unchanged)) => {
            let catalog = state.backend.available_models();
            Json(state.telemetry.pricing_report(&catalog)).into_response()
        }
        Ok(Some(PriceUpdate::Full)) => telemetry_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "too many custom prices; remove one before adding another".to_owned(),
        ),
        Err(err) => {
            tracing::warn!(error = ?err, "model price update task failed");
            telemetry_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "api_error",
                "price could not be saved".to_owned(),
            )
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ContextCaptureUpdatePayload {
    #[serde(default)]
    pub(super) enabled: Option<bool>,
    #[serde(default)]
    capture_failures: Option<bool>,
    #[serde(default)]
    max_records: Option<usize>,
    #[serde(default)]
    max_total_mib: Option<usize>,
}

pub(super) async fn handle_set_context_capture<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Response {
    if let Err(err) = check_auth_with_query(&headers, &uri, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    let parsed: ContextCaptureUpdatePayload = match serde_json::from_slice(&body) {
        Ok(p) => p,
        Err(err) => {
            return GatewayError::from(RequestBodyError::from(err)).into_openai_response();
        }
    };
    let max_records = match parsed.max_records.map(ContextCaptureRecordLimit::try_new) {
        None => None,
        Some(Ok(limit)) => Some(limit),
        Some(Err(err)) => {
            return telemetry_error(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                err.to_string(),
            );
        }
    };
    let max_disk = match parsed.max_total_mib.map(ContextCaptureDiskMib::try_new) {
        None => None,
        Some(Ok(quota)) => Some(quota),
        Some(Err(err)) => {
            return telemetry_error(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                err.to_string(),
            );
        }
    };
    let telemetry = Arc::clone(&state.telemetry);
    let updated = tokio::task::spawn_blocking(move || {
        telemetry.update_context_capture(ContextCaptureUpdate {
            enabled: parsed.enabled,
            capture_failures: parsed.capture_failures,
            max_records,
            max_disk,
        })
    })
    .await;
    match updated {
        Ok(Ok(summary)) => Json(summary).into_response(),
        Ok(Err(err)) => settings_not_saved(&err),
        Err(err) => {
            tracing::warn!(error = ?err, "full-context capture settings task failed");
            telemetry_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "api_error",
                "capture settings could not be applied".to_owned(),
            )
        }
    }
}

pub(super) async fn handle_clear_context_captures<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if let Err(err) = check_auth_with_query(&headers, &uri, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    let telemetry = Arc::clone(&state.telemetry);
    match tokio::task::spawn_blocking(move || telemetry.clear_context_captures()).await {
        Ok(summary) => Json(summary).into_response(),
        Err(err) => {
            tracing::warn!(error = ?err, "full-context capture clear task failed");
            telemetry_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "api_error",
                "captures could not be cleared".to_owned(),
            )
        }
    }
}
