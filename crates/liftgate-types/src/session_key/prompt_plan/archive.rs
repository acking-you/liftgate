use super::*;
use crate::session_key::CODEX_COMPACTION_SUMMARY_PREFIX;

/// Opening sentence of the user message that carries a Claude Code `/compact` summary.
const CLAUDE_COMPACTION_SUMMARY_PREFIX: &str =
    "This session is being continued from a previous conversation";

struct CompactedHistoryEntry {
    priority: u8,
    pub(super) keep: bool,
    is_compaction_summary: bool,
    reclaimed_full: bool,
    limits: PartRenderLimits,
    pub(super) text: String,
    /// The spill excerpts staged while this entry was rendered with the real sink.
    observations: std::ops::Range<usize>,
}

fn render_uncompacted_archival_slice(
    messages: &[CanonicalMessage],
    tool_nonce: &str,
    strip_billing: bool,
) -> String {
    let mut out = String::new();
    let mut ignored_blocks = Vec::new();
    let unlimited_archival = PartRenderLimits {
        max_text_bytes: usize::MAX,
        max_tool_call_bytes: usize::MAX,
        max_tool_result_bytes: usize::MAX,
        emit_images: false,
    };
    for msg in messages {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        let role_header = match msg.role {
            CanonicalRole::User => "### Prior User Turn\n",
            CanonicalRole::Assistant => "### Prior Assistant Turn\n",
        };
        out.push_str(role_header);
        render_parts_into(
            msg,
            tool_nonce,
            PartRenderMode {
                is_archival: true,
                strip_billing,
            },
            unlimited_archival,
            &mut out,
            &mut ignored_blocks,
            &mut NoopSpillSink,
        );
        if !out.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

fn render_single_archival_entry<S: TruncationSpillSink>(
    msg: &CanonicalMessage,
    tool_nonce: &str,
    limits: PartRenderLimits,
    strip_billing: bool,
    spill: &mut S,
) -> String {
    let mut entry_text = String::new();
    let role_header = match msg.role {
        CanonicalRole::User => "### Prior User Turn\n",
        CanonicalRole::Assistant => "### Prior Assistant Turn\n",
    };
    entry_text.push_str(role_header);
    let mut ignored_blocks = Vec::new();
    render_parts_into(
        msg,
        tool_nonce,
        PartRenderMode {
            is_archival: true,
            strip_billing,
        },
        limits,
        &mut entry_text,
        &mut ignored_blocks,
        spill,
    );
    if !entry_text.ends_with('\n') {
        entry_text.push('\n');
    }
    entry_text
}

pub(super) fn build_compacted_history_body<S: TruncationSpillSink>(
    history_slice: &[CanonicalMessage],
    tool_nonce: &str,
    budget: usize,
    strip_billing: bool,
    spill: &mut S,
) -> String {
    if history_slice.is_empty() || budget == 0 {
        return String::new();
    }

    let conversational_user_flags: Vec<bool> = history_slice
        .iter()
        .map(is_conversational_user_message)
        .collect();
    let first_conv_user_idx = conversational_user_flags.iter().position(|&flag| flag);
    let last_user_idx = conversational_user_flags
        .iter()
        .rposition(|&flag| flag)
        .unwrap_or(0);
    let recent_tail_start = history_slice
        .len()
        .saturating_sub(RECENT_TAIL_HISTORY_MESSAGES);

    let mut entries = Vec::with_capacity(history_slice.len());
    for (idx, msg) in history_slice.iter().enumerate() {
        let is_conv_user = conversational_user_flags.get(idx).copied().unwrap_or(false);
        let is_compaction_summary = is_compaction_summary_message(msg);
        let next_is_conv_user = conversational_user_flags
            .get(idx + 1)
            .copied()
            .unwrap_or(false);
        let is_assistant_summary = msg.role == CanonicalRole::Assistant
            && msg
                .parts
                .iter()
                .any(|p| matches!(p, CanonicalPart::Text(t) if !t.trim().is_empty()))
            && (!msg
                .parts
                .iter()
                .any(|p| matches!(p, CanonicalPart::ToolCall { .. }))
                || next_is_conv_user);

        let (priority, limits) = if is_compaction_summary {
            (
                3,
                PartRenderLimits {
                    max_text_bytes: 36_000,
                    max_tool_call_bytes: 600,
                    max_tool_result_bytes: 1_200,
                    emit_images: false,
                },
            )
        } else if idx == 0 || first_conv_user_idx == Some(idx) {
            (
                3,
                PartRenderLimits {
                    max_text_bytes: 26_000,
                    max_tool_call_bytes: 600,
                    max_tool_result_bytes: 1_200,
                    emit_images: false,
                },
            )
        } else if is_conv_user {
            let max_user_txt = if idx == last_user_idx { 24_000 } else { 14_000 };
            (
                3,
                PartRenderLimits {
                    max_text_bytes: max_user_txt,
                    max_tool_call_bytes: 600,
                    max_tool_result_bytes: 1_200,
                    emit_images: false,
                },
            )
        } else if idx >= history_slice.len().saturating_sub(4) && budget >= 48_000 {
            (
                2,
                PartRenderLimits {
                    max_text_bytes: 12_000,
                    max_tool_call_bytes: 24_000,
                    max_tool_result_bytes: 6_000,
                    emit_images: false,
                },
            )
        } else if idx >= recent_tail_start {
            (
                2,
                PartRenderLimits {
                    max_text_bytes: 4_000,
                    max_tool_call_bytes: 6_000,
                    max_tool_result_bytes: 3_200,
                    emit_images: false,
                },
            )
        } else if is_assistant_summary {
            (
                2,
                PartRenderLimits {
                    max_text_bytes: 3_200,
                    max_tool_call_bytes: 400,
                    max_tool_result_bytes: 400,
                    emit_images: false,
                },
            )
        } else if idx > last_user_idx {
            (
                1,
                PartRenderLimits {
                    max_text_bytes: 900,
                    max_tool_call_bytes: 360,
                    max_tool_result_bytes: 440,
                    emit_images: false,
                },
            )
        } else {
            (
                0,
                PartRenderLimits {
                    max_text_bytes: 600,
                    max_tool_call_bytes: 320,
                    max_tool_result_bytes: 380,
                    emit_images: false,
                },
            )
        };

        // Phase 1 sizes entries with `NoopSpillSink` so entries dropped in the priority loop
        // do not create individual spill files before being grouped into an omitted run.
        let entry_text = render_single_archival_entry(
            msg,
            tool_nonce,
            limits,
            strip_billing,
            &mut NoopSpillSink,
        );

        entries.push(CompactedHistoryEntry {
            priority,
            keep: true,
            is_compaction_summary,
            reclaimed_full: false,
            limits,
            text: entry_text,
            observations: 0..0,
        });
    }

    let mut current_bytes: usize = entries.iter().map(|e| e.text.len()).sum();
    let omission_marker_reserve = 512usize;
    let target_bytes = budget.saturating_sub(omission_marker_reserve);

    // Drop lowest-priority older entries first (`0` -> `1` -> `2` outside immediate tail -> middle `3`)
    for drop_prio in 0..=2u8 {
        if current_bytes <= target_bytes {
            break;
        }
        let protect_tail_from = history_slice.len().saturating_sub(6);
        for (idx, entry) in entries.iter_mut().enumerate() {
            if current_bytes <= target_bytes {
                break;
            }
            if !entry.keep || entry.priority != drop_prio {
                continue;
            }
            if drop_prio == 2 && idx >= protect_tail_from {
                continue;
            }
            entry.keep = false;
            current_bytes = current_bytes.saturating_sub(entry.text.len());
        }
    }

    // Reclaim any remaining archival budget slack for kept recent turns (newest first) before
    // spilling so we do not leave tens of KB unused while truncating recent tail messages.
    if current_bytes < target_bytes {
        let full_archival_limits = PartRenderLimits {
            max_text_bytes: usize::MAX,
            max_tool_call_bytes: usize::MAX,
            max_tool_result_bytes: usize::MAX,
            emit_images: false,
        };
        for (idx, entry) in entries.iter_mut().enumerate().rev() {
            if current_bytes >= target_bytes {
                break;
            }
            if !entry.keep {
                continue;
            }
            let Some(msg) = history_slice.get(idx) else {
                continue;
            };
            let expanded = render_single_archival_entry(
                msg,
                tool_nonce,
                full_archival_limits,
                strip_billing,
                &mut NoopSpillSink,
            );
            let old_len = entry.text.len();
            if expanded.len() <= old_len {
                continue;
            }
            let extra = expanded.len().saturating_sub(old_len);
            if current_bytes.saturating_add(extra) <= target_bytes {
                entry.limits = full_archival_limits;
                entry.text = expanded;
                entry.reclaimed_full = true;
                current_bytes = current_bytes.saturating_add(extra);
            }
        }
    }

    // Phase 2: Re-render kept entries with `spill` active so every truncated kept item saves
    // its full lossless content to disk and embeds the local file path.
    let checkpoint = spill.observation_checkpoint();
    for (idx, entry) in entries.iter_mut().enumerate() {
        if !entry.keep || entry.reclaimed_full {
            continue;
        }
        if let Some(msg) = history_slice.get(idx) {
            let old_len = entry.text.len();
            let staged = spill.observation_checkpoint();
            entry.text =
                render_single_archival_entry(msg, tool_nonce, entry.limits, strip_billing, spill);
            entry.observations = staged..spill.observation_checkpoint();
            current_bytes = current_bytes
                .saturating_sub(old_len)
                .saturating_add(entry.text.len());
        }
    }

    // Extreme fallback: if dozens of large user pastes still exceed `target_bytes`, shrink older
    // `priority == 3` entries between `0` and `last_user_idx` before ever dropping any.
    let mut clipped = Vec::new();
    if current_bytes > target_bytes {
        for (idx, entry) in entries.iter_mut().enumerate() {
            if current_bytes <= target_bytes {
                break;
            }
            let is_protected_head = idx == 0
                || first_conv_user_idx == Some(idx)
                || idx == last_user_idx
                || entry.is_compaction_summary;
            if !entry.keep || is_protected_head {
                continue;
            }
            if entry.text.len() > 2_400 {
                // Clipping the whole turn no longer keeps its own per-result excerpts.
                clipped.push(entry.observations.clone());
                let old_len = entry.text.len();
                let pre_spilled = history_slice.get(idx).and_then(|msg| {
                    let full_turn = render_uncompacted_archival_slice(
                        std::slice::from_ref(msg),
                        tool_nonce,
                        strip_billing,
                    );
                    spill.spill_truncated_content("archival turn", &full_turn)
                });
                entry.text = truncate_middle_utf8_bytes_pre_spilled(
                    &entry.text,
                    2_400,
                    13,
                    20,
                    pre_spilled.as_deref(),
                );
                if !entry.text.ends_with('\n') {
                    entry.text.push('\n');
                }
                current_bytes = current_bytes
                    .saturating_sub(old_len)
                    .saturating_add(entry.text.len());
            }
        }
    }

    // Latest first, so earlier ranges still name the same staged excerpts.
    for staged in clipped.into_iter().rev() {
        spill.discard_observations(staged);
    }

    let mut assembled = String::with_capacity(current_bytes.min(budget) + 128);
    let mut omitted_start: Option<usize> = None;
    for (idx, entry) in entries.iter().enumerate() {
        if !entry.keep {
            if omitted_start.is_none() {
                omitted_start = Some(idx);
            }
            continue;
        }
        if let Some(run_start) = omitted_start.take() {
            let omitted_run = idx.saturating_sub(run_start);
            if !assembled.is_empty() && !assembled.ends_with('\n') {
                assembled.push('\n');
            }
            append_omitted_archival_run_notice(
                &mut assembled,
                history_slice.get(run_start..idx).unwrap_or(&[]),
                omitted_run,
                tool_nonce,
                strip_billing,
                spill,
            );
        }
        assembled.push_str(&entry.text);
    }
    if let Some(run_start) = omitted_start.take() {
        let omitted_run = entries.len().saturating_sub(run_start);
        append_omitted_archival_run_notice(
            &mut assembled,
            history_slice.get(run_start..).unwrap_or(&[]),
            omitted_run,
            tool_nonce,
            strip_billing,
            spill,
        );
    }

    if assembled.len() > budget {
        spill.discard_observations_since(checkpoint);
        let full_history =
            render_uncompacted_archival_slice(history_slice, tool_nonce, strip_billing);
        let spilled_hist =
            spill.spill_truncated_content("archival conversation history", &full_history);
        // Favor the tail (70%) so `last_user_idx` and the newest turns stay completely intact.
        truncate_middle_utf8_bytes_pre_spilled(&assembled, budget, 3, 10, spilled_hist.as_deref())
    } else {
        assembled
    }
}

fn append_omitted_archival_run_notice<S: TruncationSpillSink>(
    assembled: &mut String,
    omitted_slice: &[CanonicalMessage],
    omitted_run: usize,
    tool_nonce: &str,
    strip_billing: bool,
    spill: &mut S,
) {
    let full_turns = render_uncompacted_archival_slice(omitted_slice, tool_nonce, strip_billing);
    if let Some(path) = spill.spill_truncated_content("omitted archival turns", &full_turns) {
        assembled.push_str(&format!(
            "[... omitted {omitted_run} earlier archival turns to fit context window; full uncompacted turns saved locally at `{path}` ...]\n"
        ));
    } else {
        assembled.push_str(&format!(
            "[... omitted {omitted_run} earlier archival turns to fit context window ...]\n"
        ));
    }
}

fn is_compaction_summary_message(msg: &CanonicalMessage) -> bool {
    msg.role == CanonicalRole::User
        && msg.parts.iter().any(|p| {
            matches!(
                p,
                CanonicalPart::Text(t)
                    if t.contains(CLAUDE_COMPACTION_SUMMARY_PREFIX)
                        || t.contains(CODEX_COMPACTION_SUMMARY_PREFIX)
            )
        })
}

pub(crate) fn is_conversational_user_message(msg: &CanonicalMessage) -> bool {
    if msg.role != CanonicalRole::User {
        return false;
    }
    for part in &msg.parts {
        match part {
            CanonicalPart::ImageBase64 { .. } => return true,
            CanonicalPart::Text(txt) => {
                let cleaned = strip_unstable_harness_noise(txt);
                let trimmed = cleaned.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if (trimmed.starts_with("<developer_instructions>")
                    && trimmed.ends_with("</developer_instructions>"))
                    || (trimmed.starts_with("<environment_context>")
                        && trimmed.ends_with("</environment_context>"))
                    || (trimmed.starts_with("<system-reminder>")
                        && trimmed.ends_with("</system-reminder>"))
                {
                    continue;
                }
                return true;
            }
            CanonicalPart::Reasoning(_)
            | CanonicalPart::SignedThinking { .. }
            | CanonicalPart::RedactedThinking { .. }
            | CanonicalPart::ToolCall { .. }
            | CanonicalPart::ToolResult { .. } => {}
        }
    }
    false
}

fn is_patch_tool_name(name: &str) -> bool {
    let trimmed = name.trim();
    trimmed.eq_ignore_ascii_case("apply_patch") || trimmed.eq_ignore_ascii_case("patch")
}

fn summarize_archival_apply_patch(patch_text: &str) -> String {
    let mut files: Vec<String> = Vec::new();
    let mut hunks = 0usize;
    let mut added = 0usize;
    let mut removed = 0usize;
    for line in patch_text.lines() {
        if let Some(p) = line.strip_prefix("*** Add File: ") {
            files.push(format!("Add {}", p.trim()));
        } else if let Some(p) = line.strip_prefix("*** Update File: ") {
            files.push(format!("Update {}", p.trim()));
        } else if let Some(p) = line.strip_prefix("*** Delete File: ") {
            files.push(format!("Delete {}", p.trim()));
        } else if line.trim_end() == "@@" || line.starts_with("@@ ") {
            hunks += 1;
        } else if line.starts_with('+') && !line.starts_with("+++") {
            added += 1;
        } else if line.starts_with('-') && !line.starts_with("---") {
            removed += 1;
        }
    }
    if files.is_empty() {
        return format!("V4A patch ({} bytes)", patch_text.len());
    }
    let shown: Vec<&str> = files.iter().take(8).map(String::as_str).collect();
    let more = files.len().saturating_sub(shown.len());
    let files_label = if more > 0 {
        format!("{} (+{more} more)", shown.join(", "))
    } else {
        shown.join(", ")
    };
    format!("V4A patch [{files_label}; {hunks} hunk(s), +{added}/-{removed} lines]")
}

fn compact_archival_patch_failure_output(trimmed_output: &str) -> Option<String> {
    let rest = trimmed_output.strip_prefix("apply_patch verification failed:")?;
    let first_line = rest.lines().next().unwrap_or_default().trim();
    let expected_lines = rest.lines().skip(1).count();
    Some(format!(
        "apply_patch verification failed: {first_line} ({expected_lines} mismatched hunk line(s) omitted in archive)"
    ))
}

pub(super) fn estimate_raw_prompt_bytes(
    history_slice: &[CanonicalMessage],
    active_slice: &[CanonicalMessage],
) -> usize {
    let mut total: usize = if history_slice.is_empty() { 0 } else { 256 };
    for (in_history, slice) in [(true, history_slice), (false, active_slice)] {
        for msg in slice {
            total = total.saturating_add(32);
            for part in &msg.parts {
                let part_len = match part {
                    CanonicalPart::Text(t) => t.len(),
                    CanonicalPart::ToolCall {
                        call_id,
                        name,
                        arguments,
                        ..
                    } => {
                        let arg_len = if in_history && is_patch_tool_name(name) {
                            200
                        } else {
                            arguments.len()
                        };
                        call_id.len() + name.len() + arg_len + 96
                    }
                    CanonicalPart::ToolResult {
                        call_id, output, ..
                    } => {
                        let out_len = if in_history
                            && output
                                .trim_start()
                                .starts_with("apply_patch verification failed:")
                        {
                            180
                        } else {
                            output.len()
                        };
                        call_id.len() + out_len + 80
                    }
                    CanonicalPart::ImageBase64 { media_type, .. } => media_type.len() + 48,
                    CanonicalPart::Reasoning(_)
                    | CanonicalPart::SignedThinking { .. }
                    | CanonicalPart::RedactedThinking { .. } => 0,
                };
                total = total.saturating_add(part_len);
            }
        }
    }
    total
}

pub(in super::super) fn total_text_block_bytes(blocks: &[AcpPromptBlock]) -> usize {
    blocks
        .iter()
        .map(|b| match b {
            AcpPromptBlock::Text { text } => text.len(),
            AcpPromptBlock::Image { .. } => 0,
        })
        .sum()
}

pub(super) fn render_parts_into<S: TruncationSpillSink>(
    msg: &CanonicalMessage,
    tool_nonce: &str,
    mode: PartRenderMode,
    limits: PartRenderLimits,
    text_acc: &mut String,
    blocks: &mut Vec<AcpPromptBlock>,
    spill: &mut S,
) {
    for part in &msg.parts {
        match part {
            CanonicalPart::Text(text) => {
                let cleaned = maybe_strip_billing(text, mode.strip_billing);
                if !cleaned.trim().is_empty() {
                    if !text_acc.is_empty() && !text_acc.ends_with('\n') {
                        text_acc.push('\n');
                    }
                    if cleaned.len() > limits.max_text_bytes {
                        let compacted = truncate_middle_utf8_bytes_with_spill(
                            &cleaned,
                            limits.max_text_bytes,
                            13,
                            20,
                            "archival message text",
                            spill,
                        );
                        text_acc.push_str(&compacted);
                    } else {
                        text_acc.push_str(&cleaned);
                    }
                }
            }
            CanonicalPart::ImageBase64 { media_type, data } => {
                if limits.emit_images {
                    if !text_acc.is_empty() {
                        blocks.push(AcpPromptBlock::Text {
                            text: std::mem::take(text_acc),
                        });
                    }
                    blocks.push(AcpPromptBlock::Image {
                        data: data.clone(),
                        mime_type: media_type.clone(),
                    });
                } else {
                    if !text_acc.is_empty() && !text_acc.ends_with('\n') {
                        text_acc.push('\n');
                    }
                    text_acc.push_str(&format!("[Prior Image media_type={media_type}]\n"));
                }
            }
            CanonicalPart::Reasoning(_)
            | CanonicalPart::SignedThinking { .. }
            | CanonicalPart::RedactedThinking { .. } => {}
            CanonicalPart::ToolCall {
                call_id,
                name,
                arguments,
                is_custom,
            } => {
                if !text_acc.is_empty() && !text_acc.ends_with('\n') {
                    text_acc.push('\n');
                }
                if mode.is_archival {
                    // Render historical tool invocations without live `<agy_tool_call_...>` XML tags
                    // so multi-turn cold replays never prime the model to continue generating fake
                    // tool results after its own closing `</agy_tool_call_...>` tag.
                    let trimmed_args = arguments.trim();
                    let arg_summary = if is_patch_tool_name(name) {
                        summarize_archival_apply_patch(trimmed_args)
                    } else if trimmed_args.len() > limits.max_tool_call_bytes {
                        truncate_middle_utf8_bytes_with_spill(
                            trimmed_args,
                            limits.max_tool_call_bytes,
                            13,
                            20,
                            "archival tool call arguments",
                            spill,
                        )
                    } else {
                        trimmed_args.to_owned()
                    };
                    text_acc.push_str(&format!(
                        "[Completed Tool Invocation id={call_id} name={name}]: {arg_summary}\n"
                    ));
                } else {
                    let field_key = if *is_custom { "input" } else { "arguments" };
                    let arg_repr = if *is_custom {
                        serde_json::to_string(arguments).unwrap_or_else(|_| "\"\"".to_owned())
                    } else {
                        arguments.clone()
                    };
                    text_acc.push_str(&format!(
                        "<agy_tool_call_{tool_nonce}>\n\
                         {{\"name\": {}, \"{field_key}\": {arg_repr}}}\n\
                         </agy_tool_call_{tool_nonce}>\n",
                        serde_json::to_string(name).unwrap_or_else(|_| "\"tool\"".to_owned())
                    ));
                }
            }
            CanonicalPart::ToolResult {
                call_id,
                output,
                is_error,
            } => {
                if !text_acc.is_empty() && !text_acc.ends_with('\n') {
                    text_acc.push('\n');
                }
                let cleaned_output = maybe_strip_billing(output, mode.strip_billing);
                let raw_trimmed = cleaned_output.trim();
                let scrubbed = scrub_terminal_control_noise(raw_trimmed);
                let trimmed_output = scrubbed.trim();
                let rendered_output = if mode.is_archival
                    && let Some(compact_err) = compact_archival_patch_failure_output(trimmed_output)
                {
                    compact_err
                } else if trimmed_output.len() > limits.max_tool_result_bytes {
                    let spilled =
                        spill.spill_truncated_content("archival tool output", raw_trimmed);
                    let truncated = truncate_middle_utf8_bytes_pre_spilled(
                        trimmed_output,
                        limits.max_tool_result_bytes,
                        13,
                        20,
                        spilled.as_deref(),
                    );
                    if spilled.is_some() {
                        spill.record_spilled_tool_result(call_id, &truncated);
                    }
                    truncated
                } else {
                    trimmed_output.to_owned()
                };
                text_acc.push_str(&format!(
                    "[Client Tool Result id={call_id} status={}]:\n{rendered_output}\n[End Client Tool Result]\n",
                    if *is_error { "error" } else { "ok" },
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Spills everything and stages the call id of every excerpt it is told about.
    #[derive(Default)]
    struct Staging(Vec<String>);

    impl TruncationSpillSink for Staging {
        fn spill_truncated_content(&mut self, kind_label: &str, _: &str) -> Option<String> {
            Some(format!("/spill/{kind_label}"))
        }

        fn record_spilled_tool_result(&mut self, call_id: &str, _: &str) {
            self.0.push(call_id.to_owned());
        }

        fn observation_checkpoint(&self) -> usize {
            self.0.len()
        }

        fn discard_observations(&mut self, staged: std::ops::Range<usize>) {
            let end = staged.end.min(self.0.len());
            self.0.drain(staged.start.min(end)..end);
        }
    }

    fn history() -> Vec<CanonicalMessage> {
        let user = |text: String| CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::Text(text)],
        };
        vec![
            user("Start.".to_owned()),
            user("pasted line\n".repeat(1_200)),
            CanonicalMessage {
                role: CanonicalRole::Assistant,
                parts: vec![CanonicalPart::ToolCall {
                    call_id: "call_a".to_owned(),
                    name: "read".to_owned(),
                    arguments: "{}".to_owned(),
                    is_custom: false,
                }],
            },
            CanonicalMessage {
                role: CanonicalRole::User,
                parts: vec![CanonicalPart::ToolResult {
                    call_id: "call_a".to_owned(),
                    output: "result line\n".repeat(450),
                    is_error: false,
                }],
            },
            user("What failed?".to_owned()),
        ]
    }

    #[test]
    fn clipping_one_entry_keeps_the_spill_excerpts_of_the_others() {
        let mut sink = Staging::default();
        build_compacted_history_body(&history(), "n", 10_000, false, &mut sink);
        assert_eq!(sink.0, ["call_a"], "only the pasted turn was clipped");

        let mut sink = Staging::default();
        build_compacted_history_body(&history(), "n", 4_000, false, &mut sink);
        assert!(
            sink.0.is_empty(),
            "the tool result's own turn was clipped too"
        );
    }
}
