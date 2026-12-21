use super::{ARCHIVE, Error, OPENAPI, PREFIX, Result, Server, import};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, Request, State, rejection::JsonRejection},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use liftgate_bench_compare::Filter;
use liftgate_bench_core::{
    CATALOG, HISTORY, HISTORY_JSON, Language, MAX_REPORT_BYTES, Plan, PlanRequest, Report, Run,
    Score, Summary, Task, Trace,
};
use liftgate_bench_settings::{Change, MAX_SETTINGS_BYTES, Revision, View};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

type App = State<Arc<Server>>;
type Body<T> = std::result::Result<Json<T>, JsonRejection>;
impl Error {
    fn response_code(&self) -> (StatusCode, &'static str) {
        use liftgate_bench_settings::Error as Config;
        use liftgate_bench_store::Error::Disabled as TraceDisabled;
        match self {
            Self::Body | Self::Request(_) => (StatusCode::UNPROCESSABLE_ENTITY, "invalid_request"),
            Self::Disabled | Self::Store(TraceDisabled) => (StatusCode::FORBIDDEN, "disabled"),
            Self::Runner(liftgate_bench_runner::Error::Upgrade(_)) => {
                (StatusCode::BAD_GATEWAY, "upgrade")
            }
            Self::Missing => (StatusCode::NOT_FOUND, "not_found"),
            Self::Runner(liftgate_bench_runner::Error::Busy) | Self::Busy => {
                (StatusCode::CONFLICT, "busy")
            }
            Self::Settings(Config::Conflict) => (StatusCode::CONFLICT, "stale_settings"),
            Self::Settings(
                Config::Credentials | Config::Store(liftgate_bench_store::Error::Config),
            ) => (StatusCode::UNPROCESSABLE_ENTITY, "invalid_request"),
            Self::Store(_) | Self::Disconnected | Self::Settings(_) => {
                (StatusCode::SERVICE_UNAVAILABLE, "storage")
            }
            Self::Runner(_) | Self::Worker => (StatusCode::SERVICE_UNAVAILABLE, "worker"),
        }
    }

    pub fn kind(&self) -> &'static str {
        self.response_code().1
    }
}
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let (status, kind) = self.response_code();
        (
            status,
            Json(json!({"error":{"kind":kind,"message":self.to_string()}})),
        )
            .into_response()
    }
}

// CLI and other non-browser agents may omit Origin. Reject cross-site launches, DNS
// rebinding and non-JSON form submissions even when a browser can reach localhost.
fn allowed(port: u16, req: &Request) -> bool {
    let h = req.headers();
    let host = h
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let local = host == format!("127.0.0.1:{port}") || host == format!("localhost:{port}");
    // A link to the static dashboard may originate outside the app. Keep data and
    // mutation endpoints same-origin even for top-level browser navigation.
    if req.method() == axum::http::Method::GET
        && req.uri().path() == "/"
        && h.get("sec-fetch-mode").is_some_and(|v| v == "navigate")
        && h.get("sec-fetch-dest").is_some_and(|v| v == "document")
    {
        return local;
    }
    let same_origin = h
        .get(header::ORIGIN)
        .is_none_or(|v| v.as_bytes() == format!("http://{host}").as_bytes())
        && h.get("sec-fetch-site")
            .is_none_or(|v| v == "none" || v == "same-origin");
    let json = h
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(';').next())
        .is_some_and(|s| s.trim().eq_ignore_ascii_case("application/json"));
    local && same_origin && (req.method() != axum::http::Method::POST || json)
}
async fn guard(State(app): App, req: Request, next: Next) -> Response {
    if !allowed(app.port, &req) {
        let error = json!({"error":{"kind":"forbidden","message":"Use same-origin JSON requests on the local Bench port"}});
        return (StatusCode::FORBIDDEN, Json(error)).into_response();
    }
    let mut res = next.run(req).await;
    if res.status().is_client_error()
        && !res
            .headers()
            .get(header::CONTENT_TYPE)
            .is_some_and(|ct| ct.as_bytes().starts_with(b"application/json"))
    {
        let status = res.status();
        let kind = match status {
            StatusCode::NOT_FOUND => "not_found",
            StatusCode::METHOD_NOT_ALLOWED => "method_not_allowed",
            _ => "invalid_request",
        };
        res = (status, Json(json!({"error":{"kind":kind,"message":"Check the endpoint, method and parameters in /openapi.json"}}))).into_response();
    }
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    res.headers_mut().insert(
        header::X_FRAME_OPTIONS,
        header::HeaderValue::from_static("DENY"),
    );
    res.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        header::HeaderValue::from_static("nosniff"),
    );
    res
}
fn raw(data: &'static str) -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
        data,
    )
}
async fn home(State(app): App) -> Response {
    if app.options.html.is_empty() {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "Build the Bench UI first. The API is available at /api/v1",
        )
            .into_response()
    } else {
        Html(app.options.html).into_response()
    }
}
async fn status(State(app): App) -> Json<Value> {
    let db = app.options.storage.read().await;
    Json(
        json!({"version":env!("CARGO_PKG_VERSION"),"base":CATALOG.base,"storage":db.manager.settings(),
        "storage_revision":db.manager.revision(), "storage_connected":db.store.is_some(),
        "auto_update":app.options.update_interval.is_some(),
        "lg_port":app.options.gateway, "active":app.active(),"embedded_web":!app.options.html.is_empty()}),
    )
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Upgrade {
    check: bool,
}

async fn upgrade(State(app): App, body: Body<Upgrade>) -> Result<impl IntoResponse> {
    Ok(Json(
        app.upgrade(body.map_err(|_| Error::Body)?.0.check).await?,
    ))
}

async fn storage(State(app): App) -> Json<View> {
    Json(app.options.storage.read().await.manager.view())
}
async fn test_storage(State(app): App, body: Body<Option<Change>>) -> Result<Json<Value>> {
    let change = body.map_err(|_| Error::Body)?.0;
    app.options
        .storage
        .read()
        .await
        .manager
        .test(change)
        .await?;
    Ok(Json(json!({"ok":true})))
}
enum Update {
    Set(Change),
    Reset(Revision),
    Reload,
}
async fn update(app: &Server, action: Update) -> Result<Json<View>> {
    let mut db = app.options.storage.try_write().map_err(|_| Error::Busy)?;
    if app.active().is_some() {
        return Err(Error::Busy);
    }
    db.store = Some(match action {
        Update::Set(c) => db.manager.set(c).await?,
        Update::Reset(r) => db.manager.reset(r).await?,
        Update::Reload => db.manager.reload().await?,
    });
    Ok(Json(db.manager.view()))
}
async fn set_storage(State(app): App, body: Body<Change>) -> Result<Json<View>> {
    update(&app, Update::Set(body.map_err(|_| Error::Body)?.0)).await
}
async fn reset_storage(State(app): App, body: Body<Revision>) -> Result<Json<View>> {
    update(&app, Update::Reset(body.map_err(|_| Error::Body)?.0)).await
}
async fn reload_storage(State(app): App, body: Body<Cancel>) -> Result<Json<View>> {
    let Json(Cancel {}) = body.map_err(|_| Error::Body)?;
    update(&app, Update::Reload).await
}
#[derive(Deserialize)]
struct TaskQuery {
    #[serde(default)]
    lang: Language,
    tasks: Option<String>,
}
async fn tasks(Query(q): Query<TaskQuery>) -> Result<Json<Vec<&'static Task>>> {
    Ok(Json(q.lang.select(q.tasks.as_deref().unwrap_or("all"))?))
}
async fn one(Path(id): Path<String>, Query(q): Query<TaskQuery>) -> Result<Json<&'static Task>> {
    Ok(Json(q.lang.task(&id).map_err(|_| Error::Missing)?))
}
async fn models(State(app): App) -> Result<Json<impl serde::Serialize>> {
    let port = app.options.gateway.ok_or(Error::Disabled)?;
    Ok(Json(liftgate_bench_runner::models(port).await?))
}
async fn search(
    State(app): App,
    Query(filters): Query<liftgate_bench_search::Request>,
) -> Result<Json<Vec<liftgate_bench_search::Hit>>> {
    let query = liftgate_bench_search::Query::try_from(filters)?;
    if let Some(hits) = query.builtin() {
        return Ok(Json(hits));
    }
    Ok(Json(app.store().await?.search(query).await?))
}
async fn plan(body: Body<PlanRequest>) -> Result<Json<Plan>> {
    Ok(Json(body.map_err(|_| Error::Body)?.0.plan()?))
}
async fn launch(State(app): App, body: Body<PlanRequest>) -> Result<impl IntoResponse> {
    let summary = app.launch(body.map_err(|_| Error::Body)?.0).await?;
    Ok((StatusCode::ACCEPTED, Json(summary)))
}
async fn ingest(State(app): App, body: Body<Report>) -> Result<impl IntoResponse> {
    let db = app.options.storage.read().await;
    let summary = import(db.store()?, body.map_err(|_| Error::Body)?.0).await?;
    Ok((StatusCode::CREATED, Json(summary)))
}
#[derive(Deserialize)]
struct Page {
    limit: Option<usize>,
    offset: Option<usize>,
}
async fn list(State(app): App, Query(page): Query<Page>) -> Result<Json<Vec<Summary>>> {
    Ok(Json(
        app.store()
            .await?
            .list(page.limit.unwrap_or(30), page.offset.unwrap_or_default())
            .await?,
    ))
}
async fn read(app: &Server, id: Uuid) -> Result<Run> {
    app.store().await?.get(id).await?.ok_or(Error::Missing)
}
async fn show(State(app): App, Path(id): Path<Uuid>) -> Result<Json<Run>> {
    Ok(Json(read(&app, id).await?))
}
async fn report(State(app): App, Path(id): Path<Uuid>) -> Result<Json<Report>> {
    Ok(Json(read(&app, id).await?.report))
}
async fn scores(State(app): App, Path(id): Path<Uuid>) -> Result<Json<Vec<Score>>> {
    Ok(Json(read(&app, id).await?.scores))
}
async fn history_scores() -> Result<Json<Vec<Score>>> {
    Ok(Json(HISTORY.scores()))
}
async fn history_compare(State(app): App, Query(q): Query<Filter>) -> Result<Response> {
    let extra = if q.with_run.is_some() {
        super::additional_cohort(app.store().await?.as_ref(), &HISTORY, &q).await?
    } else {
        None
    };
    Ok(Json(q.compare(&HISTORY, extra.as_ref())?).into_response())
}
async fn compare(
    State(app): App,
    Path(id): Path<Uuid>,
    Query(q): Query<Filter>,
) -> Result<Response> {
    let store = app.store().await?;
    let report = store.get(id).await?.ok_or(Error::Missing)?.report;
    let extra = super::additional_cohort(&store, &report, &q).await?;
    Ok(Json(q.compare(&report, extra.as_ref())?).into_response())
}
async fn trace(State(app): App, Path((id, n)): Path<(Uuid, u32)>) -> Result<Json<Trace>> {
    Ok(Json(
        app.store()
            .await?
            .trace(id, n)
            .await?
            .ok_or(Error::Missing)?,
    ))
}
async fn archived(State(app): App) -> Result<impl IntoResponse> {
    if !app
        .options
        .storage
        .read()
        .await
        .manager
        .settings()
        .capture_traces
    {
        return Err(liftgate_bench_store::Error::Disabled.into());
    }
    Ok(raw(ARCHIVE))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cancel {}

async fn cancel(
    State(app): App,
    Path(id): Path<Uuid>,
    body: Body<Cancel>,
) -> Result<impl IntoResponse> {
    let Json(Cancel {}) = body.map_err(|_| Error::Body)?;
    app.cancel(id)?;
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({"id":id,"cancelling":true})),
    ))
}
pub(super) fn router(server: Arc<Server>) -> Router {
    let rest = Router::new()
        .route("/storage", get(storage).post(set_storage))
        .route("/upgrade", post(upgrade))
        .route("/storage/test", post(test_storage))
        .route("/storage/reset", post(reset_storage))
        .route("/storage/reload", post(reload_storage))
        .layer(DefaultBodyLimit::max(MAX_SETTINGS_BYTES))
        .route("/status", get(status))
        .route("/tasks", get(tasks))
        .route(
            "/difficulty",
            get(async || raw(liftgate_bench_core::DIFFICULTY)),
        )
        .route(
            "/categories",
            get(async |Query(q): Query<TaskQuery>| Json(q.lang.categories())),
        )
        .route("/tasks/{id}", get(one))
        .route(
            "/harnesses",
            get(async |Query(q): Query<TaskQuery>| Json(q.lang.harnesses())),
        )
        .route(
            "/modes",
            get(async |Query(q): Query<TaskQuery>| raw(q.lang.modes())),
        )
        .route(
            "/rubric",
            get(async |Query(q): Query<TaskQuery>| Json(&q.lang.catalog().rubric)),
        )
        .route("/models", get(models))
        .route("/search", get(search))
        .route("/history", get(async || raw(HISTORY_JSON)))
        .route("/history/scores", get(history_scores))
        .route("/history/compare", get(history_compare))
        .route("/history/traces", get(archived))
        .route("/plan", post(plan))
        .route("/import", post(ingest))
        .route("/runs", get(list).post(launch))
        .route("/runs/{id}", get(show))
        .route("/runs/{id}/scores", get(scores))
        .route("/runs/{id}/compare", get(compare))
        .route("/runs/{id}/report", get(report))
        .route("/runs/{id}/traces/{ordinal}", get(trace))
        .route("/runs/{id}/cancel", post(cancel));
    Router::new()
        .route("/", get(home))
        .route("/openapi.json", get(async || raw(OPENAPI)))
        .route(PREFIX, get(async || raw(OPENAPI)))
        .nest(PREFIX, rest)
        .layer(DefaultBodyLimit::max(MAX_REPORT_BYTES))
        .layer(middleware::from_fn_with_state(server.clone(), guard))
        .with_state(server)
}

#[cfg(test)]
mod tests {
    use super::allowed;
    use axum::{body::Body, http::Request};

    #[test]
    fn only_local_agents_and_the_same_origin_may_submit_jobs_or_credentials() {
        for path in [
            "/api/v1/runs",
            "/api/v1/storage",
            "/api/v1/storage/test",
            "/api/v1/upgrade",
        ] {
            let post = |host: &str, origin: Option<&str>, content: &str| {
                let mut req = Request::post(path)
                    .header("host", host)
                    .header("content-type", content);
                if let Some(origin) = origin {
                    req = req.header("origin", origin);
                }
                allowed(5176, &req.body(Body::empty()).unwrap())
            };
            let host = "127.0.0.1:5176";
            let json = "application/json";
            assert!(post(host, None, json));
            assert!(post(host, Some("http://127.0.0.1:5176"), json));
            assert!(!post("remote.invalid:5176", None, json));
            assert!(!post(host, Some("http://127.0.0.1:5177"), json));
            assert!(!post(host, Some("null"), json));
            assert!(!post(host, None, "text/plain"));
        }
    }
}
