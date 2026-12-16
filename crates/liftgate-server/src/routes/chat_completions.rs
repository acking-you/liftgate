use std::pin::Pin;
use std::task::{Context, Poll};

use axum::body::{Body, BodyDataStream};
use liftgate_chat_completions::{ChatRequest, ChatStream, StreamError, completion};
use liftgate_types::openai::OpenAiErrorEnvelope;
use tokio_stream::Stream;

use super::*;

pub(super) async fn handle_chat_completions<B: AcpBackend>(
    State(state): State<AppState<B>>,
    http_req: Request,
) -> Response {
    let path = http_req.uri().path().to_owned();
    let mut headers = http_req.headers().clone();
    // Codex UI commentary and end_turn=false rollovers have no Chat equivalent.
    headers.remove("originator");
    let raw_body = match read_authenticated_body(&state, http_req).await {
        Ok(body) => body,
        Err(err) => return err.into_openai_response(),
    };
    let chat = match ChatRequest::parse(&raw_body) {
        Ok(chat) => chat,
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(OpenAiErrorEnvelope::from(err)),
            )
                .into_response();
        }
    };
    let stream = chat.request.stream.unwrap_or(false);
    let response =
        create_response(
            state,
            path,
            headers,
            raw_body,
            chat.request,
            |resp| match completion(resp, &chat.policy) {
                Ok(body) => Json(body).into_response(),
                Err(err) => (
                    StatusCode::BAD_GATEWAY,
                    Json(OpenAiErrorEnvelope::from(err)),
                )
                    .into_response(),
            },
        )
        .await;
    if !stream || !response.status().is_success() {
        return response;
    }
    response.map(|body| {
        Body::from_stream(ChatBody {
            events: body.into_data_stream(),
            chat: ChatStream::new(chat.include_usage, chat.policy),
        })
    })
}

/// Pull directly from the Responses body. The in-process sender puts one whole
/// SSE record in each Bytes, before any HTTP transport can split or join them.
/// Dropping this body drops the receiver, preserving cancellation and backpressure.
struct ChatBody {
    events: BodyDataStream,
    chat: ChatStream,
}

impl Stream for ChatBody {
    type Item = Result<Bytes, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.chat.is_finished() {
            return Poll::Ready(None);
        }
        let error = loop {
            let frame = match std::task::ready!(Pin::new(&mut self.events).poll_next(cx)) {
                Some(Ok(bytes)) if bytes.starts_with(b":") => return Poll::Ready(Some(Ok(bytes))),
                Some(Ok(bytes)) => bytes,
                Some(Err(_)) | None => break StreamError::UnexpectedEvent,
            };
            match self.chat.frame(&frame) {
                Ok(bytes) if bytes.is_empty() => continue,
                Ok(bytes) => return Poll::Ready(Some(Ok(Bytes::from(bytes)))),
                Err(err) => {
                    tracing::error!(error = ?err, "Unable to translate Responses stream");
                    break err;
                }
            }
        };
        Poll::Ready(Some(Ok(Bytes::from(self.chat.failure(error)))))
    }
}
