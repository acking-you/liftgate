//! What agents use to find their way: the guide (`/api/guide`, `/api/guide/{topic}`), the
//! OpenAPI document, `/llms.txt`, and MCP (`POST /mcp`), whose tools run the gateway's own
//! operations through its router. The guide and documents hold no state and no secrets.

use axum::Router;
use tower::ServiceExt as _;

use super::*;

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
    let forwarded: Vec<(header::HeaderName, HeaderValue)> = [
        header::AUTHORIZATION,
        header::HeaderName::from_static("x-api-key"),
        header::HeaderName::from_static(crate::provider_runtime::HEADER_LAUNCH),
        header::HOST,
    ]
    .into_iter()
    .filter_map(|name| req.headers().get(&name).cloned().map(|v| (name, v)))
    .collect();
    let raw = match read_authenticated_body(&state, req).await {
        Ok(raw) => raw,
        Err(err) => return err.into_openai_response(),
    };
    let Ok(message) = serde_json::from_slice::<Value>(&raw) else {
        return Json(liftgate_mcp_gateway::parse_error()).into_response();
    };
    let (messages, batch) = match message {
        Value::Array(items) => (items, true),
        single => (vec![single], false),
    };
    let terminals = if messages
        .iter()
        .any(|m| m.get("method").and_then(Value::as_str) == Some("tools/list"))
    {
        match &caller {
            Some(caller) => caller.can_list_terminals(&state.config).await,
            None => false,
        }
    } else {
        // Invocation still checks the device and grant against the requested session.
        caller.as_ref().is_some_and(host::Caller::has_proof)
    };
    let mut replies = Vec::with_capacity(messages.len());
    for message in &messages {
        match liftgate_mcp_gateway::handle_visible(message, version(), |op| match op.tag {
            liftgate_api_catalog::Tag::Host => caller.is_some(),
            liftgate_api_catalog::Tag::Terminal => terminals,
            _ => true,
        }) {
            liftgate_mcp_gateway::Outcome::Reply(reply) => replies.push(reply),
            liftgate_mcp_gateway::Outcome::Accepted => {}
            liftgate_mcp_gateway::Outcome::Call(call) => {
                let (status, body) =
                    run_operation(&router, &forwarded, &call, caller.as_ref()).await;
                replies.push(call.finish(status, &body));
            }
        }
    }
    let mut response = match (replies.len(), batch) {
        (0, _) => StatusCode::ACCEPTED.into_response(),
        (_, true) => Json(Value::Array(replies)).into_response(),
        (_, false) => Json(replies.into_iter().next().unwrap_or(Value::Null)).into_response(),
    };
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

async fn run_operation(
    router: &Router,
    forwarded: &[(header::HeaderName, HeaderValue)],
    call: &liftgate_mcp_gateway::ApiCall,
    caller: Option<&host::Caller>,
) -> (u16, Vec<u8>) {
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
        return (400, br#"{"error":{"code":"invalid_request","message":"the tool's arguments make no valid request"}}"#.to_vec());
    };
    let response = match router.clone().oneshot(request).await {
        Ok(response) => response,
        Err(never) => match never {},
    };
    let status = response.status().as_u16();
    match axum::body::to_bytes(response.into_body(), MAX_TOOL_ANSWER_BYTES).await {
        Ok(bytes) => (status, bytes.to_vec()),
        Err(_) => (
            502,
            br#"{"error":{"code":"answer_too_large","message":"the operation's answer is larger than a tool result may be"}}"#.to_vec(),
        ),
    }
}
