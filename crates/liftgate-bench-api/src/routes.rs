use super::{ARCHIVE, Error, OPENAPI, PREFIX, Result, Server, import};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, Request, State, rejection::JsonRejection},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use liftgate_bench_core::{
    CATALOG, HARNESSES, HISTORY, MAX_REPORT_BYTES, Plan, PlanRequest, Report, Run, Score, Summary,
    Task, Trace, select, task,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

type App = State<Arc<Server>>;
type Body<T> = std::result::Result<Json<T>, JsonRejection>;
impl Error {
    fn response_code(&self) -> (StatusCode, &'static str) {
        use liftgate_bench_store::Error::Disabled as TraceDisabled;
        match self {
            Self::Body | Self::Request(_) => (StatusCode::UNPROCESSABLE_ENTITY, "invalid_request"),
            Self::Disabled | Self::Store(TraceDisabled) => (StatusCode::FORBIDDEN, "disabled"),
            Self::Missing => (StatusCode::NOT_FOUND, "not_found"),
            Self::Runner(liftgate_bench_runner::Error::Busy) | Self::Busy => {
                (StatusCode::CONFLICT, "busy")
            }
            Self::Store(_) => (StatusCode::SERVICE_UNAVAILABLE, "storage"),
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
    Json(
        json!({"version":env!("CARGO_PKG_VERSION"),"base":CATALOG.base,"storage":app.options.store.settings(),
        "lg_port":app.options.gateway, "active":app.active(),"embedded_web":!app.options.html.is_empty()}),
    )
}
#[derive(Deserialize)]
struct TaskQuery {
    tasks: Option<String>,
}
async fn tasks(Query(q): Query<TaskQuery>) -> Result<Json<Vec<&'static Task>>> {
    Ok(Json(select(q.tasks.as_deref().unwrap_or("all"))?))
}
async fn one(Path(id): Path<String>) -> Result<Json<&'static Task>> {
    Ok(Json(task(&id).map_err(|_| Error::Missing)?))
}
async fn models(State(app): App) -> Result<Json<impl serde::Serialize>> {
    let port = app.options.gateway.ok_or(Error::Disabled)?;
    Ok(Json(liftgate_bench_runner::models(port).await?))
}
async fn search(
    State(app): App,
    Query(filters): Query<liftgate_bench_search::Request>,
) -> Result<Json<Vec<liftgate_bench_search::Hit>>> {
    Ok(Json(app.options.store.search(filters.try_into()?).await?))
}
async fn plan(body: Body<PlanRequest>) -> Result<Json<Plan>> {
    Ok(Json(body.map_err(|_| Error::Body)?.0.plan()?))
}
async fn launch(State(app): App, body: Body<PlanRequest>) -> Result<impl IntoResponse> {
    let summary = app.launch(body.map_err(|_| Error::Body)?.0).await?;
    Ok((StatusCode::ACCEPTED, Json(summary)))
}
async fn ingest(State(app): App, body: Body<Report>) -> Result<impl IntoResponse> {
    let summary = import(&app.options.store, body.map_err(|_| Error::Body)?.0).await?;
    Ok((StatusCode::CREATED, Json(summary)))
}
#[derive(Deserialize)]
struct Page {
    limit: Option<usize>,
    offset: Option<usize>,
}
async fn list(State(app): App, Query(page): Query<Page>) -> Result<Json<Vec<Summary>>> {
    Ok(Json(
        app.options
            .store
            .list(page.limit.unwrap_or(30), page.offset.unwrap_or_default())
            .await?,
    ))
}
async fn read(app: &Server, id: Uuid) -> Result<Run> {
    app.options.store.get(id).await?.ok_or(Error::Missing)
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
    Ok(Json(super::history()?.scores()))
}
async fn trace(State(app): App, Path((id, n)): Path<(Uuid, u32)>) -> Result<Json<Trace>> {
    Ok(Json(
        app.options
            .store
            .trace(id, n)
            .await?
            .ok_or(Error::Missing)?,
    ))
}
async fn archived(State(app): App) -> Result<impl IntoResponse> {
    if !app.options.store.settings().capture_traces {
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
        .route("/status", get(status))
        .route("/tasks", get(tasks))
        .route("/tasks/{id}", get(one))
        .route("/harnesses", get(async || Json(&*HARNESSES)))
        .route("/models", get(models))
        .route("/search", get(search))
        .route("/history", get(async || raw(HISTORY)))
        .route("/history/scores", get(history_scores))
        .route("/history/traces", get(archived))
        .route("/plan", post(plan))
        .route("/import", post(ingest))
        .route("/runs", get(list).post(launch))
        .route("/runs/{id}", get(show))
        .route("/runs/{id}/scores", get(scores))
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
    fn only_local_agents_and_the_same_origin_may_submit_jobs() {
        let post = |host: &str, origin: Option<&str>, content: &str| {
            let mut req = Request::post("/api/v1/runs")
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
