//! Turn-scoped loopback capability. No client-supplied URL, authentication or routing
//! header is forwarded to gateway operations. Native model traffic goes through lg.

use std::{
    path::Path,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::Request,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use serde_json::Value;
use tokio::{net::TcpListener, sync::Semaphore};
use tokio_util::{
    sync::{CancellationToken, DropGuard},
    task::TaskTracker,
};
use tower::ServiceExt;

use crate::{Events, Failure, Gateway, History, tools};

pub(super) struct Context {
    pub owner: Gateway,
    pub events: Events,
    pub ready: AtomicBool,
    pub scope: String,
    pub stop: CancellationToken,
    pub token: String,
    pub filing: tokio::sync::Mutex<bool>,
    pub results: tokio::sync::Mutex<tools::Results>,
    requests: Semaphore,
    pub history: History,
}

pub(super) struct Relay {
    state: Arc<Context>,
    endpoint: String,
    // Cancellation closes the listener, idle connections and in-flight reads.
    _shutdown: DropGuard,
    _server: TaskTracker,
}

impl Relay {
    pub async fn start(
        owner: &Gateway,
        scope: String,
        events: &Events,
        history: History,
    ) -> Result<Self, Failure> {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
        let endpoint = format!("http://{}/mcp", listener.local_addr()?);
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).map_err(|_| Failure::Supervision)?;
        let token = u128::from_ne_bytes(bytes);
        let stop = CancellationToken::new();
        let state = Arc::new(Context {
            owner: owner.clone(),
            events: events.clone(),
            ready: AtomicBool::new(false),
            scope,
            stop: stop.clone(),
            filing: tokio::sync::Mutex::new(false),
            token: format!("{token:032x}"),
            results: tokio::sync::Mutex::default(),
            requests: Semaphore::new(8),
            history,
        });
        let weak = Arc::downgrade(&state);
        let shutdown = stop.clone().drop_guard();
        let server = TaskTracker::new();
        server.spawn(async move {
            let app =
                Router::new().route("/mcp", post(move |request| incoming(weak.clone(), request)));
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(stop.cancelled_owned())
                .await;
        });
        Ok(Self {
            state,
            endpoint,
            _shutdown: shutdown,
            _server: server,
        })
    }

    pub fn connection(&self) -> (String, String) {
        (self.endpoint.clone(), self.state.token.clone())
    }

    pub fn ready(&self) -> bool {
        self.state.ready.load(Ordering::Acquire)
    }

    pub fn clean(&self, mut text: String, home: &Path) -> String {
        let home = home.to_string_lossy();
        if text.contains(&self.state.token) {
            text = text.replace(&self.state.token, "[redacted]");
        }
        if let Some(key) = self
            .state
            .owner
            .key
            .as_deref()
            .filter(|key| !key.is_empty())
            && text.contains(key)
        {
            text = text.replace(key, "[redacted]");
        }
        if text.contains(home.as_ref()) {
            text = text.replace(home.as_ref(), "[workspace]");
        }
        text
    }
}

async fn incoming(weak: Weak<Context>, request: Request) -> Response {
    let Some(ctx) = weak.upgrade() else {
        return StatusCode::GONE.into_response();
    };
    let headers = request.headers();
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    let key = headers.get("x-api-key").and_then(|v| v.to_str().ok());
    if headers.contains_key(header::ORIGIN)
        || (bearer != Some(&ctx.token) && key != Some(&ctx.token))
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Ok(_permit) = ctx.requests.try_acquire() else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    let limit = 2 * 1024 * 1024;
    let Ok(Ok(raw)) = tokio::time::timeout(
        Duration::from_secs(10),
        to_bytes(request.into_body(), limit),
    )
    .await
    else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let Ok(message) = serde_json::from_slice::<Value>(&raw) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if ctx.stop.is_cancelled() || ctx.events.is_closed() {
        return StatusCode::GONE.into_response();
    }
    tools::handle(&ctx, &message).await
}

impl Context {
    pub async fn forward(&self, method: &str, path: &str, body: Option<&Value>) -> Response {
        if self.stop.is_cancelled() || self.events.is_closed() {
            return StatusCode::GONE.into_response();
        }
        self.owner.forward(&self.scope, method, path, body).await
    }
}

impl Gateway {
    pub(super) async fn forward(
        &self,
        scope: &str,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Response {
        let mut builder = axum::http::Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, "127.0.0.1")
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-liftgate-client", "agent")
            .header("x-liftgate-launch", scope);
        if let Some(key) = self.key.as_deref() {
            builder = builder.header("x-api-key", key);
        }
        let payload = body.map_or_else(Body::empty, |value| Body::from(value.to_string()));
        let Ok(request) = builder.body(payload) else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        match self.gateway.clone().oneshot(request).await {
            Ok(response) => response,
            Err(never) => match never {},
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, http::HeaderMap, routing::get};
    use liftgate_assistant_workspace::Issue;
    use serde_json::json;
    use tokio::sync::mpsc;

    /// A real JSON-RPC exchange: the CLI has its own token and cannot choose
    /// the gateway identity or launch, even for a direct change.
    #[tokio::test]
    async fn native_mcp_uses_the_gateway_catalog_and_agent_authority()
    -> Result<(), Box<dyn std::error::Error>> {
        let gateway = Router::new()
            .route("/api/telemetry/pricing", post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                assert_eq!(headers.get("x-liftgate-client").and_then(|h| h.to_str().ok()),Some("agent"));
                assert_eq!(headers.get("x-liftgate-launch").and_then(|h| h.to_str().ok()),Some("codex/ltest"));
                assert_eq!(headers.get("x-api-key").and_then(|h| h.to_str().ok()),Some("fixture"));
                assert_eq!(body,json!({"key":"demo"}));
                Json(json!({"applied":true}))
            }))
            .route("/api/traces", get(|uri: axum::http::Uri| async move {
                if uri.query().is_some_and(|query| query.contains("status=rejected")) {
                    Json(json!([{"id":"tr_2","started_ms":102,"result":{"status":"rejected"}}]))
                } else {
                    Json(json!([{"id":"tr_1","task":"t1","started_ms":100}]))
                }
            }))
            .route("/api/traces/tr_1", get(|| async {
                Json(json!({"id":"tr_1","task":"t1","session":"PRIVATE","started_ms":100,
                    "graph":{"id":"demo","revision":3,"source":"default"},
                    "steps":[{"step":"attempt","node":"one","instance":"demo","outcome":"failed","elapsed_ms":14}],
                    "result":{"status":"failed","duration_ms":14}}))
            }))
            .route("/api/telemetry/context-captures",get(|| async {
                Json(json!({"records":[{"task_id":"t1","recorded_at_unix_ms":101,"error":"Invalid image"}]}))
            }))
            .route("/api/telemetry/context-captures/t1",get(|| async {
                Json(json!({"record":{"task_id":"t1"},"payload":{
                    "raw_request":"PRIVATE","assistant_output":"PRIVATE",
                    "tool_calls":[{"wire_tool_name":"exec","input":"PRIVATE","output":"PRIVATE"}],
                    "messages":[{"parts":[{"text":"PRIVATE"},{"media_type":"image/jpeg","declared_media_type":"image/png","base64_bytes":1024}]}],
                    "outbound_acp_prompt_blocks":[{"mime_type":"image/png","data":"/9j/4AAQSkZJRgAB"}
                ]}}))
            }));
        let owner = Gateway {
            gateway,
            key: Some("fixture".into()),
            failures: Arc::new(|_, _| Vec::new()),
        };
        let (send, _events) = mpsc::channel(64);
        let topic: liftgate_assistant_workspace::Topic = serde_json::from_value(json!({
            "id":uuid::Uuid::new_v4(), "title":"PRIVATE",
            "turns":(0..13).map(|at|json!({
                "id":uuid::Uuid::new_v4(), "at":at, "harness":"pi", "model":"demo",
                "user":"earlier", "answer":if at == 0 { "中文".repeat(2200) } else { "done".into() },
                "memories":["PRIVATE"], "evidence":[{"label":"e","text":"PRIVATE"}]
            })).collect::<Vec<_>>()
        }))?;
        assert!(!History::default().can_publish());
        for issue in [Issue::Draft, Issue::Unknown] {
            assert!(!History::before(&topic, None, Some(issue))?.can_publish());
        }
        assert!(History::before(&topic, None, Some(Issue::Publish))?.can_publish());
        // Ordinary turns have no issue field. A client can remember the
        // writer's name from a previous turn, even if it is no longer listed.
        let history = History::before(&topic, None, None)?;
        let relay = Relay::start(&owner, "codex/ltest".into(), &send, history).await?;
        let invoke = |method: &'static str, name: &'static str, args: Value| {
            let msg = json!({"id":1,"jsonrpc":"2.0","method":method,"params":{"name":name,"arguments":args}});
            let request = Request::builder()
                .uri("/mcp")
                .method("POST")
                .header(
                    header::AUTHORIZATION,
                    format!("Bearer {}", relay.state.token),
                )
                .header("x-liftgate-client", "dashboard")
                .header("x-liftgate-launch", "wrong")
                .body(Body::from(msg.to_string()));
            let weak = Arc::downgrade(&relay.state);
            async move {
                let bytes =
                    to_bytes(incoming(weak, request?).await.into_body(), 512 * 1024).await?;
                Ok::<_, Box<dyn std::error::Error>>(serde_json::from_slice::<Value>(&bytes)?)
            }
        };
        for request in [
            Request::builder().header("x-api-key", "fixture"),
            Request::builder()
                .header("x-api-key", &relay.state.token)
                .header(header::ORIGIN, "http://localhost"),
        ] {
            let denied = incoming(
                Arc::downgrade(&relay.state),
                request.uri("/mcp").body(Body::empty())?,
            )
            .await;
            assert_eq!(denied.status(), StatusCode::FORBIDDEN);
        }
        let list = invoke("tools/list", "", json!({})).await?;
        let names = list
            .pointer("/result/tools")
            .and_then(Value::as_array)
            .ok_or("missing tools")?;
        for op in liftgate_api_catalog::operations()
            .iter()
            .filter(|op| op.tool)
        {
            let allowed = !matches!(
                op.tag,
                liftgate_api_catalog::Tag::Host | liftgate_api_catalog::Tag::Terminal
            );
            assert_eq!(
                allowed,
                names
                    .iter()
                    .any(|entry| entry.get("name").and_then(Value::as_str)
                        == Some(op.tool_name().as_str()))
            );
        }
        assert!(!list.to_string().contains(&relay.state.token));
        assert!(!list.to_string().contains("liftgate_file_issue"));
        let blocked = invoke("tools/call", "liftgate_file_issue", json!({})).await?;
        assert_eq!(blocked.pointer("/result/isError"), Some(&json!(true)));
        assert!(
            blocked
                .pointer("/result/structuredContent/error")
                .and_then(Value::as_str)
                .is_some_and(|err| err.contains("disabled"))
        );
        let history = |args| invoke("tools/call", "liftgate_assistant_history", args);
        let first = history(json!({})).await?;
        assert_eq!(first, history(json!({"offset":0})).await?);
        assert_eq!(
            first.pointer("/result/structuredContent/turns/0/turn"),
            Some(&json!(13))
        );
        let offset = first
            .pointer("/result/structuredContent/next_offset")
            .ok_or("missing continuation")?;
        let earlier = history(json!({"offset":offset})).await?;
        assert_eq!(
            earlier.pointer("/result/structuredContent/turns/0/harness"),
            Some(&json!("pi"))
        );
        let page = history(json!({"turn":1})).await?;
        let offset = page
            .pointer("/result/structuredContent/next_offset")
            .ok_or("missing text continuation")?;
        let rest = history(json!({"turn":1,"offset":offset})).await?;
        let text = |v: &Value| {
            v.pointer("/result/structuredContent/text")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or("missing history text")
        };
        let full: Value = serde_json::from_str(&(text(&page)? + &text(&rest)?))?;
        assert_eq!(full.get("answer"), Some(&json!("中文".repeat(2200))));
        for value in [&first, &earlier, &full] {
            assert!(!value.to_string().contains("PRIVATE"));
        }
        let diagnosis = invoke("tools/call", "liftgate_diagnose", json!({})).await?;
        assert_eq!(
            diagnosis.pointer("/result/structuredContent/recent/requests/0/trace_id"),
            Some(&json!("tr_1"))
        );
        assert_eq!(
            diagnosis.pointer("/result/structuredContent/capture/images/0/mismatch"),
            Some(&json!(true))
        );
        assert_eq!(
            diagnosis.pointer("/result/structuredContent/capture/images/1/mismatch"),
            Some(&json!(true))
        );
        assert_eq!(
            diagnosis.pointer("/result/structuredContent/recent/unlinked_traces/0/trace_id"),
            Some(&json!("tr_2"))
        );
        assert!(!diagnosis.to_string().contains("/9j/"));
        let one = invoke("tools/call", "liftgate_diagnose", json!({"task_id":"t1"})).await?;
        assert_eq!(
            one.pointer("/result/structuredContent/trace/steps/0/elapsed_ms"),
            Some(&json!(14))
        );
        assert!(!one.to_string().contains("PRIVATE"));
        assert!(!one.to_string().contains("tr_2"));
        assert!(!one.to_string().contains("/9j/"));
        let write = invoke("tools/call", "liftgate_pricing_set", json!({"key":"demo"})).await?;
        assert_eq!(
            write.pointer("/result/structuredContent/applied"),
            Some(&json!(true))
        );
        Ok(())
    }
}
