//! Dashboard assistant. Only the loopback dashboard route can enter this subsystem.
//! Each supervised native invocation resumes its durable segment. Jobs outlive dashboard connections.
#![forbid(unsafe_code)]

mod bridge;
mod harness;
mod output;
mod tools;

use std::{net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};

use axum::{
    Json, Router,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use liftgate_assistant_sessions::Harness;
use liftgate_assistant_workspace::{Edit, Error, History, Input, Job, Workspace};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{OnceCell, Semaphore, mpsc, oneshot};
use tokio_util::{
    sync::{CancellationToken, DropGuard},
    task::TaskTracker,
};
use uuid::Uuid;

use liftgate_assistant_workspace::MAX_REQUEST;
const TURN_LIMIT: Duration = Duration::from_secs(1800);
type Events = mpsc::Sender<Update>;
type LaunchFailures = Arc<dyn Fn(&str, u64) -> Vec<String> + Send + Sync>;

enum Update {
    Live(Value),
    Receipt(Value, oneshot::Sender<bool>),
}

impl Update {
    async fn apply(self, workspace: &Workspace, topic: Uuid, id: Uuid) {
        match self {
            Self::Live(event) => workspace.progress(topic, id, event).await,
            Self::Receipt(event, saved) => {
                let _ = saved.send(workspace.receipt(topic, id, event).await.is_ok());
            }
        }
    }
}

/// Provided by the executable that owns the gateway. The browser cannot choose
/// the program to start, the state root, or the HTTP endpoint.
#[derive(Clone)]
pub struct Launcher {
    pub program: PathBuf,
    pub root: PathBuf,
}

struct Turn {
    launcher: Launcher,
    endpoint: SocketAddr,
    harness: Harness,
    model: String,
    prompt: String,
    segment: Uuid,
    resume: bool,
    images: Vec<PathBuf>,
    history: History,
}

/// Shared only by the local dashboard of one gateway, never exposed through MCP.
#[derive(Clone)]
pub struct Assistant {
    owner: Gateway,
    workspace: Arc<OnceCell<Workspace>>,
    admission: Arc<Semaphore>,
    discovery: Arc<Semaphore>,
    readers: Arc<Semaphore>,
    tasks: TaskTracker,
    _shutdown: Arc<DropGuard>,
    stop: CancellationToken,
}

// No reference back to the task tracker or the assistant HTTP route.
#[derive(Clone)]
struct Gateway {
    gateway: Router,
    key: Option<Arc<str>>,
    failures: LaunchFailures,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Inspect,
    Sync {
        revision: Option<Uuid>,
        cursor: Option<Uuid>,
    },
    Edit {
        revision: Uuid,
        edit: Edit,
    },
    Image {
        id: Uuid,
    },
    Run {
        access: Access,
        input: Input,
    },
    Stop {
        topic: Uuid,
        id: Uuid,
    },
}

// Clients from before native access must explicitly upgrade and opt in.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Access {
    Native,
}

#[derive(Debug, thiserror::Error)]
enum Failure {
    #[error(transparent)]
    Session(#[from] liftgate_assistant_sessions::SessionError),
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
    #[error("interrupted")]
    Interrupted,
    #[error("assistant_mcp_unavailable")]
    NoTools,
    #[error("assistant_timeout")]
    Timeout,
}

fn error(status: StatusCode, code: &str) -> Response {
    (status, Json(json!({"error":{"code":code,"message":code}}))).into_response()
}

fn rejected(reason: Error) -> Response {
    let status = match reason {
        Error::Invalid | Error::Image | Error::Prompt => StatusCode::BAD_REQUEST,
        Error::Busy | Error::Changed | Error::Full => StatusCode::CONFLICT,
        Error::Storage(_) | Error::Io(_) | Error::Task(_) | Error::Format(_) => {
            StatusCode::INTERNAL_SERVER_ERROR
        }
    };
    error(status, &reason.to_string())
}

impl Assistant {
    #[must_use]
    pub fn new(
        gateway: Router,
        key: Option<Arc<str>>,
        failures: impl Fn(&str, u64) -> Vec<String> + Send + Sync + 'static,
    ) -> Self {
        let stop = CancellationToken::new();
        Self {
            owner: Gateway {
                gateway,
                key,
                failures: Arc::new(failures),
            },
            workspace: Arc::default(),
            admission: Arc::new(Semaphore::new(4)),
            discovery: Arc::new(Semaphore::new(4)),
            readers: Arc::new(Semaphore::new(32)),
            tasks: TaskTracker::new(),
            _shutdown: Arc::new(stop.clone().drop_guard()),
            stop,
        }
    }

    /// Caller authenticates and checks listener and browser origin. Admit before
    /// buffering uploads. A burst of thumbnails can queue without starving control.
    pub async fn handle(
        &self,
        launcher: Launcher,
        endpoint: SocketAddr,
        body: axum::body::Body,
    ) -> Response {
        let Ok(Ok(slot)) = tokio::time::timeout(
            Duration::from_secs(3),
            self.admission.clone().acquire_owned(),
        )
        .await
        else {
            return error(StatusCode::TOO_MANY_REQUESTS, "assistant_busy");
        };
        let body = match tokio::time::timeout(
            Duration::from_secs(30),
            axum::body::to_bytes(body, MAX_REQUEST),
        )
        .await
        {
            Ok(Ok(body)) => body,
            Ok(Err(_)) => return error(StatusCode::PAYLOAD_TOO_LARGE, "assistant_limit"),
            Err(_) => return error(StatusCode::REQUEST_TIMEOUT, "assistant_timeout"),
        };
        let parsed =
            tokio::task::spawn_blocking(move || serde_json::from_slice::<Request>(&body)).await;
        let Ok(Ok(request)) = parsed else {
            return error(StatusCode::BAD_REQUEST, "invalid_assistant_request");
        };
        if matches!(request, Request::Inspect) {
            drop(slot);
            let Ok(slot) = self.discovery.clone().try_acquire_owned() else {
                return error(StatusCode::TOO_MANY_REQUESTS, "assistant_busy");
            };
            return match tokio::time::timeout(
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
            };
        }
        let workspace = match self
            .workspace
            .get_or_try_init(|| Workspace::open(launcher.root.clone()))
            .await
        {
            Ok(workspace) => workspace.clone(),
            Err(err) => return rejected(err),
        };
        let result = match request {
            Request::Inspect => return error(StatusCode::BAD_REQUEST, "invalid_assistant_request"),
            Request::Sync { revision, cursor } => {
                drop(slot);
                let Ok(_reader) = self.readers.try_acquire() else {
                    return error(StatusCode::TOO_MANY_REQUESTS, "assistant_busy");
                };
                return match workspace.snapshot(revision, cursor).await {
                    Ok(bytes) => {
                        ([(header::CONTENT_TYPE, "application/json")], bytes).into_response()
                    }
                    Err(err) => rejected(err),
                };
            }
            Request::Image { id } => {
                return match workspace.image(id).await {
                    Ok(bytes) => {
                        ([(header::CONTENT_TYPE, "application/json")], bytes).into_response()
                    }
                    Err(err) => rejected(err),
                };
            }
            Request::Edit { revision, edit } => workspace.edit(revision, edit).await,
            Request::Stop { topic, id } => workspace.stop(topic, id).await,
            Request::Run {
                access: Access::Native,
                input,
            } => {
                if !endpoint.ip().is_loopback() {
                    return rejected(Error::Invalid);
                }
                let (accepted, receiver) = oneshot::channel();
                let owner = self.owner.clone();
                let shutdown = self.stop.child_token();
                // Admission and execution share one task. Even a disconnect during
                // the atomic start write cannot leave a claimed job without a worker.
                self.tasks.spawn(async move {
                    let job = workspace.begin(input).await;
                    drop(slot);
                    match job {
                        Ok(job) => {
                            let _ = accepted.send(Ok(()));
                            execute(owner, launcher, endpoint, workspace, job, shutdown).await;
                        }
                        Err(err) => {
                            let _ = accepted.send(Err(err));
                        }
                    }
                });
                let Ok(result) = receiver.await else {
                    return error(StatusCode::INTERNAL_SERVER_ERROR, "assistant_supervision");
                };
                result
            }
        };
        match result {
            Ok(()) => Json(json!({"accepted":true})).into_response(),
            Err(err) => rejected(err),
        }
    }
}

async fn execute(
    owner: Gateway,
    launcher: Launcher,
    endpoint: SocketAddr,
    workspace: Workspace,
    job: Job,
    shutdown: CancellationToken,
) {
    let Job {
        topic,
        id,
        selection,
        at,
        resume,
        history,
        prompt,
        images,
        stop,
        gate,
    } = job;
    let turn = Turn {
        launcher,
        endpoint,
        prompt,
        resume,
        history,
        images,
        segment: selection.segment,
        harness: selection.harness,
        model: selection.model,
    };
    let launch = format!("l{}", turn.segment.simple());
    let (events, mut updates) = mpsc::channel::<Update>(32);
    let _exclusive = gate.lock().await;
    let bindings = TaskTracker::new();
    let result = {
        let work = async {
            if stop.is_cancelled() {
                return Err(Failure::Closed);
            }
            let scope = format!("{}/{launch}", turn.harness.id());
            harness::run(&owner, turn, &events, &scope, &bindings).await
        };
        let timed = tokio::time::timeout(TURN_LIMIT, work);
        tokio::pin!(timed);
        loop {
            tokio::select! {
                biased;
                () = shutdown.cancelled() => break Err(Failure::Interrupted),
                () = stop.cancelled() => break Err(Failure::Closed),
                result = &mut timed => break result.unwrap_or(Err(Failure::Timeout)),
                Some(event) = updates.recv() => event.apply(&workspace, topic, id).await,
            }
        }
    };
    // Dropping a JoinHandle cannot cancel a blocking binding write. Wait
    // before a steering message can open that same native session again.
    bindings.close();
    bindings.wait().await;
    updates.close();
    while let Some(event) = updates.recv().await {
        event.apply(&workspace, topic, id).await;
    }
    for task in (owner.failures)(&launch, at)
        .into_iter()
        .filter(|id| tools::valid_id(id))
    {
        workspace
            .progress(topic, id, json!({"kind":"failed_request","task_id":task}))
            .await;
    }
    let _ = workspace
        .finish(topic, id, result.err().map(|err| err.to_string()))
        .await;
}
