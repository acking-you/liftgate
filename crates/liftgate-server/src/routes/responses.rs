use super::*;

/// A restored built-in OpenAI provider probes WebSocket first. Codex recognizes 426 as
/// the signal to send its turn via HTTP/SSE; a normal GET is still method-not-allowed.
pub(super) async fn handle_responses_transport<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
) -> Response {
    if let Err(err) = check_auth(&headers, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    if headers
        .get(header::UPGRADE)
        .is_some_and(|value| value.as_bytes().eq_ignore_ascii_case(b"websocket"))
    {
        (
            StatusCode::UPGRADE_REQUIRED,
            [(header::UPGRADE, "HTTP/1.1")],
            "Use POST with text/event-stream",
        )
            .into_response()
    } else {
        (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "POST")]).into_response()
    }
}

pub(super) async fn handle_get_provider_response<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    Path((provider_spec, response_id)): Path<(String, String)>,
) -> Response {
    stored_response(
        state,
        headers,
        response_id,
        &format!("/p/{provider_spec}/v1/responses"),
    )
    .await
}

pub(super) async fn handle_get_response<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    Path(response_id): Path<String>,
) -> Response {
    stored_response(state, headers, response_id, "/v1/responses").await
}

async fn stored_response<B: AcpBackend>(
    state: AppState<B>,
    headers: HeaderMap,
    response_id: String,
    path: &str,
) -> Response {
    use liftgate_types::{canonical::HistoryScope, provider::ProviderRouteSource};
    if let Err(err) = check_auth(&headers, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    let missing = || {
        GatewayError::NotFound {
            resource: response_id.clone(),
        }
        .into_openai_response()
    };
    let Some((scope, raw_json)) = state.pool.stored_response(&response_id) else {
        return missing();
    };
    if let HistoryScope::Account { instance, .. } = &scope {
        let Ok(request) = RequestScope::from_request(path, &headers) else {
            return missing();
        };
        if request.instance().is_some_and(|id| id != instance) {
            return missing();
        }
        let registry = state.telemetry.provider_registry();
        let Ok(resolved) =
            registry.resolve_instance(instance, ProviderRouteSource::Session, None, None)
        else {
            return missing();
        };
        if !registry
            .history_scope(&resolved)
            .await
            .is_ok_and(|current| current == scope)
        {
            return missing();
        }
    }
    ([(header::CONTENT_TYPE, "application/json")], raw_json).into_response()
}

// ============================================================================
// OpenAI `/v1/responses` Handler (Non-Streaming + SSE Streaming)
// ============================================================================

#[derive(Clone, Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "explicit wire-rendering flags for OpenAI Responses output items"
)]
pub(super) struct OpenAiRenderOptions {
    pub(super) emit_web_search_items: bool,
    pub(super) emit_web_fetch_items: bool,
    pub(super) emit_tool_search_items: bool,
    pub(super) include_encrypted_reasoning: bool,
    pub(super) query_hint: Option<String>,
}

/// Id of a turn rejected before it got a response id of its own.
fn rejected_task_id(protocol: TaskProtocol) -> String {
    let prefix = match protocol {
        TaskProtocol::OpenaiResponses => "resp",
        TaskProtocol::AnthropicMessages => "msg",
    };
    format!("{prefix}_{}", generate_short_nonce())
}

/// `model` of a body that does not parse as a full request but is still a JSON object; other
/// fields are skipped without being materialized.
pub(super) fn sniff_requested_model(raw_body: &[u8]) -> Option<String> {
    #[derive(Deserialize)]
    struct ModelOnly {
        #[serde(default)]
        model: Option<String>,
    }
    serde_json::from_slice::<ModelOnly>(raw_body)
        .ok()?
        .model
        .filter(|m| !m.trim().is_empty())
}

/// Keeps an authenticated turn whose body could not be parsed or normalized for failure
/// capture, with the body as received.
pub(super) fn record_unparsed_turn(
    telemetry: &Arc<TelemetryHub>,
    protocol: TaskProtocol,
    requested_model: Option<String>,
    provider_id: Option<&str>,
    raw_body: &[u8],
    err: &GatewayError,
) {
    telemetry.record_unparsed_turn(
        rejected_task_id(protocol),
        protocol,
        requested_model,
        provider_id,
        raw_body,
        liftgate_types::error::format_error_chain(err),
    );
}

/// Keeps a turn whose provider could not be resolved (unknown or disabled provider, invalid
/// route, unreadable provider state) for failure capture. `normalized` uses the default
/// billing-noise policy because no provider policy applies; when normalization fails too, the
/// raw body is kept instead.
pub(super) fn record_unroutable_turn(
    telemetry: &Arc<TelemetryHub>,
    protocol: TaskProtocol,
    requested_model: Option<String>,
    normalized: Result<NormalizedTurnRequest, ProtocolError>,
    raw_body: &[u8],
    err: &GatewayError,
) {
    let provider_id = match err {
        GatewayError::ProviderDisabled { provider_id } => provider_id.as_str(),
        GatewayError::NotFound { resource } => {
            resource.strip_prefix("provider:").unwrap_or(resource)
        }
        _ => "unresolved",
    };
    let Ok(req) = normalized else {
        record_unparsed_turn(
            telemetry,
            protocol,
            requested_model,
            Some(provider_id),
            raw_body,
            err,
        );
        return;
    };
    telemetry.record_rejected_turn(
        rejected_task_id(protocol),
        protocol,
        Some(provider_id),
        None,
        None,
        &req,
        liftgate_types::error::format_error_chain(err),
    );
}

pub(super) async fn handle_create_response<B: AcpBackend>(
    State(state): State<AppState<B>>,
    http_req: Request,
) -> Response {
    let req_uri_path = http_req.uri().path().to_owned();
    let req_headers = http_req.headers().clone();
    let raw_body = match read_authenticated_body(&state, http_req).await {
        Ok(body) => body,
        Err(err) => return err.into_openai_response(),
    };
    let req: CreateResponseRequest = match serde_json::from_slice(&raw_body) {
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
    create_response(
        state,
        req_uri_path,
        req_headers,
        raw_body,
        req,
        None,
        |resp| Json(resp).into_response(),
    )
    .await
}

/// Run an authenticated, decoded Responses turn. Render a collected result
/// before serialization, keeping the original body for failure capture.
pub(super) async fn create_response<B: AcpBackend>(
    state: AppState<B>,
    req_uri_path: String,
    req_headers: HeaderMap,
    raw_body: Vec<u8>,
    mut req: CreateResponseRequest,
    tool_constraints: Option<Arc<liftgate_types::canonical::ToolCallConstraints>>,
    render_json: impl FnOnce(ResponseObject) -> Response,
) -> Response {
    let registry = state.telemetry.provider_registry();
    let history = registry.responses();
    let referenced_scope = if let Some(ResponseInput::Items(items)) = &mut req.input {
        let required = history.required_scope(items);
        // Ordinary items still participate in routing as before. Defer
        // account-bound items until the selected CLI has verified its user.
        if required.as_ref().is_none_or(|s| s.shared()) {
            match history.resolve_for(items, liftgate_types::canonical::HistoryScope::Shared) {
                Ok(0) => {}
                Ok(missing) => tracing::warn!(
                    missing,
                    "a request refers to output items that are not stored; the model gets a note in their place"
                ),
                Err(err) => return GatewayError::from(err).into_openai_response(),
            }
        }
        required
    } else {
        None
    };
    let scope = match RequestScope::from_request(&req_uri_path, &req_headers) {
        Ok(scope) => scope,
        Err(err) => {
            record_unroutable_turn(
                &state.telemetry,
                TaskProtocol::OpenaiResponses,
                req.model.clone(),
                normalize_responses_request_with_options(&req, true),
                &raw_body,
                &err,
            );
            return err.into_openai_response();
        }
    };
    // Normalized with the policy the request names (else the global one); again below only when
    // the instance routing picks has another.
    let provisional = scope
        .optimization
        .clone()
        .unwrap_or_else(|| registry.global_optimization());
    let mut normalized =
        match normalize_responses_request_with_options(&req, provisional.strip_billing_noise) {
            Ok(n) => n,
            Err(err) => {
                let err = GatewayError::from(err);
                // Not routed yet: kept under the instance the request names, else the preferred one.
                let likely = scope
                    .instance()
                    .cloned()
                    .unwrap_or_else(|| registry.active_provider());
                record_unparsed_turn(
                    &state.telemetry,
                    TaskProtocol::OpenaiResponses,
                    req.model.clone(),
                    Some(likely.as_str()),
                    &raw_body,
                    &err,
                );
                return err.into_openai_response();
            }
        };
    // Native gateway setup has no /l/codex launch prefix. A minimal turn
    // can still identify the desktop UI through the official originator.
    let subagent = TurnKeys::subagent(&req_headers, &req);
    let interactive_codex_ui = subagent.is_none() && is_interactive_codex_ui(&req_headers);
    let guardian = subagent == Some("guardian");
    let codex = scope
        .harness(normalized.detected_harness)
        .map_or(interactive_codex_ui || guardian, |h| h == "codex");
    let codex_thread = if codex && !guardian {
        TurnKeys::codex_thread(&req_headers, &req)
    } else {
        None
    };
    let apply_codex = |turn: &mut NormalizedTurnRequest| {
        turn.codex_thread.clone_from(&codex_thread);
        if codex {
            turn.detected_harness = Some(liftgate_types::harness_prompt::DetectedHarness::Codex);
        }
        if guardian {
            turn.auxiliary_task = Some(liftgate_types::canonical::AuxiliaryTaskKind::CodexGuardian);
        }
    };
    apply_codex(&mut normalized);
    let conv_anchor =
        compute_conversation_anchor_key(normalized.detected_harness, &normalized.messages);
    let keys = TurnKeys::responses(&req_headers, &req, conv_anchor.as_deref());
    // Private to the managed Pi extension. Never echo its branch token.
    let pi_marker = liftgate_pi_replay::take_marker(
        &mut req,
        &normalized,
        scope.launch.as_ref().map(|l| l.launch.as_str()),
        if keys.caller { &keys.keys } else { &[] },
    );
    let (selected, turn) = state.with_directory(|registry, dir| {
        let selected = dir.codex_model(&scope, &normalized);
        let turn = registry.route_turn(
            &scope,
            keys,
            normalized.detected_harness,
            selected
                .as_deref()
                .or(normalized.requested_model.as_deref()),
            starts_user_turn(&normalized),
            normalized.auxiliary_task.is_some(),
            dir,
        );
        (selected, turn)
    });
    let mut turn = match turn {
        Ok(turn) => turn,
        Err(err) => {
            record_unroutable_turn(
                &state.telemetry,
                TaskProtocol::OpenaiResponses,
                req.model.clone(),
                Ok(normalized),
                &raw_body,
                &err,
            );
            return err.into_openai_response();
        }
    };
    let link = recovery::link(&req_headers);
    let scoped_items = referenced_scope.as_ref().is_some_and(|s| !s.shared());
    if scoped_items && let Some(ResponseInput::Items(items)) = &mut req.input {
        let resolved = match registry
            .history_scope(&turn.resolved)
            .await
            .map(|scope| liftgate_recovery::scope_account(scope, link.as_ref()))
        {
            Ok(verified) if Some(&verified) == referenced_scope.as_ref() => history
                .resolve_for(items, verified)
                .map_err(GatewayError::from),
            Ok(_) => Err(GatewayError::PreviousResponseNotFound {
                response_id: "item_reference".into(),
            }),
            Err(err) => Err(err),
        };
        if let Err(err) = resolved {
            turn.abandon(&registry, &err);
            return err.into_openai_response();
        }
        turn.pick.can_fail_over = false;
    }
    if scoped_items
        || turn.resolved.optimization.strip_billing_noise != provisional.strip_billing_noise
    {
        normalized = match normalize_responses_request_with_options(
            &req,
            turn.resolved.optimization.strip_billing_noise,
        ) {
            Ok(request) => request,
            Err(err) => {
                let err = GatewayError::from(err);
                turn.abandon(&registry, &err);
                return err.into_openai_response();
            }
        };
        apply_codex(&mut normalized);
    }
    normalized.recovery = link;
    normalized.referenced_scope = referenced_scope;
    if !codex && scope.harness(None).is_none_or(|name| name == "pi") {
        normalized.pi_replay = pi_marker;
    }
    // A direct pick only supplies a model override for graph mappings.
    // Carry the translated family through ordinary picks and re-normalization.
    if let Some(model) = selected {
        normalized.requested_model = Some(model);
    }
    let host = match response_images::Host::prepare(
        &state,
        &turn.resolved,
        &raw_body,
        &mut req,
        &normalized,
    )
    .await
    {
        Ok(host) => host,
        Err(err) => {
            turn.abandon(&registry, &err);
            return err.into_openai_response();
        }
    };
    // An enabled hosted image tool binds generation to the planner's
    // instance. Do not move the prompt to another account after validation.
    if host.is_some() {
        turn.pick.can_fail_over = false;
    }
    // Kept only to save requests that fail before normalization; free it before the turn runs.
    drop(raw_body);
    let CreateResponseRequest {
        model,
        input,
        instructions,
        previous_response_id,
        tools,
        tool_choice,
        parallel_tool_calls,
        reasoning,
        text,
        include,
        stream: _,
        max_output_tokens,
        temperature,
        top_p,
        store,
        prompt_cache_key: _,
        user: _,
        client_metadata: _,
        metadata,
    } = req;
    drop((model, input, reasoning, include));

    let is_stream = normalized.stream;
    // Chat Completions additionally carries function strictness and reply validation.
    if tool_constraints.is_some() {
        normalized.tool_constraints = tool_constraints;
    }
    normalized.interactive_codex_ui = interactive_codex_ui;
    if matches!(
        turn.resolved.optimization.mode(),
        liftgate_types::provider::OptimizationMode::Passthrough
    ) {
        normalized.clear_injected_web_tools();
    }
    let codex_rollover = CodexRollover::plan(
        &req_headers,
        &normalized,
        turn.routed
            .keys
            .first()
            .filter(|key| !key.starts_with("resp:"))
            .map(String::as_str)
            .or(conv_anchor.as_deref()),
        || {
            ProviderModelMeta::new(&state, &turn.resolved.profile)
                .limits(normalized.requested_model.as_deref().unwrap_or_default())
        },
    );
    let render_opts = OpenAiRenderOptions {
        emit_web_search_items: normalized.caller_web_search(),
        emit_web_fetch_items: normalized.caller_web_fetch(),
        emit_tool_search_items: tools.iter().any(|t| t.tool_type == "tool_search"),
        // An interactive CLI can supply public summaries, never opaque API reasoning state.
        include_encrypted_reasoning: normalized.include_encrypted_reasoning
            && turn.resolved.profile.driver != ProviderDriverKind::ClaudeCode,
        query_hint: extract_search_query_hint(&normalized.messages),
    };
    let resp_id = format!("resp_{}", generate_short_nonce());
    let created_at = unix_timestamp_secs();
    let mut base_resp = ResponseObject {
        id: resp_id.clone(),
        object: Cow::Borrowed("response"),
        created_at,
        status: Cow::Borrowed("in_progress"),
        error: None,
        incomplete_details: None,
        instructions,
        max_output_tokens,
        model: normalized.requested_model.clone().unwrap_or_default(),
        output: Vec::new(),
        parallel_tool_calls: parallel_tool_calls.unwrap_or(true),
        previous_response_id,
        store: store.unwrap_or(true),
        temperature: temperature.unwrap_or(1.0),
        text: text.unwrap_or_default(),
        tool_choice: tool_choice.unwrap_or_else(|| json!("auto")),
        tools,
        top_p: top_p.unwrap_or(1.0),
        truncation: Cow::Borrowed("disabled"),
        usage: None,
        metadata: metadata.unwrap_or_default(),
        end_turn: None,
    };

    let channel_cap = state.config.limits.channel_capacity().get();
    // The turn starts its instance (an `agy` instance's own backend) as part of its attempt.
    let turn_stream = match execute_provider_aware_turn_with_affinity(
        Arc::clone(&state.backend),
        Some(Arc::clone(&state.agy_backends)),
        Arc::clone(&state.pool),
        &state.telemetry,
        &state.config,
        turn,
        TaskProtocol::OpenaiResponses,
        normalized,
        resp_id,
    )
    .await
    {
        Ok(s) => s,
        Err(err) => {
            if let Some(usage) = codex_rollover
                .as_ref()
                .and_then(|rollover| rollover.claim(&err, state.pool.codex_rollovers()))
            {
                log_codex_rollover(&err, usage);
                return openai_rollover_response(
                    base_resp,
                    usage,
                    is_stream,
                    channel_cap,
                    render_json,
                );
            }
            return err.into_openai_response();
        }
    };
    base_resp.model = turn_stream.resolved_model.as_str().to_owned();
    let turn_stream = response_images::ResponseTurn {
        stream: turn_stream,
        host,
    };

    if is_stream {
        stream_openai_responses(
            turn_stream,
            base_resp,
            render_opts,
            Arc::clone(&state.pool),
            registry,
            channel_cap,
            codex_rollover,
        )
    } else {
        collect_openai_response(
            turn_stream,
            base_resp,
            render_opts,
            &state.pool,
            &registry,
            codex_rollover,
            render_json,
        )
        .await
    }
}

pub(super) fn log_codex_rollover(err: &GatewayError, usage: ResponsesUsage) {
    tracing::warn!(
        error = ?err,
        reported_input_tokens = usage.input_tokens,
        "upstream context overflow answered with an end_turn=false completion so Codex compacts and samples again"
    );
}

/// Completes a Codex turn that overflowed the context window with `end_turn: false` and a
/// usage filling the window, so Codex runs its mid-turn auto-compaction and samples again.
fn openai_rollover_response(
    mut resp: ResponseObject,
    usage: ResponsesUsage,
    is_stream: bool,
    channel_cap: usize,
    render_json: impl FnOnce(ResponseObject) -> Response,
) -> Response {
    if !is_stream {
        resp.status = Cow::Borrowed("completed");
        resp.usage = Some(usage);
        resp.end_turn = Some(false);
        return render_json(resp);
    }
    let (sse_tx, sse_rx) = mpsc::channel::<Result<Bytes, Infallible>>(channel_cap.max(3));
    tokio::spawn(async move {
        let mut seq: u64 = 0;
        for event in ["response.created", "response.in_progress"] {
            if !send_sse_frame(
                &sse_tx,
                event,
                &json!({
                    "type": event,
                    "sequence_number": next_seq(&mut seq),
                    "response": &resp,
                }),
            )
            .await
            {
                return;
            }
        }
        resp.status = Cow::Borrowed("completed");
        resp.usage = Some(usage);
        resp.end_turn = Some(false);
        let _ = send_sse_frame(
            &sse_tx,
            "response.completed",
            &json!({
                "type": "response.completed",
                "sequence_number": next_seq(&mut seq),
                "response": &resp,
            }),
        )
        .await;
    });
    sse_body_response(sse_rx)
}

async fn collect_openai_response<B: AcpBackend>(
    mut turn: response_images::ResponseTurn<B>,
    mut resp: ResponseObject,
    opts: OpenAiRenderOptions,
    pool: &SessionPool,
    registry: &ProviderRuntimeRegistry,
    codex_rollover: Option<CodexRollover>,
    render_json: impl FnOnce(ResponseObject) -> Response,
) -> Response {
    let mut thought_text = String::new();
    let mut msg_text = String::new();
    let mut tool_items: Vec<ResponseOutputItem> = Vec::new();
    let mut search_items: Vec<(String, Option<String>, &'static str)> = Vec::new();
    let mut search_index_by_id: HashMap<String, usize> = HashMap::new();
    let mut fetch_items: Vec<(String, String, Option<String>, &'static str)> = Vec::new();
    let mut fetch_index_by_id: HashMap<String, usize> = HashMap::new();
    let mut final_usage = AcpUsage::default();
    let mut final_stop_reason = String::new();

    while let Some(ev) = turn.recv().await {
        match ev {
            TurnEvent::ThoughtDelta(delta) => thought_text.push_str(&delta),
            TurnEvent::WebSearch {
                call_id,
                status,
                query,
                ..
            } => {
                if opts.emit_web_search_items {
                    let item_status = match status.as_str() {
                        "completed" => "completed",
                        "failed" => "failed",
                        _ => "in_progress",
                    };
                    if !call_id.is_empty()
                        && let Some(&idx) = search_index_by_id.get(&call_id)
                    {
                        if let Some(slot) = search_items.get_mut(idx) {
                            if query.is_some() {
                                slot.1 = query;
                            }
                            slot.2 = item_status;
                        }
                    } else {
                        let idx = search_items.len();
                        if !call_id.is_empty() {
                            search_index_by_id.insert(call_id.clone(), idx);
                        }
                        search_items.push((call_id, query, item_status));
                    }
                }
            }
            TurnEvent::WebFetchStart {
                call_id,
                url,
                pattern,
            } => {
                if opts.emit_web_fetch_items || opts.emit_web_search_items {
                    if !call_id.is_empty()
                        && let Some(&idx) = fetch_index_by_id.get(&call_id)
                    {
                        if let Some(slot) = fetch_items.get_mut(idx) {
                            if !url.is_empty() {
                                slot.1 = url;
                            }
                            if pattern.is_some() {
                                slot.2 = pattern;
                            }
                        }
                    } else {
                        let idx = fetch_items.len();
                        if !call_id.is_empty() {
                            fetch_index_by_id.insert(call_id.clone(), idx);
                        }
                        fetch_items.push((call_id, url, pattern, "in_progress"));
                    }
                }
            }
            TurnEvent::WebFetchComplete {
                call_id,
                pattern,
                outcome,
            } => {
                if opts.emit_web_fetch_items || opts.emit_web_search_items {
                    let (url, item_status) = (
                        outcome.url().to_owned(),
                        if outcome.is_success() {
                            "completed"
                        } else {
                            "failed"
                        },
                    );
                    if !call_id.is_empty()
                        && let Some(&idx) = fetch_index_by_id.get(&call_id)
                    {
                        if let Some(slot) = fetch_items.get_mut(idx) {
                            if !url.is_empty() {
                                slot.1 = url;
                            }
                            if pattern.is_some() {
                                slot.2 = pattern;
                            }
                            slot.3 = item_status;
                        }
                    } else {
                        let idx = fetch_items.len();
                        if !call_id.is_empty() {
                            fetch_index_by_id.insert(call_id.clone(), idx);
                        }
                        fetch_items.push((call_id, url, pattern, item_status));
                    }
                }
            }
            TurnEvent::TextDelta(delta) => msg_text.push_str(&delta),
            TurnEvent::CommentaryBoundary
            | TurnEvent::AnswerComplete
            | TurnEvent::ThoughtSignature(_)
            | TurnEvent::RedactedThinking(_)
            | TurnEvent::ClientToolCallStart { .. }
            | TurnEvent::ClientToolCallDelta { .. } => {}
            TurnEvent::ClientToolCall {
                call_id,
                name,
                arguments,
                is_custom,
            } => {
                tool_items.push(build_openai_client_tool_item(
                    call_id,
                    name,
                    arguments,
                    is_custom,
                    opts.emit_tool_search_items,
                ));
            }
            TurnEvent::Completed { usage, stop_reason } => {
                final_usage = usage;
                final_stop_reason = stop_reason;
                break;
            }
            TurnEvent::Failed(err) => {
                let err = GatewayError::SharedAcp { source: err };
                if let Some(usage) = codex_rollover
                    .as_ref()
                    .and_then(|rollover| rollover.claim(&err, pool.codex_rollovers()))
                {
                    log_codex_rollover(&err, usage);
                    return openai_rollover_response(resp, usage, false, 0, render_json);
                }
                return err.into_openai_response();
            }
        }
    }

    if !thought_text.trim().is_empty() {
        resp.output.push(ResponseOutputItem::Reasoning {
            id: format!("rs_{}", generate_short_nonce()),
            summary: vec![ReasoningSummaryPart {
                part_type: "summary_text".to_owned(),
                text: thought_text,
            }],
            encrypted_content: opts
                .include_encrypted_reasoning
                .then(|| "agy_reasoning_v1".to_owned()),
        });
    }

    let extracted_links = if !search_items.is_empty() || !fetch_items.is_empty() {
        extract_markdown_links(&msg_text)
    } else {
        Vec::new()
    };
    let ws_sources = build_openai_web_sources(&extracted_links);

    for (ws_id, query, raw_status) in search_items {
        let final_status = if raw_status == "completed" {
            "completed"
        } else {
            "failed"
        };
        resp.output.push(ResponseOutputItem::WebSearchCall {
            id: format!("ws_{}", sanitize_call_suffix(&ws_id)),
            status: final_status.to_owned(),
            action: Some(WebSearchAction {
                action_type: "search".to_owned(),
                query: query.or_else(|| opts.query_hint.clone()),
                url: None,
                pattern: None,
                sources: (!ws_sources.is_empty()).then(|| ws_sources.clone()),
            }),
        });
    }

    for (fetch_id, url, pattern, raw_status) in fetch_items {
        let final_status = if raw_status == "completed" {
            "completed"
        } else {
            "failed"
        };
        resp.output.push(ResponseOutputItem::WebSearchCall {
            id: format!("ws_{}", sanitize_call_suffix(&fetch_id)),
            status: final_status.to_owned(),
            action: Some(build_openai_web_fetch_action(url, pattern)),
        });
    }

    let history_scope = turn.stream.history_scope.clone();
    if turn.has_image() {
        let id = format!("ig_{}", generate_short_nonce());
        match turn.generate(id, &mut final_usage).await {
            Ok(item) => tool_items.push(item),
            Err(err) => return images::generation_error(err),
        }
    }
    let trimmed_for_check = msg_text.trim();
    if !trimmed_for_check.is_empty() || tool_items.is_empty() {
        let final_text = if tool_items.is_empty() {
            msg_text
        } else {
            trimmed_for_check.to_owned()
        };
        let annotations = if !ws_sources.is_empty() || !extracted_links.is_empty() {
            build_openai_url_annotations(&final_text)
        } else {
            Vec::new()
        };
        let msg_phase = if tool_items.is_empty() {
            "final_answer"
        } else {
            "commentary"
        };
        resp.output.push(ResponseOutputItem::message(
            format!("msg_{}", generate_short_nonce()),
            Some(msg_phase),
            final_text,
            annotations,
        ));
    }

    resp.output.extend(tool_items);
    finish_response(&mut resp, &final_stop_reason);
    resp.usage = Some(ResponsesUsage::from(final_usage));
    if resp.store {
        pool.store_response_for(&resp, &history_scope);
        registry
            .responses()
            .save_items_for(&resp.output, history_scope);
    }

    render_json(resp)
}

/// Sets the final status of a response and returns its terminal SSE event, as the Responses API
/// reports it: `incomplete` with reason `content_filter` when the upstream's filter ended it, or
/// `max_output_tokens` when the turn ended at the output limit and the caller set a cap;
/// `completed` otherwise.
pub(super) fn finish_response(resp: &mut ResponseObject, stop_reason: &str) -> &'static str {
    let reason = match stop_reason {
        liftgate_provider_http::CONTENT_FILTER_STOP_REASON => Some("content_filter"),
        crate::provider_runtime::OUTPUT_LIMIT_STOP_REASON if resp.max_output_tokens.is_some() => {
            Some("max_output_tokens")
        }
        _ => None,
    };
    if let Some(reason) = reason {
        resp.status = Cow::Borrowed("incomplete");
        resp.incomplete_details = Some(json!({ "reason": reason }));
        "response.incomplete"
    } else {
        resp.status = Cow::Borrowed("completed");
        "response.completed"
    }
}
