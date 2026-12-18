use super::*;
use liftgate_provider_activity::{Activity, Phase, Report, bounded, project_raw};
use liftgate_types::acp::AcpToolCall;

/// Reconciles `PromptTurnResult.usage` (which `agy acp` sums across all internal `search_web` /
/// retry sub-calls inside a single `session/prompt` RPC) with true single-window context occupancy
/// so Codex and Claude Code neither miss compaction on warm deltas nor prematurely auto-compact
/// when `cached_read_tokens` is multiplied across 5–7 internal sub-steps.
pub(super) fn reconcile_turn_context_usage(
    mut usage: AcpUsage,
    state: &TurnStreamState,
    initial_context_used: u64,
    outbound_prompt_bytes: usize,
) -> AcpUsage {
    if state.turn_peak_context_used > 0 {
        let authoritative_total = if state.tainted_session {
            state.peak_context_used
        } else {
            state.turn_peak_context_used
        };
        usage.output_tokens = usage.output_tokens.min(authoritative_total);
        usage.thought_tokens = usage.thought_tokens.min(usage.output_tokens);
        let target_input = authoritative_total.saturating_sub(usage.output_tokens);
        let reported_input = usage
            .input_tokens
            .saturating_add(usage.cached_read_tokens)
            .saturating_add(usage.cached_write_tokens);
        if reported_input < target_input {
            usage.input_tokens = usage
                .input_tokens
                .saturating_add(target_input - reported_input);
        } else if reported_input > target_input {
            let rep_u128 = u128::from(reported_input);
            let tgt_u128 = u128::from(target_input);
            let new_cached_read =
                u64::try_from((u128::from(usage.cached_read_tokens) * tgt_u128) / rep_u128)
                    .unwrap_or(0);
            let new_cached_write =
                u64::try_from((u128::from(usage.cached_write_tokens) * tgt_u128) / rep_u128)
                    .unwrap_or(0)
                    .min(target_input.saturating_sub(new_cached_read));
            usage.cached_read_tokens = new_cached_read;
            usage.cached_write_tokens = new_cached_write;
            usage.input_tokens = target_input
                .saturating_sub(new_cached_read)
                .saturating_sub(new_cached_write);
        }
        usage.total_tokens = target_input.saturating_add(usage.output_tokens);
        return usage;
    }

    let single_call_ceiling = initial_context_used
        .saturating_add(((outbound_prompt_bytes / 3) as u64).max(24_576))
        .saturating_add(24_576);
    let mut reported_input = usage
        .input_tokens
        .saturating_add(usage.cached_read_tokens)
        .saturating_add(usage.cached_write_tokens);
    if usage.cached_read_tokens > single_call_ceiling
        && reported_input > single_call_ceiling.saturating_mul(2)
        && let Some(denom) = std::num::NonZeroU64::new(single_call_ceiling)
    {
        let est_subcalls = (reported_input / denom).max(2);
        if let Some(subcalls) = std::num::NonZeroU64::new(est_subcalls) {
            usage.cached_read_tokens /= subcalls;
            usage.cached_write_tokens /= subcalls;
            usage.input_tokens /= subcalls;
            reported_input = usage
                .input_tokens
                .saturating_add(usage.cached_read_tokens)
                .saturating_add(usage.cached_write_tokens);
        }
    }

    let required_input = state.peak_context_used.saturating_sub(usage.output_tokens);
    usage.input_tokens = usage
        .input_tokens
        .saturating_add(required_input.saturating_sub(reported_input));
    usage.total_tokens = usage
        .input_tokens
        .saturating_add(usage.cached_read_tokens)
        .saturating_add(usage.cached_write_tokens)
        .saturating_add(usage.output_tokens);
    usage
}

pub(super) fn accumulate_usage(acc: &mut AcpUsage, step: AcpUsage) {
    acc.input_tokens = acc.input_tokens.saturating_add(step.input_tokens);
    acc.output_tokens = acc.output_tokens.saturating_add(step.output_tokens);
    acc.cached_read_tokens = acc
        .cached_read_tokens
        .saturating_add(step.cached_read_tokens);
    acc.cached_write_tokens = acc
        .cached_write_tokens
        .saturating_add(step.cached_write_tokens);
    acc.thought_tokens = acc.thought_tokens.saturating_add(step.thought_tokens);
    acc.total_tokens = acc.total_tokens.saturating_add(step.total_tokens);
}

pub(super) const WARM_ACP_FIRST_ACTIVITY_BASE_SECS: u64 = 60;
pub(super) const HIGH_REASONING_FIRST_ACTIVITY_BONUS_SECS: u64 = 30;
pub(super) const WARM_ACP_FIRST_ACTIVITY_MAX_SECS: u64 = 180;
pub(super) const COLD_ACP_FIRST_ACTIVITY_BASE_SECS: u64 = 90;
pub(super) const COLD_ACP_FIRST_ACTIVITY_MAX_SECS: u64 = 240;
const FIRST_ACTIVITY_BYTES_PER_EXTRA_SEC: usize = 8 * 1024;
const RESIDENT_CONTEXT_BYTES_PER_TOKEN: usize = 4;
/// Context threshold (~16k tokens) where extended-thinking prefill and internal `agy acp` retry
/// backoff routinely exceed the 60s tiny-prompt baseline.
const HIGH_REASONING_MIN_CONTEXT_BYTES: usize = 64 * 1024;

const _: () = assert!(
    WARM_ACP_FIRST_ACTIVITY_MAX_SECS
        >= WARM_ACP_FIRST_ACTIVITY_BASE_SECS + HIGH_REASONING_FIRST_ACTIVITY_BONUS_SECS,
    "warm first-activity ceiling must leave room for the high-reasoning bonus"
);
const _: () = assert!(
    COLD_ACP_FIRST_ACTIVITY_BASE_SECS >= WARM_ACP_FIRST_ACTIVITY_BASE_SECS
        && COLD_ACP_FIRST_ACTIVITY_MAX_SECS >= COLD_ACP_FIRST_ACTIVITY_BASE_SECS
        && COLD_ACP_FIRST_ACTIVITY_MAX_SECS >= WARM_ACP_FIRST_ACTIVITY_MAX_SECS,
    "cold full-replay first-activity budget must be at least the warm budget"
);

pub(super) fn estimate_acp_blocks_bytes(blocks: &[AcpPromptBlock]) -> usize {
    blocks
        .iter()
        .map(|b| match b {
            AcpPromptBlock::Text { text } => text.len(),
            AcpPromptBlock::Image { .. } => 8_192,
        })
        .sum()
}

/// Returns `true` when the request or resolved model selects an extended thinking / high-reasoning
/// tier whose pre-first-chunk latency (especially across an internal `agy acp` retry) runs
/// substantially longer than standard turns.
pub(super) fn is_high_reasoning_step(
    active_model: &ModelId,
    reasoning_effort: Option<liftgate_types::canonical::ReasoningEffort>,
) -> bool {
    use liftgate_types::canonical::ReasoningEffort;

    let (_, resolved_effort) =
        liftgate_types::model::strip_model_effort_and_window_tags(active_model.as_str());
    matches!(
        reasoning_effort.or(resolved_effort),
        Some(ReasoningEffort::High | ReasoningEffort::XHigh)
    )
}

/// Maximum silent wait before an ACP step emits any meaningful generation, tool, or error frame.
///
/// `agy acp 1.5.20+` blocks silently inside internal HTTP retries or wedged proxy streams without
/// emitting per-attempt `session/update` banners, while downstream SSE `: keep-alive` frames keep
/// Codex App's stream timer perpetually satisfied. Bounding pre-first-activity silence lets warm
/// sessions retire a wedged worker and replay onto a fresh one (and cold sessions fail fast
/// instead of stalling until the 30-minute whole-turn ceiling).
///
/// Warm turns and resumed MCP tool continuations send only a single-turn delta in
/// `outbound_prompt_bytes`, so `resident_context_tokens` supplies the accumulated prompt already
/// held inside the ACP session worker (ignored for a fresh worker, whose prompt is the whole
/// conversation) and `high_reasoning` accounts for extended-thinking models.
pub(super) fn acp_first_activity_budget(
    reused_existing_worker: bool,
    outbound_prompt_bytes: usize,
    resident_context_tokens: u64,
    high_reasoning: bool,
) -> Duration {
    let resident_bytes = if reused_existing_worker {
        usize::try_from(resident_context_tokens)
            .unwrap_or(usize::MAX)
            .saturating_mul(RESIDENT_CONTEXT_BYTES_PER_TOKEN)
    } else {
        0
    };
    let effective_bytes = outbound_prompt_bytes.saturating_add(resident_bytes);
    let extra_secs =
        u64::try_from(effective_bytes / FIRST_ACTIVITY_BYTES_PER_EXTRA_SEC).unwrap_or(u64::MAX);
    let reasoning_bonus = if high_reasoning && effective_bytes >= HIGH_REASONING_MIN_CONTEXT_BYTES {
        HIGH_REASONING_FIRST_ACTIVITY_BONUS_SECS
    } else {
        0
    };
    let secs = if reused_existing_worker {
        WARM_ACP_FIRST_ACTIVITY_BASE_SECS
            .saturating_add(reasoning_bonus)
            .saturating_add(extra_secs)
            .min(WARM_ACP_FIRST_ACTIVITY_MAX_SECS)
    } else {
        COLD_ACP_FIRST_ACTIVITY_BASE_SECS
            .saturating_add(reasoning_bonus)
            .saturating_add(extra_secs)
            .min(COLD_ACP_FIRST_ACTIVITY_MAX_SECS)
    };
    Duration::from_secs(secs)
}

/// Returns `true` when `upd` represents real model generation, current-step tool invocation, or
/// error progress.
///
/// Excludes pre-LLM metadata (`UsageUpdate`, `Unknown`) as well as trailing `ToolCallUpdate`
/// completions emitted immediately after a resumed MCP `tools/call` HTTP reply returns to `agy acp`
/// before the next `streamGenerateContent` request has started.
pub(super) fn is_meaningful_acp_step_activity(
    upd: &SessionUpdatePayload,
    state: &TurnStreamState,
) -> bool {
    match upd {
        SessionUpdatePayload::AgentThoughtChunk { content }
        | SessionUpdatePayload::AgentMessageChunk { content } => !content.text.is_empty(),
        SessionUpdatePayload::ToolCall(_) | SessionUpdatePayload::Error { .. } => true,
        SessionUpdatePayload::ToolCallUpdate(call) => {
            state.seen_search_ids.contains(&call.tool_call_id)
                || state.seen_fetch_ids.contains(&call.tool_call_id)
                || is_acp_web_search(&call.kind, &call.name, &call.title)
                || is_acp_web_fetch(&call.kind, &call.name)
        }
        SessionUpdatePayload::UsageUpdate { .. }
        | SessionUpdatePayload::AvailableCommands { .. }
        | SessionUpdatePayload::Unknown => false,
    }
}

/// Only notifications for the current loopback registration are answered by the MCP driver.
pub(super) enum AcpToolSource<'a> {
    Xml(&'a mut IncrementalToolParser),
    Mcp(&'a McpSessionHandle),
}

#[expect(
    clippy::too_many_arguments,
    reason = "helper borrows existing buffers from `run_turn_pipeline` to avoid reallocations"
)]
pub(super) async fn forward_acp_update(
    upd: SessionUpdatePayload,
    req: &NormalizedTurnRequest,
    task_guard: &ActiveTaskGuard,
    banner_filter: &mut AcpBannerFilter,
    filter_out: &mut String,
    tools: AcpToolSource<'_>,
    state: &mut TurnStreamState,
    events_tx: &mpsc::Sender<TurnEvent>,
    cancel: &CancellationToken,
) -> bool {
    if state.halted_post_tool_runaway {
        return true;
    }
    match upd {
        SessionUpdatePayload::AgentThoughtChunk { content } => {
            if !content.text.is_empty() {
                if let Some(open_name) = state.take_open_streamed_tool_name() {
                    tracing::warn!(
                        tool = %open_name,
                        "aborting active streamed XML tool call interrupted by ACP reasoning sub-step before closing tag"
                    );
                    state.truncated_tool_abort = Some(open_name);
                    return true;
                }
                if state.emitted_client_tool {
                    tracing::info!(
                        "short-circuiting post-tool internal ACP reasoning sub-step because XML tool call was already captured"
                    );
                    state.halted_post_tool_runaway = true;
                    return true;
                }
                let thought_chars = content.text.chars().count();
                state.step_thought_chars = state.step_thought_chars.saturating_add(thought_chars);
                task_guard.record_thought(&content.text);
                if !emit_commentary_boundary_if_needed(task_guard, state, events_tx, cancel).await {
                    return false;
                }
                if req.include_thinking && !req.omit_thinking_text {
                    return send_cancel_safe(
                        events_tx,
                        TurnEvent::ThoughtDelta(content.text),
                        cancel,
                    )
                    .await;
                }
            }
            true
        }
        SessionUpdatePayload::ToolCall(call) => {
            if let Some(open_name) = state.take_open_streamed_tool_name() {
                tracing::warn!(
                    tool = %open_name,
                    acp_tool = %call.name,
                    acp_kind = %call.kind,
                    "aborting active streamed XML tool call interrupted by native ACP tool call before closing tag"
                );
                state.truncated_tool_abort = Some(open_name);
                return true;
            }
            forward_tool_activity(call, true, tools, task_guard, state, events_tx, cancel).await
        }
        SessionUpdatePayload::ToolCallUpdate(call) => {
            forward_tool_activity(call, false, tools, task_guard, state, events_tx, cancel).await
        }
        SessionUpdatePayload::AgentMessageChunk { content } => {
            state.step_text_chars = state
                .step_text_chars
                .saturating_add(content.text.chars().count());
            filter_out.clear();
            banner_filter.feed(&content.text, filter_out);
            if filter_out.is_empty() {
                return true;
            }
            state.parsed_buf.clear();
            if let AcpToolSource::Xml(xml_parser) = tools {
                xml_parser.feed(filter_out, &mut state.parsed_buf);
            } else {
                state
                    .parsed_buf
                    .push(ParsedStreamItem::TextDelta(std::mem::take(filter_out)));
            }
            emit_parsed_items(req, task_guard, state, events_tx, cancel).await
        }
        SessionUpdatePayload::Error { message, error } => {
            let detail = format_update_error_detail(&message, error.as_deref());
            if !detail.is_empty() {
                let sig = classify_upstream_error_text(&detail)
                    .unwrap_or(UpstreamBannerSignal::FatalAgentError);
                banner_filter.record_external_signal(sig, detail);
            }
            true
        }
        SessionUpdatePayload::UsageUpdate { used, size } => {
            state.observe_usage_update(used, size);
            true
        }
        SessionUpdatePayload::AvailableCommands { .. } | SessionUpdatePayload::Unknown => true,
    }
}

/// The initial frame can already be terminal. Later frames often contain only an id and
/// status. Use the same input for the dashboard and client after merging each partial frame.
async fn forward_tool_activity(
    call: AcpToolCall,
    initial: bool,
    tools: AcpToolSource<'_>,
    task_guard: &ActiveTaskGuard,
    state: &mut TurnStreamState,
    events_tx: &mpsc::Sender<TurnEvent>,
    cancel: &CancellationToken,
) -> bool {
    let AcpToolCall {
        tool_call_id: id,
        mut name,
        status,
        kind,
        title,
        args,
        raw_input,
        raw_output,
        content,
    } = call;
    let (input, args) = (raw_input.as_deref(), args.as_deref());
    if let AcpToolSource::Mcp(handle) = tools {
        match McpActivity::classify(handle, &name, input, args) {
            McpActivity::Provider => {}
            // A frame without the server may close an existing provider
            // record by id, but must never create a duplicate MCP record.
            McpActivity::PendingServer if !initial => name.clear(),
            activity => {
                if initial {
                    match activity {
                        McpActivity::Gateway => task_guard.mark_thinking_ttft(),
                        McpActivity::Client => task_guard.mark_calling_client_tool(),
                        _ => {}
                    }
                }
                return emit_commentary_boundary_if_needed(task_guard, state, events_tx, cancel)
                    .await;
            }
        }
    }
    if initial && state.emitted_client_tool {
        tracing::info!(acp_tool = %name, acp_kind = %kind, "short-circuiting post-tool native ACP tool call because XML tool call was already captured");
        state.tainted_session = true;
        state.halted_post_tool_runaway = true;
        return true;
    }
    let known_search = state.seen_search_ids.contains(&id);
    let known_fetch = state.seen_fetch_ids.contains(&id);
    let search = known_search || is_acp_web_search(&kind, &name, &title);
    let fetch = known_fetch || is_acp_web_fetch(&kind, &name);
    if (initial || search || fetch)
        && !known_search
        && !known_fetch
        && !emit_commentary_boundary_if_needed(task_guard, state, events_tx, cancel).await
    {
        return false;
    }
    let output = raw_output
        .as_deref()
        .and_then(project_raw)
        .or_else(|| content.as_deref().and_then(project_raw));
    let mut report = Report::from_status(&status, output);
    if matches!(report, Report::Failed(None)) && !title.trim().is_empty() {
        report = Report::Failed(Some(bounded(&title)));
    }
    let phase = report.phase();
    // ACP ids are required. Do not merge unrelated malformed empty ids, or grow
    // the in-flight search/fetch maps without bound on a misbehaving stream.
    const MAX_WEB_CALLS: usize = 256;
    if (search || fetch)
        && (id.len() > 512
            || (state.seen_search_ids.len() + state.seen_fetch_ids.len() >= MAX_WEB_CALLS
                && !state.seen_search_ids.contains(&id)
                && !state.seen_fetch_ids.contains(&id)))
    {
        return true;
    }
    let id = if id.is_empty() {
        if !initial && name.is_empty() && !search && !fetch {
            return true;
        }
        uuid::Uuid::new_v4().to_string()
    } else {
        id
    };
    if search {
        let first = !known_search;
        let active = state.active_searches.remove(&id);
        let already_ended = !first && active.is_none();
        let query = extract_acp_search_query(input, args, &title).or_else(|| active.flatten());
        task_guard.observe_provider_tool(Activity::search(&id, query.as_deref(), report));
        if already_ended {
            return true;
        }
        if first {
            state.start_web_search(&id);
            state.seen_search_ids.insert(id.clone());
            task_guard.record_web_search();
        }
        let status = match phase {
            Phase::Completed => "completed".to_owned(),
            Phase::Failed => "failed".to_owned(),
            Phase::InProgress => {
                state
                    .active_searches
                    .insert(id.clone(), query.as_deref().map(bounded));
                status
            }
        };
        return send_cancel_safe(
            events_tx,
            TurnEvent::WebSearch {
                first,
                call_id: id,
                status,
                query,
            },
            cancel,
        )
        .await;
    }
    if fetch {
        let first = state.seen_fetch_ids.insert(id.clone());
        if first {
            task_guard.record_web_fetch();
        }
        let (new_url, new_pattern) = extract_acp_fetch_target(input, args, &title);
        let pending = state.active_fetches.remove(&id).unwrap_or_default();
        let url = new_url.unwrap_or(pending.url);
        let pattern = new_pattern.or(pending.pattern);
        task_guard.observe_provider_tool(Activity::fetch(&id, &url, pattern.as_deref(), report));
        if !first && !pending.emitted_start {
            return true;
        }
        if first {
            if state.split_web_fetch {
                state.flush_text_part();
            }
            if !send_cancel_safe(
                events_tx,
                TurnEvent::WebFetchStart {
                    call_id: id.clone(),
                    url: url.clone(),
                    pattern: pattern.clone(),
                },
                cancel,
            )
            .await
            {
                return false;
            }
        }
        let outcome = match phase {
            Phase::InProgress => {
                state.active_fetches.insert(
                    id,
                    ActiveWebFetch {
                        url: bounded(&url),
                        pattern: pattern.as_deref().map(bounded),
                        emitted_start: true,
                    },
                );
                return true;
            }
            Phase::Completed => WebFetchOutcome::Success {
                url,
                title: (!title.trim().is_empty()).then(|| title.trim().to_owned()),
                media_type: "text/html".to_owned(),
                content: String::new(),
            },
            Phase::Failed => WebFetchOutcome::Error {
                url,
                error_code: "url_not_accessible",
                message: if title.trim().is_empty() {
                    format!("native ACP web fetch ended with status `{status}`")
                } else {
                    title.trim().to_owned()
                },
            },
        };
        return send_cancel_safe(
            events_tx,
            TurnEvent::WebFetchComplete {
                call_id: id,
                pattern,
                outcome,
            },
            cancel,
        )
        .await;
    }
    // An anonymous update may be the tail of a resumed MCP call. Only a named provider
    // tool (or an initial frame with a kind) may start a new record.
    let tool = if name.is_empty() && initial {
        &kind
    } else {
        &name
    };
    let arguments = input
        .and_then(project_raw)
        .or_else(|| args.and_then(project_raw))
        .or_else(|| {
            (initial && !title.is_empty())
                .then(|| serde_json::json!({"title": bounded(&title)}).to_string())
        });
    task_guard.observe_provider_tool(Activity::new(&id, tool, arguments, report));
    true
}

pub(super) fn format_update_error_detail(message: &str, error: Option<&RawValue>) -> String {
    let trimmed_msg = message.trim();
    let raw_err = error
        .map(|r| r.get().trim())
        .filter(|s| !s.is_empty() && *s != "null" && *s != "{}");
    match (trimmed_msg.is_empty(), raw_err) {
        (false, Some(raw)) if !trimmed_msg.contains(raw) => format!("{trimmed_msg} — {raw}"),
        (false, _) => trimmed_msg.to_owned(),
        (true, Some(raw)) => raw.to_owned(),
        (true, None) => String::new(),
    }
}

pub(super) fn upgrade_gateway_error(err: GatewayError, model: &ModelId) -> GatewayError {
    match err {
        GatewayError::Acp { source } => GatewayError::Acp {
            source: upgrade_acp_error(source, model),
        },
        GatewayError::SharedAcp { source } => {
            if let AcpError::Rpc { message, .. } = source.as_ref()
                && let Some(sig) = classify_upstream_error_text(message)
            {
                let upgraded = signal_to_acp_error(sig, model, message.clone());
                return GatewayError::SharedAcp {
                    source: Arc::new(upgraded),
                };
            }
            GatewayError::SharedAcp { source }
        }
        GatewayError::Unauthorized
        | GatewayError::PayloadTooLarge { .. }
        | GatewayError::NotFound { .. }
        | GatewayError::ProviderDisabled { .. }
        | GatewayError::InvalidBody { .. }
        | GatewayError::Protocol { .. }
        | GatewayError::UpstreamProviderHttp { .. }
        | GatewayError::PreviousResponseNotFound { .. }
        | GatewayError::ProviderState { .. }
        | GatewayError::Proxy { .. }
        | GatewayError::Route { .. } => err,
    }
}

pub(super) fn upgrade_acp_error(err: AcpError, model: &ModelId) -> AcpError {
    match err {
        AcpError::Rpc {
            method,
            code,
            message,
        } => {
            if let Some(sig) = classify_upstream_error_text(&message) {
                signal_to_acp_error(sig, model, message)
            } else {
                AcpError::Rpc {
                    method,
                    code,
                    message,
                }
            }
        }
        AcpError::SpawnProcess { .. }
        | AcpError::ProcessGroup { .. }
        | AcpError::MissingStdioPipe { .. }
        | AcpError::TransportClosed
        | AcpError::LineCodec { .. }
        | AcpError::EncodeJson { .. }
        | AcpError::DecodeJson { .. }
        | AcpError::TurnTimeout { .. }
        | AcpError::UpstreamRateLimited { .. }
        | AcpError::UpstreamQuotaExhausted { .. }
        | AcpError::UpstreamAgentTerminated { .. }
        | AcpError::CorruptedToolCallStream { .. }
        | AcpError::UnclosedToolCallStream { .. }
        | AcpError::LocalContinuationLimit { .. }
        | AcpError::EmptyUpstreamResponse { .. }
        | AcpError::Cancelled
        | AcpError::ContextLengthExceeded { .. }
        | AcpError::AgentNotInstalled { .. }
        | AcpError::UpstreamFailed { .. } => err,
    }
}

pub(super) fn signal_to_acp_error(
    sig: UpstreamBannerSignal,
    model: &ModelId,
    detail: String,
) -> AcpError {
    match sig {
        UpstreamBannerSignal::QuotaExhausted => AcpError::UpstreamQuotaExhausted {
            model: model.as_str().to_owned(),
            detail,
            model_only: false,
            retry_after_ms: None,
        },
        UpstreamBannerSignal::ContextLengthExceeded => AcpError::ContextLengthExceeded {
            model: model.as_str().to_owned(),
            detail,
        },
        UpstreamBannerSignal::ContentPolicyRejected => AcpError::UpstreamFailed {
            class: liftgate_route_graph::ErrorClass::InvalidRequest,
            detail,
        },
        UpstreamBannerSignal::RateLimited => AcpError::UpstreamRateLimited {
            model: model.as_str().to_owned(),
            detail,
            retry_after_ms: None,
            model_only: false,
        },
        UpstreamBannerSignal::FatalAgentError => AcpError::UpstreamAgentTerminated { detail },
    }
}

pub(super) fn build_zero_output_error(
    model: &ModelId,
    stop_reason: &str,
    turn_error: Option<&str>,
    suppressed_banners: &[String],
    recent_stderr: &[String],
) -> AcpError {
    let mut first_hint: Option<String> = None;
    let candidates = turn_error
        .into_iter()
        .chain(suppressed_banners.iter().map(String::as_str))
        .chain(recent_stderr.iter().rev().map(String::as_str));

    for raw in candidates {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if first_hint.is_none() {
            first_hint = Some(trimmed.to_owned());
        }
        if let Some(sig) = classify_upstream_error_text(trimmed) {
            return signal_to_acp_error(sig, model, trimmed.to_owned());
        }
    }

    AcpError::EmptyUpstreamResponse {
        model: model.as_str().to_owned(),
        stop_reason: if stop_reason.trim().is_empty() {
            "end_turn".to_owned()
        } else {
            stop_reason.to_owned()
        },
        detail: first_hint,
    }
}
