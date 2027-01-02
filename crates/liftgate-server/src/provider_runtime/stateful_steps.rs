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
    pub(super) waiting: Option<liftgate_recovery::Waiting>,
    pub(super) client_wait: Option<crate::tool_calls::ClientWaitLease>,
    pub(super) serial: bool,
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
                if matches!(
                    dialect,
                    StatefulDialect::CodeBuddyAcp | StatefulDialect::ClaudeCode
                ) {
                    ToolPromptTarget::CodeBuddyMcp(name)
                } else {
                    ToolPromptTarget::GrokMcp(name)
                }
            }),
        None => dynamic_name.map(ToolPromptTarget::Direct),
    };
    if dialect == StatefulDialect::ClaudeCode && !rules.parallel {
        rules.append_serial_turn_instruction(prompt, target);
    } else {
        rules.append_step_instruction(prompt, target);
    }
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

fn import_images(images: Vec<liftgate_recovery::Image>) -> Vec<StatefulInputImage> {
    images
        .into_iter()
        .map(|item| StatefulInputImage {
            media_type: item.media_type,
            data: item.data,
        })
        .collect()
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
    mut follow_up: Option<&mut liftgate_provider_stateful::claude::FollowUp>,
) -> Result<(Vec<ResumedToolOutput>, Option<String>), StatefulRpcError> {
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
                    media_type,
                    data,
                    in_tool_result,
                    ..
                } if msg.role == CanonicalRole::User || *in_tool_result => {
                    let image = StatefulInputImage {
                        media_type: media_type.clone(),
                        data: data.clone(),
                    };
                    if *in_tool_result && let Some(result) = outputs.last_mut() {
                        result.images.push(image);
                    } else if let Some(queue) = follow_up.as_deref_mut() {
                        queue.push_image(image)?;
                    } else {
                        trailing_images.push(image);
                    }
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
    Ok((outputs, joined_note))
}

#[expect(
    clippy::too_many_arguments,
    reason = "stateful session driver threads checkout, cold-spawn fallback, and loopback MCP handles"
)]
pub(super) async fn drive_stateful_session_step<F, Fut>(
    checkout: StatefulCheckout,
    recovery: Option<&liftgate_recovery::Session>,
    pool: &StatefulSessionPool,
    shared_process: Option<&ProcessKey>,
    spawn_cfg: &StdioSpawnConfig,
    session_cwd: &Path,
    base_url: Option<&str>,
    dialect: StatefulDialect,
    provider_id: &str,
    account_generation: u64,
    model_id: &ModelId,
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
    claude_code_mode: bool,
    claude: Option<&ClaudeAccess>,
    claude_stop: Option<&CancellationToken>,
    delivery: Option<&Submission>,
    telemetry: std::sync::Weak<crate::telemetry::TelemetryHub>,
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
    let model = model_id.as_str();
    if claude_stop.is_some_and(CancellationToken::is_cancelled) {
        return Err(liftgate_provider_stateful::claude::failure(
            liftgate_claude_tui::Error::Interrupted,
        ));
    }
    let claude_control = || {
        claude_stop.cloned().ok_or_else(|| {
            liftgate_provider_stateful::claude::failure(liftgate_claude_tui::Error::Isolation)
        })
    };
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
        dialect != StatefulDialect::ClaudeCode
            && (died || (shared_process.is_some() && err.shows_stale_process()))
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
    if dialect == StatefulDialect::ClaudeCode && mcp_server.is_none() {
        return Err(liftgate_provider_stateful::claude::failure(
            liftgate_claude_tui::Error::Isolation,
        ));
    }
    let before_submission = || {
        if delivery.is_some_and(|gate| !gate.claim()) {
            return Err(liftgate_provider_stateful::claude::failure(
                liftgate_claude_tui::Error::Interrupted,
            ));
        }
        Ok(())
    };
    // Use the same canonical user input on a warm PTY and after a restart.
    // Rendered prompts can include cold history, ephemeral paths or tool hints.
    let claude_prompt = || {
        hash_conversation_state(
            None,
            &[],
            WebToolBridgeConfig::default(),
            model_id,
            req.messages.last().map_or(&[], std::slice::from_ref),
        )
    };
    use liftgate_recovery::{Failure, Method as RecoveryMethod, Reuse, Stage, Trigger};
    let reject_import = |why: Failure| {
        use liftgate_provider_stateful::stdio_rpc::UpstreamFailure;
        if let Some(session) = recovery {
            session.fail(why);
        }
        let (kind,message)=match why {
            Failure::ContextLimit => (UpstreamFailure::ContextOverflow,"Claude Code transcript exceeds the model context budget (including output reserve)".into()),
            Failure::AttachmentLimit => (UpstreamFailure::InvalidRequest,"Claude Code requires up to 16 images and 24 MiB of encoded image data. Current attachments cannot fit losslessly. The prompt was not submitted".into()),
            Failure::InputLimit => (UpstreamFailure::InvalidRequest,"Claude Code prompt exceeds the normalized 1 MiB input limit. The prompt was not submitted".into()),
            _ => (UpstreamFailure::InvalidRequest,format!("Claude Code could not import history ({why})")),
        };
        StatefulRpcError::Upstream {
            kind,
            message,
            refusal: None,
        }
    };
    let expired = matches!(checkout, StatefulCheckout::ExpiredToolHistory(_));
    let importing = expired || matches!(checkout, StatefulCheckout::ExternalToolHistory);
    let auxiliary_history = importing && req.auxiliary_task.is_some();
    let ambiguous = matches!(checkout, StatefulCheckout::Ambiguous);
    let skip_resume = importing || ambiguous;
    if let Some(session) = recovery {
        match checkout {
            StatefulCheckout::ResumedSuspended { .. } => session.classify(Stage::P0),
            StatefulCheckout::WarmIdle { .. } => session.classify(Stage::P1),
            StatefulCheckout::ExternalToolHistory | StatefulCheckout::ExpiredToolHistory(_) => {
                session.classify(Stage::P2)
            }
            StatefulCheckout::Rejected(why) => session.reject_tool_turn(why),
            _ => {}
        }
    }
    if !checkout.is_cold() {
        before_submission()?;
    }
    let mut retired_claim = None;
    match checkout {
        StatefulCheckout::Rejected(reason) => {
            return Err(StatefulRpcError::Upstream {
                kind: liftgate_provider_stateful::stdio_rpc::UpstreamFailure::InvalidRequest,
                message: reason.public_message().to_owned(),
                refusal: None,
            });
        }
        StatefulCheckout::ResumedSuspended {
            mut session,
            delta_start,
            compacted,
            mail_reply,
        } => {
            let idle_ms =
                u64::try_from(session.last_active.elapsed().as_millis()).unwrap_or(u64::MAX);
            let delta_slice = mail_reply.as_ref().map_or_else(
                || conv_msgs.get(delta_start..).unwrap_or(&[]),
                std::slice::from_ref,
            );
            let prepared = if let Some(trace) = recovery {
                let mut transfer = claude_input::plan(delta_slice, Trigger::Live);
                transfer.method = RecoveryMethod::LiveTool;
                transfer.reuse = if compacted {
                    Reuse::CompactedTool
                } else {
                    Reuse::AwaitingTool
                };
                transfer.pruned_prefix_images = session.pruned_prefix_images();
                transfer.matched_messages = delta_start;
                if let liftgate_provider_stateful::adapters::DialectSessionHandle::ClaudeCode {
                    checkpoint,
                    monitor,
                    ..
                } = &session.handle
                {
                    if let Some(c) = checkpoint {
                        trace.bind(c.reference());
                    }
                    monitor.attach(trace);
                }
                let prepared = claude_input::prepare(delta_slice, &mut transfer).await;
                trace.transfer(transfer);
                prepared.map_err(reject_import)?
            } else {
                std::borrow::Cow::Borrowed(delta_slice)
            };
            let delta_slice = prepared.as_ref();
            // Grok gets each reply on its own, and each may have so many bytes.
            let own_limit = match dialect {
                StatefulDialect::GrokAcp => Some(grok::MAX_RESULT_BYTES),
                StatefulDialect::ClaudeCode => Some(500_000),
                StatefulDialect::CodeBuddyAcp
                | StatefulDialect::CodexAppServer
                | StatefulDialect::PiRpc
                | StatefulDialect::OmpRpc => None,
            };
            let replies = match own_limit {
                Some(_) if dialect == StatefulDialect::GrokAcp => {
                    std::borrow::Cow::Borrowed(delta_slice)
                }
                Some(_) | None => liftgate_spill::fit_replies(history, delta_slice, delta_start)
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
            let follow_up =
                if let liftgate_provider_stateful::adapters::DialectSessionHandle::ClaudeCode {
                    queued,
                    ..
                } = &mut session.handle
                {
                    Some(queued)
                } else {
                    None
                };
            let (tool_outputs, mut trailing_note) =
                extract_resumed_tool_outputs(&replies, follow_up)?;

            if let Some(attached) = session
                .attached_state
                .as_mut()
                .and_then(|b| b.downcast_mut::<AttachedGrokMcpState>())
            {
                attached.handle.sync_client_tools(active_client_tools);
                take_calls_from(Some(Arc::clone(&attached.handle)));

                let parked_len = attached.parked_calls.len();
                let mut claude_replies = Vec::new();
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
                    if dialect != StatefulDialect::ClaudeCode
                        && idx + 1 == parked_len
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
                    let reply = McpToolCallReply { content, is_error };
                    if claude.is_some() {
                        claude_replies.push((parked.reply_tx, reply));
                    } else {
                        let _ = parked.reply_tx.send(reply);
                    }
                }
                // A quota change must not split one batch of parallel results.
                // Finish all async rendering before taking the handoff lock.
                if let Some(access) = claude
                    && !claude_replies.is_empty()
                {
                    use liftgate_provider_stateful::claude::failure;
                    access
                        .login
                        .deliver(|| {
                            claude_replies
                                .into_iter()
                                .try_for_each(|(tx, reply)| tx.send(reply).map_err(|_| ()))
                        })
                        .map_err(failure)?
                        .map_err(|()| failure(liftgate_claude_tui::Error::Closed))?;
                }
                if parked_len != 0
                    && let Some(tools) = &attached.handle.claude_observations
                {
                    tools.client_progress(tokio::time::Instant::now());
                }
                if let Some(mut hold) = attached.waiting.take() {
                    hold.resumed();
                }
                if let Some(session) = recovery {
                    session.accepted().await;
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

            if let liftgate_provider_stateful::adapters::DialectSessionHandle::ClaudeCode {
                checkpoint: Some(checkpoint),
                ..
            } = &session.handle
            {
                checkpoint.next_prompt(claude_prompt());
            }
            let delta_slice = conv_msgs.get(delta_start..).unwrap_or(&[]);
            let mut transfer = claude_input::plan(delta_slice, Trigger::Live);
            transfer.method = RecoveryMethod::LivePrefix;
            transfer.reuse = Reuse::ExactPrefix;
            transfer.matched_messages = delta_start;
            if let (
                Some(trace),
                liftgate_provider_stateful::adapters::DialectSessionHandle::ClaudeCode {
                    checkpoint: Some(c),
                    ..
                },
            ) = (recovery, &session.handle)
            {
                trace.bind(c.reference());
            }
            let delta = if let Some(trace) = recovery {
                let prepared = claude_input::prepare(delta_slice, &mut transfer).await;
                trace.transfer(transfer);
                prepared.map_err(reject_import)?
            } else {
                std::borrow::Cow::Borrowed(delta_slice)
            };
            let (mut delta_text, delta_images) =
                format_stateful_prompt_slice(&delta, delta_start, history, false).await?;
            apply_step_choice(
                &mut delta_text,
                tool_choice,
                dialect,
                handle.map(Arc::as_ref),
                dynamic_name,
            );
            if let Some(trace) = recovery {
                if let liftgate_provider_stateful::adapters::DialectSessionHandle::ClaudeCode {
                    monitor,
                    ..
                } = &session.handle
                {
                    monitor.attach(trace);
                }
                transfer.prompt_bytes = liftgate_claude_tui::normalized_bytes(&delta_text);
                transfer.normalized_bytes = transfer.prompt_bytes;
                trace.transfer(transfer);
                if transfer.prompt_bytes > transfer.input_limit {
                    return Err(reject_import(Failure::InputLimit));
                }
            }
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
        StatefulCheckout::ColdNew
        | StatefulCheckout::ExternalToolHistory
        | StatefulCheckout::Ambiguous => {}
        StatefulCheckout::ExpiredToolHistory(claim) => retired_claim = Some(claim),
    }

    // A completed foreign batch cannot match an outstanding native tool.
    // Validate it before launching a process. For ordinary cold starts, wait
    // for the verified native checkpoint before choosing delta or full import.
    let paste_limit = recovery.map_or(
        liftgate_claude_tui::MAX_INPUT,
        liftgate_recovery::Session::paste_limit,
    );
    let mut transfer = claude_input::plan(
        conv_msgs,
        if importing {
            Trigger::ExternalTools
        } else {
            Trigger::Ordinary
        },
    );
    transfer.paste_limit = paste_limit;
    transfer.reuse = if auxiliary_history {
        Reuse::AuxiliaryHistory
    } else if expired {
        Reuse::ExpiredToolResults
    } else if importing {
        Reuse::ForeignResults
    } else if ambiguous {
        Reuse::Ambiguous
    } else if conv_msgs.len() > 1 {
        Reuse::NoCheckpoint
    } else {
        Reuse::FirstTurn
    };
    let (_, safe_window) = liftgate_types::provider::context_limits_for_driver(
        model_id.as_str(),
        ProviderDriverKind::ClaudeCode,
    );
    let system_bytes = if recovery.is_some() {
        system_instructions
            .map_or(0, str::len)
            .saturating_add(serde_json::to_vec(&req.client_tools).map_or(0, |v| v.len()))
    } else {
        0
    };
    let budget = liftgate_recovery::History {
        messages: &[],
        tools: &req.client_tools,
        system_bytes,
        context_tokens: safe_window,
        // Import has an independent file and model budget. Only the short
        // verified bootstrap goes through the terminal for large requests.
        input_bytes: 32 * 1024 * 1024,
        output_tokens: req.max_output_tokens.unwrap_or(8192),
    };
    if !importing && let Some(session) = recovery {
        session.classify(Stage::Fresh);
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
    // The native CLI can only decide whether it can resume after checking
    // its current account. Don't spill or flatten history until then.
    let (mut full_prompt_text, full_turn_images) = if dialect == StatefulDialect::ClaudeCode {
        (String::new(), Vec::new())
    } else {
        format_stateful_prompt_slice(conv_msgs, 0, history, archive_cells).await?
    };
    let mut prior_turns = 0;
    let mut start = 0;
    let mut mcp_servers = Vec::new();
    // The native CLI discovers tools at startup. Include the private reader
    // only for a possible large handoff, even if the client has no tools.
    // It has no readable data unless the P2 branch arms it after checkout.
    let reader_candidate = if recovery.is_some() {
        let (preview, _, _) = render_stateful_prompt(conv_msgs, true, archive_cells);
        importing
            || liftgate_claude_tui::normalized_bytes(&preview) >= paste_limit.saturating_sub(8192)
    } else {
        false
    };
    let fresh_mcp_catalog = if reader_candidate {
        Some(fresh_mcp_catalog.unwrap_or_default())
    } else {
        fresh_mcp_catalog
    };
    let mut awaited_catalog = None;
    let mut claude_tools = None;
    let spare_catalog = shared_process.and_then(|_| fresh_mcp_catalog.clone());
    if let (Some(mcp_srv), Some(cat)) = (mcp_server, fresh_mcp_catalog) {
        let handle = match dialect {
            StatefulDialect::GrokAcp => mcp_srv.register_session_single_underscore_safe(cat),
            StatefulDialect::ClaudeCode => {
                let observations = liftgate_claude_tui::ToolObservations::new(
                    claude_control()?,
                    cat.wire_tools.iter().map(|tool| tool.name.clone()),
                );
                let observations = if reader_candidate {
                    if cat
                        .wire_tools
                        .iter()
                        .any(|t| t.name == liftgate_recovery::READ_TOOL)
                    {
                        return Err(reject_import(Failure::ReaderUnavailable));
                    }
                    let trace =
                        recovery.ok_or_else(|| reject_import(Failure::ReaderUnavailable))?;
                    observations.with_history(trace.reader())
                } else {
                    observations
                };
                let (handle, ready) = mcp_srv.register_claude_session(cat, observations.clone());
                awaited_catalog = Some(ready);
                claude_tools = Some(observations);
                handle
            }
            StatefulDialect::CodeBuddyAcp => {
                let (handle, ready) = mcp_srv.register_codebuddy_session(cat);
                awaited_catalog = Some(ready);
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
        if dialect != StatefulDialect::ClaudeCode {
            apply_step_choice(
                &mut full_prompt_text,
                tool_choice,
                dialect,
                Some(&handle),
                dynamic_name,
            );
        }
        take_calls_from(Some(handle));
    } else if dialect != StatefulDialect::ClaudeCode {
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
            None if dialect == StatefulDialect::ClaudeCode => {
                use liftgate_provider_stateful::claude;
                let hooks = mcp_server
                    .ok_or_else(|| claude::failure(liftgate_claude_tui::Error::Isolation))?
                    .hooks
                    .clone();
                let access =
                    claude.ok_or_else(|| claude::failure(liftgate_claude_tui::Error::Isolation))?;
                let stop = claude_control()?;
                let limits = liftgate_resource_budget::limits();
                let grace = if limits.claude_slots > 0
                    && limits.max_active_turns > 1
                    && limits.max_queued_turns > 0
                {
                    Duration::from_secs(limits.queue_timeout_secs).min(Duration::from_millis(1200))
                } else {
                    Duration::ZERO
                };
                let lease = tokio::select! {
                    biased;
                    () = stop.cancelled() => return Err(claude::failure(liftgate_claude_tui::Error::Interrupted)),
                    () = access.login.exhausted() => return Err(claude::failure(liftgate_claude_tui::Error::RateLimit)),
                    reserved = pool.reserve_claude_until(provider_id,grace) => reserved,
                };
                let reservation = lease.ok_or_else(|| {
                    if let Some(trace)=recovery {trace.fail(Failure::InstanceBusy);}
                    StatefulRpcError::Upstream {
                    kind: liftgate_provider_stateful::stdio_rpc::UpstreamFailure::Unavailable,
                    message:"Claude Code is busy. Running turns and pending tool results occupy the available sessions.".into(),
                    refusal:None,
                }})?;
                // Concurrent cold starts can starve each other on small hosts.
                // Queue only admitted launches, under the turn's deadline.
                // A waiter holds no worker slot and never blocks a warm turn.
                static STARTING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
                let starting = tokio::select! {
                    biased;
                    () = stop.cancelled() => return Err(claude::failure(liftgate_claude_tui::Error::Interrupted)),
                    () = access.login.exhausted() => return Err(claude::failure(liftgate_claude_tui::Error::RateLimit)),
                    guard = STARTING.lock() => guard,
                };
                let worker = liftgate_resource_budget::WorkerPermit::acquire_or_reclaim(async {
                    pool.retire_idle(None);
                    tokio::task::yield_now().await;
                })
                .await
                .map_err(|e| claude::failure(e.into()))?;
                let mut resume_start = None;
                let resume = (req.auxiliary_task.is_none() || auxiliary_history).then(|| {
                    if auxiliary_history {
                        // Allow an isolated transcript fork, with no lookup
                        // prefix, previous-response alias or index publication.
                        return liftgate_claude_tui::ResumeKey::new(
                            provider_id,
                            None,
                            tools_fp,
                            None,
                            None,
                            claude_prompt(),
                            true,
                        )
                        .scoped(req.recovery.as_ref().map(|r| r.scope.as_str()));
                    }
                    // A caller can append a reminder, a new user message and
                    // images before the PTY is reopened. Match the completed
                    // boundary, then submit the entire verified suffix once.
                    // Pending tools require their own live or retired proof.
                    let prefix = req
                        .messages
                        .iter()
                        .rposition(|m| m.role == CanonicalRole::Assistant)
                        .and_then(|last| {
                            let (prior, tail) = req.messages.split_at(last + 1);
                            if tail.is_empty()
                                || conv_msgs.len() <= tail.len()
                                || !conv_msgs.ends_with(tail)
                                || tail.iter().flat_map(|m| &m.parts).any(|part| {
                                    !matches!(
                                        part,
                                        CanonicalPart::Text(_)
                                            | CanonicalPart::ImageBase64 {
                                                in_tool_result: false,
                                                ..
                                            }
                                    )
                                })
                            {
                                return None;
                            }
                            resume_start = Some(conv_msgs.len() - tail.len());
                            Some(hash_conversation_state(
                                None,
                                &req.client_tools,
                                WebToolBridgeConfig::default(),
                                model_id,
                                prior,
                            ))
                        });
                    liftgate_claude_tui::ResumeKey::new(
                        provider_id,
                        req.codex_thread.as_deref(),
                        tools_fp,
                        prefix,
                        req.previous_response_id.as_deref(),
                        claude_prompt(),
                        skip_resume,
                    )
                    .scoped(req.recovery.as_ref().map(|r| r.scope.as_str()))
                });
                let weak = telemetry.clone();
                let provider = ProviderId::try_new(provider_id)
                    .map_err(|_| claude::failure(liftgate_claude_tui::Error::Isolation))?;
                let active_login = access.login.clone();
                let launch = liftgate_claude_tui::Launch {
                    resume,
                    hooks,
                    stop,
                    installation: access.installation.clone(),
                    sign_in: access.login.clone(),
                    model: model.to_owned(),
                    code_mode: claude_code_mode,
                    system: system_instructions.unwrap_or_default().to_owned(),
                    effort: effort.map(|e| e.as_suffix().to_owned()),
                    mcp: turn_input
                        .mcp_servers
                        .first()
                        .and_then(|m| m.url.clone())
                        .zip(claude_tools.clone()),
                    observation: Arc::new(move |sample| {
                        if let Some(hub) = weak.upgrade() {
                            let registry = hub.provider_registry();
                            if !active_login.revoked()
                                && registry.catalog_generation(&provider) == account_generation
                            {
                                crate::quota::observe_claude(
                                    &hub,
                                    &registry,
                                    provider.as_str(),
                                    &active_login,
                                    sample,
                                );
                            }
                        }
                    }),
                };
                let mut prepared = liftgate_claude_tui::Session::prepare(launch)
                    .await
                    .map_err(|err| {
                        // Routing can explicitly retry invalid requests. A previous
                        // tool admission rules out replay on another instance too.
                        if matches!(err, liftgate_claude_tui::Error::ToolInterrupted)
                            && let Some(gate) = delivery
                        {
                            gate.claim();
                        }
                        claude::failure(err)
                    })?;
                let session = recovery.ok_or_else(|| reject_import(Failure::StorageUnavailable))?;
                prior_turns = prepared.prior_turns();
                if prior_turns > 0 {
                    if importing {
                        return Err(reject_import(Failure::ScopeConflict));
                    }
                    session.classify(Stage::P1);
                    start = resume_start.unwrap_or_else(|| conv_msgs.len().saturating_sub(1));
                    cold_attempt.store(false, Ordering::Relaxed);
                }
                let active = shared_mcp_handle
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone();
                let step = |text: &mut String| {
                    apply_step_choice(text, tool_choice, dialect, active.as_deref(), dynamic_name)
                };
                let delta = conv_msgs.get(start..).unwrap_or_default();
                if prior_turns > 0 {
                    transfer = claude_input::plan(delta, Trigger::Resume);
                    transfer.method = RecoveryMethod::NativeResume;
                    transfer.reuse = Reuse::VerifiedCheckpoint;
                    transfer.matched_messages = start;
                }
                let copy = claude_input::prepare(delta, &mut transfer).await;
                session.transfer(transfer);
                let selected = copy.map_err(reject_import)?;
                let (mut projected, _, _) = render_stateful_prompt(
                    &selected,
                    history.is_some() || importing,
                    archive_cells,
                );
                step(&mut projected);
                transfer.normalized_bytes = liftgate_claude_tui::normalized_bytes(&projected);
                session.transfer(transfer);
                let over = transfer.normalized_bytes > transfer.input_limit;
                let large = transfer.normalized_bytes > paste_limit;
                if prior_turns > 0 && over {
                    return Err(reject_import(Failure::InputLimit));
                }
                let full = liftgate_recovery::History {
                    messages: &selected,
                    ..budget
                };
                let plan = full.fork_plan();
                let can_split = plan.is_some();
                let eligible = prior_turns == 0
                    && access.login.owner().is_some()
                    && (req.auxiliary_task.is_none() || auxiliary_history);
                let restore = prior_turns == 0
                    && (importing || large || (eligible && can_split && session.can_export()));
                if restore {
                    if !eligible {
                        return Err(reject_import(Failure::UnverifiedLogin));
                    }
                    session.classify(Stage::P2);
                    transfer.trigger = match (importing, over, large) {
                        (true, true, _) => Trigger::Both,
                        (true, false, true) => Trigger::LargeToolHistory,
                        (true, false, false) => Trigger::ExternalTools,
                        (false, true, _) => Trigger::InputLimit,
                        (false, false, true) => Trigger::LargeHistory,
                        _ => Trigger::Ordinary,
                    };
                    session.transfer(transfer);
                    let mut forked = false;
                    if let Some(mut plan) = plan {
                        let tail = plan.delta();
                        let (mut prompt, images) = if let [only] = tail
                            && only.role == CanonicalRole::User
                            && only.parts.iter().all(|p| {
                                matches!(
                                    p,
                                    CanonicalPart::Text(_) | CanonicalPart::ImageBase64 { .. }
                                )
                            }) {
                            let (text, images, _) = render_stateful_prompt(tail, true, false);
                            (text, images)
                        } else {
                            let part = plan.continuation(paste_limit).map_err(reject_import)?;
                            (part.text, import_images(part.images))
                        };
                        step(&mut prompt);
                        if liftgate_claude_tui::normalized_bytes(&prompt) <= paste_limit {
                            transfer.method = RecoveryMethod::TranscriptFork;
                            transfer.matched_messages = selected.len() - tail.len();
                            transfer.delta_messages = tail.len();
                            session.transfer(transfer);
                            let export = session
                                .fork(plan, model, prepared.workspace())
                                .await
                                .map_err(reject_import)?;
                            transfer.archived_images = export.images;
                            prepared.fork(export).map_err(claude::failure)?;
                            turn_input.prompt_text = prompt;
                            turn_input.images = images;
                            forked = true;
                        }
                    }
                    if !forked {
                        let import = session.import(full).await.map_err(reject_import)?;
                        let mut plain = import.text.clone();
                        step(&mut plain);
                        let longest = transfer
                            .normalized_bytes
                            .max(liftgate_claude_tui::normalized_bytes(&plain));
                        if longest > paste_limit {
                            if !reader_candidate || active.is_none() {
                                return Err(reject_import(Failure::ReaderUnavailable));
                            }
                            if importing {
                                transfer.trigger = if longest > transfer.input_limit {
                                    Trigger::Both
                                } else {
                                    Trigger::LargeToolHistory
                                };
                            }
                            transfer.method = RecoveryMethod::Reader;
                            transfer.reuse = if auxiliary_history {
                                Reuse::AuxiliaryHistory
                            } else if expired {
                                Reuse::ExpiredToolResults
                            } else if can_split {
                                Reuse::LargeDelta
                            } else {
                                Reuse::NoTextBoundary
                            };
                            let mut short = session
                                .activate_reader(import.text)
                                .map_err(reject_import)?;
                            step(&mut short);
                            turn_input.prompt_text = short;
                        } else {
                            transfer.method = RecoveryMethod::InlineHistory;
                            turn_input.prompt_text = plain;
                        }
                        turn_input.images = import_images(import.images);
                    }
                } else {
                    (turn_input.prompt_text, turn_input.images) =
                        format_stateful_prompt_slice(&selected, start, history, archive_cells)
                            .await?;
                    step(&mut turn_input.prompt_text);
                }
                transfer.prompt_bytes =
                    liftgate_claude_tui::normalized_bytes(&turn_input.prompt_text);
                session.transfer(transfer);
                if transfer.prompt_bytes > transfer.input_limit {
                    return Err(reject_import(Failure::InputLimit));
                }
                let (peer, handle) =
                    claude::open(prepared, spawn_cfg.max_line_bytes, (reservation, worker))
                        .await
                        .map_err(|err| {
                            if transfer.method == RecoveryMethod::TranscriptFork
                                && matches!(err, liftgate_claude_tui::Error::Resume)
                            {
                                session.fail(Failure::UnverifiedFork);
                            }
                            claude::failure(err)
                        })?;
                access
                    .login
                    .confirm(&access.installation, provider_id)
                    .await
                    .map_err(claude::failure)?;
                drop(starting);
                if let liftgate_provider_stateful::adapters::DialectSessionHandle::ClaudeCode {
                    monitor,
                    checkpoint,
                    ..
                } = &handle
                {
                    if let Some(cp) = checkpoint {
                        session.bind(cp.reference());
                    }
                    monitor.attach(session);
                }
                (peer, Ok(handle))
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
                if let Some(catalog) = &mut awaited_catalog
                    && !matches!(
                        tokio::time::timeout(
                            Duration::from_secs(5),
                            catalog.wait_for(|ready| *ready)
                        )
                        .await,
                        Ok(Ok(_))
                    )
                {
                    if dialect == StatefulDialect::ClaudeCode {
                        return Err(claude_catalog_timeout());
                    }
                    return Err(StatefulRpcError::CodeBuddyMcp {
                        reason: "the CLI did not fetch the lg tool catalog before the first prompt",
                    });
                }
                before_submission()?;
                if let Some(claim) = retired_claim.take() {
                    let source = pool
                        .consume_retired(claim)
                        .ok_or_else(|| reject_import(Failure::InvalidBatch))?;
                    task.receive_client_batch(
                        crate::tool_calls::VerifiedWait::Retired(&source),
                        conv_msgs,
                    );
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
                let mut session = Box::new(PooledDialectSession::new(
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
                session.turn_count = prior_turns;
                return Ok(StatefulStepCompletion {
                    session,
                    outcome,
                    reused: prior_turns > 0,
                    delta_start: start,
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

fn claude_catalog_timeout() -> StatefulRpcError {
    StatefulRpcError::Upstream {
        kind: liftgate_provider_stateful::stdio_rpc::UpstreamFailure::Connection,
        message: "Claude Code did not fetch the lg tool catalog before the first prompt".into(),
        refusal: None,
    }
}
