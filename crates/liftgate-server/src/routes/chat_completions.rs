use liftgate_types::openai::{
    ChatCompletionAssistantMessage, ChatCompletionChoice, ChatCompletionChunk,
    ChatCompletionChunkChoice, ChatCompletionChunkDelta, ChatCompletionChunkFunctionDelta,
    ChatCompletionChunkToolCall, ChatCompletionFunctionCallOutput, ChatCompletionRequest,
    ChatCompletionResponse, ChatCompletionToolCallOutput, ChatCompletionUsage,
    extract_chat_completion_session_keys, normalize_chat_completion_request_with_options,
};

use super::*;

struct OpenChatTool {
    index: usize,
    emitted_any_delta: bool,
}

pub(super) async fn handle_chat_completions<B: AcpBackend>(
    State(state): State<AppState<B>>,
    http_req: Request,
) -> Response {
    let req_uri_path = http_req.uri().path().to_owned();
    let req_headers = http_req.headers().clone();
    let raw_body = match read_authenticated_body(&state, http_req).await {
        Ok(body) => body,
        Err(err) => return err.into_openai_response(),
    };
    let req: ChatCompletionRequest = match serde_json::from_slice(&raw_body) {
        Ok(parsed) => parsed,
        Err(source) => {
            let err = GatewayError::from(RequestBodyError::from(source));
            record_unparsed_turn(
                &state.telemetry,
                TaskProtocol::OpenaiResponses,
                sniff_requested_model(&raw_body),
                None,
                &raw_body,
                &err,
            );
            return err.into_openai_response();
        }
    };
    let body_session_keys = extract_chat_completion_session_keys(&req);
    let (mut resolved_provider, mut is_explicit_override) = match state
        .telemetry
        .provider_registry()
        .resolve_for_turn_request(&req_uri_path, &req_headers, &body_session_keys, None, None)
    {
        Ok(r) => r,
        Err(err) => {
            record_unroutable_turn(
                &state.telemetry,
                TaskProtocol::OpenaiResponses,
                req.model.clone(),
                normalize_chat_completion_request_with_options(&req, true),
                &raw_body,
                &err,
            );
            return err.into_openai_response();
        }
    };

    let mut normalized = match normalize_chat_completion_request_with_options(
        &req,
        resolved_provider.optimization.strip_billing_noise,
    ) {
        Ok(n) => n,
        Err(err) => {
            let err = GatewayError::from(err);
            record_unparsed_turn(
                &state.telemetry,
                TaskProtocol::OpenaiResponses,
                req.model.clone(),
                Some(resolved_provider.profile.id.as_str()),
                &raw_body,
                &err,
            );
            return err.into_openai_response();
        }
    };
    drop(raw_body);

    let conv_anchor =
        compute_conversation_anchor_key(normalized.detected_harness, &normalized.messages);
    if !is_explicit_override
        && body_session_keys.is_empty()
        && conv_anchor.is_some()
        && let Ok((anchored, explicit)) = state
            .telemetry
            .provider_registry()
            .resolve_for_turn_request(
                &req_uri_path,
                &req_headers,
                &body_session_keys,
                None,
                conv_anchor.as_deref(),
            )
    {
        if anchored.optimization.strip_billing_noise
            != resolved_provider.optimization.strip_billing_noise
            && let Ok(renorm) = normalize_chat_completion_request_with_options(
                &req,
                anchored.optimization.strip_billing_noise,
            )
        {
            normalized = renorm;
        }
        resolved_provider = anchored;
        is_explicit_override = explicit;
    }

    if matches!(
        resolved_provider.optimization.mode(),
        liftgate_types::provider::OptimizationMode::Passthrough
    ) {
        normalized.clear_injected_web_tools();
    }

    let is_stream = normalized.stream;
    let include_usage = req.stream_options.is_some_and(|opts| opts.include_usage);
    let completion_id = format!("chatcmpl_{}", generate_short_nonce());
    let created = unix_timestamp_secs();
    let channel_cap = state.config.limits.channel_capacity().get();

    let agy_backend = if resolved_provider.profile.driver == ProviderDriverKind::AgyAcp {
        match state.resolve_agy_backend(&resolved_provider.profile).await {
            Ok(b) => b,
            Err(err) => return GatewayError::from(err).into_openai_response(),
        }
    } else {
        Arc::clone(&state.backend)
    };

    let turn_stream = match execute_provider_aware_turn_with_affinity(
        agy_backend,
        Some(Arc::clone(&state.agy_backends)),
        Arc::clone(&state.pool),
        &state.telemetry,
        &state.config,
        resolved_provider,
        TaskProtocol::OpenaiResponses,
        normalized,
        completion_id.clone(),
        &req_headers,
        &body_session_keys,
        conv_anchor.as_deref(),
        is_explicit_override,
    )
    .await
    {
        Ok(s) => s,
        Err(err) => return err.into_openai_response(),
    };

    let resolved_model = turn_stream.resolved_model.as_str().to_owned();
    if is_stream {
        stream_chat_completions(
            turn_stream,
            completion_id,
            created,
            resolved_model,
            include_usage,
            channel_cap,
        )
    } else {
        collect_chat_completion(turn_stream, completion_id, created, resolved_model).await
    }
}

fn stream_chat_completions(
    mut turn: ActiveTurnStream,
    completion_id: String,
    created: u64,
    model: String,
    include_usage: bool,
    channel_cap: usize,
) -> Response {
    let (sse_tx, sse_rx) = mpsc::channel::<Result<Bytes, Infallible>>(channel_cap);

    tokio::spawn(async move {
        let intro = ChatCompletionChunk {
            id: completion_id.clone(),
            object: "chat.completion.chunk",
            created,
            model: model.clone(),
            choices: vec![ChatCompletionChunkChoice {
                index: 0,
                delta: ChatCompletionChunkDelta {
                    role: Some("assistant"),
                    content: Some(String::new()),
                    ..Default::default()
                },
                finish_reason: None,
            }],
            usage: None,
        };
        if !send_data_only_sse_frame(&sse_tx, &intro).await {
            return;
        }

        let mut next_tool_index: usize = 0;
        let mut open_tools: HashMap<String, OpenChatTool> = HashMap::new();
        let mut emitted_tool_call = false;
        let mut emitted_non_ws_text = false;
        let mut leading_ws_buf = String::new();
        let mut final_usage = AcpUsage::default();
        let mut failed_err: Option<Arc<crate::error::AcpError>> = None;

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
                    if delta.is_empty() {
                        continue;
                    }
                    let chunk = make_chat_delta_chunk(
                        &completion_id,
                        created,
                        &model,
                        ChatCompletionChunkDelta {
                            reasoning_content: Some(delta),
                            ..Default::default()
                        },
                    );
                    if !send_data_only_sse_frame(&sse_tx, &chunk).await {
                        return;
                    }
                }
                TurnEvent::TextDelta(delta) => {
                    if delta.is_empty() {
                        continue;
                    }
                    let text_to_send = if !emitted_non_ws_text {
                        if delta.chars().all(char::is_whitespace) {
                            leading_ws_buf.push_str(&delta);
                            continue;
                        }
                        emitted_non_ws_text = true;
                        let mut combined = std::mem::take(&mut leading_ws_buf);
                        combined.push_str(&delta);
                        combined
                    } else {
                        delta
                    };
                    let chunk = make_chat_delta_chunk(
                        &completion_id,
                        created,
                        &model,
                        ChatCompletionChunkDelta {
                            content: Some(text_to_send),
                            ..Default::default()
                        },
                    );
                    if !send_data_only_sse_frame(&sse_tx, &chunk).await {
                        return;
                    }
                }
                TurnEvent::ClientToolCallStart { call_id, name, .. } => {
                    leading_ws_buf.clear();
                    emitted_tool_call = true;
                    let idx = next_tool_index;
                    next_tool_index += 1;
                    let item_id = format!("call_{}", sanitize_call_suffix(&call_id));
                    open_tools.insert(
                        call_id,
                        OpenChatTool {
                            index: idx,
                            emitted_any_delta: false,
                        },
                    );
                    let chunk = make_chat_delta_chunk(
                        &completion_id,
                        created,
                        &model,
                        ChatCompletionChunkDelta {
                            tool_calls: vec![ChatCompletionChunkToolCall {
                                index: idx,
                                id: Some(item_id),
                                call_type: Some("function"),
                                function: ChatCompletionChunkFunctionDelta {
                                    name: Some(name),
                                    arguments: Some(String::new()),
                                },
                            }],
                            ..Default::default()
                        },
                    );
                    if !send_data_only_sse_frame(&sse_tx, &chunk).await {
                        return;
                    }
                }
                TurnEvent::ClientToolCallDelta { call_id, delta } => {
                    if let Some(open) = open_tools.get_mut(&call_id)
                        && !delta.is_empty()
                    {
                        open.emitted_any_delta = true;
                        let chunk = make_chat_delta_chunk(
                            &completion_id,
                            created,
                            &model,
                            ChatCompletionChunkDelta {
                                tool_calls: vec![ChatCompletionChunkToolCall {
                                    index: open.index,
                                    id: None,
                                    call_type: None,
                                    function: ChatCompletionChunkFunctionDelta {
                                        name: None,
                                        arguments: Some(delta),
                                    },
                                }],
                                ..Default::default()
                            },
                        );
                        if !send_data_only_sse_frame(&sse_tx, &chunk).await {
                            return;
                        }
                    }
                }
                TurnEvent::ClientToolCall {
                    call_id,
                    name,
                    arguments,
                    ..
                } => {
                    leading_ws_buf.clear();
                    emitted_tool_call = true;
                    if let Some(open) = open_tools.remove(&call_id) {
                        if !open.emitted_any_delta && !arguments.is_empty() {
                            let chunk = make_chat_delta_chunk(
                                &completion_id,
                                created,
                                &model,
                                ChatCompletionChunkDelta {
                                    tool_calls: vec![ChatCompletionChunkToolCall {
                                        index: open.index,
                                        id: None,
                                        call_type: None,
                                        function: ChatCompletionChunkFunctionDelta {
                                            name: None,
                                            arguments: Some(arguments),
                                        },
                                    }],
                                    ..Default::default()
                                },
                            );
                            if !send_data_only_sse_frame(&sse_tx, &chunk).await {
                                return;
                            }
                        }
                    } else {
                        let idx = next_tool_index;
                        next_tool_index += 1;
                        let item_id = format!("call_{}", sanitize_call_suffix(&call_id));
                        let chunk = make_chat_delta_chunk(
                            &completion_id,
                            created,
                            &model,
                            ChatCompletionChunkDelta {
                                tool_calls: vec![ChatCompletionChunkToolCall {
                                    index: idx,
                                    id: Some(item_id),
                                    call_type: Some("function"),
                                    function: ChatCompletionChunkFunctionDelta {
                                        name: Some(name),
                                        arguments: Some(arguments),
                                    },
                                }],
                                ..Default::default()
                            },
                        );
                        if !send_data_only_sse_frame(&sse_tx, &chunk).await {
                            return;
                        }
                    }
                }
                TurnEvent::CommentaryBoundary => {
                    leading_ws_buf.clear();
                }
                TurnEvent::AnswerComplete
                | TurnEvent::ThoughtSignature(_)
                | TurnEvent::RedactedThinking(_)
                | TurnEvent::WebSearch { .. }
                | TurnEvent::WebFetchStart { .. }
                | TurnEvent::WebFetchComplete { .. } => {}
                TurnEvent::Completed { usage, .. } => {
                    final_usage = usage;
                    break;
                }
                TurnEvent::Failed(err) => {
                    failed_err = Some(err);
                    break;
                }
            }
        }

        if let Some(acp_err) = failed_err {
            let gw_err = GatewayError::SharedAcp { source: acp_err };
            tracing::error!(error = ?gw_err, "OpenAI Chat Completions SSE stream failed");
            let (kind, code) = gw_err.stable_kind();
            let _ = send_data_only_sse_frame(
                &sse_tx,
                &json!({
                    "error": {
                        "message": gw_err.openai_client_message(),
                        "type": kind,
                        "code": code,
                    }
                }),
            )
            .await;
            let _ = sse_tx
                .send(Ok(Bytes::from_static(b"data: [DONE]\n\n")))
                .await;
            return;
        }

        let finish_reason = if emitted_tool_call {
            "tool_calls"
        } else {
            "stop"
        };
        let finish_chunk = ChatCompletionChunk {
            id: completion_id.clone(),
            object: "chat.completion.chunk",
            created,
            model: model.clone(),
            choices: vec![ChatCompletionChunkChoice {
                index: 0,
                delta: ChatCompletionChunkDelta::default(),
                finish_reason: Some(finish_reason),
            }],
            usage: None,
        };
        if !send_data_only_sse_frame(&sse_tx, &finish_chunk).await {
            return;
        }

        if include_usage {
            let usage_chunk = ChatCompletionChunk {
                id: completion_id,
                object: "chat.completion.chunk",
                created,
                model,
                choices: Vec::new(),
                usage: Some(ChatCompletionUsage::from(final_usage)),
            };
            if !send_data_only_sse_frame(&sse_tx, &usage_chunk).await {
                return;
            }
        }

        let _ = sse_tx
            .send(Ok(Bytes::from_static(b"data: [DONE]\n\n")))
            .await;
    });

    sse_body_response(sse_rx)
}

fn make_chat_delta_chunk(
    id: &str,
    created: u64,
    model: &str,
    delta: ChatCompletionChunkDelta,
) -> ChatCompletionChunk {
    ChatCompletionChunk {
        id: id.to_owned(),
        object: "chat.completion.chunk",
        created,
        model: model.to_owned(),
        choices: vec![ChatCompletionChunkChoice {
            index: 0,
            delta,
            finish_reason: None,
        }],
        usage: None,
    }
}

async fn collect_chat_completion(
    mut turn: ActiveTurnStream,
    completion_id: String,
    created: u64,
    model: String,
) -> Response {
    let mut thought_text = String::new();
    let mut msg_text = String::new();
    let mut tool_calls: Vec<ChatCompletionToolCallOutput> = Vec::new();
    let mut final_usage = AcpUsage::default();

    while let Some(ev) = turn.rx.recv().await {
        match ev {
            TurnEvent::ThoughtDelta(delta) => thought_text.push_str(&delta),
            TurnEvent::TextDelta(delta) => msg_text.push_str(&delta),
            TurnEvent::ClientToolCall {
                call_id,
                name,
                arguments,
                ..
            } => {
                tool_calls.push(ChatCompletionToolCallOutput {
                    id: format!("call_{}", sanitize_call_suffix(&call_id)),
                    call_type: Cow::Borrowed("function"),
                    function: ChatCompletionFunctionCallOutput { name, arguments },
                });
            }
            TurnEvent::Completed { usage, .. } => {
                final_usage = usage;
                break;
            }
            TurnEvent::Failed(err) => {
                return GatewayError::SharedAcp { source: err }.into_openai_response();
            }
            TurnEvent::CommentaryBoundary
            | TurnEvent::AnswerComplete
            | TurnEvent::ThoughtSignature(_)
            | TurnEvent::RedactedThinking(_)
            | TurnEvent::WebSearch { .. }
            | TurnEvent::WebFetchStart { .. }
            | TurnEvent::WebFetchComplete { .. }
            | TurnEvent::ClientToolCallStart { .. }
            | TurnEvent::ClientToolCallDelta { .. } => {}
        }
    }

    let reasoning_content = (!thought_text.trim().is_empty()).then_some(thought_text);
    let content = if tool_calls.is_empty() {
        Some(msg_text)
    } else if msg_text.trim().is_empty() {
        None
    } else {
        Some(msg_text.trim().to_owned())
    };
    let finish_reason = if tool_calls.is_empty() {
        Cow::Borrowed("stop")
    } else {
        Cow::Borrowed("tool_calls")
    };

    Json(ChatCompletionResponse {
        id: completion_id,
        object: Cow::Borrowed("chat.completion"),
        created,
        model,
        choices: vec![ChatCompletionChoice {
            index: 0,
            message: ChatCompletionAssistantMessage {
                role: Cow::Borrowed("assistant"),
                content,
                reasoning_content,
                tool_calls,
            },
            finish_reason,
        }],
        usage: ChatCompletionUsage::from(final_usage),
    })
    .into_response()
}
