use super::*;

pub(super) fn stamp_ttft_if_first(task: &mut TaskSnapshot, now_ms: u64) -> bool {
    if task.ttft_ms.is_none() {
        task.ttft_ms = Some(now_ms.saturating_sub(task.started_at_unix_ms));
        true
    } else {
        false
    }
}

pub(super) fn is_compound_orchestrator_or_shell_tool(tool_name: &str) -> bool {
    let trimmed = tool_name.trim();
    trimmed.eq_ignore_ascii_case("exec")
        || trimmed.eq_ignore_ascii_case("execute")
        || trimmed.eq_ignore_ascii_case("eval")
        || trimmed.eq_ignore_ascii_case("repl")
        || trimmed.eq_ignore_ascii_case("bash")
        || trimmed.eq_ignore_ascii_case("powershell")
        || trimmed.eq_ignore_ascii_case("exec_command")
        || trimmed.eq_ignore_ascii_case("shell")
        || trimmed == "__codex_local_shell"
}

pub(super) fn extract_v4a_patch_file_count(tool_name: &str, arguments: &str) -> Option<usize> {
    let trimmed_name = tool_name.trim();
    let is_apply_patch = trimmed_name.eq_ignore_ascii_case("apply_patch");
    let is_patch = trimmed_name.eq_ignore_ascii_case("patch");
    if !is_apply_patch && !is_patch {
        return None;
    }
    let extracted_json_patch = serde_json::from_str::<serde_json::Value>(arguments)
        .ok()
        .and_then(|val| {
            val.get("patch")
                .or_else(|| val.get("patchText"))
                .or_else(|| val.get("input"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        });
    let patch_text = extracted_json_patch.as_deref().unwrap_or(arguments);
    let headers = patch_text
        .lines()
        .filter(|line| {
            let l = line.trim_start();
            l.starts_with("*** Add File:")
                || l.starts_with("*** Update File:")
                || l.starts_with("*** Delete File:")
        })
        .count();
    if is_apply_patch {
        Some(headers.max(usize::from(!patch_text.trim().is_empty())))
    } else {
        (headers > 0).then_some(headers)
    }
}

/// Harness profile reported until a turn identifies its harness.
pub const GENERIC_HARNESS_PROFILE: &str = "generic";

/// Reasoning and output text accumulated for full-context capture.
#[derive(Debug, Default)]
pub(super) struct TurnTextCapture {
    pub(super) reasoning: String,
    pub(super) output: String,
    pub(super) reasoning_truncated: bool,
    pub(super) output_truncated: bool,
    pub(super) tool_result_rewrites: Vec<PendingToolResultRewrite>,
    pub(super) rewrite_keys: std::collections::HashSet<String>,
    pub(super) tool_result_rewrite_bytes: usize,
    pub(super) forwarded_tools: Vec<CapturedForwardedTool>,
    pub(super) injected_system: Vec<CapturedInjectedBlock>,
    pub(super) provider_host_prompt: Option<ProviderHostPromptTrace>,
    pub(super) structure_truncated: bool,
}

/// A client tool result the gateway changed before handing it back to the model.
#[derive(Debug)]
pub(super) struct PendingToolResultRewrite {
    pub(super) call_id: String,
    pub(super) nonce_suffix: String,
    pub(super) tool_name: String,
    pub(super) original_bytes: usize,
    pub(super) rewritten_bytes: usize,
    /// Head/tail bounded to [`CONTEXT_REWRITE_BUDGET`]`.per_part`.
    pub(super) original: String,
    pub(super) rewritten: String,
    pub(super) spilled: bool,
    pub(super) truncated: bool,
}

/// Names the origin of a gateway-injected system block from its leading tag.
pub(super) fn classify_injected_block(text: &str) -> InjectedBlockKind {
    let head = text.trim_start();
    if head.starts_with("<web_tools>") {
        InjectedBlockKind::WebTools
    } else if head.starts_with("<caller_tool_aliases>") {
        InjectedBlockKind::ToolAliases
    } else if matches!(
        text,
        crate::mcp_bridge::LOOPBACK_MCP_INSTRUCTIONS
            | crate::mcp_bridge::AGY_MCP_INSTRUCTIONS
            | crate::mcp_bridge::GROK_MCP_INSTRUCTIONS
            | crate::mcp_bridge::CODEBUDDY_MCP_INSTRUCTIONS
    ) {
        InjectedBlockKind::McpServerInstructions
    } else {
        InjectedBlockKind::BridgeRules
    }
}

/// Converts a described `lg` catalog into captured upstream tool definitions, keeping `tools/list` order.
#[must_use]
pub fn forwarded_tools_from_description(
    desc: &liftgate_tool_virtualizer::CatalogDescription,
) -> Vec<CapturedForwardedTool> {
    desc.wire_tools
        .iter()
        .map(|wire| {
            let mut serves: Vec<String> = desc
                .tools
                .iter()
                .filter(|t| t.wire_name.as_deref() == Some(wire.wire_name.as_str()))
                .map(|t| t.client_name.clone())
                .collect();
            for folded in &wire.folded_actions {
                if !serves.contains(folded) {
                    serves.push(folded.clone());
                }
            }
            CapturedForwardedTool {
                name: wire.wire_name.clone(),
                role: wire.role,
                kind: ForwardedToolKind::Function,
                description: wire.description.clone(),
                input_schema: wire.input_schema.clone(),
                bytes: wire.bytes,
                serves,
            }
        })
        .collect()
}

pub(super) fn bound_rewrite_text(
    raw: &str,
    used_bytes: &mut usize,
    truncated: &mut bool,
) -> String {
    let remaining = CONTEXT_REWRITE_BUDGET.total.saturating_sub(*used_bytes);
    let cap = remaining.min(CONTEXT_REWRITE_BUDGET.per_part);
    if cap == 0 {
        if !raw.is_empty() {
            *truncated = true;
        }
        return "[...omitted: diagnostic payload exceeded its safety cap...]".to_owned();
    }
    if raw.len() <= cap {
        *used_bytes = used_bytes.saturating_add(raw.len());
        return raw.to_owned();
    }
    *truncated = true;
    let bounded = truncate_head_tail_lines(raw, cap, "context rewrite");
    *used_bytes = used_bytes.saturating_add(bounded.len());
    bounded
}

/// Finds the `(message, part, wire_call_id)` holding the tool result that answers `call_id`,
/// searching this turn's delta slice (`delta_start..`) before falling back to earlier messages.
fn locate_tool_result(
    messages: &[CanonicalMessage],
    delta_start: usize,
    call_id: &str,
    nonce_suffix: &str,
) -> Option<(usize, usize, String)> {
    let clamped = delta_start.min(messages.len());
    let search_range = |base: usize, slice: &[CanonicalMessage]| {
        slice.iter().enumerate().find_map(|(rel_idx, msg)| {
            msg.parts.iter().enumerate().find_map(|(part_idx, part)| {
                let CanonicalPart::ToolResult { call_id: id, .. } = part else {
                    return None;
                };
                let matched = id == call_id
                    || (!nonce_suffix.is_empty() && strip_call_prefix(id) == nonce_suffix);
                matched.then(|| (base.saturating_add(rel_idx), part_idx, id.clone()))
            })
        })
    };
    messages
        .get(clamped..)
        .and_then(|tail| search_range(clamped, tail))
        .or_else(|| {
            messages
                .get(..clamped)
                .and_then(|head| search_range(0, head))
        })
}

/// Lists every place the gateway changed the harness context of this turn, in message order:
/// distilled or dropped developer slots plus sanitized or spilled client tool results.
pub(super) fn collect_context_rewrites(
    diag: &TurnCompletionDiagnostics<'_>,
    tool_results: Vec<PendingToolResultRewrite>,
) -> (Vec<ContextRewrite>, bool) {
    let per_part = CONTEXT_REWRITE_BUDGET.per_part;
    let mut budget = CONTEXT_REWRITE_BUDGET.total;
    let mut truncated = false;
    let mut out = Vec::new();
    let delta_start = diag.clamped_delta_start();
    if let Some(harness) = diag.distill_harness {
        for rw in explain_developer_slot_rewrites(harness, diag.developer_slots, diag.messages) {
            let mut item_truncated = false;
            let original =
                bound_part_string(rw.original, &mut budget, per_part, &mut item_truncated);
            let rewritten = rw
                .rewritten
                .as_deref()
                .map(|text| bound_part_string(text, &mut budget, per_part, &mut item_truncated));
            truncated |= item_truncated;
            out.push(ContextRewrite {
                kind: if rewritten.is_some() {
                    ContextRewriteKind::PromptDistilled
                } else {
                    ContextRewriteKind::PromptDropped
                },
                message_index: Some(rw.msg_index),
                part_index: Some(rw.part_index),
                slot: Some(rw.slot.to_owned()),
                call_id: None,
                tool_name: None,
                original_bytes: rw.original.len(),
                rewritten_bytes: rw.rewritten.as_deref().map_or(0, str::len),
                original,
                rewritten,
                truncated: item_truncated,
            });
        }
    }
    for rw in tool_results {
        let mut item_truncated = rw.truncated;
        let coords = locate_tool_result(diag.messages, delta_start, &rw.call_id, &rw.nonce_suffix);
        let original = bound_part_string(&rw.original, &mut budget, per_part, &mut item_truncated);
        let rewritten =
            bound_part_string(&rw.rewritten, &mut budget, per_part, &mut item_truncated);
        truncated |= item_truncated;
        let (message_index, part_index, matched_call_id) = match coords {
            Some((msg_idx, part_idx, wire_id)) => (Some(msg_idx), Some(part_idx), wire_id),
            None => (None, None, rw.call_id),
        };
        out.push(ContextRewrite {
            kind: if rw.spilled {
                ContextRewriteKind::ToolResultSpilled
            } else {
                ContextRewriteKind::ToolResultSanitized
            },
            message_index,
            part_index,
            slot: None,
            call_id: Some(matched_call_id),
            tool_name: Some(rw.tool_name),
            original_bytes: rw.original_bytes,
            rewritten_bytes: rw.rewritten_bytes,
            original,
            rewritten: Some(rewritten),
            truncated: item_truncated,
        });
    }
    out.sort_by_key(|rw| {
        (
            rw.message_index.unwrap_or(usize::MAX),
            rw.part_index.unwrap_or(usize::MAX),
        )
    });
    (out, truncated)
}

/// Count the same protocol slots used by the comparison, before capture clipping.
/// Use the rewrite lengths rather than re-rendering or searching for tags in
/// ordinary conversation. Warm ACP requests carry only the new message range.
pub(super) fn account_prompt_slots(
    wire: &mut UpstreamWireSummary,
    diag: &TurnCompletionDiagnostics<'_>,
    rewrites: &[ContextRewrite],
) {
    let start = if wire.driver == liftgate_types::provider::ProviderDriverKind::AgyAcp {
        diag.clamped_delta_start()
    } else {
        0
    };
    wire.raw_system_bytes = liftgate_types::harness_prompt::system_slot_bytes(
        diag.messages,
        diag.developer_slots,
        start,
    );
    // A suspended MCP call resumes via a tool reply, not a message replay.
    if diag.routing_strategy == LowCacheRoutingStrategy::McpSuspendedContinuation {
        return;
    }
    let sent = rewrites
        .iter()
        .filter(|rw| rw.slot.is_some() && rw.message_index.is_some_and(|index| index >= start))
        .fold(wire.raw_system_bytes, |sum, rw| {
            sum.saturating_sub(rw.original_bytes)
                .saturating_add(rw.rewritten_bytes)
        });
    wire.forwarded_system_bytes = wire.forwarded_system_bytes.saturating_add(sent);
}

/// A completed turn's capture, waiting for its payload to be written off the async workers.
pub(super) struct PendingContextCapture {
    /// Write slot taken before the payload was materialized; released when the write finishes.
    pub(super) slot: OwnedSemaphorePermit,
    /// Taken when the turn completed ([`ContextCaptureStore::reserve`]).
    pub(super) ticket: CaptureTicket,
    pub(super) record: ContextCaptureRecord,
    pub(super) payload: FullContextPayload,
}

/// Appends as much of `delta` as fits in `cap` bytes; `true` when anything was dropped.
pub(super) fn push_bounded(buf: &mut String, delta: &str, cap: usize) -> bool {
    let room = cap.saturating_sub(buf.len());
    if delta.len() <= room {
        buf.push_str(delta);
        return false;
    }
    if let Some(prefix) = delta.get(..delta.floor_char_boundary(room)) {
        buf.push_str(prefix);
    }
    true
}

/// RAII tracker for an in-flight gateway turn.
pub struct ActiveTaskGuard {
    pub(crate) cache_miss: liftgate_types::telemetry::CacheMissDetails,
    // The task outlives a disconnected HTTP stream while its ACP turn drains.
    pub(crate) agy_turn: Option<liftgate_resource_budget::WorkerTurn>,
    pub(super) hub: Arc<TelemetryHub>,
    pub(super) task_id: String,
    /// Which attempt began the task (see `TelemetryInner::owned_task`).
    pub(super) owner: u64,
    pub(super) armed: bool,
    pub(super) tool_ctx: Mutex<ToolCallTaskContext>,
    pub(super) next_tool_step: AtomicU32,
    /// Provider credits this turn spent, in thousandths (CodeBuddy), recorded with its usage.
    pub(super) credits_milli: std::sync::atomic::AtomicU64,
    pub(super) text_capture: Option<Mutex<TurnTextCapture>>,
    pub(super) upstream_wire: Mutex<Option<UpstreamWireSummary>>,
}
