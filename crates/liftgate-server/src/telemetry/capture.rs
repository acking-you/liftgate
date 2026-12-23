use super::*;

pub(super) fn build_and_persist_low_cache_capture(
    task_id: &str,
    recorded_at_unix_ms: u64,
    diag: &TurnCompletionDiagnostics<'_>,
    output_preview: &str,
    payload_dir: Option<&Path>,
) -> LowCacheRequestCapture {
    let clamped_delta_start = diag.delta_start_index.min(diag.messages.len());

    let mut combined_outbound = String::new();
    for (idx, block) in diag.outbound_acp_blocks.iter().enumerate() {
        if idx > 0 && !combined_outbound.ends_with('\n') {
            combined_outbound.push('\n');
        }
        match block {
            AcpPromptBlock::Text { text } => combined_outbound.push_str(text),
            AcpPromptBlock::Image { data, mime_type } => {
                use std::fmt::Write as _;
                let _ = write!(
                    &mut combined_outbound,
                    "[Image block: mime={mime_type}, base64_bytes={}]",
                    data.len()
                );
            }
        }
    }
    let outbound_acp_prompt_excerpt = truncate_head_tail_lines(
        &combined_outbound,
        MAX_INLINE_OUTBOUND_PROMPT_BYTES,
        "outbound ACP prompt",
    );

    let acp_system_append_excerpt = diag.acp_system_append.map(|sys| {
        truncate_head_tail_lines(
            sys,
            MAX_INLINE_SYSTEM_APPEND_BYTES,
            "ACP session systemPrompt.append",
        )
    });
    let tools_delta_xml_excerpt = diag.tools_delta_xml.map(|xml| {
        truncate_head_tail_lines(xml, MAX_INLINE_TOOLS_DELTA_BYTES, "client_tools_update XML")
    });

    let digest_start = diag
        .messages
        .len()
        .saturating_sub(MAX_INLINE_MESSAGE_DIGESTS);
    let mut message_digests = Vec::with_capacity(diag.messages.len().saturating_sub(digest_start));
    for (offset, msg) in diag
        .messages
        .get(digest_start..)
        .unwrap_or(&[])
        .iter()
        .enumerate()
    {
        let abs_idx = digest_start.saturating_add(offset);
        message_digests.push(summarize_message_inline(
            abs_idx,
            abs_idx >= clamped_delta_start,
            msg,
        ));
    }

    let mut payload_file_path: Option<String> = None;
    let mut full_payload_saved = false;
    if let Some(dir) = payload_dir {
        let full_payload = build_full_request_payload(
            task_id,
            recorded_at_unix_ms,
            diag,
            clamped_delta_start,
            output_preview,
            LOW_CACHE_PAYLOAD_BUDGET,
        );
        if let Some(saved_path) = persist_full_payload_atomic(dir, task_id, &full_payload) {
            full_payload_saved = true;
            payload_file_path = Some(saved_path.to_string_lossy().into_owned());
        }
    }

    LowCacheRequestCapture {
        client_tool_names: diag.client_tools.iter().map(|t| t.name.clone()).collect(),
        enable_native_web_search: diag.web_cfg.enable_native_web_search,
        force_native_web_search: diag.web_cfg.force_native_web_search,
        enable_native_web_fetch: diag.web_cfg.enable_native_web_fetch,
        force_native_web_fetch: diag.web_cfg.force_native_web_fetch,
        acp_system_append_excerpt,
        tools_delta_xml_excerpt,
        outbound_acp_prompt_excerpt,
        output_preview: output_preview.to_owned(),
        message_digests,
        full_payload_saved,
        payload_file_path,
    }
}

fn summarize_message_inline(
    index: usize,
    in_delta: bool,
    msg: &CanonicalMessage,
) -> CapturedMessageSummary {
    let role = match msg.role {
        CanonicalRole::User => "user".to_owned(),
        CanonicalRole::Assistant => "assistant".to_owned(),
    };
    let mut part_kinds = Vec::with_capacity(msg.parts.len());
    let mut excerpt = String::new();
    for part in &msg.parts {
        match part {
            CanonicalPart::Text(t) => {
                if is_developer_instructions_text(t) {
                    part_kinds.push(format!("developer_instructions({}B)", t.len()));
                } else {
                    part_kinds.push(format!("text({}B)", t.len()));
                }
                append_preview_bounded(&mut excerpt, t.trim(), MAX_INLINE_MESSAGE_EXCERPT_CHARS);
            }
            CanonicalPart::Reasoning(r) => {
                part_kinds.push(format!("reasoning({}B)", r.len()));
            }
            CanonicalPart::SignedThinking { thinking, .. } => {
                part_kinds.push(format!("signed_thinking({}B)", thinking.len()));
            }
            CanonicalPart::RedactedThinking { data } => {
                part_kinds.push(format!("redacted_thinking({}B)", data.len()));
            }
            CanonicalPart::ImageBase64 {
                media_type, data, ..
            } => {
                part_kinds.push(format!("image:{media_type}({}B)", data.len()));
            }
            CanonicalPart::ToolCall {
                name, arguments, ..
            } => {
                part_kinds.push(format!("tool_call:{name}({}B)", arguments.len()));
                append_preview_bounded(
                    &mut excerpt,
                    &format!("[tool_call:{name}] {arguments}"),
                    MAX_INLINE_MESSAGE_EXCERPT_CHARS,
                );
            }
            CanonicalPart::ToolResult {
                call_id,
                output,
                is_error,
            } => {
                let tag = if *is_error {
                    "tool_error"
                } else {
                    "tool_result"
                };
                part_kinds.push(format!("{tag}:{call_id}({}B)", output.len()));
                append_preview_bounded(
                    &mut excerpt,
                    &format!("[{tag}:{call_id}] {output}"),
                    MAX_INLINE_MESSAGE_EXCERPT_CHARS,
                );
            }
        }
    }
    CapturedMessageSummary {
        index,
        role,
        in_delta,
        total_bytes: message_content_bytes(msg),
        part_kinds,
        excerpt,
    }
}

pub(super) fn bound_part_string(
    raw: &str,
    budget_remaining: &mut usize,
    per_part: usize,
    truncated: &mut bool,
) -> String {
    let cap = (*budget_remaining).min(per_part);
    if cap == 0 {
        if !raw.is_empty() {
            *truncated = true;
        }
        return "[...omitted: diagnostic payload exceeded its safety cap...]".to_owned();
    }
    if raw.len() <= cap {
        *budget_remaining = budget_remaining.saturating_sub(raw.len());
        raw.to_owned()
    } else {
        *truncated = true;
        let bounded = truncate_head_tail_lines(raw, cap, "diagnostic payload part");
        *budget_remaining = budget_remaining.saturating_sub(bounded.len());
        bounded
    }
}

/// Keeps a raster image's base64 payload while it fits the per-image and remaining image budgets.
fn bound_image_data(
    media_type: &str,
    data: &str,
    budget_remaining: &mut usize,
    per_image: usize,
) -> Option<String> {
    let kept = crate::tool_calls::previewable_image_data(
        media_type,
        data,
        per_image.min(*budget_remaining),
    )?;
    *budget_remaining = budget_remaining.saturating_sub(kept.len());
    Some(kept)
}

pub(super) fn build_full_request_payload(
    task_id: &str,
    recorded_at_unix_ms: u64,
    diag: &TurnCompletionDiagnostics<'_>,
    clamped_delta_start: usize,
    output_preview: &str,
    limits: PayloadBudget,
) -> LowCacheFullRequestPayload {
    let mut budget = limits.total;
    let per_part = limits.per_part;
    let mut image_budget = limits.images_total;
    let mut truncated = false;

    let acp_system_append = diag
        .acp_system_append
        .map(|s| bound_part_string(s, &mut budget, per_part, &mut truncated));
    let tools_delta_xml = diag
        .tools_delta_xml
        .map(|s| bound_part_string(s, &mut budget, per_part, &mut truncated));

    let mut outbound_acp_prompt_blocks = Vec::with_capacity(diag.outbound_acp_blocks.len());
    for block in diag.outbound_acp_blocks {
        match block {
            AcpPromptBlock::Text { text } => {
                let bytes = text.len();
                let saved = bound_part_string(text, &mut budget, per_part, &mut truncated);
                outbound_acp_prompt_blocks
                    .push(CapturedAcpPromptBlock::Text { bytes, text: saved });
            }
            AcpPromptBlock::Image { data, mime_type } => {
                outbound_acp_prompt_blocks.push(CapturedAcpPromptBlock::Image {
                    mime_type: mime_type.clone(),
                    base64_bytes: data.len(),
                    data: bound_image_data(mime_type, data, &mut image_budget, limits.per_image),
                });
            }
        }
    }

    // Prioritize leading developer/repo instruction blocks (`0..2`) AND the newest delta/tail
    // messages (`len - 1` down to `2`) before older archival turns so >2 MiB sessions always
    // preserve the exact active turn context instead of exhausting the cap on old history.
    let total_msgs = diag.messages.len();
    let mut priority_indices = Vec::with_capacity(total_msgs);
    let pinned_head = total_msgs.min(2);
    for idx in 0..pinned_head {
        priority_indices.push(idx);
    }
    for idx in (pinned_head..total_msgs).rev() {
        priority_indices.push(idx);
    }

    let mut messages = Vec::with_capacity(total_msgs);
    for index in priority_indices {
        let Some(msg) = diag.messages.get(index) else {
            continue;
        };
        let role = match msg.role {
            CanonicalRole::User => "user".to_owned(),
            CanonicalRole::Assistant => "assistant".to_owned(),
        };
        let mut parts = Vec::with_capacity(msg.parts.len());
        for part in &msg.parts {
            match part {
                CanonicalPart::Text(t) => {
                    let bytes = t.len();
                    let text = bound_part_string(t, &mut budget, per_part, &mut truncated);
                    parts.push(CapturedFullPart::Text {
                        is_developer_instructions: false,
                        bytes,
                        text,
                    });
                }
                CanonicalPart::Reasoning(r) => {
                    let bytes = r.len();
                    let text = bound_part_string(r, &mut budget, per_part, &mut truncated);
                    parts.push(CapturedFullPart::Reasoning { bytes, text });
                }
                CanonicalPart::SignedThinking { thinking, .. } => {
                    let bytes = thinking.len();
                    let text = bound_part_string(thinking, &mut budget, per_part, &mut truncated);
                    parts.push(CapturedFullPart::Reasoning { bytes, text });
                }
                CanonicalPart::RedactedThinking { data } => {
                    let bytes = data.len();
                    parts.push(CapturedFullPart::Reasoning {
                        bytes,
                        text: "[redacted_thinking]".to_owned(),
                    });
                }
                CanonicalPart::ImageBase64 {
                    media_type,
                    data,
                    declared_media_type,
                    in_tool_result: _,
                } => {
                    parts.push(CapturedFullPart::Image {
                        media_type: media_type.clone(),
                        declared_media_type: declared_media_type.clone(),
                        base64_bytes: data.len(),
                        data: bound_image_data(
                            media_type,
                            data,
                            &mut image_budget,
                            limits.per_image,
                        ),
                    });
                }
                CanonicalPart::ToolCall {
                    call_id,
                    name,
                    arguments,
                    is_custom,
                } => {
                    let bytes = arguments.len();
                    let saved_args =
                        bound_part_string(arguments, &mut budget, per_part, &mut truncated);
                    parts.push(CapturedFullPart::ToolCall {
                        call_id: call_id.clone(),
                        name: name.clone(),
                        is_custom: *is_custom,
                        bytes,
                        arguments: saved_args,
                    });
                }
                CanonicalPart::ToolResult {
                    call_id,
                    output,
                    is_error,
                } => {
                    let bytes = output.len();
                    let saved_out =
                        bound_part_string(output, &mut budget, per_part, &mut truncated);
                    parts.push(CapturedFullPart::ToolResult {
                        call_id: call_id.clone(),
                        is_error: *is_error,
                        bytes,
                        output: saved_out,
                    });
                }
            }
        }
        messages.push(CapturedFullMessage {
            index,
            role,
            in_delta: index >= clamped_delta_start,
            total_bytes: message_content_bytes(msg),
            parts,
        });
    }
    messages.sort_by_key(|m| m.index);
    // Only protocol slots identify system instructions. User text may quote
    // the very same tags and must stay out of the prompt comparison.
    for slot in diag.developer_slots {
        if let Some(CapturedFullPart::Text {
            is_developer_instructions,
            ..
        }) = messages
            .get_mut(slot.msg_index)
            .and_then(|message| message.parts.get_mut(slot.part_index))
        {
            *is_developer_instructions = true;
        }
    }

    let mut client_tools = Vec::with_capacity(diag.client_tools.len());
    for tool in diag.client_tools {
        let (kind, raw_schema) = match &tool.kind {
            CanonicalToolKind::Function { parameters_json } => {
                ("function".to_owned(), Some(parameters_json.as_str()))
            }
            CanonicalToolKind::Custom { format_json } => {
                ("custom".to_owned(), format_json.as_deref())
            }
        };
        let description = tool
            .description
            .as_deref()
            .map(|d| bound_part_string(d, &mut budget, per_part, &mut truncated));
        let schema_or_format =
            raw_schema.map(|s| bound_part_string(s, &mut budget, per_part, &mut truncated));
        client_tools.push(CapturedToolSpec {
            name: tool.name.clone(),
            kind,
            schema_bytes: tool.estimated_heap_bytes(),
            description,
            schema_or_format,
        });
    }

    LowCacheFullRequestPayload {
        task_id: task_id.to_owned(),
        recorded_at_unix_ms,
        acp_system_append,
        tools_delta_xml,
        outbound_acp_prompt_blocks,
        messages,
        client_tools,
        assistant_output_preview: output_preview.to_owned(),
        payload_truncated: truncated,
    }
}

fn sanitize_task_id_filename(task_id: &str) -> Option<String> {
    let mut safe = String::with_capacity(task_id.len().min(96) + 5);
    for ch in task_id.chars().take(96) {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            safe.push(ch);
        }
    }
    if safe.is_empty() {
        return None;
    }
    safe.push_str(".json");
    Some(safe)
}

fn persist_full_payload_atomic(
    payload_dir: &Path,
    task_id: &str,
    payload: &LowCacheFullRequestPayload,
) -> Option<PathBuf> {
    let file_name = sanitize_task_id_filename(task_id)?;
    let target_path = payload_dir.join(file_name);
    let mut json_bytes = serde_json::to_vec_pretty(payload).ok()?;
    json_bytes.push(b'\n');
    if let Err(err) = write_bytes_atomic_private(&target_path, &json_bytes) {
        tracing::warn!(
            path = %target_path.display(),
            error = ?err,
            "failed to persist full low-cache request payload"
        );
        return None;
    }
    Some(target_path)
}

pub(super) fn load_full_payload_for_record(
    record: &LowCacheHitRecord,
    payload_dir: Option<&Path>,
) -> Option<LowCacheFullRequestPayload> {
    let dir = payload_dir?;
    let file_name = sanitize_task_id_filename(&record.task_id)?;
    let target = dir.join(file_name);
    let bytes = fs::read(&target).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub(super) fn remove_payload_files(payload_dir: Option<&Path>, records: &[Arc<LowCacheHitRecord>]) {
    let Some(dir) = payload_dir else {
        return;
    };
    for rec in records {
        if let Some(file_name) = sanitize_task_id_filename(&rec.task_id) {
            let _ = fs::remove_file(dir.join(file_name));
        }
    }
}

pub(super) fn clear_payload_directory(payload_dir: Option<&Path>) {
    let Some(dir) = payload_dir else {
        return;
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("json") {
            let _ = fs::remove_file(path);
        }
    }
}

pub(super) fn prune_orphan_payload_files(
    payload_dir: Option<&Path>,
    retained_records: &VecDeque<Arc<LowCacheHitRecord>>,
) {
    let Some(dir) = payload_dir else {
        return;
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let live_files: std::collections::HashSet<String> = retained_records
        .iter()
        .filter_map(|r| sanitize_task_id_filename(&r.task_id))
        .collect();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("json") {
            let keep = path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|name| live_files.contains(name));
            if !keep {
                let _ = fs::remove_file(path);
            }
        }
    }
}
