//! A text-only turn on an explicit instance. Never enter chat history, auto-routing,
//! tool bridges, body diagnostics or response persistence.
use super::*;
use axum::{
    Extension,
    response::sse::{Event as SseEvent, KeepAlive, Sse},
};
use liftgate_translation::{Catalog, Choice, Event, Lease, MAX_OUTPUT, Rejection, Sessions, Turn};
use liftgate_types::{
    acp::{AcpPromptBlock, SessionUpdatePayload},
    config::{ModelId, SessionId},
    provider::ProviderId,
};
use tokio::task::JoinSet;
use tokio_stream::StreamExt;

mod http;
pub(super) enum Saved<B: AcpBackend> {
    Session(Warm<B>),
    Cache { key: String, turns: u64 },
}
enum Driver<B: AcpBackend> {
    Session(Arc<B>),
    Http,
}
pub(super) struct Warm<B: AcpBackend> {
    backend: Arc<B>,
    id: SessionId,
    worker: (Option<u32>, u64),
    turns: u64,
}

impl<B: AcpBackend> Drop for Warm<B> {
    fn drop(&mut self) {
        self.backend.abort_session_nonblocking(&self.id);
    }
}

pub(super) fn sessions<B: AcpBackend>(state: &AppState<B>) -> Arc<Sessions<Saved<B>>> {
    Sessions::new(state.config.limits.max_idle_sessions().get())
}

fn candidate<B: AcpBackend>(
    state: &AppState<B>,
    profile: ProviderProfileConfig,
) -> Option<(Choice, Driver<B>)> {
    if !profile.enabled {
        return None;
    }
    let registry = state.telemetry.provider_registry();
    let (driver, models) = if profile.driver == ProviderDriverKind::AgyAcp {
        let backend = state.agy_backends.cached_for(&registry, &profile)?;
        if backend.uses_client_workspace() {
            return None;
        }
        let models = backend
            .available_models()
            .into_iter()
            .filter_map(|m| ModelId::try_new(m.model_id).ok())
            .collect::<Vec<_>>();
        (Driver::Session(backend), models)
    } else if profile.driver == ProviderDriverKind::OpenAiResponses
        && registry.configured_for_discovery(&profile)
        && profile.effective_endpoint().is_some()
    {
        let models = registry
            .catalog_for(&profile.id)?
            .into_iter()
            .filter_map(|m| ModelId::try_new(m.id).ok())
            .collect::<Vec<_>>();
        (Driver::Http, models)
    } else {
        return None;
    };
    let mut revision = liftgate_provider_registry::launch_revision(
        &profile,
        registry.effective_proxy_for(&profile).as_ref(),
    );
    registry.stamp_account(profile.id.as_str(), &mut revision);
    revision.push_str("-translate1");
    let preferred = profile
        .title_model
        .filter(|id| models.contains(id))
        .or_else(|| {
            models
                .contains(&profile.default_model)
                .then_some(profile.default_model)
        })
        .or_else(|| models.first().cloned())?;
    Some((
        Choice {
            provider: profile.id,
            revision,
            models,
            preferred,
        },
        driver,
    ))
}

pub(super) async fn catalog<B: AcpBackend>(
    State(state): State<AppState<B>>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    if let Err(err) = check_auth(&headers, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    let registry = state.telemetry.provider_registry();
    // The user explicitly requested a refresh. A passive read never wakes a CLI.
    if method == Method::POST
        && let Some(profile) = registry.profile(&registry.active_provider())
        && profile.enabled
        && profile.driver == ProviderDriverKind::AgyAcp
    {
        let _ = resolve_agy_models(&state, &profile).await;
    }
    let translation_v1 = registry
        .profiles_with_effective_proxy()
        .into_iter()
        .filter_map(|(p, _)| candidate(&state, p).map(|(c, _)| c))
        .collect();
    Json(Catalog { translation_v1 }).into_response()
}

fn resolve<B: AcpBackend>(state: &AppState<B>, id: &ProviderId, turn: &Turn) -> Option<Driver<B>> {
    let profile = state.telemetry.provider_registry().profile(id)?;
    let (choice, backend) = candidate(state, profile)?;
    (choice.revision == turn.revision && choice.models.contains(&turn.model)).then_some(backend)
}

pub(super) async fn reset<B: AcpBackend>(
    State(state): State<AppState<B>>,
    Extension(pool): Extension<Arc<Sessions<Saved<B>>>>,
    request: Request,
) -> Response {
    let bytes = match read_authenticated_body(&state, request).await {
        Ok(bytes) => bytes,
        Err(err) => return err.into_openai_response(),
    };
    let Ok(id) = serde_json::from_slice::<liftgate_translation::Uuid>(&bytes) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    pool.reset(id);
    StatusCode::NO_CONTENT.into_response()
}

pub(super) async fn translate<B: AcpBackend>(
    State(state): State<AppState<B>>,
    Extension(pool): Extension<Arc<Sessions<Saved<B>>>>,
    Path(id): Path<ProviderId>,
    request: Request,
) -> Response {
    let bytes = match read_authenticated_body(&state, request).await {
        Ok(bytes) => bytes,
        Err(e) => return e.into_openai_response(),
    };
    let Ok(turn) = serde_json::from_slice::<Turn>(&bytes) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if !turn.valid() {
        return StatusCode::BAD_REQUEST.into_response();
    }
    if resolve(&state, &id, &turn).is_none() {
        return StatusCode::CONFLICT.into_response();
    }
    let lease = match pool.checkout(id.clone(), &turn) {
        Ok(lease) => lease,
        Err(Rejection::Busy) => return StatusCode::TOO_MANY_REQUESTS.into_response(),
        Err(Rejection::Duplicate) => return StatusCode::CONFLICT.into_response(),
    };
    let (tx, rx) = mpsc::channel(16);
    let mut tasks = JoinSet::new();
    tasks.spawn(async move {
        let timeout = Duration::from_secs(state.config.limits.turn_timeout_secs().get());
        let result = tokio::time::timeout(timeout, run(&state, &id, turn, lease, &tx)).await;
        let event = match result {
            Ok(Ok(done)) => done,
            Ok(Err(reason)) => Event::Failed {
                reason: reason.into(),
            },
            Err(_) => Event::Failed {
                reason: "timeout".into(),
            },
        };
        let _ = tx.send(event).await;
    });
    // Dropping the HTTP stream aborts its task and retires an unfinished lease.
    let stream = ReceiverStream::new(rx).map(move |event| {
        let _owner = &tasks;
        Ok::<_, Infallible>(
            SseEvent::default()
                .event("translation")
                .data(json!(event).to_string()),
        )
    });
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

async fn run<B: AcpBackend>(
    state: &AppState<B>,
    id: &ProviderId,
    turn: Turn,
    mut lease: Lease<Saved<B>>,
    tx: &mpsc::Sender<Event>,
) -> Result<Event, &'static str> {
    let permit = liftgate_resource_budget::Permit::wait_for_turn()
        .await
        .ok_or("busy")?;
    let backend = match resolve(state, id, &turn).ok_or("stale")? {
        Driver::Session(backend) => backend,
        Driver::Http => return http::run(state, id, turn, lease, tx).await,
    };
    let _worker = state
        .pool
        .prepare_worker(&backend, Some(&state.agy_backends), permit)
        .await;
    let worker = || {
        let telemetry = backend.process_telemetry("", "");
        (telemetry.pid, telemetry.started_at_unix_ms)
    };
    let valid = matches!(&lease.session, Some(Saved::Session(warm))
        if Arc::ptr_eq(&warm.backend, &backend) && warm.worker == worker() && !backend.needs_worker());
    if !valid {
        lease.session = None;
    }
    let reused = lease.session.is_some();
    if !reused {
        let new = backend
            .create_session(turn.purpose.rules())
            .await
            .map_err(|_| "unavailable")?;
        let warm = Warm {
            backend: backend.clone(),
            id: new.session_id,
            worker: worker(),
            turns: 0,
        };
        if !new
            .models
            .available_models
            .iter()
            .any(|m| m.model_id == turn.model.as_str())
        {
            return Err("stale");
        }
        if new.models.current_model_id.as_deref() != Some(turn.model.as_str()) {
            backend
                .set_session_model(&warm.id, &turn.model)
                .await
                .map_err(|_| "model")?;
        }
        lease.session = Some(Saved::Session(warm));
    }
    let Some(Saved::Session(warm)) = lease.session.as_mut() else {
        return Err("unavailable");
    };
    if !matches!(resolve(state, id, &turn), Some(Driver::Session(current)) if Arc::ptr_eq(&current, &backend))
    {
        return Err("stale");
    }
    let usage = stream_translation(
        warm,
        &turn,
        tx,
        state.config.limits.channel_capacity().get(),
    )
    .await?;
    warm.turns += 1;
    let event = Event::Completed {
        reused,
        mode: None,
        turn: warm.turns,
        prompt_tokens: usage.total_prompt_tokens(),
        cached_tokens: usage.cached_read_tokens,
        cache_hit_bps: usage.cache_hit_bps(),
    };
    lease.commit();
    Ok(event)
}

async fn stream_translation<B: AcpBackend>(
    warm: &Warm<B>,
    turn: &Turn,
    tx: &mpsc::Sender<Event>,
    capacity: usize,
) -> Result<AcpUsage, &'static str> {
    let (updates, mut rx) = mpsc::channel(capacity);
    let blocks = [AcpPromptBlock::Text {
        text: turn.document(),
    }];
    let (result, bytes) = {
        let prompt = warm.backend.start_prompt_with_tools(
            &warm.id,
            &blocks,
            updates,
            crate::acp_client::PromptTools {
                deny_all: true,
                ..Default::default()
            },
        );
        tokio::pin!(prompt);
        let mut bytes = 0usize;
        let mut result = None;
        let mut closed = false;
        while !closed || result.is_none() {
            // The final RPC result can race queued notifications. Drain them
            // before returning the lease, but deliver each text delta immediately.
            let update = tokio::select! {
                done = &mut prompt, if result.is_none() => {
                    result = Some(done.map_err(|_| "upstream")?);
                    continue;
                }
                next = rx.recv(), if !closed => next,
            };
            match update {
                Some(SessionUpdatePayload::AgentMessageChunk { content })
                    if !content.text.is_empty() =>
                {
                    bytes = bytes.saturating_add(content.text.len());
                    if bytes > MAX_OUTPUT {
                        return Err("too_long");
                    }
                    tx.send(Event::Delta { text: content.text })
                        .await
                        .map_err(|_| "cancelled")?;
                }
                Some(
                    SessionUpdatePayload::ToolCall(_) | SessionUpdatePayload::ToolCallUpdate(_),
                ) => return Err("tool"),
                Some(SessionUpdatePayload::Error { .. }) => return Err("upstream"),
                None => closed = true,
                _ => {}
            }
        }
        let result = result.ok_or("incomplete")?;
        (result, bytes)
    };
    if bytes == 0
        || result.stop_reason != "end_turn"
        || result
            .error
            .as_ref()
            .is_some_and(|e| !matches!(e.get().trim(), "null" | "{}"))
    {
        return Err("incomplete");
    }
    Ok(result.usage)
}
