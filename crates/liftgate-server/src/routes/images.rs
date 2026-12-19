//! OpenAI-compatible image transport. Keep image and chat model catalogs separate.

use super::*;
use crate::provider_runtime::{
    GatewayDirectory, ResolvedRequestProvider,
    images::{Delivery, Driver, Error as ImageError},
};
use liftgate_images::{GenerationParams, ImageRequest, ImageResponse};
use liftgate_route_graph::InstanceDirectory as _;
use serde::Serialize;

type Events = mpsc::Sender<Result<Bytes, Infallible>>;

pub(super) async fn models<B: AcpBackend>(
    State(state): State<AppState<B>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if let Err(err) = check_auth(&headers, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    let models = match model_ids(&state, uri.path(), &headers) {
        Ok(models) => models,
        Err(err) => return err.into_openai_response(),
    };
    let data: Vec<_> = models
        .into_iter()
        .map(|id| json!({"id":id, "object":"model", "owned_by":"liftgate"}))
        .collect();
    Json(json!({"object":"list","data":data})).into_response()
}

/// Keep REST and MCP discovery on the same route and readiness policy.
pub(super) fn model_ids<B: AcpBackend>(
    state: &AppState<B>,
    path: &str,
    headers: &HeaderMap,
) -> Result<Vec<String>, GatewayError> {
    let scope = RequestScope::from_request(path, headers)?;
    let registry = state.telemetry.provider_registry();
    let dir = GatewayDirectory::current(&registry, None, &state.telemetry).for_images();
    if let Some(id) = scope.instance() {
        preferred_profile(state, &scope, headers)?;
        if dir.ready(id) && scope.delegate.as_ref().is_none_or(|owner| owner == id) {
            Ok(dir.models(id).to_vec())
        } else {
            Ok(Vec::new())
        }
    } else {
        registry.routing().instances_changed(&dir);
        let catalog = registry.routing().catalog_for(
            &scope.catalog_request(headers),
            &dir,
            unix_timestamp_ms(),
        )?;
        Ok(catalog
            .models
            .into_iter()
            .filter(|m| {
                !m.qualified
                    && m.listed
                    && m.served_by.iter().any(|s| {
                        s.ready
                            && scope
                                .delegate
                                .as_ref()
                                .is_none_or(|owner| owner == &s.instance)
                    })
                    && Driver::canonical_model(&m.id).is_some()
            })
            .map(|m| m.id)
            .collect())
    }
}

fn invalid(message: &str) -> Response {
    error_response(
        StatusCode::BAD_REQUEST,
        "invalid_request_error",
        "invalid_image_request",
        message.to_owned(),
        None,
    )
}

/// Once dispatch starts, replaying a 429 or 5xx could bill an earlier image
/// in the same batch again. Make this explicit to SDKs that retry by default.
pub(super) fn generation_error(err: GatewayError) -> Response {
    let mut response = err.into_openai_response();
    response
        .headers_mut()
        .insert("x-should-retry", HeaderValue::from_static("false"));
    response
}

pub(super) async fn generate<B: AcpBackend>(
    State(state): State<AppState<B>>,
    req: Request,
) -> Response {
    let path = req.uri().path().to_owned();
    let headers = req.headers().clone();
    let params = match read_authenticated_json_body::<GenerationParams, _>(&state, req).await {
        Ok(params) => params,
        Err(GatewayError::InvalidBody {
            source: RequestBodyError::MalformedJson { .. },
        }) => {
            return invalid(
                "Supply an image prompt and supported Images API options. Use output_format png, jpeg or webp. Use background auto, opaque or transparent and describe colors in the prompt.",
            );
        }
        Err(err) => return err.into_openai_response(),
    };
    let request = match ImageRequest::try_from(params) {
        Ok(request) => request,
        Err(err) => return invalid(&err.to_string()),
    };
    let scope = match RequestScope::from_request(&path, &headers) {
        Ok(scope) => scope,
        Err(err) => return err.into_openai_response(),
    };
    let registry = state.telemetry.provider_registry();
    let mut pinned = None;
    if let Some(id) = scope.instance().or(scope.delegate.as_ref())
        && let Some(profile) = registry.profile(id)
    {
        pinned = Driver::for_profile(&registry, &profile);
        if pinned.is_none() {
            return invalid(
                "This instance does not offer image generation. Select an image-capable provider.",
            );
        }
    }
    // Leave an unpinned default open until the graph has chosen an image
    // provider. A new provider's default need not be the same as agy's.
    let model = match request.options.model.as_deref() {
        None | Some("auto") => pinned.and_then(|d| d.select(None)),
        Some(name) => {
            let Some(id) = Driver::canonical_model(name) else {
                return error_response(
                    StatusCode::NOT_FOUND,
                    "invalid_request_error",
                    "model_not_found",
                    "Unknown image model. See GET /v1/images/models.".to_owned(),
                    None,
                );
            };
            Some(id)
        }
    };
    let keys = TurnKeys {
        keys: scope.catalog_request(&headers).keys,
        ..Default::default()
    };
    let turn = match state.with_directory(|registry, dir| {
        // An image must not change the coding session's provider or model.
        registry.route_turn(&scope, keys, None, model, false, true, &dir.for_images())
    }) {
        Ok(turn) => turn,
        Err(err) => return err.into_openai_response(),
    };
    let stream = request.options.stream;
    let work = move |sink: Option<Events>| async move {
        let registry = state.telemetry.provider_registry();
        let result = if turn.pick.model.as_deref().is_none_or(|m| model == Some(m)) {
            execute(
                &state,
                &turn.resolved,
                request,
                Origin::Images {
                    route: &turn.routed,
                    events: sink.as_ref(),
                },
            )
            .await
        } else {
            Err(ImageError::Unavailable.gateway_error())
        };
        match &result {
            Ok(_) => {
                registry
                    .routing()
                    .succeeded(turn.routed, None, unix_timestamp_ms(), None);
            }
            Err(err) => turn.abandon(&registry, err),
        }
        result
    };
    if stream {
        let (tx, rx) = mpsc::channel(1);
        tokio::spawn(async move {
            let result = tokio::select! {
                biased;
                () = tx.closed() => return,
                result = work(Some(tx.clone())) => result,
            };
            if let Err(err) = result {
                let (_, code) = err.stable_kind();
                send_sse_frame(
                    &tx,
                    "error",
                    &json!({"type":"error","code":code,"message":err.openai_client_message()}),
                )
                .await;
            }
        });
        sse_body_response(rx)
    } else {
        match work(None).await {
            Ok(image) => ([(header::CACHE_CONTROL, "no-store")], Json(image)).into_response(),
            Err(err) => generation_error(err),
        }
    }
}

// Serialize a borrowed final image instead of cloning the base64 into a Value.
#[derive(Serialize)]
struct Completed<'a> {
    r#type: &'static str,
    created_at: u64,
    output_index: usize,
    b64_json: &'a str,
    output_format: liftgate_images::Format,
    background: liftgate_images::Background,
    size: &'a str,
    usage: &'a liftgate_images::Usage,
}

async fn deliver(
    sink: &Events,
    output_index: usize,
    image: &ImageResponse,
) -> Result<(), ImageError> {
    let item = image.data.first().ok_or(ImageError::Unavailable)?;
    let event = "image_generation.completed";
    let frame = Completed {
        r#type: event,
        created_at: image.created,
        output_index,
        b64_json: &item.b64_json,
        output_format: image.output_format,
        background: image.background,
        size: &image.size,
        usage: &image.usage,
    };
    if !send_sse_frame(sink, event, &frame).await {
        return Err(ImageError::Cancelled);
    }
    Ok(())
}

struct Batch<'a> {
    sink: Option<&'a Events>,
    result: Option<ImageResponse>,
}

impl Delivery for Batch<'_> {
    async fn push(&mut self, index: usize, mut image: ImageResponse) -> Result<(), ImageError> {
        if let Some(tx) = self.sink {
            deliver(tx, index, &image).await?;
            // Keep only usage and metadata once the event owns the pixels.
            image.data.clear();
        }
        match &mut self.result {
            Some(output) => output.append(image),
            None => self.result = Some(image),
        }
        Ok(())
    }
}

pub(super) enum Origin<'a> {
    Images {
        route: &'a liftgate_routing::Routed,
        events: Option<&'a Events>,
    },
    Responses {
        item_id: &'a str,
        stream: bool,
    },
}

/// Reuse the selected instance, including its account and proxy. A hosted
/// Responses call never reselects another provider after the planner runs.
pub(super) async fn execute<B: AcpBackend>(
    state: &AppState<B>,
    resolved: &ResolvedRequestProvider,
    mut request: ImageRequest,
    origin: Origin<'_>,
) -> Result<ImageResponse, GatewayError> {
    let profile = &resolved.profile;
    let driver = Driver::for_profile(&state.telemetry.provider_registry(), profile)
        .ok_or_else(|| ImageError::Unavailable.gateway_error())?;
    let model = driver
        .select(request.options.model.as_deref())
        .ok_or_else(|| ImageError::Unavailable.gateway_error())?;
    request.options.model = Some(model.to_owned());
    let (id, stream, sink) = match origin {
        Origin::Images { events, .. } => (
            format!("img_{}", generate_short_nonce()),
            events.is_some(),
            events,
        ),
        Origin::Responses { item_id, stream } => (item_id.to_owned(), stream, None),
    };
    // The chat task covers planning only. Track actual inference independently
    // using the hosted output item id, without retaining prompts or pixels.
    let task = state.telemetry.begin_task(
        id,
        TaskProtocol::OpenaiResponses,
        stream,
        model.to_owned(),
        None,
        &[],
    );
    task.set_provider_and_optimization(
        profile.id.as_str(),
        resolved.route,
        resolved.optimization.mode(),
    );
    if let Origin::Images { route, .. } = origin {
        state.telemetry.tag_task_route(
            task.task_id(),
            Some(route.graph.id.clone()),
            Some(route.trace_id.clone()),
            route.session.as_ref().map(ToString::to_string),
        );
    }
    task.mark_thinking_ttft();
    let timeout = Duration::from_secs(state.config.limits.turn_timeout_secs().get());
    let mut batch = Batch { sink, result: None };
    let run = driver.run(state, profile, request, &mut batch);
    let result = match tokio::time::timeout(timeout, run).await {
        Ok(Ok(())) => batch
            .result
            .ok_or_else(|| ImageError::Unavailable.gateway_error()),
        Ok(Err(err)) => {
            // A malformed CLI frame may put provider text in the source error.
            tracing::warn!(error=%err, "image generation failed");
            Err(err.gateway_error())
        }
        Err(_) => Err(GatewayError::from(AcpError::TurnTimeout {
            seconds: timeout.as_secs(),
        })),
    };
    match &result {
        Ok(image) => task.complete(
            "completed".into(),
            AcpUsage {
                input_tokens: image.usage.input_tokens,
                output_tokens: image.usage.output_tokens,
                total_tokens: image.usage.total_tokens,
                ..Default::default()
            },
        ),
        Err(err) => task.fail_with_context(err.openai_client_message(), None),
    };
    result
}
