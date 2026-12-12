//! Dashboard assistant. Only the loopback dashboard route can enter this subsystem.
//! One short-lived child, relay and approval channel per turn. The client owns history.
#![forbid(unsafe_code)]

mod bridge;
mod harness;
mod output;
mod tools;

use std::{
    convert::Infallible,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};

use axum::{
    Json, Router,
    http::StatusCode,
    response::{
        IntoResponse, Response, Sse,
        sse::{Event, KeepAlive},
    },
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{Mutex, Semaphore, mpsc, oneshot};
use tokio::task::JoinSet;
use tokio_stream::Stream;

struct TurnStream {
    events: mpsc::Receiver<Value>,
    // Disconnecting the browser drops the entire turn, including the process group.
    _worker: JoinSet<()>,
}

impl Stream for TurnStream {
    type Item = Result<Event, Infallible>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.events
            .poll_recv(cx)
            .map(|value| value.map(|v| Ok(Event::default().data(v.to_string()))))
    }
}

const TURN_LIMIT: Duration = Duration::from_secs(300);
const MAX_PROMPT_BYTES: usize = 128 * 1024;
type Events = mpsc::Sender<Value>;
type Decisions = Arc<Mutex<Option<Pending>>>;

struct Pending {
    id: String,
    decision: oneshot::Sender<bool>,
}

/// Shared only by the local dashboard of one gateway, never exposed through MCP.
#[derive(Clone)]
pub struct Assistant {
    gateway: Router,
    key: Option<Arc<str>>,
    permit: Arc<Semaphore>,
    discovery: Arc<Semaphore>,
    decisions: Decisions,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Inspect,
    Run {
        harness: harness::Harness,
        model: String,
        prompt: String,
    },
    Decide {
        id: String,
        approve: bool,
    },
}

#[derive(Debug, thiserror::Error)]
enum Failure {
    #[error("not_installed")]
    Unavailable,
    #[error("assistant_io")]
    Io(#[from] std::io::Error),
    #[error("assistant_storage")]
    Storage(#[from] liftgate_state_file::StateFileError),
    #[error("assistant_supervision")]
    Supervision,
    #[error("assistant_limit")]
    Limit,
    #[error("assistant_harness_failed")]
    Child,
    #[error("assistant_disconnected")]
    Closed,
    #[error("assistant_mcp_unavailable")]
    NoTools,
    #[error("assistant_timeout")]
    Timeout,
}

fn error(status: StatusCode, code: &str) -> Response {
    (status, Json(json!({"error":{"code":code,"message":code}}))).into_response()
}

impl Assistant {
    /// `gateway` contains the ordinary gateway routes only. Do not create an Arc cycle.
    #[must_use]
    pub fn new(gateway: Router, key: Option<Arc<str>>) -> Self {
        Self {
            gateway,
            key,
            permit: Arc::new(Semaphore::new(1)),
            discovery: Arc::new(Semaphore::new(4)),
            decisions: Arc::default(),
        }
    }

    /// Caller authenticates, checks listener and browser origin, and bounds the request body.
    pub async fn handle(&self, body: &[u8]) -> Response {
        let Ok(request) = serde_json::from_slice::<Request>(body) else {
            return error(StatusCode::BAD_REQUEST, "invalid_assistant_request");
        };
        match request {
            Request::Inspect => {
                let Ok(slot) = self.discovery.clone().try_acquire_owned() else {
                    return error(StatusCode::TOO_MANY_REQUESTS, "assistant_busy");
                };
                match tokio::time::timeout(
                    Duration::from_secs(8),
                    tokio::task::spawn_blocking(move || {
                        let _slot = slot;
                        harness::discover()
                    }),
                )
                .await
                {
                    Ok(Ok(list)) => Json(json!({"harnesses":list})).into_response(),
                    _ => error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "assistant_discovery_failed",
                    ),
                }
            }
            Request::Decide { id, approve } => {
                let pending = self
                    .decisions
                    .lock()
                    .await
                    .take_if(|pending| pending.id == id);
                if pending.is_some_and(|p| p.decision.send(approve).is_ok()) {
                    Json(json!({"accepted":true})).into_response()
                } else {
                    error(StatusCode::CONFLICT, "assistant_approval_expired")
                }
            }
            Request::Run {
                harness,
                model,
                prompt,
            } => {
                if prompt.trim().is_empty()
                    || prompt.len() > MAX_PROMPT_BYTES
                    || !valid_model(&model)
                {
                    return error(StatusCode::BAD_REQUEST, "invalid_assistant_turn");
                }
                let Ok(permit) = self.permit.clone().try_acquire_owned() else {
                    return error(StatusCode::CONFLICT, "assistant_busy");
                };
                let (send, receive) = mpsc::channel::<Value>(32);
                let owner = self.clone();
                let mut worker = JoinSet::new();
                worker.spawn(async move {
                    // Dropping the turn closes its relay, kills the whole child group and
                    // drops the pending approval receiver. No detached turns on disconnect.
                    let result = tokio::select! {
                        biased;
                        () = send.closed() => Err(Failure::Closed),
                        result = tokio::time::timeout(TURN_LIMIT, harness::run(&owner, harness, model, prompt, &send)) =>
                            result.unwrap_or(Err(Failure::Timeout)),
                    };
                    owner.decisions.lock().await.take();
                    let event = match result {
                        Ok(()) => json!({"kind":"done"}),
                        Err(failure) => json!({"kind":"error","code":failure.to_string()}),
                    };
                    // A stalled browser must not keep the gateway's only slot forever.
                    drop(permit);
                    let _ = tokio::time::timeout(Duration::from_secs(2), send.send(event)).await;
                });
                let stream = TurnStream {
                    events: receive,
                    _worker: worker,
                };
                Sse::new(stream)
                    .keep_alive(KeepAlive::default())
                    .into_response()
            }
        }
    }
}

fn valid_model(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-@:/+".contains(&b))
}
