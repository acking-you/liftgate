//! What agents use to find their way: the guide (`/api/guide`, `/api/guide/{topic}`), the
//! OpenAPI document, `/llms.txt`, and MCP (`POST /mcp`), whose tools run the gateway's own
//! operations through its router. The guide and documents hold no state and no secrets.

use axum::Router;
use bytes::Bytes;
use liftgate_mcp_gateway::{DecodeError, Outcome, Packet};
use tokio_stream::{self as stream, StreamExt as _};
use tower::ServiceExt as _;

use super::*;
use crate::provider_runtime::{HEADER_OPTIMIZATION_MODE, HEADER_PROVIDER_ID};

/// The largest answer a tool returns.
const MAX_TOOL_ANSWER_BYTES: usize = 4 * 1024 * 1024;

fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Only the protected listener can attest the external scheme. It has already
/// checked the exact Host and removed the forwarding headers.
fn base_url(req: &Request) -> String {
    let scheme = if req
        .extensions()
        .get::<liftgate_web_access::VerifiedAccess>()
        .is_some()
    {
        "https"
    } else {
        "http"
    };
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .filter(|h| {
            !h.is_empty()
                && h.bytes().all(|b| {
                    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':' | b'[' | b']')
                })
        })
        .unwrap_or("127.0.0.1:8787");
    format!("{scheme}://{host}")
}

pub(super) async fn handle_guide<B: AcpBackend>(
    State(state): State<AppState<B>>,
    req: Request,
) -> Response {
    Json(liftgate_api_catalog::guide_index(
        version(),
        &base_url(&req),
        state.config.api_key.is_some(),
    ))
    .into_response()
}

pub(super) async fn handle_guide_topic(Path(topic): Path<String>) -> Response {
    match liftgate_api_catalog::topic(topic.trim_end_matches(".md")) {
        Some(t) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/markdown; charset=utf-8")],
            t.markdown,
        )
            .into_response(),
        None => not_found(format!("guide topic {topic}")),
    }
}

pub(super) async fn handle_openapi<B: AcpBackend>(
    State(state): State<AppState<B>>,
    req: Request,
) -> Response {
    Json(liftgate_api_catalog::openapi_with_auth(
        version(),
        &base_url(&req),
        state.config.api_key.is_some(),
    ))
    .into_response()
}

pub(super) async fn handle_llms_txt(req: Request) -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        liftgate_api_catalog::llms_txt(&base_url(&req)),
    )
        .into_response()
}

/// `POST /mcp`: MCP over Streamable HTTP, answering JSON. A tool call becomes the operation it
/// names, run through `router` with the caller's credentials and launch scope, as an agent.
pub(super) async fn handle_mcp<B: AcpBackend>(
    state: AppState<B>,
    router: Router,
    req: Request,
) -> Response {
    if req.method() != Method::POST {
        return (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "POST")]).into_response();
    }
    if !dashboard_origin_ok(req.headers(), state.config.api_key.is_some()) {
        return forbidden_origin_response();
    }
    if let Some(version) = req
        .headers()
        .get("mcp-protocol-version")
        .and_then(|v| v.to_str().ok())
        && !liftgate_mcp_gateway::supports_version(version)
    {
        return error_response(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "unsupported_protocol_version",
            format!("MCP protocol version {version} is not supported"),
            None,
        );
    }
    let caller = host::Caller::from_request(&req);
    let forwarded: HeaderMap = [
        header::AUTHORIZATION,
        header::HeaderName::from_static("x-api-key"),
        header::HeaderName::from_static(crate::provider_runtime::HEADER_LAUNCH),
        header::HeaderName::from_static(HEADER_PROVIDER_ID),
        header::HeaderName::from_static(HEADER_OPTIMIZATION_MODE),
        header::HOST,
    ]
    .into_iter()
    .filter_map(|name| req.headers().get(&name).cloned().map(|v| (name, v)))
    .collect();
    let raw = match read_authenticated_body(&state, req).await {
        Ok(raw) => raw,
        Err(err) => return err.into_openai_response(),
    };
    let packet = match liftgate_mcp_gateway::decode(&raw, state.config.limits.channel_capacity()) {
        Ok(packet) => packet,
        Err(DecodeError::InvalidJson(_)) => {
            return Json(liftgate_mcp_gateway::parse_error()).into_response();
        }
        Err(DecodeError::TooManyMessages) => {
            return error_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                "invalid_request_error",
                "mcp_batch_too_large",
                "MCP batch exceeds channel_capacity. No calls were run.".into(),
                None,
            );
        }
    };
    drop(raw);
    let listing = packet.requests_tools();
    let images = !listing
        || images::model_ids(&state, "/v1/images/models", &forwarded)
            .is_ok_and(|ids| !ids.is_empty());
    let terminals = if listing {
        match &caller {
            Some(caller) => caller.can_list_terminals(&state.config).await,
            None => false,
        }
    } else {
        // Invocation still checks the device and grant against the requested session.
        caller.as_ref().is_some_and(host::Caller::has_proof)
    };
    let transport = Transport {
        router,
        caller,
        forwarded,
        terminals,
        images,
    };
    let mut response = match packet {
        Packet::Single(message) => match transport.reply(&message).await {
            Some(reply) => Json(reply).into_response(),
            None => StatusCode::ACCEPTED.into_response(),
        },
        Packet::Batch(messages) => transport.batch(messages).await,
    };
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn element(prefix: u8, reply: &Value) -> Result<Bytes, serde_json::Error> {
    let mut bytes = Vec::with_capacity(256);
    bytes.push(prefix);
    serde_json::to_writer(&mut bytes, reply)?;
    Ok(Bytes::from(bytes))
}

struct Transport {
    router: Router,
    caller: Option<host::Caller>,
    forwarded: HeaderMap,
    terminals: bool,
    images: bool,
}

impl Transport {
    async fn batch(self, messages: Vec<Value>) -> Response {
        let mut messages = messages.into_iter();
        let first = loop {
            let Some(message) = messages.next() else {
                return StatusCode::ACCEPTED.into_response();
            };
            if let Some(reply) = self.reply(&message).await {
                break reply;
            }
        };
        // Emit one JSON array incrementally. A slow client applies backpressure
        // before the next operation runs. Notifications contribute no element.
        let transport = Arc::new(self);
        let rest = stream::iter(messages)
            .then(move |message| {
                let transport = Arc::clone(&transport);
                async move { transport.reply(&message).await.map(|v| element(b',', &v)) }
            })
            .filter_map(std::convert::identity);
        let body = stream::once(element(b'[', &first))
            .chain(rest)
            .chain(stream::once(Ok(Bytes::from_static(b"]"))));
        (
            [(header::CONTENT_TYPE, "application/json")],
            axum::body::Body::from_stream(body),
        )
            .into_response()
    }

    async fn reply(&self, message: &Value) -> Option<Value> {
        match liftgate_mcp_gateway::handle_visible(message, version(), |op| match op.tag {
            _ if op.path == liftgate_mcp_gateway::IMAGE_PATH => self.images,
            liftgate_api_catalog::Tag::Host => self.caller.is_some(),
            liftgate_api_catalog::Tag::Terminal => self.terminals,
            _ => true,
        }) {
            Outcome::Reply(reply) => Some(reply),
            Outcome::Accepted => None,
            Outcome::Call(call) => {
                // A previous long poll in this batch can outlive a paired device.
                if self
                    .caller
                    .as_ref()
                    .and_then(host::Caller::device)
                    .is_some_and(|device| !device.active())
                {
                    return Some(call.finish(403, br#"{"error":{"code":"device_expired","message":"Device authorization ended"}}"#));
                }
                let (status, body) =
                    run_operation(&self.router, &self.forwarded, &call, self.caller.as_ref()).await;
                Some(call.finish(status, &body))
            }
        }
    }
}

async fn run_operation(
    router: &Router,
    forwarded: &HeaderMap,
    call: &liftgate_mcp_gateway::ApiCall,
    caller: Option<&host::Caller>,
) -> (u16, Bytes) {
    let mut builder = axum::http::Request::builder()
        .method(call.method.as_str())
        .uri(&call.path_and_query)
        .header("x-liftgate-client", "agent");
    // Only host operations receive the operator proof. Never forward the raw
    // terminal key into a tool request or another gateway operation.
    if call.path_and_query.starts_with("/api/host/")
        && let Some(caller) = caller
    {
        builder = builder.extension(caller.clone());
    } else if call.path_and_query == "/api/guide"
        && let Some(device) = caller.and_then(host::Caller::device)
    {
        // Guide URLs must match direct REST discovery even through MCP.
        builder = builder.extension(device.clone());
    }
    for (name, value) in forwarded {
        if matches!(name.as_str(), HEADER_PROVIDER_ID | HEADER_OPTIMIZATION_MODE)
            && call.path_and_query != liftgate_mcp_gateway::IMAGE_PATH
        {
            continue;
        }
        builder = builder.header(name, value);
    }
    let body = match &call.body {
        Some(body) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            axum::body::Body::from(serde_json::to_vec(body).unwrap_or_default())
        }
        None => axum::body::Body::empty(),
    };
    let Ok(request) = builder.body(body) else {
        return (400, Bytes::from_static(br#"{"error":{"code":"invalid_request","message":"the tool's arguments make no valid request"}}"#));
    };
    let response = match router.clone().oneshot(request).await {
        Ok(response) => response,
        Err(never) => match never {},
    };
    let status = response.status().as_u16();
    let limit = if call.path_and_query == liftgate_mcp_gateway::IMAGE_PATH {
        liftgate_types::config::MAX_IMAGE_RESPONSE_BYTES
    } else {
        MAX_TOOL_ANSWER_BYTES
    };
    match axum::body::to_bytes(response.into_body(), limit).await {
        Ok(bytes) => (status, bytes),
        Err(_) => (
            502,
            Bytes::from_static(br#"{"error":{"code":"answer_too_large","message":"the operation's answer is larger than a tool result may be"}}"#),
        ),
    }
}
