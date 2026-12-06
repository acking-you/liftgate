//! The routing API: `/api/routing`, `/api/routes`, `/api/changesets`, `/api/sessions`,
//! `/api/traces`, `/api/instances` and `/api/harnesses`. Reads need the gateway key when it has
//! one; writes also keep the dashboard's same-origin guard. Rules change only through a
//! changeset's `commit`; clearing a cooldown and ending a session act at once.
#![expect(
    clippy::result_large_err,
    reason = "the helpers' error is the finished HTTP response, returned unchanged"
)]

use liftgate_route_graph::{Fragment, NodeId, Op, RouteId, TraceStatus};
use liftgate_routing::{
    Author, AuthorKind, CommitOptions, Cooldown, FragmentError, ManageError, RoutingSettings,
    SaveAs, SavedFragment, Scope, SessionFilter, SessionId, SimulateInput, TraceFilter,
};
use liftgate_types::provider::ProviderId;
use serde::Serialize;

use super::*;
use crate::provider_runtime::{GatewayDirectory, LaunchScope, LiveCatalogs};

/// The launch scope the caller names (`x-liftgate-launch`).
fn launch_of(headers: &HeaderMap) -> Option<LaunchScope> {
    headers
        .get(crate::provider_runtime::HEADER_LAUNCH)
        .and_then(|v| v.to_str().ok())
        .and_then(LaunchScope::parse)
}

/// The caller's own session: the most recently active one of its launch.
fn own_session<B: AcpBackend>(state: &AppState<B>, headers: &HeaderMap) -> Option<SessionId> {
    let launch = launch_of(headers)?;
    state
        .telemetry
        .provider_registry()
        .routing()
        .launch_sessions(&launch.launch, unix_timestamp_ms())
        .into_iter()
        .next()
        .map(|s| s.id)
}

/// Who makes a change: `X-Liftgate-Client`, and for an agent the session it runs in.
fn author<B: AcpBackend>(state: &AppState<B>, headers: &HeaderMap) -> Author {
    let kind = AuthorKind::from_client(
        headers
            .get("x-liftgate-client")
            .and_then(|v| v.to_str().ok()),
    );
    let session = (kind == AuthorKind::Agent)
        .then(|| own_session(state, headers))
        .flatten()
        .map(|id| id.to_string());
    Author { kind, session }
}

/// A session named in a request: `ses_...`, or `self` (the caller's own, by its launch).
fn resolve_session<B: AcpBackend>(
    state: &AppState<B>,
    headers: &HeaderMap,
    raw: &str,
) -> Result<SessionId, Response> {
    if raw.trim() != "self" {
        return session_id(raw);
    }
    if launch_of(headers).is_none() {
        return Err(missing_launch());
    }
    own_session(state, headers).ok_or_else(|| not_found("a session of this launch".to_owned()))
}

fn missing_launch() -> Response {
    error_response(
        StatusCode::BAD_REQUEST,
        "invalid_request_error",
        "missing_launch",
        "`self` needs x-liftgate-launch: $LIFTGATE_LAUNCH_ID (a launcher sets it for the harness it starts)".to_owned(),
        None,
    )
}

/// `"config"` or `{"session": "<ses_... or self>"}`.
fn parse_scope<B: AcpBackend>(
    state: &AppState<B>,
    headers: &HeaderMap,
    raw: &Value,
) -> Result<Scope, Response> {
    match raw {
        Value::String(s) if s == "config" => Ok(Scope::Config),
        Value::Object(map) => match map.get("session").and_then(Value::as_str) {
            Some(session) => resolve_session(state, headers, session).map(Scope::Session),
            None => Err(bad_scope()),
        },
        _ => Err(bad_scope()),
    }
}

fn bad_scope() -> Response {
    error_response(
        StatusCode::BAD_REQUEST,
        "invalid_request_error",
        "invalid_scope",
        "scope is \"config\" or {\"session\": \"<ses_... or self>\"}".to_owned(),
        None,
    )
}

pub(super) fn error_response(
    status: StatusCode,
    kind: &str,
    code: &str,
    message: String,
    extra: Option<(&str, Value)>,
) -> Response {
    let mut error = json!({ "type": kind, "code": code, "message": message });
    if let (Some((key, value)), Some(map)) = (extra, error.as_object_mut()) {
        map.insert(key.to_owned(), value);
    }
    (status, Json(json!({ "error": error }))).into_response()
}

fn not_found(what: String) -> Response {
    error_response(
        StatusCode::NOT_FOUND,
        "not_found_error",
        "not_found",
        format!("{what} not found"),
        None,
    )
}

fn manage_error_response(err: ManageError) -> Response {
    let message = err.to_string();
    match err {
        ManageError::UnknownChangeset(_)
        | ManageError::UnknownSession(_)
        | ManageError::UnknownRoute(_)
        | ManageError::UnknownRevision { .. }
        | ManageError::UnknownNode(_)
        | ManageError::UnknownFragment(_) => error_response(
            StatusCode::NOT_FOUND,
            "not_found_error",
            "not_found",
            message,
            None,
        ),
        ManageError::TooManyChangesets => error_response(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limit_error",
            "too_many_changesets",
            message,
            None,
        ),
        ManageError::TooManyOps => error_response(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "too_many_edits",
            message,
            None,
        ),
        ManageError::Op { index, source } => error_response(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "edit_refused",
            message,
            Some((
                "index",
                json!({ "index": index, "detail": source.to_string() }),
            )),
        ),
        ManageError::Invalid(report) => error_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_request_error",
            "invalid_draft",
            message,
            Some(("report", json!(report))),
        ),
        ManageError::Conflict(conflict) => error_response(
            StatusCode::CONFLICT,
            "invalid_request_error",
            "conflict",
            message,
            Some(("conflict", json!(conflict))),
        ),
        ManageError::Rebase { index, source } => error_response(
            StatusCode::CONFLICT,
            "invalid_request_error",
            "rebase_failed",
            message,
            Some((
                "index",
                json!({ "index": index, "detail": source.to_string() }),
            )),
        ),
        ManageError::StoreUnavailable(_) => error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "api_error",
            "routing_store_unavailable",
            message,
            None,
        ),
        ManageError::Store(source) => {
            tracing::warn!(error = ?source, "routing store write failed");
            error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "api_error",
                "routing_store_error",
                "the routing configuration could not be written".to_owned(),
                None,
            )
        }
        ManageError::VersionMismatch { expected, actual } => error_response(
            StatusCode::PRECONDITION_FAILED,
            "invalid_request_error",
            "precondition_failed",
            message,
            Some(("version", json!({ "expected": expected, "actual": actual }))),
        ),
        ManageError::Fragment(source) => error_response(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            if matches!(source, liftgate_routing::FragmentError::LibraryFull) {
                "fragment_library_full"
            } else {
                "invalid_fragment"
            },
            message,
            None,
        ),
        ManageError::PersonOnly => error_response(
            StatusCode::FORBIDDEN,
            "permission_error",
            "person_only",
            message,
            None,
        ),
        ManageError::NothingToUndo | ManageError::NothingToRedo | ManageError::NotASessionDraft => {
            error_response(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                "not_applicable",
                message,
                None,
            )
        }
    }
}

/// Runs a routing change on the blocking pool: commits and drafts write files.
async fn manage<B, T, F>(state: &AppState<B>, f: F) -> Result<T, Response>
where
    B: AcpBackend,
    T: Send + 'static,
    F: FnOnce(&liftgate_routing::Routing, &GatewayDirectory<'_>) -> Result<T, ManageError>
        + Send
        + 'static,
{
    let registry = state.telemetry.provider_registry();
    let agy = Arc::clone(&state.agy_backends);
    let telemetry = Arc::clone(&state.telemetry);
    match tokio::task::spawn_blocking(move || {
        let live: &dyn LiveCatalogs = &*agy;
        let dir = GatewayDirectory::new(&registry, Some(live), Some(&telemetry))
            .with_quota(registry.quota_cache());
        registry.routing().instances_changed(&dir);
        f(registry.routing(), &dir)
    })
    .await
    {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(err)) => Err(manage_error_response(err)),
        Err(_) => Err(StatusCode::INTERNAL_SERVER_ERROR.into_response()),
    }
}

/// Auth for every read; also the same-origin guard for writes.
pub(super) fn guard<B: AcpBackend>(
    state: &AppState<B>,
    headers: &HeaderMap,
    write: bool,
) -> Result<(), Response> {
    if write && !dashboard_origin_ok(headers, state.config.api_key.is_some()) {
        return Err(forbidden_origin_response());
    }
    check_auth(headers, state.config.api_key.as_deref()).map_err(|err| err.into_openai_response())
}

fn precondition_failed(detail: &str) -> Response {
    error_response(
        StatusCode::PRECONDITION_FAILED,
        "invalid_request_error",
        "precondition_failed",
        detail.to_owned(),
        None,
    )
}

/// A graph's `ETag`: its revision.
fn graph_tag(revision: u64) -> String {
    format!("\"r{revision}\"")
}

/// A draft's `ETag`: its version.
fn draft_tag(version: u64) -> String {
    format!("\"v{version}\"")
}

fn with_etag(mut resp: Response, tag: &str) -> Response {
    if let Ok(value) = axum::http::HeaderValue::from_str(tag) {
        resp.headers_mut().insert(axum::http::header::ETAG, value);
    }
    resp
}

/// `body` with its `ETag`, or `304 Not Modified` when `If-None-Match` names it.
fn tagged<T: Serialize>(headers: &HeaderMap, tag: &str, body: &T) -> Response {
    let current = headers
        .get(axum::http::header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|list| {
            list.split(',')
                .map(|t| t.trim().trim_start_matches("W/"))
                .any(|t| t == "*" || t == tag)
        });
    if current {
        return with_etag(StatusCode::NOT_MODIFIED.into_response(), tag);
    }
    with_etag(Json(body).into_response(), tag)
}

/// The draft version `If-Match` names (`"v3"`, from the draft's `ETag`); `None` without one or
/// for `*`.
fn if_match_version(headers: &HeaderMap) -> Result<Option<u64>, Response> {
    let Some(raw) = headers.get(axum::http::header::IF_MATCH) else {
        return Ok(None);
    };
    let text = raw
        .to_str()
        .map_err(|_| precondition_failed("If-Match is not text"))?
        .trim();
    if text == "*" {
        return Ok(None);
    }
    text.trim_start_matches("W/")
        .trim_matches('"')
        .strip_prefix('v')
        .and_then(|n| n.parse::<u64>().ok())
        .map(Some)
        .ok_or_else(|| {
            precondition_failed(
                "If-Match names a draft version: \"v<version>\", as its ETag gives it",
            )
        })
}

fn route_id(raw: &str) -> Result<RouteId, Response> {
    RouteId::try_new(RouteId::strip_prefix(raw).unwrap_or(raw))
        .map_err(|_| invalid_id_response("route"))
}

fn session_id(raw: &str) -> Result<SessionId, Response> {
    SessionId::parse(raw).ok_or_else(|| invalid_id_response("session"))
}

/// The whole routing picture.
pub(super) async fn handle_routing_overview<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = guard(&state, &headers, false) {
        return resp;
    }
    Json(
        state
            .telemetry
            .provider_registry()
            .routing()
            .overview(unix_timestamp_ms()),
    )
    .into_response()
}

pub(super) async fn handle_routing_history<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = guard(&state, &headers, false) {
        return resp;
    }
    Json(state.telemetry.provider_registry().routing().history()).into_response()
}

pub(super) async fn handle_list_routes<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = guard(&state, &headers, false) {
        return resp;
    }
    Json(
        state
            .telemetry
            .provider_registry()
            .routing()
            .graphs(unix_timestamp_ms()),
    )
    .into_response()
}

pub(super) async fn handle_get_route<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Response {
    if let Err(resp) = guard(&state, &headers, false) {
        return resp;
    }
    let id = match route_id(&raw) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    match state.telemetry.provider_registry().routing().graph(&id) {
        Some(graph) => tagged(&headers, &graph_tag(graph.revision), &graph),
        None => not_found(format!("route {id}")),
    }
}

pub(super) async fn handle_route_catalog<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Response {
    if let Err(resp) = guard(&state, &headers, false) {
        return resp;
    }
    let id = match route_id(&raw) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    match state.with_directory(|registry, dir| registry.routing().catalog(&id, dir)) {
        Some(catalog) => Json(catalog).into_response(),
        None => not_found(format!("route {id}")),
    }
}

pub(super) async fn handle_route_revisions<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Response {
    if let Err(resp) = guard(&state, &headers, false) {
        return resp;
    }
    let id = match route_id(&raw) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    match manage(&state, move |routing, _| {
        routing.revisions(&id).map_err(ManageError::from)
    })
    .await
    {
        Ok(revisions) => Json(json!({ "revisions": revisions })).into_response(),
        Err(resp) => resp,
    }
}

pub(super) async fn handle_route_revision<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    Path((raw, revision)): Path<(String, u64)>,
) -> Response {
    if let Err(resp) = guard(&state, &headers, false) {
        return resp;
    }
    let id = match route_id(&raw) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    let lookup = id.clone();
    match manage(&state, move |routing, _| {
        routing
            .revision_graph(&lookup, revision)
            .map_err(ManageError::from)
    })
    .await
    {
        Ok(Some(graph)) => tagged(&headers, &graph_tag(graph.revision), &graph),
        Ok(None) => not_found(format!("revision {revision} of route {id}")),
        Err(resp) => resp,
    }
}

#[derive(Deserialize)]
struct OpenBody {
    #[serde(default = "config_scope")]
    scope: Value,
    /// Opens the draft on a kept revision of a graph: a rollback.
    #[serde(default)]
    from: Option<FromRevision>,
}

#[derive(Deserialize)]
struct FromRevision {
    route: String,
    revision: u64,
}

fn config_scope() -> Value {
    json!("config")
}

pub(super) async fn handle_open_changeset<B: AcpBackend>(
    State(state): State<AppState<B>>,
    http_req: Request,
) -> Response {
    if !dashboard_origin_ok(http_req.headers(), state.config.api_key.is_some()) {
        return forbidden_origin_response();
    }
    let headers = http_req.headers().clone();
    let author = author(&state, &headers);
    let body: OpenBody = match read_authenticated_json_body(&state, http_req).await {
        Ok(body) => body,
        Err(err) => return err.into_openai_response(),
    };
    let scope = match parse_scope(&state, &headers, &body.scope) {
        Ok(scope) => scope,
        Err(resp) => return resp,
    };
    let from = match body.from {
        Some(_) if scope != Scope::Config => return bad_scope(),
        Some(from) => match route_id(&from.route) {
            Ok(route) => Some((route, from.revision)),
            Err(resp) => return resp,
        },
        None => None,
    };
    match manage(&state, move |routing, dir| match from {
        Some((route, revision)) => {
            routing.open_at_revision(&route, revision, author, unix_timestamp_ms(), dir)
        }
        None => routing.open_changeset(scope, author, unix_timestamp_ms()),
    })
    .await
    {
        Ok(view) => {
            state.telemetry.notify_change();
            let tag = draft_tag(view.summary.version);
            with_etag((StatusCode::CREATED, Json(view)).into_response(), &tag)
        }
        Err(resp) => resp,
    }
}

pub(super) async fn handle_list_changesets<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = guard(&state, &headers, false) {
        return resp;
    }
    Json(state.telemetry.provider_registry().routing().changesets()).into_response()
}

pub(super) async fn handle_get_changeset<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(resp) = guard(&state, &headers, false) {
        return resp;
    }
    match state.telemetry.provider_registry().routing().changeset(&id) {
        Ok(view) => tagged(&headers, &draft_tag(view.summary.version), &view),
        Err(err) => manage_error_response(err),
    }
}

pub(super) async fn handle_discard_changeset<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(resp) = guard(&state, &headers, true) {
        return resp;
    }
    match manage(&state, move |routing, _| routing.discard(&id)).await {
        Ok(()) => {
            state.telemetry.notify_change();
            StatusCode::NO_CONTENT.into_response()
        }
        Err(resp) => resp,
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum OpsBody {
    List(Vec<Op>),
    Object { ops: Vec<Op> },
}

pub(super) async fn handle_changeset_ops<B: AcpBackend>(
    State(state): State<AppState<B>>,
    Path(id): Path<String>,
    http_req: Request,
) -> Response {
    if !dashboard_origin_ok(http_req.headers(), state.config.api_key.is_some()) {
        return forbidden_origin_response();
    }
    let expected = match if_match_version(http_req.headers()) {
        Ok(expected) => expected,
        Err(resp) => return resp,
    };
    let body: OpsBody = match read_authenticated_json_body(&state, http_req).await {
        Ok(body) => body,
        Err(err) => return err.into_openai_response(),
    };
    let ops = match body {
        OpsBody::List(ops) | OpsBody::Object { ops } => ops,
    };
    match manage(&state, move |routing, dir| {
        routing.apply_expecting(&id, &ops, expected, unix_timestamp_ms(), dir)
    })
    .await
    {
        Ok(view) => {
            state.telemetry.notify_change();
            let tag = draft_tag(view.summary.version);
            with_etag(Json(view).into_response(), &tag)
        }
        Err(resp) => resp,
    }
}

pub(super) async fn handle_changeset_undo<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    step_back(&state, &headers, id, true).await
}

pub(super) async fn handle_changeset_redo<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    step_back(&state, &headers, id, false).await
}

/// Undo (`undo`) or redo, honouring `If-Match`.
async fn step_back<B: AcpBackend>(
    state: &AppState<B>,
    headers: &HeaderMap,
    id: String,
    undo: bool,
) -> Response {
    if let Err(resp) = guard(state, headers, true) {
        return resp;
    }
    let expected = match if_match_version(headers) {
        Ok(expected) => expected,
        Err(resp) => return resp,
    };
    match manage(state, move |routing, dir| {
        routing.step_back(&id, undo, expected, unix_timestamp_ms(), dir)
    })
    .await
    {
        Ok(view) => {
            state.telemetry.notify_change();
            let tag = draft_tag(view.summary.version);
            with_etag(Json(view).into_response(), &tag)
        }
        Err(resp) => resp,
    }
}

pub(super) async fn handle_changeset_diff<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(resp) = guard(&state, &headers, false) {
        return resp;
    }
    match state.telemetry.provider_registry().routing().diff(&id) {
        Ok(diff) => Json(diff).into_response(),
        Err(err) => manage_error_response(err),
    }
}

pub(super) async fn handle_changeset_validate<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(resp) = guard(&state, &headers, false) {
        return resp;
    }
    match manage(&state, move |routing, dir| routing.validate(&id, dir)).await {
        Ok(report) => Json(report).into_response(),
        Err(resp) => resp,
    }
}

pub(super) async fn handle_changeset_simulate<B: AcpBackend>(
    State(state): State<AppState<B>>,
    Path(id): Path<String>,
    http_req: Request,
) -> Response {
    let headers = http_req.headers().clone();
    let mut raw: Value = match read_authenticated_json_body(&state, http_req).await {
        Ok(raw) => raw,
        Err(err) => return err.into_openai_response(),
    };
    if raw.get("session").and_then(Value::as_str) == Some("self") {
        match resolve_session(&state, &headers, "self") {
            Ok(id) => {
                if let Some(map) = raw.as_object_mut() {
                    map.insert("session".to_owned(), json!(id));
                }
            }
            Err(resp) => return resp,
        }
    }
    let input: SimulateInput = match serde_json::from_value(raw) {
        Ok(input) => input,
        Err(source) => {
            return GatewayError::from(RequestBodyError::from(source)).into_openai_response();
        }
    };
    match manage(&state, move |routing, dir| {
        routing.simulate(&id, &input, dir, unix_timestamp_ms())
    })
    .await
    {
        Ok(trace) => Json(trace).into_response(),
        Err(resp) => resp,
    }
}

pub(super) async fn handle_changeset_commit<B: AcpBackend>(
    State(state): State<AppState<B>>,
    Path(id): Path<String>,
    http_req: Request,
) -> Response {
    if !dashboard_origin_ok(http_req.headers(), state.config.api_key.is_some()) {
        return forbidden_origin_response();
    }
    let author = author(&state, http_req.headers());
    let expected = match if_match_version(http_req.headers()) {
        Ok(expected) => expected,
        Err(resp) => return resp,
    };
    let raw = match read_authenticated_body(&state, http_req).await {
        Ok(raw) => raw,
        Err(err) => return err.into_openai_response(),
    };
    let mut opts: CommitOptions = if raw.iter().all(u8::is_ascii_whitespace) {
        CommitOptions::default()
    } else {
        match serde_json::from_slice(&raw) {
            Ok(opts) => opts,
            Err(source) => {
                return GatewayError::from(RequestBodyError::from(source)).into_openai_response();
            }
        }
    };
    opts.expect_version = opts.expect_version.or(expected);
    match manage(&state, move |routing, dir| {
        routing.commit(&id, &opts, author, unix_timestamp_ms(), dir)
    })
    .await
    {
        Ok(outcome) => {
            state.telemetry.notify_change();
            // An agent's commit that waits for review is accepted, not done.
            let status = if outcome.awaiting_review {
                StatusCode::ACCEPTED
            } else {
                StatusCode::OK
            };
            (status, Json(outcome)).into_response()
        }
        Err(resp) => resp,
    }
}

pub(super) async fn handle_changeset_save_as<B: AcpBackend>(
    State(state): State<AppState<B>>,
    Path(id): Path<String>,
    http_req: Request,
) -> Response {
    if !dashboard_origin_ok(http_req.headers(), state.config.api_key.is_some()) {
        return forbidden_origin_response();
    }
    let author = author(&state, http_req.headers());
    let save: SaveAs = match read_authenticated_json_body(&state, http_req).await {
        Ok(save) => save,
        Err(err) => return err.into_openai_response(),
    };
    match manage(&state, move |routing, dir| {
        routing.save_as(&id, &save, author, unix_timestamp_ms(), dir)
    })
    .await
    {
        Ok(outcome) => {
            state.telemetry.notify_change();
            let status = if outcome.awaiting_review {
                StatusCode::ACCEPTED
            } else {
                StatusCode::OK
            };
            (status, Json(outcome)).into_response()
        }
        Err(resp) => resp,
    }
}

fn session_filter(uri: &Uri) -> SessionFilter {
    SessionFilter {
        harness: query_param(uri, "harness").map(str::to_owned),
        route: query_param(uri, "route").map(str::to_owned),
        instance: query_param(uri, "instance").and_then(|v| ProviderId::try_new(v).ok()),
        active: query_param(uri, "active").map(|v| v == "true" || v == "1"),
        launch: query_param(uri, "launch").map(str::to_owned),
        limit: query_param(uri, "limit").and_then(|v| v.parse().ok()),
    }
}

fn trace_filter(uri: &Uri) -> TraceFilter {
    TraceFilter {
        session: query_param(uri, "session").map(str::to_owned),
        route: query_param(uri, "route").map(str::to_owned),
        instance: query_param(uri, "instance").and_then(|v| ProviderId::try_new(v).ok()),
        status: query_param(uri, "status")
            .and_then(|v| serde_json::from_value::<TraceStatus>(json!(v)).ok()),
        before_ms: query_param(uri, "before_ms").and_then(|v| v.parse().ok()),
        limit: query_param(uri, "limit").and_then(|v| v.parse().ok()),
    }
}

pub(super) async fn handle_list_sessions<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if let Err(resp) = guard(&state, &headers, false) {
        return resp;
    }
    let filter = session_filter(&uri);
    Json(
        state
            .telemetry
            .provider_registry()
            .routing()
            .session_views(&filter, unix_timestamp_ms()),
    )
    .into_response()
}

/// The caller's own sessions: those of the launch `x-liftgate-launch` names, the most recently
/// active (the one making this call) first.
pub(super) async fn handle_session_self<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = guard(&state, &headers, false) {
        return resp;
    }
    let Some(scope) = launch_of(&headers) else {
        return missing_launch();
    };
    let sessions = state
        .telemetry
        .provider_registry()
        .routing()
        .launch_sessions(&scope.launch, unix_timestamp_ms());
    Json(json!({
        "launch": scope.launch,
        "session": sessions.first(),
        "sessions": sessions,
    }))
    .into_response()
}

pub(super) async fn handle_get_session<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Response {
    if let Err(resp) = guard(&state, &headers, false) {
        return resp;
    }
    let id = match resolve_session(&state, &headers, &raw) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    match state
        .telemetry
        .provider_registry()
        .routing()
        .session_view(&id, unix_timestamp_ms())
    {
        Some(view) => Json(view).into_response(),
        None => not_found(format!("session {id}")),
    }
}

pub(super) async fn handle_session_traces<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
    Path(raw): Path<String>,
) -> Response {
    if let Err(resp) = guard(&state, &headers, false) {
        return resp;
    }
    let id = match resolve_session(&state, &headers, &raw) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    let filter = TraceFilter {
        session: Some(id.to_string()),
        ..trace_filter(&uri)
    };
    Json(
        state
            .telemetry
            .provider_registry()
            .routing()
            .traces(&filter),
    )
    .into_response()
}

pub(super) async fn handle_end_session<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Response {
    if let Err(resp) = guard(&state, &headers, true) {
        return resp;
    }
    let id = match resolve_session(&state, &headers, &raw) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    let ended = state
        .telemetry
        .provider_registry()
        .routing()
        .end_session(&id);
    if ended {
        state.telemetry.notify_change();
    }
    Json(json!({ "ended": ended })).into_response()
}

pub(super) async fn handle_list_traces<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if let Err(resp) = guard(&state, &headers, false) {
        return resp;
    }
    let filter = trace_filter(&uri);
    Json(
        state
            .telemetry
            .provider_registry()
            .routing()
            .traces(&filter),
    )
    .into_response()
}

pub(super) async fn handle_get_trace<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(resp) = guard(&state, &headers, false) {
        return resp;
    }
    match state.telemetry.provider_registry().routing().trace(&id) {
        Some(trace) => Json(trace).into_response(),
        None => not_found(format!("trace {id}")),
    }
}

/// Every trace as it is kept, as server-sent `trace` events.
pub(super) async fn handle_trace_stream<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if let Err(err) = check_auth_with_query(&headers, &uri, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    let cap = state.config.limits.channel_capacity().get();
    let (sse_tx, sse_rx) = mpsc::channel::<Result<Bytes, Infallible>>(cap);
    let mut traces = state.telemetry.provider_registry().subscribe_traces();
    let mut shutdown_rx = state.telemetry.subscribe_shutdown();
    if *shutdown_rx.borrow() {
        return sse_body_response(sse_rx);
    }
    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                () = sse_tx.closed() => return,
                () = wait_shutdown_signal(&mut shutdown_rx) => return,
                next = traces.recv() => match next {
                    Ok(trace) => {
                        if !send_sse_frame(&sse_tx, "trace", trace.as_ref()).await {
                            return;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                },
            }
        }
    });
    sse_body_response(sse_rx)
}

/// An instance as routing sees it.
#[derive(Serialize)]
struct InstanceView {
    id: ProviderId,
    display_name: String,
    driver: ProviderDriverKind,
    ready: bool,
    /// Automatic pools (the default graph) take it in.
    automatic: bool,
    enabled: bool,
    stateful: bool,
    models: usize,
    in_flight: u32,
    cooldowns: Vec<Cooldown>,
}

pub(super) async fn handle_list_instances<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
) -> Response {
    use liftgate_route_graph::InstanceDirectory as _;

    if let Err(resp) = guard(&state, &headers, false) {
        return resp;
    }
    let now = unix_timestamp_ms();
    let views: Vec<InstanceView> = state.with_directory(|registry, dir| {
        let cooldowns = registry.routing().cooldowns(now);
        let automatic = dir.automatic();
        registry
            .instance_ids()
            .into_iter()
            .filter_map(|id| {
                let profile = registry.profile(&id)?;
                Some(InstanceView {
                    display_name: profile.display_name.clone(),
                    driver: profile.driver,
                    ready: dir.ready(&id),
                    automatic: automatic.contains(&id),
                    enabled: profile.enabled,
                    stateful: dir.stateful(&id),
                    models: dir.models(&id).len(),
                    in_flight: dir.in_flight(&id),
                    cooldowns: cooldowns
                        .iter()
                        .filter(|c| c.instance == id)
                        .cloned()
                        .collect(),
                    id,
                })
            })
            .collect()
    });
    Json(views).into_response()
}

pub(super) async fn handle_clear_cooldowns<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
    Path(raw): Path<String>,
) -> Response {
    if let Err(resp) = guard(&state, &headers, true) {
        return resp;
    }
    let Ok(id) = ProviderId::try_new(&raw) else {
        return invalid_provider_id_response();
    };
    let cleared = state
        .telemetry
        .provider_registry()
        .routing()
        .clear_cooldowns(&id, query_param(&uri, "model"), unix_timestamp_ms());
    if cleared {
        state.telemetry.notify_change();
    }
    Json(json!({ "cleared": cleared })).into_response()
}

pub(super) async fn handle_list_harnesses<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = guard(&state, &headers, false) {
        return resp;
    }
    Json(
        state
            .telemetry
            .provider_registry()
            .routing()
            .harnesses(unix_timestamp_ms()),
    )
    .into_response()
}

/// How a graph changed between two kept revisions (`?from=&to=`; `to` defaults to the one in
/// effect).
pub(super) async fn handle_route_diff<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
    Path(raw): Path<String>,
) -> Response {
    if let Err(resp) = guard(&state, &headers, false) {
        return resp;
    }
    let id = match route_id(&raw) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    let Some(from) = query_param(&uri, "from").and_then(|v| v.parse::<u64>().ok()) else {
        return error_response(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "missing_revision",
            "`from` names the revision to compare (`?from=12&to=14`)".to_owned(),
            None,
        );
    };
    let to = query_param(&uri, "to").and_then(|v| v.parse::<u64>().ok());
    match manage(&state, move |routing, _| {
        routing.revision_diff(&id, from, to)
    })
    .await
    {
        Ok(diff) => Json(diff).into_response(),
        Err(resp) => resp,
    }
}

const DAY_MS: u64 = 24 * 60 * 60 * 1_000;

/// Failed attempts in recent traces by error class and instance (`?route=&window_ms=`, a day by
/// default): how often a condition would have been met.
pub(super) async fn handle_trace_stats<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if let Err(resp) = guard(&state, &headers, false) {
        return resp;
    }
    let window = query_param(&uri, "window_ms")
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(DAY_MS)
        .min(30 * DAY_MS);
    let since = unix_timestamp_ms().saturating_sub(window);
    Json(
        state
            .telemetry
            .provider_registry()
            .routing()
            .failure_stats(query_param(&uri, "route"), since),
    )
    .into_response()
}

pub(super) async fn handle_routing_settings<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = guard(&state, &headers, false) {
        return resp;
    }
    Json(state.telemetry.provider_registry().routing().settings()).into_response()
}

/// Changes how routing changes are made. A person only: an agent cannot turn its own review off.
pub(super) async fn handle_set_routing_settings<B: AcpBackend>(
    State(state): State<AppState<B>>,
    http_req: Request,
) -> Response {
    if !dashboard_origin_ok(http_req.headers(), state.config.api_key.is_some()) {
        return forbidden_origin_response();
    }
    let author = author(&state, http_req.headers());
    let settings: RoutingSettings = match read_authenticated_json_body(&state, http_req).await {
        Ok(settings) => settings,
        Err(err) => return err.into_openai_response(),
    };
    match manage(&state, move |routing, _| {
        routing.set_settings(settings, &author, unix_timestamp_ms())
    })
    .await
    {
        Ok(settings) => {
            state.telemetry.notify_change();
            Json(settings).into_response()
        }
        Err(resp) => resp,
    }
}

/// Commits, drafts, settings and fragments as they change, as server-sent `routing` events.
pub(super) async fn handle_routing_events<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if let Err(err) = check_auth_with_query(&headers, &uri, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    let cap = state.config.limits.channel_capacity().get();
    let (sse_tx, sse_rx) = mpsc::channel::<Result<Bytes, Infallible>>(cap);
    let mut events = state
        .telemetry
        .provider_registry()
        .subscribe_routing_events();
    let mut shutdown_rx = state.telemetry.subscribe_shutdown();
    if *shutdown_rx.borrow() {
        return sse_body_response(sse_rx);
    }
    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                () = sse_tx.closed() => return,
                () = wait_shutdown_signal(&mut shutdown_rx) => return,
                next = events.recv() => match next {
                    Ok(event) => {
                        if !send_sse_frame(&sse_tx, "routing", event.as_ref()).await {
                            return;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                },
            }
        }
    });
    sse_body_response(sse_rx)
}

pub(super) async fn handle_list_fragments<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = guard(&state, &headers, false) {
        return resp;
    }
    Json(state.telemetry.provider_registry().routing().fragments()).into_response()
}

pub(super) async fn handle_get_fragment<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> Response {
    if let Err(resp) = guard(&state, &headers, false) {
        return resp;
    }
    match state
        .telemetry
        .provider_registry()
        .routing()
        .fragment(&name)
    {
        Some(saved) => Json(saved).into_response(),
        None => not_found(format!("fragment {name}")),
    }
}

#[derive(Deserialize)]
struct FragmentBody {
    #[serde(default)]
    description: String,
    #[serde(default)]
    fragment: Option<Fragment>,
    /// Or copies of these nodes of a graph in effect.
    #[serde(default)]
    from: Option<FragmentSource>,
}

#[derive(Deserialize)]
struct FragmentSource {
    route: String,
    nodes: Vec<NodeId>,
}

/// Saves a fragment in the library under `name` (replacing one of that name).
pub(super) async fn handle_put_fragment<B: AcpBackend>(
    State(state): State<AppState<B>>,
    Path(name): Path<String>,
    http_req: Request,
) -> Response {
    if !dashboard_origin_ok(http_req.headers(), state.config.api_key.is_some()) {
        return forbidden_origin_response();
    }
    let author = author(&state, http_req.headers());
    let body: FragmentBody = match read_authenticated_json_body(&state, http_req).await {
        Ok(body) => body,
        Err(err) => return err.into_openai_response(),
    };
    let source = match body.from {
        Some(source) => match route_id(&source.route) {
            Ok(route) => Some((route, source.nodes)),
            Err(resp) => return resp,
        },
        None => None,
    };
    let description = body.description;
    let given = body.fragment;
    match manage(&state, move |routing, _| {
        let fragment = match (given, source) {
            (Some(fragment), _) => fragment,
            (None, Some((route, nodes))) => routing.fragment_from(&route, &nodes)?,
            (None, None) => return Err(ManageError::Fragment(FragmentError::Empty)),
        };
        routing.save_fragment(
            SavedFragment {
                name,
                description,
                fragment,
                saved_ms: 0,
                author,
                extra: std::collections::BTreeMap::new(),
            },
            unix_timestamp_ms(),
        )
    })
    .await
    {
        Ok(saved) => {
            state.telemetry.notify_change();
            Json(saved).into_response()
        }
        Err(resp) => resp,
    }
}

pub(super) async fn handle_delete_fragment<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> Response {
    if let Err(resp) = guard(&state, &headers, true) {
        return resp;
    }
    match manage(&state, move |routing, _| {
        routing.delete_fragment(&name, unix_timestamp_ms())
    })
    .await
    {
        Ok(deleted) => {
            if deleted {
                state.telemetry.notify_change();
            }
            Json(json!({ "deleted": deleted })).into_response()
        }
        Err(resp) => resp,
    }
}

/// The models a draft graph serves and each instance's share (`?route=` for a config draft;
/// its default graph otherwise).
pub(super) async fn handle_changeset_catalog<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
    Path(id): Path<String>,
) -> Response {
    if let Err(resp) = guard(&state, &headers, false) {
        return resp;
    }
    let route = match query_param(&uri, "route").map(route_id).transpose() {
        Ok(route) => route,
        Err(resp) => return resp,
    };
    match manage(&state, move |routing, dir| {
        routing.draft_catalog(&id, route.as_ref(), dir)
    })
    .await
    {
        Ok(catalog) => Json(catalog).into_response(),
        Err(resp) => resp,
    }
}
