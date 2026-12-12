//! Turn-scoped loopback capability. No client-supplied URL, authentication or routing
//! header is forwarded. The child never sees the dashboard's key.

use std::{
    path::Path,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use axum::{
    Json, Router,
    body::{Body, to_bytes},
    extract::Request,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use serde_json::{Value, json};
use tokio::{net::TcpListener, sync::Semaphore};
use tokio_util::{
    sync::{CancellationToken, DropGuard},
    task::TaskTracker,
};
use tower::ServiceExt;

use crate::{Assistant, Events, Failure, harness::Harness, tools};

pub(super) struct Context {
    pub owner: Assistant,
    pub events: Events,
    pub ready: AtomicBool,
    pub scope: String,
    pub stop: CancellationToken,
    token: String,
    model: String,
    harness: Harness,
    requests: Semaphore,
    pub review: Semaphore,
}

pub(super) struct Relay {
    state: Arc<Context>,
    endpoint: String,
    // Cancellation closes the listener, idle connections and outstanding approvals.
    _shutdown: DropGuard,
    _server: TaskTracker,
}

impl Relay {
    pub async fn start(
        owner: &Assistant,
        harness: Harness,
        model: &str,
        events: &Events,
    ) -> Result<Self, Failure> {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
        let endpoint = format!("http://{}", listener.local_addr()?);
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).map_err(|_| Failure::Supervision)?;
        let token = u128::from_ne_bytes(bytes);
        let turn = uuid::Uuid::new_v4().simple().to_string();
        let stop = CancellationToken::new();
        let state = Arc::new(Context {
            owner: owner.clone(),
            events: events.clone(),
            ready: AtomicBool::new(false),
            scope: format!("{}/{turn}", harness.id()),
            stop: stop.clone(),
            token: format!("{token:032x}"),
            model: model.to_owned(),
            harness,
            requests: Semaphore::new(8),
            review: Semaphore::new(1),
        });
        let weak = Arc::downgrade(&state);
        let shutdown = stop.clone().drop_guard();
        let server = TaskTracker::new();
        server.spawn(async move {
            let app = Router::new().fallback(post(move |request| incoming(weak.clone(), request)));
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
    let path = request.uri().path().to_owned();
    let mcp = path == "/mcp";
    if !mcp
        && !matches!(
            (ctx.harness, path.as_str()),
            (Harness::Codex | Harness::Pi | Harness::Omp, "/v1/responses")
                | (
                    Harness::Opencode,
                    "/v1/messages" | "/v1/messages/count_tokens"
                )
        )
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    let limit = if mcp { 128 * 1024 } else { 4 * 1024 * 1024 };
    let Ok(Ok(raw)) = tokio::time::timeout(
        Duration::from_secs(10),
        to_bytes(request.into_body(), limit),
    )
    .await
    else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let Ok(mut message) = serde_json::from_slice::<Value>(&raw) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if ctx.stop.is_cancelled() || ctx.events.is_closed() {
        return StatusCode::GONE.into_response();
    }
    if mcp {
        return tools::handle(&ctx, &message).await;
    }
    // Only this turn's MCP server should be visible to the model, even when a CLI
    // advertises other built-in tools in spite of a noninteractive/read-only mode.
    let Some(body) = message.as_object_mut() else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    body.insert("model".into(), Value::String(ctx.model.clone()));
    if let Some(offered) = body.get_mut("tools") {
        let Some(list) = offered.as_array_mut() else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        list.retain_mut(allowed_tool);
    }
    if !path.ends_with("/count_tokens") {
        if !ctx.ready.load(Ordering::Acquire) {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({"error":{"message":"Liftgate MCP not ready"}})),
            )
                .into_response();
        }
        let _ = ctx.events.try_send(json!({"kind":"working"}));
    }
    ctx.forward("POST", &path, Some(&message), None).await
}

fn allowed_tool(tool: &mut Value) -> bool {
    let Some(name) = tool.get("name").and_then(Value::as_str) else {
        return false;
    };
    if name == "mcp__liftgate" && tool.get("type").and_then(Value::as_str) == Some("namespace") {
        let Some(members) = tool.get_mut("tools").and_then(Value::as_array_mut) else {
            return false;
        };
        members.retain(|member| {
            member
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(tools::allowed)
        });
        return !members.is_empty();
    }
    name.strip_prefix("mcp__liftgate__")
        .or_else(|| name.strip_prefix("liftgate_"))
        .or_else(|| name.strip_prefix("lg_"))
        .is_some_and(tools::allowed)
}

impl Context {
    pub async fn forward(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        version: Option<u64>,
    ) -> Response {
        if self.stop.is_cancelled() || self.events.is_closed() {
            return StatusCode::GONE.into_response();
        }
        let mut builder = axum::http::Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, "127.0.0.1")
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-liftgate-client", "agent")
            .header("x-liftgate-launch", &self.scope);
        if let Some(key) = self.owner.key.as_deref() {
            builder = builder.header("x-api-key", key);
        }
        if let Some(v) = version {
            builder = builder.header(header::IF_MATCH, format!("\"v{v}\""));
        }
        let payload = body.map_or_else(Body::empty, |value| Body::from(value.to_string()));
        let Ok(request) = builder.body(payload) else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        match self.owner.gateway.clone().oneshot(request).await {
            Ok(response) => response,
            Err(never) => match never {},
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{http::HeaderMap, routing::get};
    use std::sync::atomic::AtomicUsize;
    use tokio::sync::mpsc;

    /// Exercise the same JSON-RPC endpoint as the four CLIs, without any local
    /// installation, model request, file or credential. A proposal is not a write.
    #[tokio::test]
    async fn reviewed_mcp_calls_are_scoped_single_use_and_bound_to_state()
    -> Result<(), Box<dyn std::error::Error>> {
        let writes = Arc::new(AtomicUsize::new(0));
        let revision = Arc::new(AtomicUsize::new(8));
        let read = Arc::clone(&revision);
        let changed = Arc::clone(&writes);
        let gateway = Router::new().route(
            "/api/telemetry/pricing",
            get(move || async move {
                Json(json!({"revision":read.load(Ordering::SeqCst),"entries":[{"key":"demo"}]}))
            })
            .post(
                move |headers: HeaderMap, Json(body): Json<Value>| async move {
                    assert_eq!(
                        headers
                            .get("x-liftgate-client")
                            .and_then(|h| h.to_str().ok()),
                        Some("agent")
                    );
                    assert_eq!(
                        headers.get(header::IF_MATCH).and_then(|h| h.to_str().ok()),
                        Some("\"v9\"")
                    );
                    assert_eq!(body, json!({"key":"demo"}));
                    changed.fetch_add(1, Ordering::SeqCst);
                    Json(json!({"ok":true}))
                },
            ),
        );
        let owner = Assistant::new(gateway, Some("fixture".into()));
        let (send, mut events) = mpsc::channel(8);
        let relay = Relay::start(&owner, Harness::Codex, "chosen", &send).await?;
        let invoke = |method: &'static str, name: &'static str| {
            let msg = json!({"id":1,"jsonrpc":"2.0","method":method,"params":{"name":name,"arguments":{"key":"demo"}}});
            let request = Request::builder()
                .uri("/mcp")
                .method("POST")
                .header(
                    header::AUTHORIZATION,
                    format!("Bearer {}", relay.state.token),
                )
                .body(Body::from(msg.to_string()));
            let weak = Arc::downgrade(&relay.state);
            async move { Ok::<_, axum::http::Error>(incoming(weak, request?).await) }
        };
        let denied = incoming(
            Arc::downgrade(&relay.state),
            Request::builder()
                .uri("/mcp")
                .header("x-api-key", "fixture")
                .body(Body::empty())?,
        )
        .await;
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);
        let list = to_bytes(invoke("tools/list", "").await?.into_body(), 512 * 1024).await?;
        let visible = std::str::from_utf8(&list)?;
        assert!(visible.contains("liftgate_pricing_set"));
        assert!(visible.contains("cached_input") && visible.contains("cache_write"));
        assert!(!visible.contains("liftgate_provider_remove"));
        assert!(!visible.contains(&relay.state.token));
        assert_eq!(
            events.recv().await.ok_or("missing ready")?.get("kind"),
            Some(&json!("ready"))
        );
        let refused = to_bytes(
            invoke("tools/call", "liftgate_provider_remove")
                .await?
                .into_body(),
            4096,
        )
        .await?;
        assert!(
            serde_json::from_slice::<Value>(&refused)?
                .get("error")
                .is_some()
        );
        for expected in [403, 412, 200] {
            let mut call = std::pin::pin!(invoke("tools/call", "liftgate_pricing_set"));
            let review = tokio::select! {
                v = events.recv() => v.ok_or("missing review")?,
                _ = &mut call => return Err("proposal returned without review".into()),
            };
            assert_eq!(review.get("kind"), Some(&json!("review")));
            assert_eq!(review.pointer("/before/entry/key"), Some(&json!("demo")));
            assert_eq!(writes.load(Ordering::SeqCst), 0);
            if expected == 412 {
                revision.fetch_add(1, Ordering::SeqCst);
            }
            let decision =
                json!({"action":"decide","id":review.get("id"),"approve":expected != 403})
                    .to_string();
            assert_eq!(
                owner.handle(decision.as_bytes()).await.status(),
                StatusCode::OK
            );
            assert_eq!(
                owner.handle(decision.as_bytes()).await.status(),
                StatusCode::CONFLICT
            );
            let reply = to_bytes(call.await?.into_body(), 4096).await?;
            assert_eq!(
                serde_json::from_slice::<Value>(&reply)?.pointer("/result/isError"),
                Some(&json!(expected != 200))
            );
            assert_eq!(
                events.recv().await.ok_or("missing outcome")?.get("status"),
                Some(&json!(expected))
            );
        }
        assert_eq!(writes.load(Ordering::SeqCst), 1);
        Ok(())
    }
}
