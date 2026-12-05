use super::*;

// ============================================================================
// Shared Auth, Time & SSE Framing Helpers
// ============================================================================

/// Codex names the client in an `originator` header on every model request: `codex-tui`,
/// `codex_tui`, `codex_vscode`, `codex_desktop` and `Codex Desktop` are interactive UIs, while
/// `codex exec` (`codex_exec`) and the SDKs (`codex_sdk_*`) only read the final answer. Sub-agent threads
/// (`x-openai-subagent`) hand their final answer to the parent agent, so they count as
/// non-interactive too.
pub(super) fn is_interactive_codex_ui(headers: &HeaderMap) -> bool {
    if headers.contains_key("x-openai-subagent") {
        return false;
    }
    headers
        .get("originator")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|originator| {
            matches!(
                originator,
                "codex-tui" | "codex_tui" | "codex_vscode" | "codex_desktop"
            ) || originator.starts_with("Codex ")
        })
}

pub(super) fn check_auth(
    headers: &HeaderMap,
    expected_key: Option<&str>,
) -> Result<(), GatewayError> {
    let Some(expected) = expected_key.filter(|k| !k.is_empty()) else {
        return Ok(());
    };

    if let Some(x_key) = headers.get("x-api-key").and_then(|v| v.to_str().ok())
        && x_key.trim() == expected
    {
        return Ok(());
    }

    if let Some(auth) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        && auth
            .get(..7)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("bearer "))
        && let Some(token) = auth.get(7..)
        && token.trim() == expected
    {
        return Ok(());
    }

    Err(GatewayError::Unauthorized)
}

fn parse_content_length_hint(
    headers: &HeaderMap,
    max_body: usize,
) -> Result<Option<usize>, GatewayError> {
    let Some(raw) = headers.get(header::CONTENT_LENGTH) else {
        return Ok(None);
    };
    let trimmed = raw
        .to_str()
        .map_err(|_| RequestBodyError::InvalidContentLength)?
        .trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Err(RequestBodyError::InvalidContentLength.into());
    }
    let len = trimmed
        .parse::<usize>()
        .map_err(|_| GatewayError::PayloadTooLarge {
            max_bytes: max_body,
        })?;
    if len > max_body {
        return Err(GatewayError::PayloadTooLarge {
            max_bytes: max_body,
        });
    }
    Ok(Some(len))
}

pub(super) async fn read_authenticated_json_body<T: serde::de::DeserializeOwned, B: AcpBackend>(
    state: &AppState<B>,
    req: Request,
) -> Result<T, GatewayError> {
    let buf = read_authenticated_body(state, req).await?;
    Ok(serde_json::from_slice(&buf).map_err(RequestBodyError::from)?)
}

/// Authenticates `req` and reads its body within the configured size and time limits.
pub(super) async fn read_authenticated_body<B: AcpBackend>(
    state: &AppState<B>,
    req: Request,
) -> Result<Vec<u8>, GatewayError> {
    check_auth(req.headers(), state.config.api_key.as_deref())?;

    let max_body = state.config.limits.max_body_bytes().get();
    let header_length_hint = parse_content_length_hint(req.headers(), max_body)?;

    let timeout_secs = state.config.limits.turn_timeout_secs().get();
    let turn_timeout = Duration::from_secs(timeout_secs);
    let read_deadline = tokio::time::Instant::now() + turn_timeout.min(MAX_BODY_READ_TIMEOUT);

    let mut body = req.into_body();
    let body_exact_hint = match axum::body::HttpBody::size_hint(&body).exact() {
        Some(exact_u64) => {
            let exact = usize::try_from(exact_u64).map_err(|_| GatewayError::PayloadTooLarge {
                max_bytes: max_body,
            })?;
            if exact > max_body {
                return Err(GatewayError::PayloadTooLarge {
                    max_bytes: max_body,
                });
            }
            Some(exact)
        }
        None => None,
    };
    let exact_length_hint = header_length_hint.or(body_exact_hint);

    let mut buf = Vec::with_capacity(
        exact_length_hint
            .unwrap_or(0)
            .min(INITIAL_BODY_ALLOC_CAP_BYTES),
    );

    loop {
        let next_frame =
            tokio::time::timeout_at(read_deadline, http_body_util::BodyExt::frame(&mut body))
                .await
                .map_err(|_| RequestBodyError::ReadTimeout)?;
        let Some(frame_res) = next_frame else {
            break;
        };
        let frame = frame_res.map_err(|source| RequestBodyError::ReadFrame { source })?;
        let Ok(chunk) = frame.into_data() else {
            continue;
        };
        if chunk.is_empty() {
            continue;
        }
        let next_len = buf.len().saturating_add(chunk.len());
        if next_len > max_body {
            return Err(GatewayError::PayloadTooLarge {
                max_bytes: max_body,
            });
        }
        if let Some(exact) = exact_length_hint
            && next_len > exact
        {
            return Err(RequestBodyError::ExceededContentLength.into());
        }
        buf.extend_from_slice(&chunk);
    }

    if let Some(exact) = header_length_hint
        && buf.len() != exact
    {
        return Err(RequestBodyError::ContentLengthMismatch.into());
    }

    Ok(buf)
}

pub(super) const fn next_seq(seq: &mut u64) -> u64 {
    let cur = *seq;
    *seq += 1;
    cur
}

pub(super) trait EventFrameTx: Sync {
    async fn send_event_frame<T: serde::Serialize + Sync>(
        &self,
        event_name: &str,
        payload: &T,
    ) -> bool;
}

impl EventFrameTx for mpsc::Sender<Result<Bytes, Infallible>> {
    async fn send_event_frame<T: serde::Serialize + Sync>(
        &self,
        event_name: &str,
        payload: &T,
    ) -> bool {
        let Ok(json_str) = serde_json::to_string(payload) else {
            return false;
        };
        let mut frame = String::with_capacity(event_name.len() + json_str.len() + 16);
        frame.push_str("event: ");
        frame.push_str(event_name);
        frame.push_str("\ndata: ");
        frame.push_str(&json_str);
        frame.push_str("\n\n");
        self.send(Ok(Bytes::from(frame))).await.is_ok()
    }
}

/// Sink for OpenAI `/v1/responses` streaming events (HTTP SSE or WebSocket JSON frames).
#[derive(Clone)]
pub(super) enum ResponseFrameTx {
    Sse(mpsc::Sender<Result<Bytes, Infallible>>),
    WsJson(mpsc::Sender<String>),
}

impl ResponseFrameTx {
    pub(super) async fn closed(&self) {
        match self {
            Self::Sse(tx) => tx.closed().await,
            Self::WsJson(tx) => tx.closed().await,
        }
    }
}

impl EventFrameTx for ResponseFrameTx {
    async fn send_event_frame<T: serde::Serialize + Sync>(
        &self,
        event_name: &str,
        payload: &T,
    ) -> bool {
        match self {
            Self::Sse(tx) => tx.send_event_frame(event_name, payload).await,
            Self::WsJson(tx) => {
                let Ok(json_str) = serde_json::to_string(payload) else {
                    return false;
                };
                tx.send(json_str).await.is_ok()
            }
        }
    }
}

pub(super) async fn send_sse_frame<S: EventFrameTx, T: serde::Serialize + Sync>(
    tx: &S,
    event_name: &str,
    payload: &T,
) -> bool {
    tx.send_event_frame(event_name, payload).await
}

pub(super) async fn send_data_only_sse_frame<T: serde::Serialize>(
    tx: &mpsc::Sender<Result<Bytes, Infallible>>,
    payload: &T,
) -> bool {
    let Ok(json_str) = serde_json::to_string(payload) else {
        return false;
    };
    let mut frame = String::with_capacity(json_str.len() + 8);
    frame.push_str("data: ");
    frame.push_str(&json_str);
    frame.push_str("\n\n");
    tx.send(Ok(Bytes::from(frame))).await.is_ok()
}

pub(super) fn sse_body_response(rx: mpsc::Receiver<Result<Bytes, Infallible>>) -> Response {
    let (hb_tx, hb_rx) = mpsc::channel::<Result<Bytes, Infallible>>(32);
    tokio::spawn(async move {
        let mut rx = rx;
        let mut heartbeat = tokio::time::interval(Duration::from_secs(15));
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // Consume the immediate initial tick so normal fast streams emit zero extra frames.
        let _ = heartbeat.tick().await;
        loop {
            tokio::select! {
                biased;
                () = hb_tx.closed() => break,
                maybe_frame = rx.recv() => {
                    match maybe_frame {
                        Some(frame) => {
                            if hb_tx.send(frame).await.is_err() {
                                break;
                            }
                        }
                        None => break,
                    }
                }
                _ = heartbeat.tick() => {
                    if hb_tx.send(Ok(Bytes::from_static(b": keep-alive\n\n"))).await.is_err() {
                        break;
                    }
                }
            }
        }
    });
    let body = axum::body::Body::from_stream(ReceiverStream::new(hb_rx));
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/event-stream; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache"),
            (header::CONNECTION, "keep-alive"),
        ],
        body,
    )
        .into_response()
}

pub(super) fn unix_timestamp_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

pub(super) fn iso8601_utc_now() -> String {
    let total_secs = unix_timestamp_secs();
    let days = i64::try_from(total_secs / 86_400).unwrap_or(0);
    let rem = total_secs % 86_400;
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = u64::try_from(z - era * 146_097).unwrap_or(0);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = i64::try_from(yoe).unwrap_or(0) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

// ============================================================================
// Companion Frontend Telemetry Endpoints, Static SPA Hosting & CORS Middleware
// ============================================================================

fn extract_query_api_key(uri: &Uri) -> Option<&str> {
    let query = uri.query()?;
    for pair in query.split('&') {
        if let Some(val) = pair.strip_prefix("api_key=") {
            return Some(val);
        }
    }
    None
}

pub(super) fn check_auth_with_query(
    headers: &HeaderMap,
    uri: &Uri,
    expected_key: Option<&str>,
) -> Result<(), GatewayError> {
    if check_auth(headers, expected_key).is_ok() {
        return Ok(());
    }
    if let (Some(q), Some(exp)) = (
        extract_query_api_key(uri),
        expected_key.filter(|k| !k.is_empty()),
    ) && q.trim() == exp
    {
        return Ok(());
    }
    Err(GatewayError::Unauthorized)
}
