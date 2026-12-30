use super::*;

pub(super) async fn ensure_anthropic_message_started(
    sse_tx: &mpsc::Sender<Result<Bytes, Infallible>>,
    message_started: &mut bool,
    msg_id: &str,
    model_name: &str,
) -> bool {
    if *message_started {
        return true;
    }
    *message_started = true;
    send_sse_frame(
        sse_tx,
        "message_start",
        &json!({
            "type": "message_start",
            "message": {
                "id": msg_id,
                "type": "message",
                "role": "assistant",
                "model": model_name,
                "content": [],
                "stop_reason": null,
                "stop_sequence": null,
                "usage": {
                    "input_tokens": 0,
                    "cache_creation_input_tokens": 0,
                    "cache_read_input_tokens": 0,
                    "output_tokens": 0
                }
            }
        }),
    )
    .await
}

pub(super) async fn emit_anthropic_server_tool_use(
    sse_tx: &mpsc::Sender<Result<Bytes, Infallible>>,
    next_block_idx: &mut usize,
    srv_id: &str,
    tool_name: &str,
    input_obj: &Value,
) {
    let idx = *next_block_idx;
    *next_block_idx += 1;
    let input_json = serde_json::to_string(input_obj).unwrap_or_else(|_| "{}".to_owned());
    let _ = send_sse_frame(
        sse_tx,
        "content_block_start",
        &json!({
            "type": "content_block_start",
            "index": idx,
            "content_block": {
                "type": "server_tool_use",
                "id": srv_id,
                "name": tool_name,
                "input": {}
            }
        }),
    )
    .await;
    let _ = send_sse_frame(
        sse_tx,
        "content_block_delta",
        &json!({
            "type": "content_block_delta",
            "index": idx,
            "delta": {
                "type": "input_json_delta",
                "partial_json": input_json
            }
        }),
    )
    .await;
    let _ = send_sse_frame(
        sse_tx,
        "content_block_stop",
        &json!({ "type": "content_block_stop", "index": idx }),
    )
    .await;
}

pub(super) async fn flush_pending_anthropic_searches(
    sse_tx: &mpsc::Sender<Result<Bytes, Infallible>>,
    next_block_idx: &mut usize,
    pending_srv_ids: &mut Vec<String>,
    buffered_text: &mut String,
    emitted_any_block: &mut bool,
) {
    if pending_srv_ids.is_empty() {
        return;
    }
    let results = build_anthropic_web_search_results(buffered_text);
    for srv_id in pending_srv_ids.drain(..) {
        let idx = *next_block_idx;
        *next_block_idx += 1;
        *emitted_any_block = true;
        let _ = send_sse_frame(
            sse_tx,
            "content_block_start",
            &json!({
                "type": "content_block_start",
                "index": idx,
                "content_block": {
                    "type": "web_search_tool_result",
                    "tool_use_id": srv_id,
                    "content": &results
                }
            }),
        )
        .await;
        let _ = send_sse_frame(
            sse_tx,
            "content_block_stop",
            &json!({ "type": "content_block_stop", "index": idx }),
        )
        .await;
    }

    let trimmed = buffered_text.trim();
    if !trimmed.is_empty() {
        let text_to_emit = std::mem::take(buffered_text);
        let idx = *next_block_idx;
        *next_block_idx += 1;
        *emitted_any_block = true;
        let _ = send_sse_frame(
            sse_tx,
            "content_block_start",
            &json!({
                "type": "content_block_start",
                "index": idx,
                "content_block": { "type": "text", "text": "" }
            }),
        )
        .await;
        let _ = send_sse_frame(
            sse_tx,
            "content_block_delta",
            &json!({
                "type": "content_block_delta",
                "index": idx,
                "delta": { "type": "text_delta", "text": text_to_emit }
            }),
        )
        .await;
        let _ = send_sse_frame(
            sse_tx,
            "content_block_stop",
            &json!({ "type": "content_block_stop", "index": idx }),
        )
        .await;
    } else {
        buffered_text.clear();
    }
}

pub(super) fn build_anthropic_web_search_results(text: &str) -> Vec<AnthropicWebSearchResultItem> {
    let mut seen_urls = HashSet::new();
    let mut items = Vec::new();
    for link in extract_markdown_links(text) {
        if seen_urls.insert(link.url.clone()) {
            items.push(AnthropicWebSearchResultItem {
                item_type: Cow::Borrowed("web_search_result"),
                title: link.title,
                url: link.url,
                encrypted_content: "agy_grounded_v1".to_owned(),
                page_age: None,
            });
            if items.len() >= 10 {
                break;
            }
        }
    }
    items
}

pub(super) fn build_anthropic_web_fetch_result_content(outcome: &WebFetchOutcome) -> Value {
    match outcome {
        WebFetchOutcome::Provider { content, .. } => content.clone(),
        WebFetchOutcome::Success {
            url,
            title,
            media_type,
            content,
        } => json!({
            "type": "web_fetch_result",
            "url": url,
            "retrieved_at": iso8601_utc_now(),
            "content": {
                "type": "document",
                "title": title,
                "source": {
                    "type": "text",
                    "media_type": media_type,
                    "data": content
                }
            }
        }),
        WebFetchOutcome::Error { error_code, .. } => json!({
            "type": "web_fetch_tool_result_error",
            "error_code": error_code
        }),
    }
}

pub(super) fn sanitize_call_suffix(raw: &str) -> String {
    let stripped = raw
        .strip_prefix("srvtoolu_")
        .or_else(|| raw.strip_prefix("call_"))
        .unwrap_or(raw);
    let cleaned: String = stripped
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    if cleaned.is_empty() {
        generate_short_nonce()
    } else {
        cleaned
    }
}

pub(super) fn ensure_toolu_id(raw: &str) -> String {
    if raw.starts_with("toolu_") {
        raw.to_owned()
    } else {
        format!("toolu_{}", raw.strip_prefix("call_").unwrap_or(raw))
    }
}

pub(super) fn ensure_srvtoolu_id(raw: &str) -> String {
    if raw.starts_with("srvtoolu_") {
        raw.to_owned()
    } else {
        format!("srvtoolu_{}", sanitize_call_suffix(raw))
    }
}

pub(super) async fn close_anthropic_thinking(
    sse_tx: &mpsc::Sender<Result<Bytes, Infallible>>,
    active_thinking_idx: &mut Option<usize>,
    active_thinking_has_sig: &mut bool,
    placeholder_signature: bool,
) {
    if let Some(idx) = active_thinking_idx.take() {
        let had_sig = std::mem::replace(active_thinking_has_sig, false);
        if !had_sig && placeholder_signature {
            let _ = send_sse_frame(
                sse_tx,
                "content_block_delta",
                &json!({
                    "type": "content_block_delta",
                    "index": idx,
                    "delta": {
                        "type": "signature_delta",
                        "signature": ANTHROPIC_THOUGHT_SIGNATURE
                    }
                }),
            )
            .await;
        }
        let _ = send_sse_frame(
            sse_tx,
            "content_block_stop",
            &json!({ "type": "content_block_stop", "index": idx }),
        )
        .await;
    }
}

pub(super) async fn close_anthropic_text(
    sse_tx: &mpsc::Sender<Result<Bytes, Infallible>>,
    active_text_idx: &mut Option<usize>,
) {
    if let Some(idx) = active_text_idx.take() {
        let _ = send_sse_frame(
            sse_tx,
            "content_block_stop",
            &json!({ "type": "content_block_stop", "index": idx }),
        )
        .await;
    }
}
