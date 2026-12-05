use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use serde_json::value::RawValue;

use super::*;

#[derive(Deserialize)]
struct WsInboundEnvelope<'a> {
    #[serde(rename = "type", default)]
    event_type: Option<Cow<'a, str>>,
    #[serde(default, borrow)]
    response: Option<&'a RawValue>,
}

/// Upgrades an authenticated `GET /v1/responses` WebSocket connection.
pub(super) async fn handle_responses_ws<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
    ws: Result<WebSocketUpgrade, axum::extract::ws::rejection::WebSocketUpgradeRejection>,
) -> Response {
    if let Err(err) = check_auth(&headers, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    let upgrade = match ws {
        Ok(u) => u,
        Err(rej) => return rej.into_response(),
    };
    let req_uri_path = uri.path().to_owned();
    let max_body = state.config.limits.max_body_bytes().get();
    upgrade
        .max_message_size(max_body)
        .max_frame_size(max_body)
        .on_upgrade(move |socket| run_responses_ws(socket, state, req_uri_path, headers))
}

async fn run_responses_ws<B: AcpBackend>(
    mut socket: WebSocket,
    state: AppState<B>,
    req_uri_path: String,
    req_headers: HeaderMap,
) {
    let max_body = state.config.limits.max_body_bytes().get();
    while let Some(msg_res) = socket.recv().await {
        let msg = match msg_res {
            Ok(m) => m,
            Err(_) => break,
        };
        match msg {
            Message::Text(text) => {
                if text.len() > max_body {
                    let err = GatewayError::PayloadTooLarge {
                        max_bytes: max_body,
                    };
                    if !send_ws_error(&mut socket, &err).await {
                        break;
                    }
                    continue;
                }
                if !handle_ws_create_frame(&mut socket, &state, &req_uri_path, &req_headers, &text)
                    .await
                {
                    break;
                }
            }
            Message::Binary(bytes) => {
                if bytes.len() > max_body {
                    let err = GatewayError::PayloadTooLarge {
                        max_bytes: max_body,
                    };
                    if !send_ws_error(&mut socket, &err).await {
                        break;
                    }
                    continue;
                }
                let Ok(text) = std::str::from_utf8(&bytes) else {
                    if !send_ws_custom_error(
                        &mut socket,
                        "invalid_request_error",
                        "WebSocket binary frames must contain UTF-8 JSON",
                    )
                    .await
                    {
                        break;
                    }
                    continue;
                };
                if !handle_ws_create_frame(&mut socket, &state, &req_uri_path, &req_headers, text)
                    .await
                {
                    break;
                }
            }
            Message::Ping(payload) => {
                if socket.send(Message::Pong(payload)).await.is_err() {
                    break;
                }
            }
            Message::Pong(_) => {}
            Message::Close(_) => {
                drain_ws_close(&mut socket).await;
                break;
            }
        }
    }
}

async fn handle_ws_create_frame<B: AcpBackend>(
    socket: &mut WebSocket,
    state: &AppState<B>,
    req_uri_path: &str,
    req_headers: &HeaderMap,
    raw_text: &str,
) -> bool {
    let payload_str = match serde_json::from_str::<WsInboundEnvelope<'_>>(raw_text) {
        Ok(env) => {
            if let Some(kind) = env.event_type.as_deref()
                && kind != "response.create"
            {
                return send_ws_custom_error(
                    socket,
                    "unsupported_event",
                    &format!(
                        "unsupported WebSocket event type `{kind}`; expected `response.create`"
                    ),
                )
                .await;
            }
            env.response.map_or(raw_text, RawValue::get)
        }
        Err(_) => raw_text,
    };

    match prepare_openai_response_turn(state, req_uri_path, req_headers, payload_str.as_bytes())
        .await
    {
        Ok(PreparedResponseOutcome::Ready(prepared)) => {
            let PreparedResponseTurn {
                turn_stream,
                base_resp,
                render_opts,
                codex_rollover,
                is_stream: _,
                channel_cap,
            } = *prepared;
            let (ws_tx, ws_rx) = mpsc::channel::<String>(channel_cap);
            let pool = Arc::clone(&state.pool);
            let task = tokio::spawn(async move {
                drive_openai_responses_stream(
                    turn_stream,
                    base_resp,
                    render_opts,
                    pool,
                    ResponseFrameTx::WsJson(ws_tx),
                    codex_rollover,
                )
                .await;
            });
            let ok = forward_ws_json_frames(socket, ws_rx).await;
            if !ok {
                task.abort();
            }
            let _ = task.await;
            ok
        }
        Ok(PreparedResponseOutcome::Rollover {
            base_resp,
            usage,
            is_stream: _,
            channel_cap,
        }) => {
            let (ws_tx, ws_rx) = mpsc::channel::<String>(channel_cap.max(3));
            let sink = ResponseFrameTx::WsJson(ws_tx);
            let task = tokio::spawn(async move {
                emit_openai_rollover_frames(&sink, *base_resp, usage).await;
            });
            let ok = forward_ws_json_frames(socket, ws_rx).await;
            if !ok {
                task.abort();
            }
            let _ = task.await;
            ok
        }
        Err(err) => send_ws_error(socket, &err).await,
    }
}

async fn forward_ws_json_frames(socket: &mut WebSocket, mut ws_rx: mpsc::Receiver<String>) -> bool {
    loop {
        tokio::select! {
            biased;
            maybe_frame = ws_rx.recv() => {
                match maybe_frame {
                    Some(frame) => {
                        if socket.send(Message::Text(frame.into())).await.is_err() {
                            return false;
                        }
                    }
                    None => return true,
                }
            }
            inbound = socket.recv() => {
                match inbound {
                    Some(Ok(Message::Ping(payload))) => {
                        if socket.send(Message::Pong(payload)).await.is_err() {
                            return false;
                        }
                    }
                    Some(Ok(Message::Pong(_))) => {}
                    Some(Ok(Message::Close(_))) => {
                        drain_ws_close(socket).await;
                        return false;
                    }
                    Some(Err(_)) | None => return false,
                    Some(Ok(Message::Text(_) | Message::Binary(_))) => {
                        if !send_ws_custom_error(
                            socket,
                            "turn_in_progress",
                            "wait for the active response to complete before sending another request",
                        )
                        .await
                        {
                            return false;
                        }
                    }
                }
            }
        }
    }
}

/// Drives `tokio-tungstenite`'s underlying `read()` loop once more after receiving a peer
/// `Close` frame so the automatically queued RFC 6455 close reply is flushed before dropping
/// the upgraded socket.
async fn drain_ws_close(socket: &mut WebSocket) {
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        while matches!(socket.recv().await, Some(Ok(_))) {}
    })
    .await;
}

async fn send_ws_error(socket: &mut WebSocket, err: &GatewayError) -> bool {
    let (_, code) = err.stable_kind();
    send_ws_custom_error(socket, code, &err.openai_client_message()).await
}

async fn send_ws_custom_error(socket: &mut WebSocket, code: &str, message: &str) -> bool {
    let Ok(payload) = serde_json::to_string(&json!({
        "type": "error",
        "error": {
            "code": code,
            "message": message,
        }
    })) else {
        return false;
    };
    socket.send(Message::Text(payload.into())).await.is_ok()
}
