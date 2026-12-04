use super::*;

/// Records a web search / fetch the provider ran with its own built-in tools and mirrors it to
/// the client as the standard hosted web events.
pub(super) async fn record_hosted_web_activity(
    task_guard: &crate::telemetry::ActiveTaskGuard,
    events_tx: &mpsc::Sender<TurnEvent>,
    resp_stem: &str,
    hosted_web_seq: &mut u64,
    activity: HostedWebActivity,
    provider_result: Option<Value>,
) {
    *hosted_web_seq = hosted_web_seq.saturating_add(1);
    let seq = *hosted_web_seq;
    let started_ms = unix_timestamp_ms();
    let succeeded = provider_result.as_ref().is_none_or(|content| {
        content.get("type").and_then(Value::as_str) == Some("web_fetch_result")
    });
    let (call_id, wire_tool, input, summary) = match activity {
        HostedWebActivity::Search { id: _, query } => {
            let call_id = format!("ws_{resp_stem}_{seq}");
            task_guard.record_web_search();
            let _ = events_tx
                .send(TurnEvent::WebSearch {
                    call_id: call_id.clone(),
                    status: "completed".to_owned(),
                    query: query.clone(),
                })
                .await;
            let q = query.unwrap_or_default();
            (
                call_id,
                "web_search",
                json!({ "query": q }),
                format!("searched: {q}"),
            )
        }
        HostedWebActivity::Fetch {
            id: _,
            url,
            pattern,
        } => {
            let call_id = format!("wf_{resp_stem}_{seq}");
            task_guard.record_web_fetch();
            let _ = events_tx
                .send(TurnEvent::WebFetchStart {
                    call_id: call_id.clone(),
                    url: url.clone(),
                    pattern: pattern.clone(),
                })
                .await;
            let _ = events_tx
                .send(TurnEvent::WebFetchComplete {
                    call_id: call_id.clone(),
                    pattern: pattern.clone(),
                    outcome: match provider_result {
                        Some(content) => WebFetchOutcome::Provider {
                            url: url.clone(),
                            content,
                        },
                        None => WebFetchOutcome::Success {
                            url: url.clone(),
                            title: None,
                            media_type: "text/plain".into(),
                            content: String::new(),
                        },
                    },
                })
                .await;
            (
                call_id,
                "web_fetch",
                json!({ "url": url, "pattern": pattern }),
                format!(
                    "{}: {url}",
                    if succeeded { "fetched" } else { "fetch failed" }
                ),
            )
        }
    };
    task_guard.record_local_tool_call(
        ToolCallStart {
            call_id,
            route: ToolCallRoute::ProviderHosted,
            wire_tool_name: wire_tool.to_owned(),
            client_tool_name: None,
            is_orchestrator: false,
            code_language: None,
            wire_arguments: input.to_string(),
            client_arguments: None,
            v4a_auto_repaired: false,
        },
        ToolCallOutcome {
            status: if succeeded {
                ToolCallStatus::Ok
            } else {
                ToolCallStatus::Error
            },
            error_kind: (!succeeded).then_some(ToolCallErrorKind::ToolError),
            raw_bytes: summary.len(),
            text: summary,
            images: Vec::new(),
            forwarded_output: None,
            sanitized: false,
            spilled: false,
        },
        started_ms,
    );
}

pub(super) struct ParkedMcpCall {
    pub(super) call_id: String,
    pub(super) tool_name: String,
    pub(super) reply_tx: oneshot::Sender<McpToolCallReply>,
}

pub(super) struct AttachedGrokMcpState {
    pub(super) handle: Arc<McpSessionHandle>,
    pub(super) parked_calls: Vec<ParkedMcpCall>,
}

pub(super) struct StatefulStepCompletion {
    pub(super) session: Box<PooledDialectSession>,
    pub(super) outcome: DialectTurnOutcome,
    pub(super) reused: bool,
    pub(super) delta_start: usize,
    pub(super) idle_ms: Option<u64>,
}

fn is_retryable_dead_peer_error(err: &StatefulRpcError) -> bool {
    matches!(
        err,
        StatefulRpcError::ChannelClosed
            | StatefulRpcError::UnexpectedExit { .. }
            | StatefulRpcError::Spawn { .. }
    )
}

fn record_peer_diagnostics(slot: &Mutex<Option<PeerDiagnostics>>, diag: PeerDiagnostics) {
    let mut guard = match slot.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    *guard = Some(diag);
}

async fn attach_peer_exit_detail(peer: &StdioRpcPeer, err: StatefulRpcError) -> StatefulRpcError {
    // Allow up to 50 ms on the error path for `child.wait()` and trailing stderr pipe drain.
    const EXIT_FLUSH_WAIT: Duration = Duration::from_millis(50);

    if matches!(err, StatefulRpcError::ChannelClosed)
        && let Some(status) = peer
            .diagnostics()
            .wait_for_exit_drain(EXIT_FLUSH_WAIT)
            .await
    {
        return StatefulRpcError::UnexpectedExit {
            status_label: format_exit_status(status),
        };
    }
    err
}

pub(super) fn format_stateful_prompt_slice(
    msgs: &[CanonicalMessage],
) -> (String, Vec<StatefulInputImage>) {
    let mut turn_images: Vec<StatefulInputImage> = Vec::new();
    if let [single] = msgs
        && single.role == CanonicalRole::User
        && single.parts.iter().all(|p| {
            matches!(
                p,
                CanonicalPart::Text(_) | CanonicalPart::ImageBase64 { .. }
            )
        })
    {
        let mut text_blocks = Vec::new();
        for part in &single.parts {
            match part {
                CanonicalPart::Text(t) if !t.is_empty() => text_blocks.push(t.as_str()),
                CanonicalPart::ImageBase64 { media_type, data } => {
                    turn_images.push(StatefulInputImage {
                        media_type: media_type.clone(),
                        data: data.clone(),
                    });
                }
                _ => {}
            }
        }
        return (text_blocks.join("\n\n"), turn_images);
    }

    let mut prompt_buf = String::with_capacity(1024);
    let mut call_args_by_id: HashMap<&str, &str> = HashMap::new();
    for m in msgs {
        let tag = match m.role {
            CanonicalRole::User => "user",
            CanonicalRole::Assistant => "assistant",
        };
        for p in &m.parts {
            match p {
                CanonicalPart::Text(t) => {
                    prompt_buf.push_str(&format!("<{tag}>\n{t}\n</{tag}>\n"));
                }
                CanonicalPart::Reasoning(r) | CanonicalPart::SignedThinking { thinking: r, .. } => {
                    prompt_buf.push_str(&format!(
                        "<{tag}>\n<thinking>\n{r}\n</thinking>\n</{tag}>\n"
                    ));
                }
                CanonicalPart::RedactedThinking { .. } => {}
                CanonicalPart::ToolCall {
                    call_id,
                    name,
                    arguments,
                    ..
                } => {
                    call_args_by_id.insert(call_id.as_str(), arguments.as_str());
                    let rendered_args: std::borrow::Cow<'_, str> = if (name
                        .eq_ignore_ascii_case("apply_patch")
                        || name.eq_ignore_ascii_case("patch"))
                        && arguments.len() > 1_024
                    {
                        std::borrow::Cow::Owned(format!(
                            "[completed V4A patch ({} bytes)]",
                            arguments.len()
                        ))
                    } else {
                        std::borrow::Cow::Borrowed(arguments.as_str())
                    };
                    prompt_buf.push_str(&format!(
                        "<assistant>\n<tool_call id=\"{call_id}\" name=\"{name}\">\n{rendered_args}\n</tool_call>\n</assistant>\n"
                    ));
                }
                CanonicalPart::ToolResult {
                    call_id,
                    output,
                    is_error,
                } => {
                    let effective_err = *is_error
                        || crate::tool_calls::reports_apply_patch_failure(output)
                        || crate::tool_calls::reports_command_launch_or_rejection(output).is_some();
                    let compact_out = crate::tool_calls::diagnose_apply_patch_failure(
                        output,
                        call_args_by_id.get(call_id.as_str()).copied(),
                    );
                    let out_ref = compact_out.as_deref().unwrap_or(output.as_str());
                    prompt_buf.push_str(&format!(
                        "<user>\n<tool_result call_id=\"{call_id}\" is_error=\"{effective_err}\">\n{out_ref}\n</tool_result>\n</user>\n"
                    ));
                }
                CanonicalPart::ImageBase64 { media_type, data } => {
                    let img_idx = turn_images.len() + 1;
                    turn_images.push(StatefulInputImage {
                        media_type: media_type.clone(),
                        data: data.clone(),
                    });
                    prompt_buf.push_str(&format!(
                        "<{tag}>[image #{img_idx}: {media_type}]</{tag}>\n"
                    ));
                }
            }
        }
    }
    (prompt_buf, turn_images)
}

fn extract_resumed_tool_outputs(
    delta_msgs: &[CanonicalMessage],
) -> (Vec<ResumedToolOutput>, Option<String>) {
    let mut outputs: Vec<ResumedToolOutput> = Vec::new();
    let mut notes: Vec<&str> = Vec::new();
    let mut trailing_images: Vec<StatefulInputImage> = Vec::new();

    for msg in delta_msgs {
        for part in &msg.parts {
            match part {
                CanonicalPart::ToolResult {
                    call_id,
                    output,
                    is_error,
                } => {
                    let effective_err = *is_error
                        || crate::tool_calls::reports_apply_patch_failure(output)
                        || crate::tool_calls::reports_command_launch_or_rejection(output).is_some();
                    let compact_out = crate::tool_calls::diagnose_apply_patch_failure(output, None);
                    let final_out = compact_out.unwrap_or_else(|| output.clone());
                    outputs.push(ResumedToolOutput {
                        call_id: call_id.clone(),
                        output: final_out,
                        is_error: effective_err,
                        images: Vec::new(),
                    });
                }
                CanonicalPart::Text(t)
                    if msg.role == CanonicalRole::User && !t.trim().is_empty() =>
                {
                    notes.push(t.trim());
                }
                CanonicalPart::ImageBase64 { media_type, data }
                    if msg.role == CanonicalRole::User =>
                {
                    trailing_images.push(StatefulInputImage {
                        media_type: media_type.clone(),
                        data: data.clone(),
                    });
                }
                _ => {}
            }
        }
    }
    if !trailing_images.is_empty()
        && let Some(last) = outputs.last_mut()
    {
        last.images.extend(trailing_images);
    }
    let joined_note = (!notes.is_empty()).then(|| notes.join("\n\n"));
    (outputs, joined_note)
}

#[expect(
    clippy::too_many_arguments,
    reason = "stateful session driver threads checkout, cold-spawn fallback, and loopback MCP handles"
)]
pub(super) async fn drive_stateful_session_step<F, Fut>(
    checkout: StatefulCheckout,
    spawn_cfg: &StdioSpawnConfig,
    dialect: StatefulDialect,
    provider_id: &str,
    model: &str,
    effort: Option<liftgate_types::canonical::ReasoningEffort>,
    system_instructions: Option<&str>,
    system_fp: u64,
    tools_fp: u64,
    dynamic_tools: &[StatefulClientToolSpec],
    custom_tool_names: &std::collections::HashSet<String>,
    conv_msgs: &[CanonicalMessage],
    full_prompt_text: &str,
    full_turn_images: &[StatefulInputImage],
    enable_native_web_search: bool,
    is_grok_native: bool,
    active_client_tools: &[CanonicalToolSpec],
    mcp_server: Option<&Arc<crate::mcp_bridge::LoopbackMcpServer>>,
    fresh_mcp_catalog: Option<McpSessionCatalog>,
    bridge_rules_for_mcp: Option<&str>,
    shared_mcp_handle: &Arc<Mutex<Option<Arc<McpSessionHandle>>>>,
    mcp_gen_tx: &watch::Sender<u64>,
    mut external_mcp_suspend: watch::Receiver<bool>,
    any_client_event_emitted: &std::sync::atomic::AtomicBool,
    st_tx: &mpsc::Sender<Result<StatefulStreamEvent, StatefulRpcError>>,
    latest_diag: &Mutex<Option<PeerDiagnostics>>,
    on_tool_call: &mut F,
) -> Result<StatefulStepCompletion, StatefulRpcError>
where
    F: FnMut(String, Value) -> Fut + Send,
    Fut: std::future::Future<Output = DynamicToolDisposition> + Send,
{
    match checkout {
        StatefulCheckout::ResumedSuspended {
            mut session,
            delta_start,
        } => {
            record_peer_diagnostics(latest_diag, session.peer.diagnostics());
            let idle_ms =
                u64::try_from(session.last_active.elapsed().as_millis()).unwrap_or(u64::MAX);
            let delta_slice = conv_msgs.get(delta_start..).unwrap_or(&[]);
            let (tool_outputs, mut trailing_note) = extract_resumed_tool_outputs(delta_slice);

            if let Some(attached) = session
                .attached_state
                .as_mut()
                .and_then(|b| b.downcast_mut::<AttachedGrokMcpState>())
            {
                attached.handle.sync_client_tools(active_client_tools);
                match shared_mcp_handle.lock() {
                    Ok(mut g) => *g = Some(Arc::clone(&attached.handle)),
                    Err(p) => *p.into_inner() = Some(Arc::clone(&attached.handle)),
                }
                mcp_gen_tx.send_modify(|v| *v = v.wrapping_add(1));

                let parked_len = attached.parked_calls.len();
                for (idx, parked) in attached.parked_calls.drain(..).enumerate() {
                    let target_stem = normalize_tool_call_stem(&parked.call_id);
                    let matched = tool_outputs
                        .iter()
                        .find(|o| normalize_tool_call_stem(&o.call_id) == target_stem);
                    let (mut text, is_error, imgs) = match matched {
                        Some(o) => (o.output.clone(), o.is_error, o.images.as_slice()),
                        None => (
                            format!(
                                "Tool call `{}` was not executed by caller.",
                                parked.tool_name
                            ),
                            true,
                            &[][..],
                        ),
                    };
                    if idx + 1 == parked_len
                        && let Some(note) = trailing_note.take()
                    {
                        if !text.is_empty() {
                            text.push_str("\n\n");
                        }
                        text.push_str("[User follow-up]: ");
                        text.push_str(&note);
                    }
                    let mut content = Vec::with_capacity(1 + imgs.len());
                    content.push(McpContentItem::Text { text });
                    for img in imgs {
                        content.push(McpContentItem::Image {
                            data: img.data.clone(),
                            mime_type: img.media_type.clone(),
                        });
                    }
                    let _ = parked.reply_tx.send(McpToolCallReply { content, is_error });
                }
            }

            let suspended =
                std::mem::replace(&mut session.suspension, DialectTurnOutcome::CompletedIdle);
            match resume_suspended_session_step(
                &session.peer,
                &mut session.handle,
                &session.custom_tool_names,
                suspended,
                &tool_outputs,
                trailing_note.as_deref(),
                st_tx,
                &mut external_mcp_suspend,
                on_tool_call,
            )
            .await
            {
                Ok(outcome) => {
                    return Ok(StatefulStepCompletion {
                        session,
                        outcome,
                        reused: true,
                        delta_start,
                        idle_ms: Some(idle_ms),
                    });
                }
                Err(err)
                    if !any_client_event_emitted.load(Ordering::Acquire)
                        && is_retryable_dead_peer_error(&err) =>
                {
                    match shared_mcp_handle.lock() {
                        Ok(mut g) => *g = None,
                        Err(p) => *p.into_inner() = None,
                    }
                }
                Err(err) => return Err(attach_peer_exit_detail(&session.peer, err).await),
            }
        }
        StatefulCheckout::WarmIdle {
            mut session,
            delta_start,
        } => {
            record_peer_diagnostics(latest_diag, session.peer.diagnostics());
            let idle_ms =
                u64::try_from(session.last_active.elapsed().as_millis()).unwrap_or(u64::MAX);
            if let Some(attached) = session
                .attached_state
                .as_ref()
                .and_then(|b| b.downcast_ref::<AttachedGrokMcpState>())
            {
                attached.handle.sync_client_tools(active_client_tools);
                match shared_mcp_handle.lock() {
                    Ok(mut g) => *g = Some(Arc::clone(&attached.handle)),
                    Err(p) => *p.into_inner() = Some(Arc::clone(&attached.handle)),
                }
                mcp_gen_tx.send_modify(|v| *v = v.wrapping_add(1));
            }

            let delta_slice = conv_msgs.get(delta_start..).unwrap_or(&[]);
            let (delta_text, delta_images) = format_stateful_prompt_slice(delta_slice);
            match execute_session_turn_step(
                &session.peer,
                &mut session.handle,
                &session.custom_tool_names,
                model,
                effort,
                None,
                &delta_text,
                &delta_images,
                st_tx,
                &mut external_mcp_suspend,
                on_tool_call,
            )
            .await
            {
                Ok(outcome) => {
                    return Ok(StatefulStepCompletion {
                        session,
                        outcome,
                        reused: true,
                        delta_start,
                        idle_ms: Some(idle_ms),
                    });
                }
                Err(err)
                    if !any_client_event_emitted.load(Ordering::Acquire)
                        && is_retryable_dead_peer_error(&err) =>
                {
                    match shared_mcp_handle.lock() {
                        Ok(mut g) => *g = None,
                        Err(p) => *p.into_inner() = None,
                    }
                }
                Err(err) => return Err(attach_peer_exit_detail(&session.peer, err).await),
            }
        }
        StatefulCheckout::ColdNew => {}
    }

    let mut mcp_servers = Vec::new();
    if let (Some(mcp_srv), Some(cat)) = (mcp_server, fresh_mcp_catalog) {
        let handle = match dialect {
            StatefulDialect::GrokAcp => mcp_srv.register_session_single_underscore_safe(cat),
            StatefulDialect::CodexAppServer => mcp_srv.register_session(cat),
        };
        if let Some(rules) = bridge_rules_for_mcp {
            handle.record_bridge_rules(rules);
        }
        mcp_servers.push(handle.server_config().clone());
        match shared_mcp_handle.lock() {
            Ok(mut g) => *g = Some(handle),
            Err(p) => *p.into_inner() = Some(handle),
        }
        mcp_gen_tx.send_modify(|v| *v = v.wrapping_add(1));
    }

    let turn_input = StatefulTurnInput {
        dialect,
        model: model.to_owned(),
        effort,
        system_instructions: system_instructions.map(str::to_owned),
        prompt_text: full_prompt_text.to_owned(),
        images: full_turn_images.to_vec(),
        cwd: spawn_cfg.cwd.clone(),
        mcp_servers,
        dynamic_tools: dynamic_tools.to_vec(),
    };

    let peer = StdioRpcPeer::spawn(spawn_cfg)?;
    record_peer_diagnostics(latest_diag, peer.diagnostics());
    let codex_api_key = spawn_cfg
        .env
        .iter()
        .find_map(|(k, v)| (k == "CODEX_API_KEY").then_some(v.as_str()));
    let mut handle = match start_dialect_session_with_auth(
        &peer,
        &turn_input,
        enable_native_web_search,
        is_grok_native,
        codex_api_key,
    )
    .await
    {
        Ok(handle) => handle,
        Err(err) => return Err(attach_peer_exit_detail(&peer, err).await),
    };
    let outcome = match execute_session_turn_step(
        &peer,
        &mut handle,
        custom_tool_names,
        model,
        effort,
        system_instructions,
        full_prompt_text,
        full_turn_images,
        st_tx,
        &mut external_mcp_suspend,
        on_tool_call,
    )
    .await
    {
        Ok(outcome) => outcome,
        Err(err) => return Err(attach_peer_exit_detail(&peer, err).await),
    };

    let session = Box::new(PooledDialectSession::new(
        provider_id.to_owned(),
        dialect,
        peer,
        handle,
        system_fp,
        tools_fp,
        custom_tool_names.clone(),
        None,
    ));
    Ok(StatefulStepCompletion {
        session,
        outcome,
        reused: false,
        delta_start: 0,
        idle_ms: None,
    })
}
