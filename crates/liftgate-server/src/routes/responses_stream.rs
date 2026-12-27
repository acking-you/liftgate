use super::*;

struct OpenStreamingToolItem {
    pub(super) idx: usize,
    pub(super) item_id: String,
    pub(super) is_custom: bool,
    emitted_any_delta: bool,
}

mod hosted_web;

#[derive(Default)]
struct ResponseItems {
    seq: u64,
    output_index: usize,
    active_reasoning: Option<(usize, String, String)>,
    active_message: Option<(usize, String, String)>,
    open_searches: HashMap<String, (usize, String, Option<String>)>,
    open_fetches: HashMap<String, (usize, String, String, Option<String>)>,
    used_web_grounding: bool,
    finalized_items: Vec<ResponseOutputItem>,
    /// Set if the client wants the response stored.
    history: Option<(
        Arc<ProviderRuntimeRegistry>,
        liftgate_types::canonical::HistoryScope,
    )>,
}

pub(super) fn stream_openai_responses<B: AcpBackend>(
    mut turn: response_images::ResponseTurn<B>,
    mut resp: ResponseObject,
    opts: OpenAiRenderOptions,
    pool: Arc<SessionPool>,
    registry: Arc<ProviderRuntimeRegistry>,
    channel_cap: usize,
    codex_rollover: Option<CodexRollover>,
) -> Response {
    let (sse_tx, sse_rx) = mpsc::channel::<Result<Bytes, Infallible>>(channel_cap);

    tokio::spawn(async move {
        let mut stream = ResponseItems::default();
        stream.history = resp
            .store
            .then(|| (registry, turn.stream.history_scope.clone()));

        if !send_sse_frame(
            &sse_tx,
            "response.created",
            &json!({
                "type": "response.created",
                "sequence_number": next_seq(&mut stream.seq),
                "response": &resp,
            }),
        )
        .await
        {
            return;
        }
        if !send_sse_frame(
            &sse_tx,
            "response.in_progress",
            &json!({
                "type": "response.in_progress",
                "sequence_number": next_seq(&mut stream.seq),
                "response": &resp,
            }),
        )
        .await
        {
            return;
        }

        let mut open_client_tools: HashMap<String, OpenStreamingToolItem> = HashMap::new();
        let mut emitted_client_tool_item = false;
        let mut leading_ws_buf = String::new();
        let mut final_usage = AcpUsage::default();
        let mut final_stop_reason = String::new();
        let mut failed_err: Option<Arc<crate::error::AcpError>> = None;

        loop {
            let ev = tokio::select! {
                biased;
                () = sse_tx.closed() => return,
                maybe_ev = turn.recv() => match maybe_ev {
                    Some(ev) => ev,
                    None => break,
                },
            };
            match ev {
                TurnEvent::ThoughtDelta(delta) => {
                    if delta.is_empty() {
                        continue;
                    }
                    if stream.active_message.is_some() {
                        close_active_message(
                            &sse_tx,
                            &mut stream.seq,
                            &mut stream.active_message,
                            stream.used_web_grounding,
                            Some("commentary"),
                            &mut stream.finalized_items,
                        )
                        .await;
                    }
                    let (idx, item_id, acc) = stream.active_reasoning.get_or_insert_with(|| {
                        let idx = stream.output_index;
                        stream.output_index += 1;
                        (idx, format!("rs_{}", generate_short_nonce()), String::new())
                    });
                    if acc.is_empty() {
                        let mut item_json = json!({
                            "id": item_id,
                            "type": "reasoning",
                            "summary": []
                        });
                        if opts.include_encrypted_reasoning
                            && let Some(obj) = item_json.as_object_mut()
                        {
                            obj.insert("encrypted_content".to_owned(), json!("agy_reasoning_v1"));
                        }
                        let _ = send_sse_frame(
                            &sse_tx,
                            "response.output_item.added",
                            &json!({
                                "type": "response.output_item.added",
                                "sequence_number": next_seq(&mut stream.seq),
                                "output_index": *idx,
                                "item": item_json,
                            }),
                        )
                        .await;
                        let _ = send_sse_frame(
                            &sse_tx,
                            "response.reasoning_summary_part.added",
                            &json!({
                                "type": "response.reasoning_summary_part.added",
                                "sequence_number": next_seq(&mut stream.seq),
                                "item_id": item_id,
                                "output_index": *idx,
                                "summary_index": 0,
                                "part": { "type": "summary_text", "text": "" }
                            }),
                        )
                        .await;
                    }
                    acc.push_str(&delta);
                    if !send_sse_frame(
                        &sse_tx,
                        "response.reasoning_summary_text.delta",
                        &json!({
                            "type": "response.reasoning_summary_text.delta",
                            "sequence_number": next_seq(&mut stream.seq),
                            "item_id": item_id,
                            "output_index": *idx,
                            "summary_index": 0,
                            "delta": delta,
                        }),
                    )
                    .await
                    {
                        return;
                    }
                }
                TurnEvent::ThoughtSignature(_) | TurnEvent::RedactedThinking(_) => {}
                TurnEvent::AnswerComplete => {
                    // Web items about this answer follow, so cite its links as the
                    // non-streaming response does.
                    stream.used_web_grounding |=
                        opts.emit_web_search_items || opts.emit_web_fetch_items;
                    close_active_reasoning(
                        &sse_tx,
                        &mut stream.seq,
                        &mut stream.active_reasoning,
                        opts.include_encrypted_reasoning,
                        &mut stream.finalized_items,
                    )
                    .await;
                    let phase = if emitted_client_tool_item {
                        "commentary"
                    } else {
                        "final_answer"
                    };
                    close_active_message(
                        &sse_tx,
                        &mut stream.seq,
                        &mut stream.active_message,
                        stream.used_web_grounding,
                        Some(phase),
                        &mut stream.finalized_items,
                    )
                    .await;
                }
                TurnEvent::CommentaryBoundary => {
                    leading_ws_buf.clear();
                    close_active_reasoning(
                        &sse_tx,
                        &mut stream.seq,
                        &mut stream.active_reasoning,
                        opts.include_encrypted_reasoning,
                        &mut stream.finalized_items,
                    )
                    .await;
                    close_active_message(
                        &sse_tx,
                        &mut stream.seq,
                        &mut stream.active_message,
                        stream.used_web_grounding,
                        Some("commentary"),
                        &mut stream.finalized_items,
                    )
                    .await;
                }
                TurnEvent::WebSearch {
                    first,
                    call_id,
                    status,
                    query,
                } => {
                    if first {
                        stream.begin_web_action(&sse_tx, &opts).await;
                    }
                    stream
                        .web_search(&sse_tx, &opts, call_id, status, query)
                        .await
                }
                TurnEvent::WebFetchStart {
                    call_id,
                    url,
                    pattern,
                } => {
                    stream
                        .web_fetch_start(&sse_tx, &opts, call_id, url, pattern)
                        .await
                }
                TurnEvent::WebFetchComplete {
                    call_id,
                    pattern,
                    outcome,
                } => {
                    stream
                        .web_fetch_complete(&sse_tx, &opts, call_id, pattern, outcome)
                        .await
                }
                TurnEvent::TextDelta(delta) => {
                    close_active_reasoning(
                        &sse_tx,
                        &mut stream.seq,
                        &mut stream.active_reasoning,
                        opts.include_encrypted_reasoning,
                        &mut stream.finalized_items,
                    )
                    .await;

                    if stream.active_message.is_none() && delta.trim().is_empty() {
                        leading_ws_buf.push_str(&delta);
                        continue;
                    }
                    let effective_delta = if !leading_ws_buf.is_empty() {
                        let mut combined = std::mem::take(&mut leading_ws_buf);
                        combined.push_str(&delta);
                        combined
                    } else {
                        delta
                    };
                    let effective_delta =
                        if stream.active_message.is_none() && !stream.finalized_items.is_empty() {
                            let trimmed = effective_delta.trim_start_matches(['\r', '\n']);
                            if trimmed.is_empty() {
                                continue;
                            }
                            trimmed.to_owned()
                        } else {
                            effective_delta
                        };

                    let is_new = stream.active_message.is_none();
                    let (idx, msg_id, acc) = stream.active_message.get_or_insert_with(|| {
                        let idx = stream.output_index;
                        stream.output_index += 1;
                        (
                            idx,
                            format!("msg_{}", generate_short_nonce()),
                            String::new(),
                        )
                    });
                    if is_new {
                        let _ = send_sse_frame(
                            &sse_tx,
                            "response.output_item.added",
                            &json!({
                                "type": "response.output_item.added",
                                "sequence_number": next_seq(&mut stream.seq),
                                "output_index": *idx,
                                "item": {
                                    "id": msg_id,
                                    "type": "message",
                                    "status": "in_progress",
                                    "role": "assistant",
                                    "content": []
                                }
                            }),
                        )
                        .await;
                        let _ = send_sse_frame(
                            &sse_tx,
                            "response.content_part.added",
                            &json!({
                                "type": "response.content_part.added",
                                "sequence_number": next_seq(&mut stream.seq),
                                "item_id": msg_id,
                                "output_index": *idx,
                                "content_index": 0,
                                "part": {
                                    "type": "output_text",
                                    "text": "",
                                    "annotations": []
                                }
                            }),
                        )
                        .await;
                    }
                    acc.push_str(&effective_delta);
                    if !send_sse_frame(
                        &sse_tx,
                        "response.output_text.delta",
                        &json!({
                            "type": "response.output_text.delta",
                            "sequence_number": next_seq(&mut stream.seq),
                            "item_id": msg_id,
                            "output_index": *idx,
                            "content_index": 0,
                            "delta": effective_delta,
                            "logprobs": []
                        }),
                    )
                    .await
                    {
                        return;
                    }
                }
                TurnEvent::ClientToolCallStart {
                    call_id,
                    name,
                    is_custom,
                } => {
                    leading_ws_buf.clear();
                    close_active_reasoning(
                        &sse_tx,
                        &mut stream.seq,
                        &mut stream.active_reasoning,
                        opts.include_encrypted_reasoning,
                        &mut stream.finalized_items,
                    )
                    .await;
                    close_active_message(
                        &sse_tx,
                        &mut stream.seq,
                        &mut stream.active_message,
                        stream.used_web_grounding,
                        Some("commentary"),
                        &mut stream.finalized_items,
                    )
                    .await;
                    emitted_client_tool_item = true;

                    if name == INTERNAL_CODEX_LOCAL_SHELL_TOOL
                        || (opts.emit_tool_search_items && name == INTERNAL_CODEX_TOOL_SEARCH_TOOL)
                    {
                        continue;
                    }

                    let idx = stream.output_index;
                    stream.output_index += 1;
                    let (namespace, bare_name) = split_namespaced_tool_name(&name);
                    let (item_id, added_item) = if is_custom {
                        let item_id = format!("ctc_{}", generate_short_nonce());
                        (
                            item_id.clone(),
                            ResponseOutputItem::CustomToolCall {
                                id: item_id,
                                status: "in_progress".to_owned(),
                                call_id: call_id.clone(),
                                namespace,
                                name: bare_name,
                                input: String::new(),
                            },
                        )
                    } else {
                        let item_id = format!("fc_{}", generate_short_nonce());
                        (
                            item_id.clone(),
                            ResponseOutputItem::function_call(
                                item_id,
                                "in_progress",
                                call_id.clone(),
                                namespace,
                                bare_name,
                                String::new(),
                            ),
                        )
                    };
                    if !send_sse_frame(
                        &sse_tx,
                        "response.output_item.added",
                        &json!({
                            "type": "response.output_item.added",
                            "sequence_number": next_seq(&mut stream.seq),
                            "output_index": idx,
                            "item": &added_item,
                        }),
                    )
                    .await
                    {
                        return;
                    }
                    open_client_tools.insert(
                        call_id,
                        OpenStreamingToolItem {
                            idx,
                            item_id,
                            is_custom,
                            emitted_any_delta: false,
                        },
                    );
                }
                TurnEvent::ClientToolCallDelta { call_id, delta } => {
                    if !delta.is_empty()
                        && let Some(open) = open_client_tools.get_mut(&call_id)
                        && open.is_custom
                    {
                        open.emitted_any_delta = true;
                        if !send_sse_frame(
                            &sse_tx,
                            "response.custom_tool_call_input.delta",
                            &json!({
                                "type": "response.custom_tool_call_input.delta",
                                "sequence_number": next_seq(&mut stream.seq),
                                "item_id": &open.item_id,
                                "call_id": call_id,
                                "output_index": open.idx,
                                "delta": delta,
                            }),
                        )
                        .await
                        {
                            return;
                        }
                    }
                }
                TurnEvent::ClientToolCall {
                    call_id,
                    name,
                    arguments,
                    is_custom,
                } => {
                    leading_ws_buf.clear();
                    close_active_reasoning(
                        &sse_tx,
                        &mut stream.seq,
                        &mut stream.active_reasoning,
                        opts.include_encrypted_reasoning,
                        &mut stream.finalized_items,
                    )
                    .await;
                    close_active_message(
                        &sse_tx,
                        &mut stream.seq,
                        &mut stream.active_message,
                        stream.used_web_grounding,
                        Some("commentary"),
                        &mut stream.finalized_items,
                    )
                    .await;
                    emitted_client_tool_item = true;

                    if let Some(open) = open_client_tools.remove(&call_id) {
                        let (namespace, bare_name) = split_namespaced_tool_name(&name);
                        if open.is_custom {
                            if !open.emitted_any_delta {
                                let _ = send_sse_frame(
                                    &sse_tx,
                                    "response.custom_tool_call_input.delta",
                                    &json!({
                                        "type": "response.custom_tool_call_input.delta",
                                        "sequence_number": next_seq(&mut stream.seq),
                                        "item_id": &open.item_id,
                                        "call_id": &call_id,
                                        "output_index": open.idx,
                                        "delta": &arguments,
                                    }),
                                )
                                .await;
                            }
                            let _ = send_sse_frame(
                                &sse_tx,
                                "response.custom_tool_call_input.done",
                                &json!({
                                    "type": "response.custom_tool_call_input.done",
                                    "sequence_number": next_seq(&mut stream.seq),
                                    "item_id": &open.item_id,
                                    "call_id": &call_id,
                                    "output_index": open.idx,
                                    "input": &arguments,
                                }),
                            )
                            .await;
                            let done_item = ResponseOutputItem::CustomToolCall {
                                id: open.item_id,
                                status: "completed".to_owned(),
                                call_id,
                                namespace,
                                name: bare_name,
                                input: arguments,
                            };
                            let _ = send_sse_frame(
                                &sse_tx,
                                "response.output_item.done",
                                &json!({
                                    "type": "response.output_item.done",
                                    "sequence_number": next_seq(&mut stream.seq),
                                    "output_index": open.idx,
                                    "item": &done_item,
                                }),
                            )
                            .await;
                            stream.finalized_items.push(done_item);
                        } else {
                            let _ = send_sse_frame(
                                &sse_tx,
                                "response.function_call_arguments.delta",
                                &json!({
                                    "type": "response.function_call_arguments.delta",
                                    "sequence_number": next_seq(&mut stream.seq),
                                    "item_id": &open.item_id,
                                    "output_index": open.idx,
                                    "delta": &arguments,
                                }),
                            )
                            .await;
                            let mut args_done = json!({
                                "type": "response.function_call_arguments.done",
                                "sequence_number": next_seq(&mut stream.seq),
                                "item_id": &open.item_id,
                                "output_index": open.idx,
                                "name": &bare_name,
                                "arguments": &arguments,
                            });
                            if let Some(ns) = &namespace
                                && let Some(obj) = args_done.as_object_mut()
                            {
                                obj.insert("namespace".to_owned(), json!(ns));
                            }
                            let _ = send_sse_frame(
                                &sse_tx,
                                "response.function_call_arguments.done",
                                &args_done,
                            )
                            .await;
                            let done_item = ResponseOutputItem::function_call(
                                open.item_id,
                                "completed",
                                call_id,
                                namespace,
                                bare_name,
                                arguments,
                            );
                            let _ = send_sse_frame(
                                &sse_tx,
                                "response.output_item.done",
                                &json!({
                                    "type": "response.output_item.done",
                                    "sequence_number": next_seq(&mut stream.seq),
                                    "output_index": open.idx,
                                    "item": &done_item,
                                }),
                            )
                            .await;
                            stream.finalized_items.push(done_item);
                        }
                        continue;
                    }

                    let idx = stream.output_index;
                    stream.output_index += 1;

                    if name == INTERNAL_CODEX_LOCAL_SHELL_TOOL {
                        let item_id = format!("lsh_{}", generate_short_nonce());
                        let action = parse_local_shell_action(&arguments);
                        let added_item = ResponseOutputItem::LocalShellCall {
                            id: item_id.clone(),
                            status: "in_progress".to_owned(),
                            call_id: call_id.clone(),
                            action: action.clone(),
                        };
                        let _ = send_sse_frame(
                            &sse_tx,
                            "response.output_item.added",
                            &json!({
                                "type": "response.output_item.added",
                                "sequence_number": next_seq(&mut stream.seq),
                                "output_index": idx,
                                "item": &added_item,
                            }),
                        )
                        .await;
                        let done_item = ResponseOutputItem::LocalShellCall {
                            id: item_id,
                            status: "completed".to_owned(),
                            call_id,
                            action,
                        };
                        let _ = send_sse_frame(
                            &sse_tx,
                            "response.output_item.done",
                            &json!({
                                "type": "response.output_item.done",
                                "sequence_number": next_seq(&mut stream.seq),
                                "output_index": idx,
                                "item": &done_item,
                            }),
                        )
                        .await;
                        stream.finalized_items.push(done_item);
                    } else if opts.emit_tool_search_items && name == INTERNAL_CODEX_TOOL_SEARCH_TOOL
                    {
                        let item_id = format!("tsc_{}", generate_short_nonce());
                        let parsed_args =
                            serde_json::from_str::<Value>(&arguments).unwrap_or_else(|_| json!({}));
                        let added_item = ResponseOutputItem::ToolSearchCall {
                            id: item_id.clone(),
                            status: "in_progress".to_owned(),
                            call_id: call_id.clone(),
                            execution: "client".to_owned(),
                            arguments: parsed_args.clone(),
                        };
                        let _ = send_sse_frame(
                            &sse_tx,
                            "response.output_item.added",
                            &json!({
                                "type": "response.output_item.added",
                                "sequence_number": next_seq(&mut stream.seq),
                                "output_index": idx,
                                "item": &added_item,
                            }),
                        )
                        .await;
                        let done_item = ResponseOutputItem::ToolSearchCall {
                            id: item_id,
                            status: "completed".to_owned(),
                            call_id,
                            execution: "client".to_owned(),
                            arguments: parsed_args,
                        };
                        let _ = send_sse_frame(
                            &sse_tx,
                            "response.output_item.done",
                            &json!({
                                "type": "response.output_item.done",
                                "sequence_number": next_seq(&mut stream.seq),
                                "output_index": idx,
                                "item": &done_item,
                            }),
                        )
                        .await;
                        stream.finalized_items.push(done_item);
                    } else if is_custom {
                        let (namespace, bare_name) = split_namespaced_tool_name(&name);
                        let item_id = format!("ctc_{}", generate_short_nonce());
                        let added_item = ResponseOutputItem::CustomToolCall {
                            id: item_id.clone(),
                            status: "in_progress".to_owned(),
                            call_id: call_id.clone(),
                            namespace: namespace.clone(),
                            name: bare_name.clone(),
                            input: String::new(),
                        };
                        let _ = send_sse_frame(
                            &sse_tx,
                            "response.output_item.added",
                            &json!({
                                "type": "response.output_item.added",
                                "sequence_number": next_seq(&mut stream.seq),
                                "output_index": idx,
                                "item": &added_item,
                            }),
                        )
                        .await;
                        let _ = send_sse_frame(
                            &sse_tx,
                            "response.custom_tool_call_input.delta",
                            &json!({
                                "type": "response.custom_tool_call_input.delta",
                                "sequence_number": next_seq(&mut stream.seq),
                                "item_id": item_id,
                                "call_id": call_id,
                                "output_index": idx,
                                "delta": arguments,
                            }),
                        )
                        .await;
                        let _ = send_sse_frame(
                            &sse_tx,
                            "response.custom_tool_call_input.done",
                            &json!({
                                "type": "response.custom_tool_call_input.done",
                                "sequence_number": next_seq(&mut stream.seq),
                                "item_id": item_id,
                                "call_id": call_id,
                                "output_index": idx,
                                "input": arguments,
                            }),
                        )
                        .await;
                        let done_item = ResponseOutputItem::CustomToolCall {
                            id: item_id,
                            status: "completed".to_owned(),
                            call_id,
                            namespace,
                            name: bare_name,
                            input: arguments,
                        };
                        let _ = send_sse_frame(
                            &sse_tx,
                            "response.output_item.done",
                            &json!({
                                "type": "response.output_item.done",
                                "sequence_number": next_seq(&mut stream.seq),
                                "output_index": idx,
                                "item": &done_item,
                            }),
                        )
                        .await;
                        stream.finalized_items.push(done_item);
                    } else {
                        let (namespace, bare_name) = split_namespaced_tool_name(&name);
                        let item_id = format!("fc_{}", generate_short_nonce());
                        let added_item = ResponseOutputItem::function_call(
                            item_id.clone(),
                            "in_progress",
                            call_id.clone(),
                            namespace.clone(),
                            bare_name.clone(),
                            String::new(),
                        );
                        let _ = send_sse_frame(
                            &sse_tx,
                            "response.output_item.added",
                            &json!({
                                "type": "response.output_item.added",
                                "sequence_number": next_seq(&mut stream.seq),
                                "output_index": idx,
                                "item": &added_item,
                            }),
                        )
                        .await;
                        let _ = send_sse_frame(
                            &sse_tx,
                            "response.function_call_arguments.delta",
                            &json!({
                                "type": "response.function_call_arguments.delta",
                                "sequence_number": next_seq(&mut stream.seq),
                                "item_id": item_id,
                                "output_index": idx,
                                "delta": arguments,
                            }),
                        )
                        .await;
                        let mut args_done = json!({
                            "type": "response.function_call_arguments.done",
                            "sequence_number": next_seq(&mut stream.seq),
                            "item_id": item_id,
                            "output_index": idx,
                            "name": bare_name,
                            "arguments": arguments,
                        });
                        if let Some(ns) = &namespace
                            && let Some(obj) = args_done.as_object_mut()
                        {
                            obj.insert("namespace".to_owned(), json!(ns));
                        }
                        let _ = send_sse_frame(
                            &sse_tx,
                            "response.function_call_arguments.done",
                            &args_done,
                        )
                        .await;
                        let done_item = ResponseOutputItem::function_call(
                            item_id,
                            "completed",
                            call_id,
                            namespace,
                            bare_name,
                            arguments,
                        );
                        let _ = send_sse_frame(
                            &sse_tx,
                            "response.output_item.done",
                            &json!({
                                "type": "response.output_item.done",
                                "sequence_number": next_seq(&mut stream.seq),
                                "output_index": idx,
                                "item": &done_item,
                            }),
                        )
                        .await;
                        stream.finalized_items.push(done_item);
                    }
                }
                TurnEvent::Completed { usage, stop_reason } => {
                    final_usage = usage;
                    final_stop_reason = stop_reason;
                    break;
                }
                TurnEvent::Failed(err) => {
                    failed_err = Some(err);
                    break;
                }
            }
        }

        // Close any still-open search/fetch items that never received a completion as failed
        for (_, (idx, ws_id, q)) in stream.open_searches.drain() {
            let done_item = ResponseOutputItem::WebSearchCall {
                id: ws_id.clone(),
                status: "failed".to_owned(),
                action: Some(WebSearchAction {
                    action_type: "search".to_owned(),
                    query: q,
                    url: None,
                    pattern: None,
                    sources: None,
                }),
            };
            let _ = send_sse_frame(
                &sse_tx,
                "response.output_item.done",
                &json!({
                    "type": "response.output_item.done",
                    "sequence_number": next_seq(&mut stream.seq),
                    "output_index": idx,
                    "item": &done_item,
                }),
            )
            .await;
            stream.finalized_items.push(done_item);
        }
        for (_, (idx, ws_id, url, pat)) in stream.open_fetches.drain() {
            let done_item = ResponseOutputItem::WebSearchCall {
                id: ws_id.clone(),
                status: "failed".to_owned(),
                action: Some(build_openai_web_fetch_action(url, pat)),
            };
            let _ = send_sse_frame(
                &sse_tx,
                "response.output_item.done",
                &json!({
                    "type": "response.output_item.done",
                    "sequence_number": next_seq(&mut stream.seq),
                    "output_index": idx,
                    "item": &done_item,
                }),
            )
            .await;
            stream.finalized_items.push(done_item);
        }

        // Decide before closing the open message: a rolled-over turn continues after Codex
        // compacts, so its text so far is commentary. A half-streamed tool call keeps the error.
        let rollover = if let (Some(err), Some(rollover)) = (&failed_err, codex_rollover.as_ref())
            && open_client_tools.is_empty()
        {
            let err = GatewayError::SharedAcp {
                source: Arc::clone(err),
            };
            rollover
                .claim(&err, pool.codex_rollovers())
                .map(|usage| (err, usage))
        } else {
            None
        };

        close_active_reasoning(
            &sse_tx,
            &mut stream.seq,
            &mut stream.active_reasoning,
            opts.include_encrypted_reasoning,
            &mut stream.finalized_items,
        )
        .await;
        let terminal_phase = if emitted_client_tool_item || turn.has_image() || rollover.is_some() {
            "commentary"
        } else {
            "final_answer"
        };
        close_active_message(
            &sse_tx,
            &mut stream.seq,
            &mut stream.active_message,
            stream.used_web_grounding,
            Some(terminal_phase),
            &mut stream.finalized_items,
        )
        .await;

        if let Some((err, usage)) = rollover {
            log_codex_rollover(&err, usage);
            resp.status = Cow::Borrowed("completed");
            resp.output = stream.finish();
            resp.usage = Some(usage);
            resp.end_turn = Some(false);
            let _ = send_sse_frame(
                &sse_tx,
                "response.completed",
                &json!({
                    "type": "response.completed",
                    "sequence_number": next_seq(&mut stream.seq),
                    "response": &resp,
                }),
            )
            .await;
            return;
        }

        if failed_err.is_none() && !open_client_tools.is_empty() {
            failed_err = Some(Arc::new(AcpError::UnclosedToolCallStream {
                protocol: "OpenAI Responses",
            }));
        }

        let failure = if let Some(source) = failed_err {
            Some(GatewayError::SharedAcp { source })
        } else if turn.has_image() {
            tokio::select! {
                biased;
                () = sse_tx.closed() => return,
                result = stream.image(&sse_tx,turn,&mut final_usage) => result.err(),
            }
        } else {
            None
        };
        if let Some(gw_err) = failure {
            tracing::error!(error = ?gw_err, "OpenAI Responses SSE stream failed");
            let (_, code) = gw_err.stable_kind();
            resp.status = Cow::Borrowed("failed");
            resp.error = Some(ResponseInlineError {
                code: code.to_owned(),
                message: gw_err.openai_client_message(),
            });
            resp.output = stream.finish();
            let _ = send_sse_frame(
                &sse_tx,
                "response.failed",
                &json!({
                    "type": "response.failed",
                    "sequence_number": next_seq(&mut stream.seq),
                    "response": &resp,
                }),
            )
            .await;
            return;
        }

        // Ensure at least an empty assistant message if nothing at all was emitted
        if stream.finalized_items.is_empty() {
            let idx = stream.output_index;
            let msg_id = format!("msg_{}", generate_short_nonce());
            let empty_item = ResponseOutputItem::message(
                msg_id,
                Some(terminal_phase),
                leading_ws_buf,
                Vec::new(),
            );
            let _ = send_sse_frame(
                &sse_tx,
                "response.output_item.added",
                &json!({
                    "type": "response.output_item.added",
                    "sequence_number": next_seq(&mut stream.seq),
                    "output_index": idx,
                    "item": &empty_item,
                }),
            )
            .await;
            let _ = send_sse_frame(
                &sse_tx,
                "response.output_item.done",
                &json!({
                    "type": "response.output_item.done",
                    "sequence_number": next_seq(&mut stream.seq),
                    "output_index": idx,
                    "item": &empty_item,
                }),
            )
            .await;
            stream.finalized_items.push(empty_item);
        }

        let terminal_event = finish_response(&mut resp, &final_stop_reason);
        resp.output = stream.finish();
        resp.usage = Some(ResponsesUsage::from(final_usage));
        if let Some((_, scope)) = &stream.history {
            pool.store_response_for(&resp, scope);
        }

        #[derive(serde::Serialize)]
        struct Terminal<'a> {
            r#type: &'static str,
            sequence_number: u64,
            response: &'a ResponseObject,
        }
        let _ = send_sse_frame(
            &sse_tx,
            terminal_event,
            &Terminal {
                r#type: terminal_event,
                sequence_number: next_seq(&mut stream.seq),
                response: &resp,
            },
        )
        .await;
    });

    sse_body_response(sse_rx)
}

impl Drop for ResponseItems {
    /// A client that hangs up has the answer up to about here, and can refer to it as well.
    fn drop(&mut self) {
        if let Some((_, id, text)) = self.active_message.take() {
            let phase = Some("commentary");
            let cut_off = ResponseOutputItem::message(id, phase, text, Vec::new());
            self.finalized_items.push(cut_off);
        }
        self.finish();
    }
}

impl ResponseItems {
    /// All that the client got. It can refer to it once it has the last event, so call this before.
    fn finish(&mut self) -> Vec<ResponseOutputItem> {
        if let Some((registry, scope)) = &self.history {
            registry
                .responses()
                .save_items_for(&self.finalized_items, scope.clone());
        }
        std::mem::take(&mut self.finalized_items)
    }

    async fn image<B: AcpBackend>(
        &mut self,
        tx: &mpsc::Sender<Result<Bytes, Infallible>>,
        turn: response_images::ResponseTurn<B>,
        usage: &mut AcpUsage,
    ) -> Result<(), GatewayError> {
        let id = format!("ig_{}", generate_short_nonce());
        let index = self.output_index;
        let added = "response.output_item.added";
        send_sse_frame(
            tx,
            added,
            &json!({
                "type":added, "sequence_number":next_seq(&mut self.seq), "output_index":index,
                "item":{"id":id,"type":"image_generation_call","status":"in_progress","result":null}
            }),
        )
        .await;
        for event in [
            "response.image_generation_call.in_progress",
            "response.image_generation_call.generating",
        ] {
            send_sse_frame(tx,event,&json!({
                "type":event, "sequence_number":next_seq(&mut self.seq), "output_index":index,"item_id":id,
            })).await;
        }
        // Once announced, the item must close at the same output index even
        // when the enclosing response fails. Only a success has image data.
        let (item, outcome) = match turn.generate(id.clone(), usage).await {
            Ok(item) => {
                let event = "response.image_generation_call.completed";
                send_sse_frame(
                    tx,
                    event,
                    &json!({
                        "type":event, "sequence_number":next_seq(&mut self.seq),
                        "output_index":index, "item_id":id,
                    }),
                )
                .await;
                (item, Ok(()))
            }
            Err(err) => (liftgate_response_images::failed(id), Err(err)),
        };
        #[derive(serde::Serialize)]
        struct Done<'a> {
            r#type: &'static str,
            sequence_number: u64,
            output_index: usize,
            item: &'a ResponseOutputItem,
        }
        let done = "response.output_item.done";
        send_sse_frame(
            tx,
            done,
            &Done {
                r#type: done,
                sequence_number: next_seq(&mut self.seq),
                output_index: index,
                item: &item,
            },
        )
        .await;
        self.finalized_items.push(item);
        self.output_index += 1;
        outcome
    }
}
