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

fn is_developer_instructions_block(text: &str) -> bool {
    let trimmed = text.trim();
    trimmed.starts_with("<developer_instructions>")
        && trimmed.ends_with("</developer_instructions>")
}

fn sanitize_mcp_tool_result_text_with_policy(
    raw_output: &str,
    client_tool_name: &str,
    spill_store: &mut Option<SpillStore>,
    optimization: &OptimizationPolicy,
    patch_arguments: Option<&str>,
    codex_output: Option<&liftgate_types::canonical::CodexOutputLayout>,
    update_bytes: usize,
) -> (String, bool) {
    use liftgate_types::session_key::{TruncationSpillSink, fit_codex_tool_result};

    let agy_caps = liftgate_types::provider::ProviderCapabilities::for_driver(
        liftgate_types::provider::ProviderDriverKind::AgyAcp,
    );
    let allow_spill = agy_caps.effective_spill_limit(optimization).is_some();
    if !optimization.strip_billing_noise && !allow_spill && !optimization.code_mode_enhancements {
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
    if is_patch_tool {
        if optimization.code_mode_enhancements
            && let Some(diag) =
                crate::tool_calls::diagnose_apply_patch_failure(&term_clean, patch_arguments)
        {
            return (diag, false);
        }
        if !crate::tool_calls::reports_apply_patch_failure(&term_clean) {
            return (term_clean.into_owned(), false);
        }
    }
    let layout = codex_output.filter(|_| optimization.code_mode_enhancements);
    let limit = if layout.is_some() {
        MAX_INLINE_MCP_TOOL_RESULT_WITH_SPILL_BYTES
            .saturating_sub(update_bytes)
            .max(liftgate_types::provider::AGY_ACP_MIN_CELL_PREVIEW_BYTES)
    } else {
        MAX_INLINE_MCP_TOOL_RESULT_WITH_SPILL_BYTES
    };
    // Only a structured edit starts with exactly one patch and cannot
    // run shell checks before it succeeds. Arbitrary JS has no such
    // guarantee and may already have made other changes.
    if !is_patch_tool
        && optimization.code_mode_enhancements
        && let Some(args) = patch_arguments
        && term_clean.len() <= limit
        && let Some((header, error)) = term_clean.split_once("\nScript error:\n")
        && let Some(diag) = crate::tool_calls::diagnose_apply_patch_failure(error, Some(args))
    {
        let report = format!("{header}\nScript error:\n{diag}\nNo shell checks ran.");
        if report.len() <= limit {
            return (report, false);
        }
    }
    let mut spilled = false;
    let mut sanitized = if allow_spill && spill_store.is_some() && term_clean.len() > limit {
        let label = format!("tool_result:{client_tool_name}");
        let adjusted;
        let layout = if term_clean.len() != raw_output.len() {
            adjusted = layout.and_then(|l| l.after_cleanup(raw_output, &term_clean, clean));
            adjusted.as_ref()
        } else {
            layout
        };
        if let Some(layout) = layout
            && let Some((text, saved)) = fit_codex_tool_result(
                &term_clean,
                layout,
                limit,
                spill_store.spill_reader(),
                || spill_store.spill_for_budget(&label, &term_clean, limit),
            )
        {
            spilled = saved.is_some();
            text
        } else {
            spilled = true;
            truncate_head_tail_lines_with_spill(&term_clean, limit, &label, spill_store)
        }
    } else if allow_spill && term_clean.len() > MAX_SINGLE_MCP_TOOL_RESULT_BYTES {
        spilled = true;
        let label = format!("tool_result:{client_tool_name}");
        truncate_head_tail_lines_with_spill(
            &term_clean,
            MAX_SINGLE_MCP_TOOL_RESULT_BYTES,
            &label,
            spill_store,
        )
    } else {
        term_clean.into_owned()
    };
    if !optimization.code_mode_enhancements {
        return (sanitized, spilled);
    }
    let result_bytes = sanitized.len();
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
    } else if is_codemode_orchestrator_name(client_tool_name)
        && (crate::tool_calls::reports_script_failure(&sanitized)
            || crate::tool_calls::looks_like_exception(&sanitized))
    {
        if crate::tool_calls::reports_wire_prefixed_nested_call(&sanitized) {
            sanitized.push_str(
                "\n[Hint: Inside Code Mode scripts (`exec`, `execute`, `codemode`, `eval`, `REPL`, `run_code`), call nested tools by their unprefixed client names (e.g. `tools.read(...)` / `tool.read(...)`), without an MCP server prefix.]",
            );
        } else if sanitized.contains("SyntaxError:") && sanitized.contains("JSON.parse") {
            sanitized.push_str(
                "\n[Check that the requested output is complete JSON. Shell output can include diagnostics and truncation markers. Parse only the complete data.]",
            );
        } else if sanitized.contains("apply_patch verification failed:") {
            sanitized.push_str(PATCH_RECOVERY);
        } else if client_tool_name == "run_code" && sanitized.contains("SyntaxError") {
            sanitized.push_str(
                "\n[Use erasable TypeScript without Markdown fences. In the REPL display results with `inspect(...)` and omit top-level return.]",
            );
        } else if sanitized.contains("SyntaxError:") {
            sanitized.push_str(
                "\n[Check quoting, backticks and template interpolation. Send raw source in the language required by this tool.]",
            );
        } else if sanitized.contains("unknown field `toolSummary`") {
            sanitized.push_str(
                "\n[Hint: `toolSummary` is usually a top-level MCP wire parameter; nested `tools.*(...)` methods inside Code Mode `exec` take only the target tool's declared schema fields.]",
            );
        } else if sanitized.contains("ReferenceError:") {
            if references_host_js_global(&sanitized) {
                sanitized.push_str(
                    "\n[Hint: Code Mode sandboxes (`exec` V8 isolate / Pi QuickJS `codemode`) run without Node/DOM globals (`Buffer`, `require`, `fs`, `process`, `console`); use `text(...)` for output, `btoa(...)`/`atob(...)` or `Uint8Array` for base64/binary data, and `tools.exec_command(...)` / `tools.bash(...)` for shell or file operations.]",
                );
            } else {
                sanitized.push_str(
                    "\n[Hint: Unbound identifier in Code Mode script — if a shell/awk/Python `${var}` expansion was placed inside a JS backtick template literal, escape it as `\\${var}` or pass a JSON-quoted command string.]",
                );
            }
        }
    }
    if crate::tool_calls::reports_command_launch_or_rejection(&sanitized)
        == Some(ToolCallErrorKind::SandboxRejected)
    {
        sanitized.push_str("\n[Hint: The caller denied this command. Respect the denial and its permission policy.]");
    } else if is_shell_or_codemode_tool_name(client_tool_name)
        && reports_shell_backtick_expansion(&sanitized)
    {
        sanitized.push_str(
            "\n[Hint: Double-quoted shell arguments (including `JSON.stringify(...)`) expand Markdown backticks (`` `...` ``) and `$var` as subcommands in `sh`/`zsh`/`bash` and keep literal `\\n`; pass multi-line or backtick-bearing commit/PR/Markdown text via single-quoted heredocs (`git commit -F - <<'EOF'`, `gh pr create --body-file - <<'EOF'`).]",
        );
    }
    // Optional recovery advice must not push a complete preview (including
    // its reader reference) past the host's inline limit.
    if layout.is_some() && sanitized.len() > limit {
        sanitized.truncate(result_bytes);
    }
    (sanitized, spilled)
}

fn is_codemode_orchestrator_name(name: &str) -> bool {
    matches!(
        name,
        "exec" | "execute" | "codemode" | "eval" | "REPL" | "run_code"
    )
}

fn is_shell_or_codemode_tool_name(name: &str) -> bool {
    is_codemode_orchestrator_name(name)
        || matches!(
            name,
            "exec_command"
                | "shell"
                | "shell_command"
                | "__codex_local_shell"
                | "Bash"
                | "bash"
                | "PowerShell"
                | "pwsh"
        )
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

fn reports_shell_backtick_expansion(text: &str) -> bool {
    let hits = text
        .lines()
        .filter(|line| {
            let trimmed = line.trim_start();
            (trimmed.starts_with("zsh:")
                || trimmed.starts_with("bash:")
                || trimmed.starts_with("sh:")
                || trimmed.starts_with("/bin/sh:")
                || trimmed.starts_with("/bin/zsh:")
                || trimmed.starts_with("/bin/bash:"))
                && trimmed.contains("command not found")
        })
        .take(2)
        .count();
    hits >= 2
}

fn references_host_js_global(text: &str) -> bool {
    const HOST_GLOBALS: &[&str] = &[
        "Buffer is not defined",
        "require is not defined",
        "process is not defined",
        "console is not defined",
        "__dirname is not defined",
        "__filename is not defined",
        "fs is not defined",
        "path is not defined",
        "os is not defined",
        "fetch is not defined",
        "window is not defined",
        "document is not defined",
    ];
    HOST_GLOBALS.iter().any(|needle| text.contains(needle))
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
        || text.len() + 1 + REMINDER.len() > MAX_INLINE_MCP_TOOL_RESULT_WITH_SPILL_BYTES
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
    tools_delta_xml: Option<&str>,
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
    let mut extra_xml_results: Vec<(String, String, bool)> = Vec::new();
    let mut followup_texts: Vec<String> = Vec::new();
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
                        extra_xml_results.push((call_id.clone(), output.clone(), *is_error));
                    }
                }
                CanonicalPart::Text(text) => {
                    if is_developer_instructions_block(text) {
                        continue;
                    }
                    let cleaned: std::borrow::Cow<'_, str> = if optimization.strip_billing_noise {
                        std::borrow::Cow::Owned(strip_billing_noise(text))
                    } else {
                        std::borrow::Cow::Borrowed(text)
                    };
                    let trimmed = cleaned.trim();
                    if !trimmed.is_empty() {
                        followup_texts.push(trimmed.to_owned());
                    }
                }
                CanonicalPart::ImageBase64 {
                    media_type, data, ..
                } => {
                    followup_images.push((media_type.clone(), data.clone()));
                }
                CanonicalPart::Reasoning(_)
                | CanonicalPart::SignedThinking { .. }
                | CanonicalPart::RedactedThinking { .. }
                | CanonicalPart::ToolCall { .. } => {}
            }
        }
    }

    let total_pending = pending_calls.len();
    let mut replies = Vec::with_capacity(total_pending);
    let mut diag_summary = String::new();
    let mut total_results = 0usize;
    let mut spilled_results = 0usize;

    for (idx, pending) in pending_calls.iter().enumerate() {
        let (result_id, raw_out, is_error) = matched_results
            .remove(pending.nonce_suffix.as_str())
            .unwrap_or_default();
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
            || (is_codemode_orchestrator_name(pending.client_name.as_str())
                && crate::tool_calls::reports_script_failure(&raw_out));
        // Only the last MCP reply carries the tool update. Account for
        // the newline between content blocks without clipping the update.
        let update = tools_delta_xml.filter(|s| idx + 1 == total_pending && !s.trim().is_empty());
        let layout = req.codex_output(result_id, &pending.client_name);
        let (mut sanitized, did_spill) = sanitize_mcp_tool_result_text_with_policy(
            &raw_out,
            &pending.client_name,
            spill_store,
            optimization,
            patch_args.as_deref(),
            layout,
            update.map_or(0, |text| 1 + text.len()),
        );
        if pending.listing_count != 0
            && optimization.code_mode_enhancements
            && sanitized.len() <= MAX_INLINE_MCP_TOOL_RESULT_WITH_SPILL_BYTES
            && !effective_is_error
            && let Some(shorter) =
                layout.and_then(|l| l.compact_listings(&raw_out, &sanitized, pending.listing_count))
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
            for (xml_id, xml_out, xml_err) in &extra_xml_results {
                let (clean_xml, xml_spilled) = sanitize_mcp_tool_result_text_with_policy(
                    xml_out,
                    "xml_tool",
                    spill_store,
                    optimization,
                    None,
                    None,
                    0,
                );
                total_results = total_results.saturating_add(1);
                if xml_spilled {
                    spilled_results = spilled_results.saturating_add(1);
                }
                content.push(McpContentItem::Text {
                    text: format!(
                        "<client_tool_result tool_call_id=\"{xml_id}\" is_error=\"{xml_err}\">\n{clean_xml}\n</client_tool_result>"
                    ),
                });
            }
            if let Some(td_xml) = update {
                content.push(McpContentItem::Text {
                    text: td_xml.to_owned(),
                });
            }
            if !followup_texts.is_empty() {
                let joined = followup_texts.join("\n\n");
                content.push(McpContentItem::Text {
                    text: format!("<user_followup_message>\n{joined}\n</user_followup_message>"),
                });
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
    reply: &McpToolCallReply,
    kind: LocalReplyKind,
    started_ms: u64,
) {
    let (route, status, error_kind) =
        crate::tool_calls::local_reply_classification(kind, reply.is_error);
    task_guard.record_local_tool_call(
        local_tool_start(route, wire_tool_name, wire_arguments),
        ToolCallOutcome::local(mcp_reply_text(reply), status, error_kind),
        started_ms,
    );
}

pub(super) const MAX_CONSECUTIVE_DISABLED_MCP_REJECTIONS: u8 = 3;

pub(super) const MAX_CONSECUTIVE_PREFLIGHT_MCP_REJECTIONS: u8 = 4;

pub(super) struct ForwardedMcpCall {
    pub(super) client_name: String,
    pub(super) listing_count: usize,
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
        listing_count,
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
        listing_count: if is_custom && is_orchestrator {
            listing_count
        } else {
            0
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
