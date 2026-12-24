use super::*;

pub(super) fn delta_messages_to_vision_blocks(delta: &[CanonicalMessage]) -> Vec<AcpPromptBlock> {
    let mut blocks = Vec::new();
    for msg in delta {
        for part in &msg.parts {
            match part {
                CanonicalPart::Text(t) if !t.trim().is_empty() => {
                    blocks.push(AcpPromptBlock::Text { text: t.clone() });
                }
                CanonicalPart::ToolResult { output, .. } if !output.trim().is_empty() => {
                    blocks.push(AcpPromptBlock::Text {
                        text: output.clone(),
                    });
                }
                CanonicalPart::ImageBase64 {
                    media_type, data, ..
                } => {
                    blocks.push(AcpPromptBlock::Image {
                        data: data.clone(),
                        mime_type: media_type.clone(),
                    });
                }
                _ => {}
            }
        }
    }
    blocks
}

pub(super) fn replace_delta_images_with_vision_text(
    delta: &mut Vec<CanonicalMessage>,
    replacement_blocks: &[AcpPromptBlock],
) {
    for msg in &mut *delta {
        msg.parts
            .retain(|part| !matches!(part, CanonicalPart::ImageBase64 { .. }));
    }
    let mut report_only = String::new();
    for block in replacement_blocks {
        if let AcpPromptBlock::Text { text } = block
            && let Some(pos) = text.find("<ephemeral_vision_inspection")
            && let Some(tail) = text.get(pos..)
        {
            if !report_only.is_empty() {
                report_only.push('\n');
            }
            report_only.push_str(tail.trim());
        }
    }
    if !report_only.is_empty() {
        delta.push(CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::Text(report_only)],
        });
    }
}

pub(super) fn mcp_followup(
    history: ResentHistory,
    messages: &[CanonicalMessage],
    optimization: &OptimizationPolicy,
) -> Option<String> {
    let mut followup = String::new();
    for part in messages.iter().flat_map(|msg| history.lasting_parts(msg)) {
        let CanonicalPart::Text(text) = part else {
            continue;
        };
        let trimmed = text.trim();
        if trimmed.starts_with("<developer_instructions>")
            && trimmed.ends_with("</developer_instructions>")
        {
            continue;
        }
        let cleaned = optimization
            .strip_billing_noise
            .then(|| strip_billing_noise(text));
        let text = cleaned.as_deref().unwrap_or(text).trim();
        if !text.is_empty() {
            followup.push_str(if followup.is_empty() {
                "<user_followup_message>\n"
            } else {
                "\n\n"
            });
            followup.push_str(text);
        }
    }
    if !followup.is_empty() {
        followup.push_str("\n</user_followup_message>");
    }
    // The client writes its live state, not the person.
    for part in messages
        .iter()
        .flat_map(|msg| history.split_live_context(msg).1)
    {
        if let CanonicalPart::Text(text) = part {
            if !followup.is_empty() {
                followup.push_str("\n\n");
            }
            followup.push_str(text.trim());
        }
    }
    (!followup.is_empty()).then_some(followup)
}

/// Measure the same wrapper we send, without copying an unbounded output.
pub(super) fn xml_result_parts<'a>(id: &'a str, error: bool, text: &'a str) -> [&'a str; 7] {
    [
        "<client_tool_result tool_call_id=\"",
        id,
        "\" is_error=\"",
        if error { "true" } else { "false" },
        "\">\n",
        text,
        "\n</client_tool_result>",
    ]
}

fn sanitize_mcp_tool_result_text_with_policy(
    raw_output: &str,
    pending: Option<&PendingMcpCallInfo>,
    spill_store: &mut Option<SpillStore>,
    optimization: &OptimizationPolicy,
    patch_arguments: Option<&str>,
    codex_output: Option<&liftgate_types::canonical::CodexOutputLayout>,
    limit: usize,
) -> (String, bool) {
    use liftgate_types::session_key::{TruncationSpillSink, fit_codex_tool_result};

    let client_tool_name = pending.map_or("xml_tool", |call| call.client_name.as_str());
    if !optimization.strip_billing_noise
        && limit == usize::MAX
        && !optimization.code_mode_enhancements
    {
        return (raw_output.to_owned(), false);
    }
    let clean = |raw: &str| {
        let billing_clean = strip_billing_noise(raw);
        match scrub_terminal_control_noise(&billing_clean) {
            std::borrow::Cow::Borrowed(_) => billing_clean,
            std::borrow::Cow::Owned(text) => text,
        }
    };
    let term_clean = if optimization.strip_billing_noise {
        std::borrow::Cow::Owned(clean(raw_output))
    } else {
        std::borrow::Cow::Borrowed(raw_output)
    };
    let is_patch_tool = client_tool_name.eq_ignore_ascii_case("apply_patch")
        || client_tool_name.eq_ignore_ascii_case("patch");
    let layout = codex_output.filter(|_| optimization.code_mode_enhancements);
    // Diagnose the complete hunk before an excerpt can change its line
    // count or hide the context needed to identify the failed edit.
    if is_patch_tool
        && optimization.code_mode_enhancements
        && let Some(mut diag) =
            crate::tool_calls::diagnose_apply_patch_failure(&term_clean, patch_arguments)
    {
        let oversized = term_clean.len() > limit;
        if oversized {
            let path = spill_store.spill_for_budget(
                &format!("tool_result:{client_tool_name}"),
                raw_output,
                limit,
            );
            let reader = spill_store.spill_reader().as_str();
            let hint = path.as_deref().map_or_else(String::new, |path| {
                let link = |p: &str| format!("\n[Full patch error: `{reader}` with path `{p}`.]");
                let full = link(path);
                if diag.len() + full.len() <= limit {
                    full
                } else {
                    // The reader accepts a filename even for a remote workspace.
                    link(path.rsplit(['/', '\\']).next().unwrap_or(path))
                }
            });
            // The first line identifies the failed hunk and rollback. Give
            // that and the spill reference priority over sample lines.
            if diag.len() + hint.len() > limit
                && let Some(end) = diag.find('\n')
            {
                diag.truncate(end);
            }
            if diag.len() + hint.len() <= limit {
                diag.push_str(&hint);
            }
        }
        if diag.len() <= limit {
            return (diag, oversized);
        }
    }
    if !is_patch_tool
        && optimization.code_mode_enhancements
        && let Some(args) = patch_arguments
        && let Some(report) = crate::tool_calls::diagnose_cell_patch(
            &term_clean,
            args,
            limit.min(liftgate_types::provider::AGY_ACP_TOOL_RESULT_SPILL_BYTES),
        )
        && report.len() <= limit
    {
        return (report, false);
    }
    let mut spilled = false;
    let mut sanitized = if term_clean.len() > limit {
        let label = format!("tool_result:{client_tool_name}");
        let adjusted;
        let layout = if term_clean.len() != raw_output.len() {
            adjusted = layout.and_then(|l| l.after_cleanup(raw_output, &term_clean, clean));
            adjusted.as_ref()
        } else {
            layout
        };
        // A compact cell can keep all command output in the reply. Only
        // the excerpt path calls save, including when storage fails.
        if let Some(layout) = layout
            && let Some((text, _)) = fit_codex_tool_result(
                &term_clean,
                layout,
                limit,
                spill_store.spill_reader(),
                || {
                    spilled = true;
                    spill_store.spill_for_budget(&label, &term_clean, limit)
                },
            )
        {
            text
        } else {
            spilled = true;
            liftgate_types::session_key::truncate_head_tail_lines_from_source(
                &term_clean,
                raw_output,
                None,
                limit,
                &label,
                spill_store,
            )
        }
    } else {
        term_clean.into_owned()
    };
    if !optimization.code_mode_enhancements {
        return (sanitized, spilled);
    }
    let content_len = sanitized.len();
    if is_patch_tool && crate::tool_calls::reports_apply_patch_failure(&sanitized) {
        sanitized.push_str(PATCH_RECOVERY);
    } else if is_edit_replacement_tool(client_tool_name) && sanitized.contains("unseen_lines") {
        sanitized.push_str(
            "\n[Read the affected lines again using the available read tool. Copy fresh LINE#TAG anchors into the next edit.]",
        );
    } else if is_edit_replacement_tool(client_tool_name)
        && reports_edit_target_mismatch_or_ambiguity(&sanitized)
    {
        sanitized.push_str(
            "\n[Hint: Re-read the file's exact target line range first (or call `read_context_spill` if prior output was truncated) and include 2-4 unique surrounding context lines in `old_string` / `oldText`.]",
        );
    } else if pending.is_some_and(|call| call.is_script)
        && (crate::tool_calls::reports_script_failure(&sanitized)
            || crate::tool_calls::looks_like_exception(&sanitized))
    {
        if crate::tool_calls::reports_wire_prefixed_nested_call(&sanitized) {
            sanitized.push_str(
                "\n[The MCP wire name can differ from the nested name in the client declaration.]",
            );
        } else if sanitized.contains("apply_patch verification failed:") {
            sanitized.push_str(PATCH_RECOVERY);
        }
    }
    if crate::tool_calls::reports_command_launch_or_rejection(&sanitized)
        == Some(ToolCallErrorKind::SandboxRejected)
    {
        sanitized.push_str("\n[Hint: The caller denied this command. Respect the denial and its permission policy.]");
    }
    // An optional recovery hint must never push the reply over the limit.
    if sanitized.len() > limit {
        sanitized.truncate(content_len);
    }
    (sanitized, spilled)
}

fn is_edit_replacement_tool(name: &str) -> bool {
    name.eq_ignore_ascii_case("edit")
        || name.eq_ignore_ascii_case("multiedit")
        || name.eq_ignore_ascii_case("str_replace_editor")
}

fn reports_edit_target_mismatch_or_ambiguity(text: &str) -> bool {
    [
        "Could not find the exact text",
        "oldText not found",
        "old_string not found",
        "Found multiple matches for old_string",
        "matches multiple locations",
    ]
    .iter()
    .any(|needle| text.contains(needle))
}

pub(super) struct BuiltMcpToolReplies {
    pub(super) replies: Vec<(String, McpToolCallReply)>,
    pub(super) diag_blocks: Arc<[AcpPromptBlock]>,
    pub(super) total_results: usize,
    pub(super) spilled_results: usize,
}

/// A model inside one long ACP prompt cannot see the time spent on tools.
/// Send a separate bridge directive only at a completed workspace step. Leave
/// running polls, user follow-ups, native waits and existing directives alone.
pub(super) fn remind_codex_progress(next: &mut McpResumedStepInput, last_progress: &mut Instant) {
    const REMINDER: &str = "<progress_reminder>\n\
        A minute or more has passed. If work continues and there is a new finding or blocker, \
        briefly tell the user what changed and what comes next in their language before the next tool. \
        Skip unchanged checks. Respect silence and exact output requests. \
        If finished, give the final answer directly.\n</progress_reminder>";
    if last_progress.elapsed() < Duration::from_secs(60)
        || !next.req.interactive_codex_ui
        || !next.req.stream
        || next.route_meta.distill_harness
            != Some(liftgate_types::harness_prompt::DetectedHarness::Codex)
        || next.route_meta.tools_delta_xml.is_some()
    {
        return;
    }
    let [(_, reply)] = next.tool_replies.as_mut_slice() else {
        return;
    };
    let [McpContentItem::Text { text }] = reply.content.as_slice() else {
        return;
    };
    if text.contains("Process running with session ID")
        || text.contains("Script running with cell ID")
        || text.len() + 1 + REMINDER.len()
            > liftgate_types::provider::AGY_ACP_TOOL_RESULT_SPILL_BYTES
    {
        return;
    }
    reply.content.push(McpContentItem::Text {
        text: REMINDER.to_owned(),
    });
    next.task_guard.record_progress_reminder(REMINDER);
    *last_progress = Instant::now();
}

pub(super) fn build_mcp_tool_replies_with_policy(
    pending_calls: &[PendingMcpCallInfo],
    delta_messages: &[CanonicalMessage],
    req: &NormalizedTurnRequest,
    mut extras: McpReplyExtras,
    spill_store: &mut Option<SpillStore>,
    optimization: &OptimizationPolicy,
    task_guard: &ActiveTaskGuard,
) -> BuiltMcpToolReplies {
    let telemetry = task_guard.hub();
    let mut result_images: HashMap<String, Vec<crate::tool_calls::ToolOutputImage>> =
        trailing_tool_results(delta_messages)
            .into_iter()
            .filter(|r| !r.images.is_empty())
            .map(|r| (strip_call_prefix(r.call_id).to_owned(), r.images))
            .collect();
    let pending_set: HashSet<&str> = pending_calls
        .iter()
        .map(|p| p.nonce_suffix.as_str())
        .collect();

    // Most replies consist of one output. Borrow it along with the client's
    // original ID (the pending ID may use a different call_ prefix).
    let mut matched_results = HashMap::with_capacity(pending_calls.len());
    let mut extra_xml_results = Vec::new();
    let mut followup_images: Vec<(String, String)> = Vec::new();

    for msg in delta_messages {
        for part in &msg.parts {
            match part {
                CanonicalPart::ToolResult {
                    call_id,
                    output,
                    is_error,
                } => {
                    let norm = strip_call_prefix(call_id);
                    if pending_set.contains(norm) {
                        let (_, text, error) = matched_results.entry(norm).or_insert((
                            call_id.as_str(),
                            std::borrow::Cow::Borrowed(""),
                            false,
                        ));
                        if text.is_empty() {
                            *text = std::borrow::Cow::Borrowed(output.as_str());
                        } else if !output.is_empty() {
                            text.to_mut().push('\n');
                            text.to_mut().push_str(output);
                        }
                        *error |= *is_error;
                    } else {
                        extra_xml_results.push((call_id.as_str(), output.as_str(), *is_error));
                    }
                }
                CanonicalPart::ImageBase64 {
                    media_type, data, ..
                } => {
                    followup_images.push((media_type.clone(), data.clone()));
                }
                CanonicalPart::Text(_)
                | CanonicalPart::Reasoning(_)
                | CanonicalPart::SignedThinking { .. }
                | CanonicalPart::RedactedThinking { .. }
                | CanonicalPart::ToolCall { .. } => {}
            }
        }
    }

    let limit = mcp_reply_limit(optimization).unwrap_or(usize::MAX);
    let total_pending = pending_calls.len();
    let mut replies = Vec::with_capacity(total_pending);
    let mut diag_summary = String::new();
    let mut total_results = 0usize;
    let mut spilled_results = 0usize;

    for (idx, pending) in pending_calls.iter().enumerate() {
        let (result_id, raw_out, is_error) = matched_results
            .remove(pending.nonce_suffix.as_str())
            .unwrap_or_default();
        // agy limits the sum of text blocks in a single tools/call reply.
        // The final reply can carry a tools update, follow-up and XML siblings.
        let mut cap = limit;
        if idx + 1 == total_pending && limit != usize::MAX {
            let available = limit.saturating_sub(extras.bytes());
            cap = if extra_xml_results.is_empty() {
                available
            } else {
                let mut lengths = std::iter::once(raw_out.len())
                    .chain(extra_xml_results.iter().map(|(_, text, _)| text.len()))
                    .collect::<Vec<_>>();
                liftgate_types::session_key::compute_waterfill_cap(&mut lengths, available)
                    .min(available)
            };
        }
        let is_patch_tool = pending.client_name.eq_ignore_ascii_case("apply_patch")
            || pending.client_name.eq_ignore_ascii_case("patch");
        let patch_args = if is_patch_tool {
            telemetry
                .tool_call_detail(&pending.call_id)
                .and_then(|d| d.client_arguments)
        } else if optimization.code_mode_enhancements
            && (pending.client_name == "exec" || pending.client_name.ends_with(".exec"))
            && raw_out.starts_with("Script failed\n")
            && raw_out.contains("\nScript error:\napply_patch verification failed:")
        {
            telemetry.tool_call_detail(&pending.call_id).and_then(|d| {
                if d.input_truncated
                    || !d.record.is_orchestrator
                    || d.record.orchestrator_mode.as_deref() != Some("codex_exec")
                    || d.client_arguments.is_none()
                {
                    return None;
                }
                let input = serde_json::from_str::<crate::tool_calls::CodexCellInput<'_>>(
                    &d.wire_arguments,
                )
                .ok()?;
                serde_json::from_str::<String>(input.patch?.get()).ok()
            })
        } else {
            None
        };
        let effective_is_error = is_error
            || (is_patch_tool && crate::tool_calls::reports_apply_patch_failure(&raw_out))
            || crate::tool_calls::reports_command_launch_or_rejection(&raw_out).is_some()
            || (pending.is_script && crate::tool_calls::reports_script_failure(&raw_out));
        let layout = req.codex_output(result_id, &pending.client_name);
        let (mut sanitized, did_spill) = sanitize_mcp_tool_result_text_with_policy(
            &raw_out,
            Some(pending),
            spill_store,
            optimization,
            patch_args.as_deref(),
            layout,
            if cap != usize::MAX && !extra_xml_results.is_empty() && idx + 1 == total_pending {
                cap.min(raw_out.len())
            } else {
                cap
            },
        );
        if let Some(listings) = pending.listings
            && optimization.code_mode_enhancements
            && sanitized.len() <= liftgate_types::provider::AGY_ACP_TOOL_RESULT_SPILL_BYTES
            && !effective_is_error
            && let Some(shorter) =
                layout.and_then(|l| l.compact_listings(&raw_out, &sanitized, listings))
        {
            sanitized = shorter;
        }
        if sanitized != raw_out {
            task_guard.record_tool_result_rewrite(
                &pending.call_id,
                &pending.nonce_suffix,
                &pending.client_name,
                &raw_out,
                &sanitized,
                did_spill,
            );
        }
        task_guard.finish_client_tool_call(
            &pending.call_id,
            &raw_out,
            &sanitized,
            effective_is_error,
            did_spill,
            result_images
                .remove(&pending.nonce_suffix)
                .unwrap_or_default(),
        );
        total_results = total_results.saturating_add(1);
        if did_spill {
            spilled_results = spilled_results.saturating_add(1);
        }
        if !diag_summary.is_empty() {
            diag_summary.push('\n');
        }
        diag_summary.push_str(&format!(
            "[mcp_tool_result name=\"{}\" id=\"{}\" is_error={}]\n{}",
            pending.client_name, pending.call_id, effective_is_error, sanitized
        ));

        let mut content = vec![McpContentItem::Text { text: sanitized }];

        if idx + 1 == total_pending {
            for &(xml_id, xml_out, xml_err) in &extra_xml_results {
                let (clean_xml, xml_spilled) = sanitize_mcp_tool_result_text_with_policy(
                    xml_out,
                    None,
                    spill_store,
                    optimization,
                    None,
                    None,
                    if cap == usize::MAX {
                        cap
                    } else {
                        cap.min(xml_out.len())
                    },
                );
                if clean_xml != xml_out {
                    task_guard.record_tool_result_rewrite(
                        xml_id,
                        strip_call_prefix(xml_id),
                        "xml_tool",
                        xml_out,
                        &clean_xml,
                        xml_spilled,
                    );
                    task_guard.finish_client_tool_call(
                        xml_id,
                        xml_out,
                        &clean_xml,
                        xml_err,
                        xml_spilled,
                        Vec::new(),
                    );
                }
                total_results = total_results.saturating_add(1);
                if xml_spilled {
                    spilled_results = spilled_results.saturating_add(1);
                }
                content.push(McpContentItem::Text {
                    text: xml_result_parts(xml_id, xml_err, &clean_xml).concat(),
                });
            }
            if let Some(text) = extras.tools_delta.take() {
                content.push(McpContentItem::Text { text });
            }
            if let Some(text) = extras.followup.take() {
                content.push(McpContentItem::Text { text });
            }
            for (mime_type, data) in &followup_images {
                content.push(McpContentItem::Image {
                    data: data.clone(),
                    mime_type: mime_type.clone(),
                });
            }
        }

        replies.push((
            pending.nonce_suffix.clone(),
            McpToolCallReply {
                content,
                is_error: effective_is_error,
            },
        ));
    }

    let diag_blocks: Arc<[AcpPromptBlock]> =
        Arc::from(vec![AcpPromptBlock::Text { text: diag_summary }]);
    BuiltMcpToolReplies {
        replies,
        diag_blocks,
        total_results,
        spilled_results,
    }
}

const fn estimate_tokens_from_chars(chars: usize) -> u64 {
    (chars.saturating_add(3) / 4) as u64
}

pub(super) fn estimate_step_mcp_usage(
    u_k: u64,
    is_cold_first_step: bool,
    prev_prompt_tokens: u64,
    step_thought_chars: usize,
    step_text_chars: usize,
    step_tool_arg_chars: usize,
) -> AcpUsage {
    let total_out_chars = step_thought_chars
        .saturating_add(step_text_chars)
        .saturating_add(step_tool_arg_chars);
    let est_out = estimate_tokens_from_chars(total_out_chars).max(1).min(u_k);
    let est_thought = estimate_tokens_from_chars(step_thought_chars).min(est_out);
    let p_k = u_k.saturating_sub(est_out);
    let cached_read = if is_cold_first_step {
        0
    } else if prev_prompt_tokens >= 4_096 {
        prev_prompt_tokens.saturating_sub(2_300).min(p_k)
    } else {
        0
    };
    let input = p_k.saturating_sub(cached_read);
    AcpUsage {
        input_tokens: input,
        output_tokens: est_out,
        cached_read_tokens: cached_read,
        cached_write_tokens: 0,
        thought_tokens: est_thought,
        total_tokens: u_k,
    }
}

pub(super) fn compute_final_mcp_step_usage(
    authoritative_sum: AcpUsage,
    accounted_prior: AcpUsage,
    u_m: u64,
    fallback_context_used: u64,
) -> AcpUsage {
    let rem = authoritative_sum.saturating_sub(accounted_prior);
    let auth_prompt = authoritative_sum.total_prompt_tokens();
    let prior_prompt = accounted_prior.total_prompt_tokens();
    let prior_overestimated_cache = prior_prompt > 0
        && auth_prompt > 0
        && u128::from(accounted_prior.cached_read_tokens) * u128::from(auth_prompt)
            > u128::from(authoritative_sum.cached_read_tokens) * u128::from(prior_prompt);
    let (prompt, output_tokens, total_tokens) = if u_m > 0 {
        let output = rem.output_tokens.min(u_m);
        (u_m - output, output, u_m)
    } else {
        // Subtract totals before apportioning the prompt. Clamping each estimated
        // category separately inflates usage when an earlier step overstated cache reads.
        let prompt = auth_prompt.saturating_sub(prior_prompt);
        (
            prompt,
            rem.output_tokens,
            prompt
                .saturating_add(rem.output_tokens)
                .max(fallback_context_used),
        )
    };
    let mut cached_read_tokens = rem.cached_read_tokens.min(prompt);
    if prior_overestimated_cache {
        let proportional = u128::from(prompt) * u128::from(authoritative_sum.cached_read_tokens)
            / u128::from(auth_prompt);
        cached_read_tokens = cached_read_tokens.max(u64::try_from(proportional).unwrap_or(prompt));
    }
    let uncached = prompt - cached_read_tokens;
    let cached_write_tokens = rem.cached_write_tokens.min(uncached);
    AcpUsage {
        input_tokens: uncached - cached_write_tokens,
        cached_read_tokens,
        cached_write_tokens,
        output_tokens,
        thought_tokens: rem.thought_tokens.min(output_tokens),
        total_tokens,
    }
}

/// Harness profile and orchestration mode that a turn's tool calls are attributed to.
pub(super) fn tool_attribution(
    mcp_handle: Option<&Arc<McpSessionHandle>>,
    protocol: TaskProtocol,
    client_tools: &[liftgate_types::canonical::CanonicalToolSpec],
) -> (&'static str, Option<&'static str>) {
    if let Some(handle) = mcp_handle {
        let catalog = handle.catalog();
        return (
            catalog.profile_id,
            catalog.orchestrator_contract().map(|c| c.mode_id()),
        );
    }
    if client_tools.is_empty() {
        return (GENERIC_HARNESS_PROFILE, None);
    }
    let hint = match protocol {
        TaskProtocol::OpenaiResponses => ProtocolHint::OpenAiResponses,
        TaskProtocol::AnthropicMessages => ProtocolHint::AnthropicMessages,
    };
    (detect_harness(hint, client_tools).id(), None)
}

/// Route of a call forwarded to the client, judged by the wire tool the model invoked.
pub(super) fn client_tool_route(wire_mcp_name: &str) -> ToolCallRoute {
    if wire_mcp_name.starts_with(NAMESPACE_HUB_MCP_PREFIX) {
        ToolCallRoute::NamespaceHub
    } else if wire_mcp_name == CALL_CLIENT_TOOL_MCP_NAME {
        ToolCallRoute::GenericDispatcher
    } else {
        ToolCallRoute::ClientRoundtrip
    }
}

/// Start of a call answered inside the gateway.
pub(super) fn local_tool_start(
    route: ToolCallRoute,
    wire_tool_name: String,
    wire_arguments: String,
) -> ToolCallStart {
    ToolCallStart {
        call_id: format!("lg_{}", generate_short_nonce()),
        route,
        wire_tool_name,
        client_tool_name: None,
        is_orchestrator: false,
        code_language: None,
        wire_arguments,
        client_arguments: None,
        v4a_auto_repaired: false,
    }
}

fn mcp_reply_text(reply: &McpToolCallReply) -> String {
    let mut text = String::new();
    for item in &reply.content {
        if let McpContentItem::Text { text: chunk } = item {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(chunk);
        }
    }
    text
}

/// Records a 0-RTT search, spill read, preflight rejection, or disabled-tool reply.
pub(super) fn record_local_mcp_reply(
    task_guard: &ActiveTaskGuard,
    wire_tool_name: String,
    wire_arguments: String,
    reply: &mut McpToolCallReply,
    spill_store: Option<&SpillStore>,
    kind: LocalReplyKind,
    started_ms: u64,
) {
    let (route, status, error_kind) =
        crate::tool_calls::local_reply_classification(kind, reply.is_error);
    let mut outcome = ToolCallOutcome::local(mcp_reply_text(reply), status, error_kind);
    // Schema discovery can itself exceed agy's reply ceiling.
    let limit = liftgate_types::provider::AGY_ACP_TOOL_RESULT_SPILL_BYTES;
    if outcome.text.len() > limit {
        let excerpt = truncate_head_tail_lines_with_spill(
            &outcome.text,
            limit,
            "tool schema",
            &mut spill_store.cloned(),
        );
        outcome.spilled = true;
        outcome.forwarded_output = Some(excerpt.clone());
        reply.content = vec![McpContentItem::Text { text: excerpt }];
    }
    task_guard.record_local_tool_call(
        local_tool_start(route, wire_tool_name, wire_arguments),
        outcome,
        started_ms,
    );
}

pub(super) const MAX_CONSECUTIVE_DISABLED_MCP_REJECTIONS: u8 = 3;

pub(super) const MAX_CONSECUTIVE_PREFLIGHT_MCP_REJECTIONS: u8 = 4;

pub(super) struct ForwardedMcpCall {
    pub(super) client_name: String,
    pub(super) listings: Option<liftgate_types::canonical::CodexListings>,
    pub(super) arguments: String,
    pub(super) is_custom: bool,
    pub(super) reply_tx: oneshot::Sender<McpToolCallReply>,
    pub(super) route: ToolCallRoute,
    /// ACP display name on the registration that accepted the call.
    pub(super) wire_tool_name: String,
    /// Arguments exactly as the model sent them to the wire tool.
    pub(super) wire_arguments: String,
    /// The virtualizer's V4A auto-repair rewrote the patch (judged on the unwrapped call, so hub
    /// and dispatcher envelopes never look like repairs).
    pub(super) patch_repaired: bool,
}

pub(super) fn record_forwarded_mcp_call(
    forwarded: ForwardedMcpCall,
    task_guard: &ActiveTaskGuard,
    state: &mut TurnStreamState,
    is_first_in_prompt_turn: bool,
    req: &NormalizedTurnRequest,
) -> (
    PendingMcpCallInfo,
    oneshot::Sender<McpToolCallReply>,
    TurnEvent,
    usize,
) {
    let ForwardedMcpCall {
        client_name,
        listings,
        arguments,
        is_custom,
        reply_tx,
        route,
        wire_tool_name,
        wire_arguments,
        patch_repaired,
    } = forwarded;
    let spec = req.client_tools.iter().find(|t| t.name == client_name);
    let arguments =
        apply_claude_edit_default(req.detected_harness, spec.filter(|_| !is_custom), arguments);
    let client_chars = arguments.chars().count();
    // Codex receives a generated cell for commands or a patch. Estimate
    // the model's contribution from the MCP arguments it actually sent.
    let model_chars = if is_custom
        && spec.is_some_and(liftgate_types::session_key::is_codex_exec_orchestrator_tool)
    {
        wire_arguments.chars().count()
    } else {
        client_chars
    };
    let nonce_suffix = generate_short_nonce();
    let call_id = format!("call_{nonce_suffix}");

    let is_orchestrator = spec.is_some_and(is_code_mode_orchestrator_tool);
    task_guard.begin_tool_call(ToolCallStart {
        call_id: call_id.clone(),
        route,
        wire_tool_name,
        client_tool_name: Some(client_name.clone()),
        is_orchestrator,
        code_language: if is_orchestrator {
            script_language(is_custom, &arguments)
        } else {
            None
        },
        v4a_auto_repaired: patch_repaired,
        client_arguments: (wire_arguments != arguments).then(|| arguments.clone()),
        wire_arguments,
    });

    task_guard.record_mcp_forwarded_tool(&client_name, &arguments, is_first_in_prompt_turn);
    task_guard.record_tool_delta(client_chars);
    state.emitted_client_tool = true;
    state.assistant_parts.push(CanonicalPart::ToolCall {
        call_id: call_id.clone(),
        name: client_name.clone(),
        arguments: arguments.clone(),
        is_custom,
    });

    let info = PendingMcpCallInfo {
        nonce_suffix,
        call_id: call_id.clone(),
        client_name: client_name.clone(),
        is_script: is_orchestrator
            || spec.is_some_and(liftgate_types::session_key::is_codex_wait_tool),
        listings: if is_custom && is_orchestrator {
            listings
        } else {
            None
        },
    };
    let ev = TurnEvent::ClientToolCall {
        call_id,
        name: client_name,
        arguments,
        is_custom,
    };
    (info, reply_tx, ev, model_chars)
}

const PATCH_RECOVERY: &str = "\n[Check which edits were applied. Read the current target lines and retry only the missing changes with the declared patch schema.]";
