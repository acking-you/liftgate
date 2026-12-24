use super::*;

use liftgate_provider_activity::{Activity, Phase, bounded};
use liftgate_provider_stateful::{adapters::CODEX_KEY_ENV, grok};
use liftgate_types::canonical::{CodexListings, CodexOutputLayout};

/// Mirror a provider operation once, even if it arrives first as a tool announcement,
/// then as a sparse result, then again in the completed response. Only pending calls
/// keep their (bounded) inputs for a later web event.
#[derive(Default)]
pub(super) struct HostedWebCalls {
    next: u64,
    sent: HashMap<String, (u64, Option<HostedWebActivity>)>,
}

impl HostedWebCalls {
    pub(super) async fn update(
        &mut self,
        guard: &crate::telemetry::ActiveTaskGuard,
        tx: &mpsc::Sender<TurnEvent>,
        stem: &str,
        tool: Activity,
    ) {
        if tool.report.phase() != Phase::InProgress
            && let Some((_, Some(web))) = self.sent.get(&tool.id)
            && tool.name.is_empty()
        {
            self.record(guard, tx, stem, web.clone(), tool.report, None)
                .await;
        } else {
            guard.observe_provider_tool(tool);
        }
    }

    pub(super) async fn record(
        &mut self,
        task_guard: &crate::telemetry::ActiveTaskGuard,
        events_tx: &mpsc::Sender<TurnEvent>,
        resp_stem: &str,
        activity: HostedWebActivity,
        report: ToolReport,
        provider_result: Option<Value>,
    ) {
        let phase = report.phase();
        task_guard.observe_provider_tool(activity.telemetry(report));
        let id = activity.id();
        let pending = phase == Phase::InProgress;
        let (seq, first) = if let Some((seq, open)) = self.sent.get_mut(id) {
            if pending || open.take().is_none() {
                return;
            }
            (*seq, false)
        } else {
            if self.next >= 256 || id.len() > 512 {
                return;
            }
            self.next = self.next.saturating_add(1);
            if !id.is_empty() {
                let open = pending.then(|| match &activity {
                    HostedWebActivity::Search { id, query } => HostedWebActivity::Search {
                        id: id.clone(),
                        query: query.as_deref().map(bounded),
                    },
                    HostedWebActivity::Fetch { id, url, pattern } => HostedWebActivity::Fetch {
                        id: id.clone(),
                        url: bounded(url),
                        pattern: pattern.as_deref().map(bounded),
                    },
                });
                self.sent.insert(id.to_owned(), (self.next, open));
            }
            (self.next, true)
        };
        match activity {
            HostedWebActivity::Search { query, .. } => {
                if first {
                    task_guard.record_web_search();
                }
                let status = match phase {
                    Phase::Failed => "failed",
                    Phase::Completed => "completed",
                    Phase::InProgress => "in_progress",
                };
                let _ = events_tx
                    .send(TurnEvent::WebSearch {
                        first,
                        call_id: format!("ws_{resp_stem}_{seq}"),
                        status: status.to_owned(),
                        query,
                    })
                    .await;
            }
            HostedWebActivity::Fetch { url, pattern, .. } => {
                let call_id = format!("wf_{resp_stem}_{seq}");
                if first {
                    task_guard.record_web_fetch();
                    let _ = events_tx
                        .send(TurnEvent::WebFetchStart {
                            call_id: call_id.clone(),
                            url: url.clone(),
                            pattern: pattern.clone(),
                        })
                        .await;
                }
                if pending {
                    return;
                }
                let outcome = match provider_result {
                    Some(content) => WebFetchOutcome::Provider { url, content },
                    None if phase == Phase::Failed => WebFetchOutcome::Error {
                        url,
                        error_code: "url_not_accessible",
                        message: "Provider could not read the page".into(),
                    },
                    None => WebFetchOutcome::Success {
                        url,
                        title: None,
                        media_type: "text/plain".into(),
                        content: String::new(),
                    },
                };
                let _ = events_tx
                    .send(TurnEvent::WebFetchComplete {
                        call_id,
                        pattern,
                        outcome,
                    })
                    .await;
            }
        }
    }
}

pub(super) struct ParkedMcpCall {
    pub(super) call_id: String,
    pub(super) tool_name: String,
    pub(super) cell: Option<CodexReply>,
    pub(super) reply_tx: oneshot::Sender<McpToolCallReply>,
}

/// Carry only what the matched ACP reply needs. Never parse the generated
/// JavaScript to guess whether the caller submitted an isolated edit.
pub(super) enum CodexReply {
    Patch(String),
    Commands {
        count: usize,
        listings: Option<CodexListings>,
    },
    Other,
}

// Keep a source file and its project instructions together. Avoid a
// second read just to save a small fraction of a medium-sized result.
const CELL_PREVIEW_BYTES: usize = 16 * 1024;
const CELL_SPILL_THRESHOLD: usize = CELL_PREVIEW_BYTES + 4 * 1024;

impl CodexReply {
    pub(super) fn from_input(mut args: Value, custom: bool) -> Self {
        if !custom || args.get("code").is_some() {
            return Self::Other;
        }
        if let Some(patch) = args.get_mut("patch") {
            return match patch.take() {
                Value::String(s)
                    if s.len() <= crate::tool_calls::DEFAULT_MAX_TOOL_CALL_FIELD_BYTES =>
                {
                    Self::Patch(s)
                }
                _ => Self::Other,
            };
        }
        let Some(commands) = args.get("commands").and_then(Value::as_array) else {
            return Self::Other;
        };
        Self::Commands {
            count: commands.len(),
            listings: CodexOutputLayout::listings(&args),
        }
    }

    /// Prefer a complete rendering. When spilling, use the original so
    /// reader offsets address the exact text returned by the client.
    async fn render(
        &self,
        raw: &str,
        failed: bool,
        layout: Option<&CodexOutputLayout>,
        history: Option<&liftgate_spill::HistorySpill>,
    ) -> Option<(String, bool)> {
        if failed {
            let Self::Patch(patch) = self else {
                return None;
            };
            return crate::tool_calls::diagnose_cell_patch(
                raw,
                patch,
                crate::tool_calls::DEFAULT_MAX_TOOL_CALL_FIELD_BYTES,
            )
            .map(|report| (report, false));
        }
        let layout = layout?;
        let compact = match self {
            Self::Commands {
                listings: Some(batch),
                ..
            } => layout.compact_listings(raw, raw, *batch),
            Self::Patch(_) | Self::Commands { listings: None, .. } | Self::Other => None,
        };
        if compact.as_deref().unwrap_or(raw).len() > CELL_SPILL_THRESHOLD
            && let Some(history) = history
            && !self.fits_queue(layout, raw)
            && let Some(preview) = history
                .fit_codex_cell(raw, layout, CELL_PREVIEW_BYTES)
                .await
        {
            return Some(preview);
        }
        compact.map(|text| (text, false))
    }

    // A queued batch replaces up to two ordinary calls. Keep it whole
    // within their combined preview budget if every item fits on its own.
    fn fits_queue(&self, layout: &CodexOutputLayout, raw: &str) -> bool {
        let Self::Commands { count, .. } = *self else {
            return false;
        };
        count > liftgate_codex_cell::MAX_IN_FLIGHT
            && raw.len() <= 2 * CELL_PREVIEW_BYTES
            && layout.complete_commands(raw, count, CELL_PREVIEW_BYTES)
    }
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

fn apply_step_choice(
    prompt: &mut String,
    rules: Option<&liftgate_types::canonical::ToolCallConstraints>,
    dialect: StatefulDialect,
    handle: Option<&McpSessionHandle>,
    dynamic_name: Option<&str>,
) {
    use liftgate_types::session_key::ToolPromptTarget;
    let Some(rules) = rules else { return };
    let target = match handle {
        Some(handle) => rules
            .named()
            .and_then(|name| handle.direct_name(name))
            .map(|name| {
                if dialect == StatefulDialect::CodeBuddyAcp {
                    ToolPromptTarget::CodeBuddyMcp(name)
                } else {
                    ToolPromptTarget::GrokMcp(name)
                }
            }),
        None => dynamic_name.map(ToolPromptTarget::Direct),
    };
    rules.append_step_instruction(prompt, target);
}

async fn format_stateful_prompt_slice(
    msgs: &[CanonicalMessage],
    start: usize,
    history: Option<&liftgate_spill::HistorySpill>,
    archive_cells: bool,
) -> Result<(String, Vec<StatefulInputImage>), StatefulRpcError> {
    let (text, images, ends) = render_stateful_prompt(msgs, history.is_some(), archive_cells);
    let Some(history) = history else {
        return Ok((text, images));
    };
    let scope = if start == 0 {
        liftgate_spill::HistoryScope::ColdReplay
    } else {
        liftgate_spill::HistoryScope::WarmDelta
    };
    let text = history
        .fit(text, ends, msgs, start, usize::MAX, scope)
        .await
        .map_err(history_error)?;
    Ok((text, images))
}

fn history_error(err: liftgate_spill::HistoryError) -> StatefulRpcError {
    StatefulRpcError::Rpc {
        code: -32000,
        message: err.to_string(),
    }
}

fn render_stateful_prompt(
    msgs: &[CanonicalMessage],
    lossless: bool,
    archive_cells: bool,
) -> (
    String,
    Vec<StatefulInputImage>,
    Vec<liftgate_spill::MessageEnd>,
) {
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
                CanonicalPart::ImageBase64 {
                    media_type, data, ..
                } => {
                    turn_images.push(StatefulInputImage {
                        media_type: media_type.clone(),
                        data: data.clone(),
                    });
                }
                _ => {}
            }
        }
        let text = text_blocks.join("\n\n");
        let end = liftgate_spill::MessageEnd {
            end: text.len(),
            role: single.role,
        };
        return (text, turn_images, vec![end]);
    }

    let mut prompt_buf = String::with_capacity(1024);
    let mut ends = Vec::with_capacity(msgs.len());
    let mut call_args_by_id: HashMap<&str, &str> = HashMap::new();
    // This is a presentation change for a cold peer only. Keep pending
    // calls, hashes, continuation state and arbitrary JS byte-for-byte.
    let completed = archive_cells.then(|| {
        msgs.iter()
            .flat_map(|m| &m.parts)
            .filter_map(|p| match p {
                CanonicalPart::ToolResult { call_id, .. } => Some(call_id.as_str()),
                _ => None,
            })
            .collect::<std::collections::HashSet<_>>()
    });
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
                    is_custom,
                } => {
                    call_args_by_id.insert(call_id.as_str(), arguments.as_str());
                    let rendered_args: std::borrow::Cow<'_, str> = if (name
                        .eq_ignore_ascii_case("apply_patch")
                        || name.eq_ignore_ascii_case("patch"))
                        && !lossless
                        && arguments.len() > 1_024
                    {
                        std::borrow::Cow::Owned(format!(
                            "[completed V4A patch ({} bytes)]",
                            arguments.len()
                        ))
                    } else if *is_custom
                        && (name == "exec" || name.ends_with(".exec"))
                        && completed
                            .as_ref()
                            .is_some_and(|ids| ids.contains(call_id.as_str()))
                        && let Some(summary) =
                            liftgate_codex_cell::archive_summary(arguments, arguments.len())
                    {
                        std::borrow::Cow::Owned(summary)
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
                CanonicalPart::ImageBase64 {
                    media_type, data, ..
                } => {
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
        ends.push(liftgate_spill::MessageEnd {
            end: prompt_buf.len(),
            role: m.role,
        });
    }
    (prompt_buf, turn_images, ends)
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
                CanonicalPart::ImageBase64 {
                    media_type, data, ..
                } if msg.role == CanonicalRole::User => {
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
    pool: &StatefulSessionPool,
    shared_process: Option<&ProcessKey>,
    spawn_cfg: &StdioSpawnConfig,
    session_cwd: &Path,
    base_url: Option<&str>,
    dialect: StatefulDialect,
    provider_id: &str,
    account_generation: u64,
    model: &str,
    effort: Option<liftgate_types::canonical::ReasoningEffort>,
    system_instructions: Option<&str>,
    system_fp: u64,
    tools_fp: u64,
    dynamic_tools: &[StatefulClientToolSpec],
    req: &NormalizedTurnRequest,
    task: &crate::telemetry::ActiveTaskGuard,
    dynamic_name: Option<&str>,
    custom_tool_names: &std::collections::HashSet<String>,
    conv_msgs: &[CanonicalMessage],
    history: Option<&liftgate_spill::HistorySpill>,
    enable_native_web_search: bool,
    is_grok_native: bool,
    code_mode_enhancements: bool,
    mcp_server: Option<&Arc<crate::mcp_bridge::LoopbackMcpServer>>,
    fresh_mcp_catalog: Option<McpSessionCatalog>,
    bridge_rules_for_mcp: Option<&str>,
    shared_mcp_handle: &Arc<Mutex<Option<Arc<McpSessionHandle>>>>,
    mcp_gen_tx: &watch::Sender<u64>,
    mut external_mcp_suspend: watch::Receiver<bool>,
    any_client_event_emitted: &std::sync::atomic::AtomicBool,
    cold_attempt: &std::sync::atomic::AtomicBool,
    st_tx: &mpsc::Sender<Result<StatefulStreamEvent, StatefulRpcError>>,
    on_tool_call: &mut F,
) -> Result<StatefulStepCompletion, StatefulRpcError>
where
    F: FnMut(String, Value) -> Fut + Send,
    Fut: std::future::Future<Output = DynamicToolDisposition> + Send,
{
    let active_client_tools = &req.client_tools;
    let tool_choice = req.tool_constraints.as_deref();
    // The turn takes tool calls from the newest registration, and none that comes too late.
    let take_calls_from = |handle: Option<Arc<McpSessionHandle>>| {
        match shared_mcp_handle.lock() {
            Ok(mut g) => *g = handle,
            Err(p) => *p.into_inner() = handle,
        }
        mcp_gen_tx.send_modify(|v| *v = v.wrapping_add(1));
    };
    // Whether another process may do what this one failed to: only as long as the client has seen
    // nothing. What the turn has not taken yet counts as seen.
    let may_start_over = |err: &StatefulRpcError| {
        let died = matches!(
            err,
            StatefulRpcError::ChannelClosed | StatefulRpcError::Spawn { .. }
        );
        (died || (shared_process.is_some() && err.shows_stale_process()))
            && !any_client_event_emitted.load(Ordering::Acquire)
            && st_tx.capacity() == st_tx.max_capacity()
    };
    if dialect == StatefulDialect::CodeBuddyAcp
        && !active_client_tools.is_empty()
        && mcp_server.is_none()
    {
        return Err(StatefulRpcError::CodeBuddyMcp {
            reason: "the gateway's loopback MCP server is unavailable",
        });
    }
    match checkout {
        StatefulCheckout::ResumedSuspended {
            mut session,
            delta_start,
            mail_reply,
        } => {
            let idle_ms =
                u64::try_from(session.last_active.elapsed().as_millis()).unwrap_or(u64::MAX);
            let delta_slice = mail_reply.as_ref().map_or_else(
                || conv_msgs.get(delta_start..).unwrap_or(&[]),
                std::slice::from_ref,
            );
            // Grok gets each reply on its own, and each may have so many bytes.
            let own_limit = (dialect == StatefulDialect::GrokAcp).then_some(grok::MAX_RESULT_BYTES);
            let replies = match own_limit {
                Some(_) => std::borrow::Cow::Borrowed(delta_slice),
                None => liftgate_spill::fit_replies(history, delta_slice, delta_start)
                    .await
                    .map_err(history_error)?,
            };
            // A batch can share one history file while only some results
            // lost text. Attribute only those slots, never the whole batch.
            if let std::borrow::Cow::Owned(shortened) = &replies {
                let parts = delta_slice.iter().flat_map(|m| &m.parts);
                for (before, after) in parts.zip(shortened.iter().flat_map(|m| &m.parts)) {
                    if let (
                        CanonicalPart::ToolResult {
                            call_id,
                            output: raw,
                            ..
                        },
                        CanonicalPart::ToolResult { output: sent, .. },
                    ) = (before, after)
                        && sent.len() < raw.len()
                    {
                        let name = find_tool_name_for_call_id(conv_msgs, call_id).unwrap_or("tool");
                        task.record_observed_tool_result_spill(call_id, name, raw, sent);
                    }
                }
            }
            let (tool_outputs, mut trailing_note) = extract_resumed_tool_outputs(&replies);

            if let Some(attached) = session
                .attached_state
                .as_mut()
                .and_then(|b| b.downcast_mut::<AttachedGrokMcpState>())
            {
                attached.handle.sync_client_tools(active_client_tools);
                take_calls_from(Some(Arc::clone(&attached.handle)));

                let parked_len = attached.parked_calls.len();
                for (idx, parked) in attached.parked_calls.drain(..).enumerate() {
                    let target_stem = normalize_tool_call_stem(&parked.call_id);
                    let matched = tool_outputs
                        .iter()
                        .find(|o| normalize_tool_call_stem(&o.call_id) == target_stem);
                    let (mut text, is_error, imgs) = match matched {
                        Some(o) => {
                            let raw = o.output.as_str();
                            let failed = o.is_error
                                || (parked.cell.is_some() && raw.starts_with("Script failed\n"));
                            // Append the follow-up separately. It is not part of the tool
                            // result, its stored preview or the telemetry for this call.
                            let text = if code_mode_enhancements
                                && let Some(cell) = parked.cell
                                && let Some((text, spilled)) = cell
                                    .render(
                                        raw,
                                        failed,
                                        req.codex_output(&o.call_id, &parked.tool_name),
                                        history
                                            .filter(|_| attached.handle.has_context_spill_reader()),
                                    )
                                    .await
                            {
                                task.record_observed_tool_result(
                                    &parked.call_id,
                                    &parked.tool_name,
                                    raw,
                                    &text,
                                    spilled,
                                );
                                text
                            } else {
                                o.output.clone()
                            };
                            (text, failed, o.images.as_slice())
                        }
                        None => (
                            format!(
                                "Tool call `{}` was not executed by caller.",
                                parked.tool_name
                            ),
                            true,
                            &[][..],
                        ),
                    };
                    let mut note = String::new();
                    if idx + 1 == parked_len
                        && let Some(said) = trailing_note.take()
                    {
                        let gap = if text.is_empty() { "" } else { "\n\n" };
                        note = format!("{gap}[User follow-up]: {said}");
                    }
                    if let Some(limit) = own_limit {
                        // A long result gives way to what the user wrote meanwhile.
                        let room = limit.saturating_sub(note.len()).max(limit / 4);
                        if text.len() > room {
                            let whole = text.clone();
                            let sent =
                                liftgate_spill::fit_reply(history, whole, room, "tool output")
                                    .await
                                    .map_err(history_error)?;
                            task.record_observed_tool_result_spill(
                                &parked.call_id,
                                &parked.tool_name,
                                &text,
                                &sent,
                            );
                            text = sent;
                        }
                        let room = limit.saturating_sub(text.len());
                        note = liftgate_spill::fit_reply(history, note, room, "user message")
                            .await
                            .map_err(history_error)?;
                    }
                    text.push_str(&note);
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
                dynamic_tools,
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
                Err(err) if may_start_over(&err) => {
                    session.peer.blame(&err);
                    take_calls_from(None);
                }
                Err(err) => {
                    session.peer.blame(&err);
                    return Err(err);
                }
            }
        }
        StatefulCheckout::WarmIdle {
            mut session,
            delta_start,
        } => {
            let idle_ms =
                u64::try_from(session.last_active.elapsed().as_millis()).unwrap_or(u64::MAX);
            let handle = session
                .attached_state
                .as_ref()
                .and_then(|b| b.downcast_ref::<AttachedGrokMcpState>())
                .map(|s| &s.handle);
            if let Some(handle) = handle {
                handle.sync_client_tools(active_client_tools);
                take_calls_from(Some(Arc::clone(handle)));
            }

            let delta_slice = conv_msgs.get(delta_start..).unwrap_or(&[]);
            let (mut delta_text, delta_images) =
                format_stateful_prompt_slice(delta_slice, delta_start, history, false).await?;
            apply_step_choice(
                &mut delta_text,
                tool_choice,
                dialect,
                handle.map(Arc::as_ref),
                dynamic_name,
            );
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
                Err(err) if may_start_over(&err) => {
                    session.peer.blame(&err);
                    take_calls_from(None);
                }
                Err(err) => {
                    session.peer.blame(&err);
                    return Err(err);
                }
            }
        }
        StatefulCheckout::ColdNew => {}
    }

    // Render cold history only when a new session will actually receive it.
    cold_attempt.store(true, Ordering::Relaxed);
    if let Some(history) = history {
        history.restore(&[]);
    }
    let archive_cells = code_mode_enhancements
        && active_client_tools
            .iter()
            .any(liftgate_types::session_key::is_codex_exec_orchestrator_tool);
    let (mut full_prompt_text, full_turn_images) =
        format_stateful_prompt_slice(conv_msgs, 0, history, archive_cells).await?;
    let mut mcp_servers = Vec::new();
    let mut codebuddy_catalog = None;
    let spare_catalog = shared_process.and_then(|_| fresh_mcp_catalog.clone());
    if let (Some(mcp_srv), Some(cat)) = (mcp_server, fresh_mcp_catalog) {
        let handle = match dialect {
            StatefulDialect::GrokAcp => mcp_srv.register_session_single_underscore_safe(cat),
            StatefulDialect::CodeBuddyAcp => {
                let (handle, ready) = mcp_srv.register_codebuddy_session(cat);
                codebuddy_catalog = Some(ready);
                handle
            }
            StatefulDialect::CodexAppServer | StatefulDialect::PiRpc | StatefulDialect::OmpRpc => {
                mcp_srv.register_session(cat)
            }
        };
        if let Some(rules) = bridge_rules_for_mcp {
            handle.record_bridge_rules(rules);
            if dialect == StatefulDialect::GrokAcp
                && is_grok_native
                && tool_choice.and_then(|choice| choice.named()).is_none()
            {
                handle.prepend_grok_workspace(&mut full_prompt_text);
            }
        }
        mcp_servers.push(handle.server_config().clone());
        apply_step_choice(
            &mut full_prompt_text,
            tool_choice,
            dialect,
            Some(&handle),
            dynamic_name,
        );
        take_calls_from(Some(handle));
    } else {
        apply_step_choice(
            &mut full_prompt_text,
            tool_choice,
            dialect,
            None,
            dynamic_name,
        );
    }

    let mut turn_input = StatefulTurnInput {
        dialect,
        model: model.to_owned(),
        effort,
        system_instructions: system_instructions.map(str::to_owned),
        prompt_text: full_prompt_text,
        images: full_turn_images,
        cwd: session_cwd.to_owned(),
        mcp_servers,
        dynamic_tools: dynamic_tools.to_vec(),
        base_url: base_url.map(str::to_owned),
    };

    // A Pi or Oh My Pi process gets a token of its own: only this gateway can then `/lg_sync`
    // its session.
    let mut spawn_cfg = spawn_cfg.clone();
    let pi_family = matches!(dialect, StatefulDialect::PiRpc | StatefulDialect::OmpRpc);
    let pi_sync_token = pi_family.then(|| {
        let token = uuid::Uuid::new_v4().simple().to_string();
        spawn_cfg.env.push((
            liftgate_pi_catalog::PI_RPC_SYNC_TOKEN_ENV.to_owned(),
            token.clone(),
        ));
        token
    });
    let credentials = match &pi_sync_token {
        Some(token) => SessionCredentials::PiSyncToken(token),
        // A key for another server is no sign-in at OpenAI. Threads read it from the environment.
        None if base_url.is_some() => SessionCredentials::None,
        None => spawn_cfg
            .env
            .iter()
            .find_map(|(k, v)| (k == CODEX_KEY_ENV).then_some(v.as_str()))
            .map_or(SessionCredentials::None, SessionCredentials::CodexApiKey),
    };
    if dialect == StatefulDialect::GrokAcp && is_grok_native {
        let has_lg = !turn_input.mcp_servers.is_empty();
        let web = enable_native_web_search;
        super::grok::hide_own_servers(&spawn_cfg, session_cwd, web, has_lg).await;
    }
    // A process that ran before this request can have died, hang, or hold a sign-in that was
    // replaced meanwhile. Then the conversation gets a second try in a new one.
    let mut second_try = false;
    loop {
        let shared = match shared_process {
            Some(key) => pool.share_process(key, dialect, credentials).await?,
            None => None,
        };
        let may_be_stale = !second_try && shared.as_ref().is_some_and(|s| s.was_running);
        let (peer, opened) = match shared {
            Some(SharedPeer { peer, init, .. }) => {
                let opened = open_dialect_session(
                    &peer,
                    &init,
                    &turn_input,
                    enable_native_web_search,
                    is_grok_native,
                )
                .await;
                (peer, opened)
            }
            None => {
                let peer = StdioRpcPeer::spawn(&spawn_cfg)?;
                let opened = start_dialect_session_with_auth(
                    &peer,
                    &turn_input,
                    enable_native_web_search,
                    is_grok_native,
                    credentials,
                )
                .await;
                (peer, opened)
            }
        };
        let finished = match opened {
            Ok(mut handle) => {
                if let Some(catalog) = &mut codebuddy_catalog
                    && !matches!(
                        tokio::time::timeout(
                            Duration::from_secs(5),
                            catalog.wait_for(|ready| *ready)
                        )
                        .await,
                        Ok(Ok(_))
                    )
                {
                    return Err(StatefulRpcError::CodeBuddyMcp {
                        reason: "the CLI did not fetch the lg tool catalog before the first prompt",
                    });
                }
                execute_session_turn_step(
                    &peer,
                    &mut handle,
                    custom_tool_names,
                    model,
                    effort,
                    system_instructions,
                    &turn_input.prompt_text,
                    &turn_input.images,
                    st_tx,
                    &mut external_mcp_suspend,
                    on_tool_call,
                )
                .await
                .map(|outcome| (handle, outcome))
            }
            Err(err) => Err(err),
        };
        match finished {
            Ok((handle, outcome)) => {
                let session = Box::new(PooledDialectSession::new(
                    provider_id.to_owned(),
                    account_generation,
                    dialect,
                    peer,
                    handle,
                    system_fp,
                    tools_fp,
                    custom_tool_names.clone(),
                    None,
                ));
                return Ok(StatefulStepCompletion {
                    session,
                    outcome,
                    reused: false,
                    delta_start: 0,
                    idle_ms: None,
                });
            }
            Err(err) => {
                peer.blame(&err);
                if !(may_be_stale && may_start_over(&err)) {
                    return Err(err);
                }
                second_try = true;
                // A call that the first process still made must not reach the client as well.
                if let (Some(mcp_srv), Some(cat)) = (mcp_server, &spare_catalog) {
                    let handle = mcp_srv.register_session_single_underscore_safe(cat.clone());
                    if let Some(rules) = bridge_rules_for_mcp {
                        handle.record_bridge_rules(rules);
                    }
                    turn_input.mcp_servers = vec![handle.server_config().clone()];
                    take_calls_from(Some(handle));
                }
            }
        }
    }
}
