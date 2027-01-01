use super::*;

pub(super) fn stream_anthropic_messages(
    mut turn: ActiveTurnStream,
    msg_id: String,
    model_name: String,
    opts: AnthropicRenderOptions,
    channel_cap: usize,
) -> Response {
    let (sse_tx, sse_rx) = mpsc::channel::<Result<Bytes, Infallible>>(channel_cap);

    tokio::spawn(async move {
        let mut message_started = false;
        let mut next_block_idx: usize = 0;
        let mut active_thinking_idx: Option<usize> = None;
        let mut active_text_idx: Option<usize> = None;
        let mut active_thinking_has_sig = false;
        let mut leading_ws = String::new();
        let mut emitted_any_block = false;
        let mut has_tool_use = false;
        let mut emitted_search_srv_ids: HashSet<String> = HashSet::new();
        let mut pending_search_result_srv_ids: Vec<String> = Vec::new();
        let mut pending_fetch_srv_ids: Vec<(String, String)> = Vec::new();
        let mut open_tool_blocks: HashMap<String, usize> = HashMap::new();
        let mut post_search_text_buf = String::new();
        let mut web_search_requests: u64 = 0;
        let mut web_fetch_requests: u64 = 0;
        let mut final_usage = AcpUsage::default();

        loop {
            let ev = tokio::select! {
                biased;
                () = sse_tx.closed() => return,
                maybe_ev = turn.rx.recv() => match maybe_ev {
                    Some(ev) => ev,
                    None => break,
                },
            };
            match ev {
                TurnEvent::ThoughtDelta(delta) => {
                    if active_text_idx.is_some()
                        || !pending_search_result_srv_ids.is_empty()
                        || !post_search_text_buf.is_empty()
                    {
                        continue;
                    }
                    let idx = match active_thinking_idx {
                        Some(idx) => idx,
                        None => {
                            if !ensure_anthropic_message_started(
                                &sse_tx,
                                &mut message_started,
                                &msg_id,
                                &model_name,
                            )
                            .await
                            {
                                return;
                            }
                            let idx = next_block_idx;
                            next_block_idx += 1;
                            active_thinking_idx = Some(idx);
                            emitted_any_block = true;
                            let _ = send_sse_frame(
                                &sse_tx,
                                "content_block_start",
                                &json!({
                                    "type": "content_block_start",
                                    "index": idx,
                                    "content_block": { "type": "thinking", "thinking": "" }
                                }),
                            )
                            .await;
                            idx
                        }
                    };
                    if !send_sse_frame(
                        &sse_tx,
                        "content_block_delta",
                        &json!({
                            "type": "content_block_delta",
                            "index": idx,
                            "delta": { "type": "thinking_delta", "thinking": delta }
                        }),
                    )
                    .await
                    {
                        return;
                    }
                }
                TurnEvent::ThoughtSignature(sig) => {
                    if sig.is_empty()
                        || active_text_idx.is_some()
                        || !pending_search_result_srv_ids.is_empty()
                        || !post_search_text_buf.is_empty()
                    {
                        continue;
                    }
                    let idx = match active_thinking_idx {
                        Some(idx) => idx,
                        None => {
                            if !ensure_anthropic_message_started(
                                &sse_tx,
                                &mut message_started,
                                &msg_id,
                                &model_name,
                            )
                            .await
                            {
                                return;
                            }
                            let idx = next_block_idx;
                            next_block_idx += 1;
                            active_thinking_idx = Some(idx);
                            emitted_any_block = true;
                            let _ = send_sse_frame(
                                &sse_tx,
                                "content_block_start",
                                &json!({
                                    "type": "content_block_start",
                                    "index": idx,
                                    "content_block": { "type": "thinking", "thinking": "" }
                                }),
                            )
                            .await;
                            idx
                        }
                    };
                    active_thinking_has_sig = true;
                    if !send_sse_frame(
                        &sse_tx,
                        "content_block_delta",
                        &json!({
                            "type": "content_block_delta",
                            "index": idx,
                            "delta": { "type": "signature_delta", "signature": sig }
                        }),
                    )
                    .await
                    {
                        return;
                    }
                    close_anthropic_thinking(
                        &sse_tx,
                        &mut active_thinking_idx,
                        &mut active_thinking_has_sig,
                        opts.placeholder_signature,
                    )
                    .await;
                }
                TurnEvent::RedactedThinking(data) => {
                    if data.is_empty()
                        || active_text_idx.is_some()
                        || !pending_search_result_srv_ids.is_empty()
                        || !post_search_text_buf.is_empty()
                    {
                        continue;
                    }
                    if !ensure_anthropic_message_started(
                        &sse_tx,
                        &mut message_started,
                        &msg_id,
                        &model_name,
                    )
                    .await
                    {
                        return;
                    }
                    close_anthropic_thinking(
                        &sse_tx,
                        &mut active_thinking_idx,
                        &mut active_thinking_has_sig,
                        opts.placeholder_signature,
                    )
                    .await;
                    let idx = next_block_idx;
                    next_block_idx += 1;
                    emitted_any_block = true;
                    let _ = send_sse_frame(
                        &sse_tx,
                        "content_block_start",
                        &json!({
                            "type": "content_block_start",
                            "index": idx,
                            "content_block": { "type": "redacted_thinking", "data": data }
                        }),
                    )
                    .await;
                    let _ = send_sse_frame(
                        &sse_tx,
                        "content_block_stop",
                        &json!({ "type": "content_block_stop", "index": idx }),
                    )
                    .await;
                }
                TurnEvent::WebSearch {
                    call_id,
                    status,
                    query,
                    ..
                } => {
                    if opts.emit_web_search {
                        let srv_id = ensure_srvtoolu_id(&call_id);
                        if emitted_search_srv_ids.insert(srv_id.clone()) {
                            if !ensure_anthropic_message_started(
                                &sse_tx,
                                &mut message_started,
                                &msg_id,
                                &model_name,
                            )
                            .await
                            {
                                return;
                            }
                            close_anthropic_thinking(
                                &sse_tx,
                                &mut active_thinking_idx,
                                &mut active_thinking_has_sig,
                                opts.placeholder_signature,
                            )
                            .await;
                            close_anthropic_text(&sse_tx, &mut active_text_idx).await;

                            let resolved_q = query
                                .or_else(|| opts.query_hint.clone())
                                .unwrap_or_default();
                            emit_anthropic_server_tool_use(
                                &sse_tx,
                                &mut next_block_idx,
                                &srv_id,
                                "web_search",
                                &json!({ "query": resolved_q }),
                            )
                            .await;
                            emitted_any_block = true;
                            web_search_requests = web_search_requests.saturating_add(1);
                            pending_search_result_srv_ids.push(srv_id);
                        }
                    } else if status == "completed" {
                        web_search_requests = web_search_requests.saturating_add(1);
                    }
                }
                TurnEvent::WebFetchStart {
                    call_id,
                    url,
                    pattern: _,
                } => {
                    if !opts.emit_web_fetch {
                        continue;
                    }
                    if !ensure_anthropic_message_started(
                        &sse_tx,
                        &mut message_started,
                        &msg_id,
                        &model_name,
                    )
                    .await
                    {
                        return;
                    }
                    flush_pending_anthropic_searches(
                        &sse_tx,
                        &mut next_block_idx,
                        &mut pending_search_result_srv_ids,
                        &mut post_search_text_buf,
                        &mut emitted_any_block,
                    )
                    .await;
                    close_anthropic_thinking(
                        &sse_tx,
                        &mut active_thinking_idx,
                        &mut active_thinking_has_sig,
                        opts.placeholder_signature,
                    )
                    .await;
                    close_anthropic_text(&sse_tx, &mut active_text_idx).await;

                    let srv_id = ensure_srvtoolu_id(&call_id);
                    emit_anthropic_server_tool_use(
                        &sse_tx,
                        &mut next_block_idx,
                        &srv_id,
                        "web_fetch",
                        &json!({ "url": url }),
                    )
                    .await;
                    pending_fetch_srv_ids.push((srv_id, url));
                    emitted_any_block = true;
                    web_fetch_requests = web_fetch_requests.saturating_add(1);
                }
                TurnEvent::WebFetchComplete {
                    call_id,
                    pattern: _,
                    outcome,
                } => {
                    if !opts.emit_web_fetch {
                        web_fetch_requests = web_fetch_requests.saturating_add(1);
                        continue;
                    }
                    if !ensure_anthropic_message_started(
                        &sse_tx,
                        &mut message_started,
                        &msg_id,
                        &model_name,
                    )
                    .await
                    {
                        return;
                    }
                    let srv_id = ensure_srvtoolu_id(&call_id);
                    if let Some(pos) = pending_fetch_srv_ids
                        .iter()
                        .position(|(id, _)| id == &srv_id)
                    {
                        pending_fetch_srv_ids.remove(pos);
                    } else {
                        flush_pending_anthropic_searches(
                            &sse_tx,
                            &mut next_block_idx,
                            &mut pending_search_result_srv_ids,
                            &mut post_search_text_buf,
                            &mut emitted_any_block,
                        )
                        .await;
                        close_anthropic_thinking(
                            &sse_tx,
                            &mut active_thinking_idx,
                            &mut active_thinking_has_sig,
                            opts.placeholder_signature,
                        )
                        .await;
                        close_anthropic_text(&sse_tx, &mut active_text_idx).await;
                        let outcome_url = outcome.url().to_owned();
                        emit_anthropic_server_tool_use(
                            &sse_tx,
                            &mut next_block_idx,
                            &srv_id,
                            "web_fetch",
                            &json!({ "url": outcome_url }),
                        )
                        .await;
                        web_fetch_requests = web_fetch_requests.saturating_add(1);
                    }
                    let result_content = build_anthropic_web_fetch_result_content(&outcome);
                    let idx = next_block_idx;
                    next_block_idx += 1;
                    emitted_any_block = true;
                    let _ = send_sse_frame(
                        &sse_tx,
                        "content_block_start",
                        &json!({
                            "type": "content_block_start",
                            "index": idx,
                            "content_block": {
                                "type": "web_fetch_tool_result",
                                "tool_use_id": srv_id,
                                "content": result_content
                            }
                        }),
                    )
                    .await;
                    let _ = send_sse_frame(
                        &sse_tx,
                        "content_block_stop",
                        &json!({ "type": "content_block_stop", "index": idx }),
                    )
                    .await;
                }
                TurnEvent::TextDelta(delta) => {
                    close_anthropic_thinking(
                        &sse_tx,
                        &mut active_thinking_idx,
                        &mut active_thinking_has_sig,
                        opts.placeholder_signature,
                    )
                    .await;

                    // Buffer post-search prose until completion so we can populate
                    // `web_search_tool_result.content` with actual `[Title](https://...)` hits
                    // right before emitting the `text` content block.
                    if !pending_search_result_srv_ids.is_empty() {
                        post_search_text_buf.push_str(&delta);
                        continue;
                    }

                    if active_text_idx.is_none() && delta.trim().is_empty() {
                        leading_ws.push_str(&delta);
                        continue;
                    }
                    let effective = if !leading_ws.is_empty() {
                        let mut combined = std::mem::take(&mut leading_ws);
                        combined.push_str(&delta);
                        combined
                    } else {
                        delta
                    };
                    let idx = match active_text_idx {
                        Some(idx) => idx,
                        None => {
                            if !ensure_anthropic_message_started(
                                &sse_tx,
                                &mut message_started,
                                &msg_id,
                                &model_name,
                            )
                            .await
                            {
                                return;
                            }
                            let idx = next_block_idx;
                            next_block_idx += 1;
                            active_text_idx = Some(idx);
                            emitted_any_block = true;
                            let _ = send_sse_frame(
                                &sse_tx,
                                "content_block_start",
                                &json!({
                                    "type": "content_block_start",
                                    "index": idx,
                                    "content_block": { "type": "text", "text": "" }
                                }),
                            )
                            .await;
                            idx
                        }
                    };
                    if !send_sse_frame(
                        &sse_tx,
                        "content_block_delta",
                        &json!({
                            "type": "content_block_delta",
                            "index": idx,
                            "delta": { "type": "text_delta", "text": effective }
                        }),
                    )
                    .await
                    {
                        return;
                    }
                }
                TurnEvent::ClientToolCallStart { call_id, name, .. } => {
                    if !ensure_anthropic_message_started(
                        &sse_tx,
                        &mut message_started,
                        &msg_id,
                        &model_name,
                    )
                    .await
                    {
                        return;
                    }
                    leading_ws.clear();
                    flush_pending_anthropic_searches(
                        &sse_tx,
                        &mut next_block_idx,
                        &mut pending_search_result_srv_ids,
                        &mut post_search_text_buf,
                        &mut emitted_any_block,
                    )
                    .await;
                    close_anthropic_thinking(
                        &sse_tx,
                        &mut active_thinking_idx,
                        &mut active_thinking_has_sig,
                        opts.placeholder_signature,
                    )
                    .await;
                    close_anthropic_text(&sse_tx, &mut active_text_idx).await;

                    has_tool_use = true;
                    emitted_any_block = true;
                    let idx = next_block_idx;
                    next_block_idx += 1;
                    let toolu_id = ensure_toolu_id(&call_id);
                    if !send_sse_frame(
                        &sse_tx,
                        "content_block_start",
                        &json!({
                            "type": "content_block_start",
                            "index": idx,
                            "content_block": {
                                "type": "tool_use",
                                "id": toolu_id,
                                "name": name,
                                "input": {}
                            }
                        }),
                    )
                    .await
                    {
                        return;
                    }
                    open_tool_blocks.insert(call_id, idx);
                }
                TurnEvent::AnswerComplete if !opts.placeholder_signature => {
                    // Claude Code can flush its public summary with the final answer.
                    close_anthropic_text(&sse_tx, &mut active_text_idx).await;
                }
                TurnEvent::CommentaryBoundary
                | TurnEvent::AnswerComplete
                | TurnEvent::ClientToolCallDelta { .. } => {}
                TurnEvent::ClientToolCall {
                    call_id,
                    name,
                    arguments,
                    ..
                } => {
                    if !ensure_anthropic_message_started(
                        &sse_tx,
                        &mut message_started,
                        &msg_id,
                        &model_name,
                    )
                    .await
                    {
                        return;
                    }
                    leading_ws.clear();
                    flush_pending_anthropic_searches(
                        &sse_tx,
                        &mut next_block_idx,
                        &mut pending_search_result_srv_ids,
                        &mut post_search_text_buf,
                        &mut emitted_any_block,
                    )
                    .await;
                    close_anthropic_thinking(
                        &sse_tx,
                        &mut active_thinking_idx,
                        &mut active_thinking_has_sig,
                        opts.placeholder_signature,
                    )
                    .await;
                    close_anthropic_text(&sse_tx, &mut active_text_idx).await;

                    has_tool_use = true;
                    emitted_any_block = true;
                    let idx = if let Some(opened_idx) = open_tool_blocks.remove(&call_id) {
                        opened_idx
                    } else {
                        let idx = next_block_idx;
                        next_block_idx += 1;
                        let toolu_id = ensure_toolu_id(&call_id);
                        let _ = send_sse_frame(
                            &sse_tx,
                            "content_block_start",
                            &json!({
                                "type": "content_block_start",
                                "index": idx,
                                "content_block": {
                                    "type": "tool_use",
                                    "id": toolu_id,
                                    "name": name,
                                    "input": {}
                                }
                            }),
                        )
                        .await;
                        idx
                    };
                    let partial_json = match serde_json::from_str::<Value>(&arguments) {
                        Ok(Value::Object(_)) => arguments,
                        _ => json!({ "raw": arguments }).to_string(),
                    };
                    let _ = send_sse_frame(
                        &sse_tx,
                        "content_block_delta",
                        &json!({
                            "type": "content_block_delta",
                            "index": idx,
                            "delta": {
                                "type": "input_json_delta",
                                "partial_json": partial_json
                            }
                        }),
                    )
                    .await;
                    let _ = send_sse_frame(
                        &sse_tx,
                        "content_block_stop",
                        &json!({
                            "type": "content_block_stop",
                            "index": idx
                        }),
                    )
                    .await;
                }
                TurnEvent::Completed { usage, .. } => {
                    final_usage = usage;
                    break;
                }
                TurnEvent::Failed(acp_err) => {
                    let gw_err = GatewayError::SharedAcp { source: acp_err };
                    tracing::error!(
                        error = ?gw_err,
                        message_started,
                        "Anthropic Messages SSE stream failed"
                    );
                    let error_type = gw_err.anthropic_error_type();
                    let _ = send_sse_frame(
                        &sse_tx,
                        "error",
                        &json!({
                            "type": "error",
                            "error": {
                                "type": error_type,
                                "message": gw_err.anthropic_client_message()
                            }
                        }),
                    )
                    .await;
                    return;
                }
            }
        }

        if !open_tool_blocks.is_empty() {
            let gw_err = GatewayError::SharedAcp {
                source: Arc::new(AcpError::UnclosedToolCallStream {
                    protocol: "Anthropic Messages",
                }),
            };
            tracing::error!(
                error = ?gw_err,
                open_blocks = open_tool_blocks.len(),
                "Anthropic Messages SSE stream ended with unclosed tool_use block"
            );
            let error_type = gw_err.anthropic_error_type();
            let _ = send_sse_frame(
                &sse_tx,
                "error",
                &json!({
                    "type": "error",
                    "error": {
                        "type": error_type,
                        "message": gw_err.anthropic_client_message()
                    }
                }),
            )
            .await;
            return;
        }

        if !ensure_anthropic_message_started(&sse_tx, &mut message_started, &msg_id, &model_name)
            .await
        {
            return;
        }

        flush_pending_anthropic_searches(
            &sse_tx,
            &mut next_block_idx,
            &mut pending_search_result_srv_ids,
            &mut post_search_text_buf,
            &mut emitted_any_block,
        )
        .await;
        for (srv_id, url) in pending_fetch_srv_ids.drain(..) {
            close_anthropic_thinking(
                &sse_tx,
                &mut active_thinking_idx,
                &mut active_thinking_has_sig,
                opts.placeholder_signature,
            )
            .await;
            close_anthropic_text(&sse_tx, &mut active_text_idx).await;
            let synth_outcome = WebFetchOutcome::Error {
                url,
                error_code: "url_not_accessible",
                message: "web fetch did not complete before turn ended".to_owned(),
            };
            let result_content = build_anthropic_web_fetch_result_content(&synth_outcome);
            let idx = next_block_idx;
            next_block_idx += 1;
            emitted_any_block = true;
            let _ = send_sse_frame(
                &sse_tx,
                "content_block_start",
                &json!({
                    "type": "content_block_start",
                    "index": idx,
                    "content_block": {
                        "type": "web_fetch_tool_result",
                        "tool_use_id": srv_id,
                        "content": result_content
                    }
                }),
            )
            .await;
            let _ = send_sse_frame(
                &sse_tx,
                "content_block_stop",
                &json!({ "type": "content_block_stop", "index": idx }),
            )
            .await;
        }
        close_anthropic_thinking(
            &sse_tx,
            &mut active_thinking_idx,
            &mut active_thinking_has_sig,
            opts.placeholder_signature,
        )
        .await;
        close_anthropic_text(&sse_tx, &mut active_text_idx).await;

        if !emitted_any_block {
            let idx = next_block_idx;
            let _ = send_sse_frame(
                &sse_tx,
                "content_block_start",
                &json!({
                    "type": "content_block_start",
                    "index": idx,
                    "content_block": { "type": "text", "text": "" }
                }),
            )
            .await;
            if !leading_ws.is_empty() {
                let _ = send_sse_frame(
                    &sse_tx,
                    "content_block_delta",
                    &json!({
                        "type": "content_block_delta",
                        "index": idx,
                        "delta": { "type": "text_delta", "text": leading_ws }
                    }),
                )
                .await;
            }
            let _ = send_sse_frame(
                &sse_tx,
                "content_block_stop",
                &json!({ "type": "content_block_stop", "index": idx }),
            )
            .await;
        }

        let stop_reason = if has_tool_use { "tool_use" } else { "end_turn" };
        let mut usage = AnthropicUsage::from(final_usage);
        if web_search_requests > 0 || web_fetch_requests > 0 {
            usage.server_tool_use = Some(AnthropicServerToolUsage {
                web_search_requests,
                web_fetch_requests,
            });
        }

        let _ = send_sse_frame(
            &sse_tx,
            "message_delta",
            &json!({
                "type": "message_delta",
                "delta": {
                    "stop_reason": stop_reason,
                    "stop_sequence": null
                },
                "usage": usage
            }),
        )
        .await;
        let _ = send_sse_frame(&sse_tx, "message_stop", &json!({ "type": "message_stop" })).await;
    });

    sse_body_response(sse_rx)
}
