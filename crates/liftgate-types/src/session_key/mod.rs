//! Deterministic conversation prefix hashing, noise normalization, and ACP prompt/system builders.

mod codemode;
mod codex_mail;
pub use codex_mail::{CodexDelivery, CodexWait};
mod prompt_plan;
mod resent;
pub use resent::ResentHistory;
mod spill;
mod system_append;
#[cfg(test)]
mod tests;

use sha2::{Digest, Sha256};

use crate::canonical::{CanonicalMessage, CanonicalPart, CanonicalRole, CanonicalToolSpec};
use crate::config::ModelId;

pub use codemode::{
    ClaudeFileTools, CodexExecTools, CodexToolAccess, McpOrchestratorContract,
    compact_mcp_tool_description, is_code_mode_custom_exec, is_code_mode_orchestrator_tool,
    is_codex_exec_orchestrator_tool, is_codex_wait_tool, is_dsh_run_code_orchestrator_tool,
    is_omp_eval_orchestrator_tool, is_opencode_execute_orchestrator_tool,
    is_opencode_full_code_mode_exec, is_pi_codemode_orchestrator_tool,
    split_code_mode_ts_declaration,
};
pub use prompt_plan::{
    MAX_ACP_PROMPT_TEXT_BYTES, build_acp_prompt_blocks, build_acp_prompt_blocks_with_spill,
    build_acp_prompt_plan, build_acp_prompt_plan_with_options, build_acp_prompt_plan_with_spill,
    compute_waterfill_cap, full_history_fits_one_prompt, is_conversational_user_message,
};
#[cfg(any(test, feature = "test-support"))]
pub use spill::MemorySpillSink;
pub use spill::{
    NoopSpillSink, SpillReaderName, TruncationSpillSink, fit_codex_tool_result,
    format_content_addressed_spill_filename, scrub_terminal_control_noise,
    truncate_head_tail_lines, truncate_head_tail_lines_from_source,
    truncate_head_tail_lines_with_spill,
};
pub use system_append::{
    AGY_FORBIDDEN_HOST_TOOLS, INTERNAL_CODEX_LOCAL_SHELL_TOOL, INTERNAL_CODEX_TOOL_SEARCH_TOOL,
    MAX_SYSTEM_APPEND_BYTES, McpBridgePromptSpec, McpWireTool, ToolPromptTarget,
    WebToolBridgeConfig, build_client_tools_delta_xml, build_client_tools_delta_xml_with_spill,
    build_compaction_directive_xml, build_compaction_directive_xml_with_spill,
    build_mcp_virtualized_tools_delta_xml_with_spill, build_session_system_append,
    build_session_system_append_for_mcp_with_spill_sink, build_session_system_append_with_sink,
    build_session_system_append_with_spill, build_session_system_append_with_spill_sink,
    orchestrator_contract_rules,
};

pub type ConversationHash = [u8; 32];

/// A compacted conversation can lose every prefix message. Bind its last
/// assistant batch to the actual emitted names, IDs and JSON arguments,
/// without keeping another copy of the arguments in the session pool.
#[must_use]
pub fn pending_tool_digest(message: &CanonicalMessage) -> Option<ConversationHash> {
    if message.role != CanonicalRole::Assistant {
        return None;
    }
    let mut hasher = Sha256::new();
    hasher.update(b"lg/pending-tools/v1");
    let mut any = false;
    for part in &message.parts {
        if let CanonicalPart::ToolCall {
            call_id,
            name,
            arguments,
            is_custom,
        } = part
        {
            any = true;
            let id = crate::canonical::normalize_tool_call_stem(call_id);
            // No tool-specific argument elision in an ownership proof.
            let canonical = canonicalize_tool_call_for_hash("", arguments);
            hasher.update([u8::from(*is_custom)]);
            for field in [id, name.as_str(), canonical.as_str()] {
                hasher.update(u64::try_from(field.len()).ok()?.to_le_bytes());
                hasher.update(field.as_bytes());
            }
        }
    }
    any.then(|| hasher.finalize().into())
}

/// Formats a 32-byte [`ConversationHash`] as a lowercase 64-character hex string for telemetry.
#[must_use]
pub fn format_conversation_hash_hex(hash: &ConversationHash) -> String {
    let mut out = String::with_capacity(64);
    for &byte in hash {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// incrementally on warm sessions via `<client_tools_update>` so mode switches, `ToolSearch`,
/// lazy app namespaces, and `/compact` never invalidate warm KV caches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionRoutingPlan {
    pub prefix_lookup: Option<(ConversationHash, usize)>,
    /// The messages before the last answer, for a session that waits for the results of its calls.
    /// Clients leave out words of an answer that they send again, or change its arguments.
    pub answered_lookup: Option<ConversationHash>,
    /// Secondary prefix lookup when a prior in-flight turn on a warm session was cancelled
    /// (via `session/cancel`) after already delivering `messages[..len - 1]` to `agy acp`,
    /// and the client immediately follows up with an appended `User` steering message.
    pub cancelled_turn_lookup: Option<(ConversationHash, usize)>,
    pub compaction_lookup: Option<(ConversationHash, usize)>,
    pub base_state_hash_before_reply: ConversationHash,
}

#[must_use]
pub fn compute_routing_plan(
    system: Option<&str>,
    tools: &[CanonicalToolSpec],
    web_cfg: WebToolBridgeConfig,
    model: &ModelId,
    messages: &[CanonicalMessage],
) -> SessionRoutingPlan {
    let history = ResentHistory::of(messages);
    let last_assistant_idx = messages
        .iter()
        .rposition(|m| m.role == CanonicalRole::Assistant);

    let (answered_lookup, prefix_lookup) = last_assistant_idx
        .filter(|idx| idx + 1 < messages.len())
        .and_then(|idx| {
            let mut hasher = init_base_hasher(system, tools, web_cfg, model);
            for msg in messages.get(..idx)? {
                feed_message_hash(history, &mut hasher, msg);
            }
            let answered = hasher.clone().finalize().into();
            feed_message_hash(history, &mut hasher, messages.get(idx)?);
            Some((answered, (hasher.finalize().into(), idx + 1)))
        })
        .unzip();

    let cancelled_turn_lookup = {
        let after_assistant = last_assistant_idx.map_or(0, |idx| idx + 1);
        let trailing_substantive: Vec<usize> = (after_assistant..messages.len())
            .filter(|&i| {
                messages.get(i).is_some_and(|m| {
                    m.role == CanonicalRole::User
                        && message_has_stable_hash_content(history, m, true)
                })
            })
            .collect();
        if let Some(&prev_user_idx) =
            trailing_substantive.get(trailing_substantive.len().wrapping_sub(2))
        {
            let split_at = prev_user_idx + 1;
            let already_covered = prefix_lookup.is_some_and(|(_, p_split)| p_split == split_at);
            if !already_covered && let Some(prefix_slice) = messages.get(..split_at) {
                Some((
                    hash_conversation_state(system, tools, web_cfg, model, prefix_slice),
                    split_at,
                ))
            } else {
                None
            }
        } else {
            None
        }
    };

    let compaction_lookup = if is_compaction_summarization_turn(system, messages, tools) {
        last_assistant_idx.and_then(|idx| {
            let split_at = idx + 1;
            if split_at < messages.len() {
                let prefix_slice = messages.get(..split_at)?;
                Some((hash_dialogue_state(model, prefix_slice), split_at))
            } else {
                None
            }
        })
    } else {
        None
    };

    let base_state_hash_before_reply =
        hash_conversation_state(system, tools, web_cfg, model, messages);

    SessionRoutingPlan {
        prefix_lookup,
        answered_lookup,
        cancelled_turn_lookup,
        compaction_lookup,
        base_state_hash_before_reply,
    }
}

/// Extends an existing conversation hash with the newly generated assistant message so the
/// idle session pool can index the updated state for the next turn.
#[must_use]
pub fn hash_conversation_with_reply(
    system: Option<&str>,
    tools: &[CanonicalToolSpec],
    web_cfg: WebToolBridgeConfig,
    model: &ModelId,
    prior_messages: &[CanonicalMessage],
    assistant_reply: &CanonicalMessage,
) -> ConversationHash {
    let history = ResentHistory::of(prior_messages);
    let mut hasher = init_base_hasher(system, tools, web_cfg, model);
    for msg in prior_messages {
        feed_message_hash(history, &mut hasher, msg);
    }
    feed_message_hash(history, &mut hasher, assistant_reply);
    hasher.finalize().into()
}

#[must_use]
pub fn hash_conversation_state(
    system: Option<&str>,
    _tools: &[CanonicalToolSpec],
    web_cfg: WebToolBridgeConfig,
    model: &ModelId,
    messages: &[CanonicalMessage],
) -> ConversationHash {
    let history = ResentHistory::of(messages);
    let mut hasher = init_base_hasher(system, _tools, web_cfg, model);
    for msg in messages {
        feed_message_hash(history, &mut hasher, msg);
    }
    hasher.finalize().into()
}

/// Computes a pure dialogue hash (`(model, non-developer-instruction parts)`) so harness
/// `/compact` summarization requests (which swap `system`/`instructions` and clear `tools`)
/// can still hit the warm pre-compaction ACP session with zero cold re-upload.
#[must_use]
pub fn hash_dialogue_state(model: &ModelId, messages: &[CanonicalMessage]) -> ConversationHash {
    hash_dialogue_excerpt(ResentHistory::of(messages), model, messages)
}

/// Like [`hash_dialogue_state`], for messages out of the middle of a conversation.
#[must_use]
pub fn hash_dialogue_excerpt(
    history: ResentHistory,
    _model: &ModelId,
    messages: &[CanonicalMessage],
) -> ConversationHash {
    let mut hasher = init_dialogue_hasher();
    for msg in messages {
        feed_dialogue_message_hash(history, &mut hasher, msg);
    }
    hasher.finalize().into()
}

#[must_use]
pub fn hash_dialogue_with_reply(
    _model: &ModelId,
    prior_messages: &[CanonicalMessage],
    assistant_reply: &CanonicalMessage,
) -> ConversationHash {
    let history = ResentHistory::of(prior_messages);
    let mut hasher = init_dialogue_hasher();
    for msg in prior_messages {
        feed_dialogue_message_hash(history, &mut hasher, msg);
    }
    feed_dialogue_message_hash(history, &mut hasher, assistant_reply);
    hasher.finalize().into()
}

fn init_dialogue_hasher() -> Sha256 {
    let mut hasher = Sha256::new();
    hasher.update(b"agy-acp-dialogue-v1\0");
    hasher
}

fn init_base_hasher(
    system: Option<&str>,
    _tools: &[CanonicalToolSpec],
    web_cfg: WebToolBridgeConfig,
    _model: &ModelId,
) -> Sha256 {
    let mut hasher = Sha256::new();
    hasher.update(b"agy-acp-gateway-v3\0");
    hasher.update([
        u8::from(web_cfg.enable_native_web_search),
        u8::from(web_cfg.enable_native_web_fetch),
    ]);
    hasher.update(b"\0sys\0");
    if let Some(sys) = system {
        let cleaned = strip_unstable_harness_noise(sys);
        hasher.update(cleaned.trim().as_bytes());
    }
    hasher
}

fn feed_message_hash(history: ResentHistory, hasher: &mut Sha256, msg: &CanonicalMessage) {
    if !message_has_stable_hash_content(history, msg, false) {
        return;
    }
    match msg.role {
        CanonicalRole::User => hasher.update(b"\0role:user\0"),
        CanonicalRole::Assistant => hasher.update(b"\0role:assistant\0"),
    }
    for part in history.lasting_parts(msg) {
        match part {
            CanonicalPart::Text(text) => {
                let cleaned = history.stable_text(msg.role, text);
                let trimmed = cleaned.trim();
                if !trimmed.is_empty() {
                    hasher.update(b"txt:");
                    hasher.update(trimmed.as_bytes());
                    hasher.update(b"\x1d");
                }
            }
            CanonicalPart::ImageBase64 {
                media_type, data, ..
            } => {
                hasher.update(b"img:");
                hasher.update(media_type.as_bytes());
                hasher.update(b":");
                hasher.update(data.as_bytes());
                hasher.update(b"\x1d");
            }
            CanonicalPart::Reasoning(_)
            | CanonicalPart::SignedThinking { .. }
            | CanonicalPart::RedactedThinking { .. } => {
                // Intentionally omitted from cross-turn match key because some clients drop
                // reasoning summaries when resending history.
            }
            CanonicalPart::ToolCall {
                call_id: _,
                name,
                arguments,
                is_custom,
            } => {
                hasher.update(if *is_custom { b"ctool:" } else { b"ftool:" });
                hasher.update(name.as_bytes());
                hasher.update(b":");
                hasher.update(canonicalize_tool_call_for_hash(name, arguments).as_bytes());
                hasher.update(b"\x1d");
            }
            CanonicalPart::ToolResult {
                call_id: _,
                output,
                is_error,
            } => {
                let cleaned = strip_unstable_harness_noise(output);
                hasher.update(if *is_error { b"terr:" } else { b"tres:" });
                hasher.update(cleaned.trim().as_bytes());
                hasher.update(b"\x1d");
            }
        }
    }
}

fn feed_dialogue_message_hash(history: ResentHistory, hasher: &mut Sha256, msg: &CanonicalMessage) {
    if !message_has_stable_hash_content(history, msg, true) {
        return;
    }
    match msg.role {
        CanonicalRole::User => hasher.update(b"\0role:user\0"),
        CanonicalRole::Assistant => hasher.update(b"\0role:assistant\0"),
    }
    for part in history.lasting_parts(msg) {
        match part {
            CanonicalPart::Text(text) => {
                if is_developer_instructions_wrapper(text) {
                    continue;
                }
                let cleaned = history.stable_text(msg.role, text);
                let trimmed = cleaned.trim();
                if !trimmed.is_empty() {
                    hasher.update(b"txt:");
                    hasher.update(trimmed.as_bytes());
                    hasher.update(b"\x1d");
                }
            }
            CanonicalPart::ImageBase64 {
                media_type, data, ..
            } => {
                hasher.update(b"img:");
                hasher.update(media_type.as_bytes());
                hasher.update(b":");
                hasher.update(data.as_bytes());
                hasher.update(b"\x1d");
            }
            CanonicalPart::Reasoning(_)
            | CanonicalPart::SignedThinking { .. }
            | CanonicalPart::RedactedThinking { .. } => {}
            CanonicalPart::ToolCall {
                call_id: _,
                name,
                arguments,
                is_custom,
            } => {
                hasher.update(if *is_custom { b"ctool:" } else { b"ftool:" });
                hasher.update(name.as_bytes());
                hasher.update(b":");
                hasher.update(canonicalize_tool_call_for_hash(name, arguments).as_bytes());
                hasher.update(b"\x1d");
            }
            CanonicalPart::ToolResult {
                call_id: _,
                output,
                is_error,
            } => {
                let cleaned = strip_unstable_harness_noise(output);
                hasher.update(if *is_error { b"terr:" } else { b"tres:" });
                hasher.update(cleaned.trim().as_bytes());
                hasher.update(b"\x1d");
            }
        }
    }
}

fn message_has_stable_hash_content(
    history: ResentHistory,
    msg: &CanonicalMessage,
    skip_developer_wrappers: bool,
) -> bool {
    for part in history.lasting_parts(msg) {
        match part {
            CanonicalPart::Text(text) => {
                if skip_developer_wrappers && is_developer_instructions_wrapper(text) {
                    continue;
                }
                if !history.stable_text(msg.role, text).trim().is_empty() {
                    return true;
                }
            }
            CanonicalPart::ImageBase64 { .. }
            | CanonicalPart::ToolCall { .. }
            | CanonicalPart::ToolResult { .. } => return true,
            CanonicalPart::Reasoning(_)
            | CanonicalPart::SignedThinking { .. }
            | CanonicalPart::RedactedThinking { .. } => {}
        }
    }
    false
}

pub(super) fn is_developer_instructions_wrapper(text: &str) -> bool {
    let trimmed = text.trim();
    trimmed.starts_with("<developer_instructions>")
        && trimmed.ends_with("</developer_instructions>")
}

/// Cleans non-semantic billing noise from a caller `system` / `developer` instruction string
/// and wraps it in `<developer_instructions>` (idempotently, never double-wrapping).
#[must_use]
pub fn wrap_developer_instructions_block(raw_text: &str) -> Option<String> {
    wrap_developer_instructions_block_with_options(raw_text, true)
}

/// Like [`wrap_developer_instructions_block`], optionally preserving billing noise verbatim
/// when `strip_billing` is `false` (for example in `Passthrough` mode).
#[must_use]
pub fn wrap_developer_instructions_block_with_options(
    raw_text: &str,
    strip_billing: bool,
) -> Option<String> {
    let cleaned: std::borrow::Cow<'_, str> = if strip_billing {
        std::borrow::Cow::Owned(strip_billing_noise(raw_text))
    } else {
        std::borrow::Cow::Borrowed(raw_text)
    };
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    if is_developer_instructions_wrapper(trimmed) {
        Some(trimmed.to_owned())
    } else {
        Some(format!(
            "<developer_instructions>\n{trimmed}\n</developer_instructions>"
        ))
    }
}

/// Placement chosen when materializing top-level `system` / `instructions` into `messages`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MaterializedSystemSlot {
    InsertedAtZero,
    AppendedCompaction,
}

/// Protocol-agnostic normalizer that materializes top-level caller `system` / `instructions`
/// into `<developer_instructions>` blocks inside `messages` instead of
/// `_meta.antigravity.systemPrompt.append`, keeping every harness (Claude Code, Codex CLI,
/// OpenCode, etc.) immune to upstream `systemPrompt.append` `429` rejections while preserving
/// warm `SessionPool` prefix and `/compact` dialogue hashes.
pub fn materialize_system_prompt_into_messages(
    raw_system: Option<&str>,
    has_previous_response_anchor: bool,
    client_tools: &[CanonicalToolSpec],
    messages: &mut Vec<CanonicalMessage>,
) {
    let _ = materialize_system_prompt_into_messages_with_slot(
        raw_system,
        has_previous_response_anchor,
        client_tools,
        messages,
    );
}

pub(crate) fn materialize_system_prompt_into_messages_with_slot(
    raw_system: Option<&str>,
    has_previous_response_anchor: bool,
    client_tools: &[CanonicalToolSpec],
    messages: &mut Vec<CanonicalMessage>,
) -> Option<MaterializedSystemSlot> {
    materialize_system_prompt_into_messages_with_slot_and_options(
        raw_system,
        has_previous_response_anchor,
        true,
        client_tools,
        messages,
    )
}

pub(crate) fn materialize_system_prompt_into_messages_with_slot_and_options(
    raw_system: Option<&str>,
    has_previous_response_anchor: bool,
    strip_billing: bool,
    client_tools: &[CanonicalToolSpec],
    messages: &mut Vec<CanonicalMessage>,
) -> Option<MaterializedSystemSlot> {
    if has_previous_response_anchor {
        return None;
    }
    let sys_raw = raw_system?;
    let wrapped = wrap_developer_instructions_block_with_options(sys_raw, strip_billing)?;
    if client_tools.is_empty() && is_compaction_instructions_prompt(&wrapped) {
        if let Some(last_user) = messages
            .last_mut()
            .filter(|m| m.role == CanonicalRole::User)
        {
            last_user.parts.push(CanonicalPart::Text(wrapped));
        } else {
            messages.push(CanonicalMessage {
                role: CanonicalRole::User,
                parts: vec![CanonicalPart::Text(wrapped)],
            });
        }
        Some(MaterializedSystemSlot::AppendedCompaction)
    } else {
        messages.insert(
            0,
            CanonicalMessage {
                role: CanonicalRole::User,
                parts: vec![CanonicalPart::Text(wrapped)],
            },
        );
        Some(MaterializedSystemSlot::InsertedAtZero)
    }
}

/// Returns `true` when an `instructions` / `system` string is a harness compaction prompt
/// (such as OpenAI Codex's `CONTEXT CHECKPOINT COMPACTION`, Claude Code's `/compact` prompt,
/// OpenCode's session compaction summary prompt, or Oh My Pi's structured handoff summary).
#[must_use]
pub fn is_compaction_instructions_prompt(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("context checkpoint compaction")
        || lower.contains("handoff summary for another llm")
        || (lower.contains("compaction") && lower.contains("another language model"))
        || lower.contains("summarize user–ai coding-assistant conversations")
        || lower.contains("summarize user-ai coding-assistant conversations")
        || (lower.contains("complete history to summarize")
            && lower.contains("replaces every message"))
        || lower.contains("write a handoff document for another instance of yourself")
        || (lower.contains("turn prefix too large")
            && lower.contains("summarize prefix for retained suffix"))
        || lower
            .contains("structured summary of the conversation branch for context when returning")
        || lower.contains("create a detailed summary of the conversation so far")
        || lower.contains("tasked with summarizing conversations")
        || lower.contains("provide a detailed prompt for continuing our conversation above")
        || (lower.contains("summarize only what the user and the assistant said and did")
            && lower.contains("## work state"))
}

/// Detects whether an incoming turn is a local context-compaction summarization request
/// so `SessionPool` can reuse the warm pre-compaction session and retire it afterward.
#[must_use]
pub fn is_compaction_summarization_turn(
    system: Option<&str>,
    messages: &[CanonicalMessage],
    tools: &[CanonicalToolSpec],
) -> bool {
    if !tools.is_empty() {
        return false;
    }
    if system.is_some_and(is_compaction_instructions_prompt) {
        return true;
    }
    let Some(last_user) = messages
        .iter()
        .rev()
        .find(|m| m.role == CanonicalRole::User)
    else {
        return false;
    };
    for part in &last_user.parts {
        if let CanonicalPart::Text(t) = part {
            let lower = t.to_ascii_lowercase();
            if is_compaction_instructions_prompt(t)
                || lower.contains("create a detailed summary of the conversation so far")
                || lower.contains("summarize the conversation so far")
                || (lower.contains("handoff summary") && lower.contains("progress"))
            {
                return true;
            }
        }
    }
    false
}

/// Opening sentence of the user message that carries a Codex compaction summary
/// (`SUMMARY_PREFIX`, `codex-rs/prompts/templates/compact/summary_prefix.md`).
pub const CODEX_COMPACTION_SUMMARY_PREFIX: &str = "Another language model started to solve this problem and produced a summary of its thinking process.";

/// Returns `true` when nothing happened since the conversation's latest Codex compaction:
/// a user message carries the summary and no assistant message or tool result follows it.
/// Compacting such a conversation again would not make it shorter.
#[must_use]
pub fn ends_with_codex_compaction_summary(messages: &[CanonicalMessage]) -> bool {
    for message in messages.iter().rev() {
        if message.role == CanonicalRole::Assistant {
            return false;
        }
        for part in message.parts.iter().rev() {
            match part {
                CanonicalPart::Text(text) if text.contains(CODEX_COMPACTION_SUMMARY_PREFIX) => {
                    return true;
                }
                CanonicalPart::ToolResult { .. } => return false,
                CanonicalPart::Text(_)
                | CanonicalPart::ImageBase64 { .. }
                | CanonicalPart::Reasoning(_)
                | CanonicalPart::SignedThinking { .. }
                | CanonicalPart::RedactedThinking { .. }
                | CanonicalPart::ToolCall { .. } => {}
            }
        }
    }
    false
}

/// Returns `true` when the request carries on a turn Codex compacted: past the context Codex
/// re-injects (developer instructions, environment context), its latest message is the user
/// message with the summary. A prompt the person sends after `/compact` starts a new turn.
#[must_use]
pub fn resumes_codex_compacted_turn(messages: &[CanonicalMessage]) -> bool {
    messages
        .iter()
        .rev()
        .find(|m| m.role != CanonicalRole::User || is_conversational_user_message(m))
        .is_some_and(|m| {
            m.role == CanonicalRole::User
                && m.parts.iter().any(|p| {
                    matches!(p, CanonicalPart::Text(t) if t.contains(CODEX_COMPACTION_SUMMARY_PREFIX))
                })
        })
}

/// Fingerprints what a client resends when it retries a request unchanged: the conversation
/// key, the model, the message count, the retained size and the normalized last message.
/// Cheap on megabyte histories, and it changes as soon as the conversation gains or loses a
/// message.
#[must_use]
pub fn request_resend_fingerprint(
    conversation: Option<&str>,
    model: Option<&str>,
    messages: &[CanonicalMessage],
) -> ConversationHash {
    let mut hasher = Sha256::new();
    hasher.update(b"agy-acp-resend-v1\0");
    hasher.update(conversation.unwrap_or_default().as_bytes());
    hasher.update(b"\0");
    hasher.update(model.unwrap_or_default().trim().as_bytes());
    hasher.update(b"\0");
    hasher.update(
        u64::try_from(messages.len())
            .unwrap_or(u64::MAX)
            .to_le_bytes(),
    );
    let retained_bytes = messages.iter().fold(0usize, |acc, m| {
        acc.saturating_add(m.estimated_heap_bytes())
    });
    hasher.update(
        u64::try_from(retained_bytes)
            .unwrap_or(u64::MAX)
            .to_le_bytes(),
    );
    if let Some(last) = messages.last() {
        let history = ResentHistory::of(messages);
        feed_message_hash(history, &mut hasher, last);
    }
    hasher.finalize().into()
}

fn canonicalize_tool_call_for_hash(name: &str, raw: &str) -> String {
    if let Ok(mut val) = serde_json::from_str::<serde_json::Value>(raw) {
        if name == INTERNAL_CODEX_LOCAL_SHELL_TOOL
            && let serde_json::Value::Object(map) = &mut val
        {
            let _ = map.remove("type");
            map.retain(|k, v| {
                !(v.is_null() || k == "env" && v.as_object().is_some_and(serde_json::Map::is_empty))
            });
        }
        sort_json_object_keys_recursive(&mut val);
        if let Ok(compact) = serde_json::to_string(&val) {
            return compact;
        }
    }
    raw.trim().to_owned()
}

fn sort_json_object_keys_recursive(val: &mut serde_json::Value) {
    match val {
        serde_json::Value::Object(map) => {
            let mut sorted: std::collections::BTreeMap<String, serde_json::Value> =
                std::mem::take(map).into_iter().collect();
            for child in sorted.values_mut() {
                sort_json_object_keys_recursive(child);
            }
            for (k, v) in sorted {
                map.insert(k, v);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                sort_json_object_keys_recursive(item);
            }
        }
        serde_json::Value::Null
        | serde_json::Value::Bool(_)
        | serde_json::Value::Number(_)
        | serde_json::Value::String(_) => {}
    }
}

/// Strips ONLY non-semantic billing/attribution noise (`x-anthropic-billing-header`, `cch=...`,
/// `<fast_mode_info>`) while keeping runtime context signals (`<current_time>`,
/// `<current_time_reminder>`, `<timestamp>`, `<budget:token_budget>`, `<total_tokens>`,
/// `<context_window>`, `<rollout_budget>`) completely intact for the model.
#[must_use]
pub fn strip_billing_noise(input: &str) -> String {
    let line_filtered = strip_billing_and_cch_tokens(input);
    let without_fast_mode =
        strip_tag_blocks(&line_filtered, "<fast_mode_info>", "</fast_mode_info>");
    collapse_empty_wrapper_blocks(
        &without_fast_mode,
        "<system-reminder>",
        "</system-reminder>",
    )
}

/// Strips volatile per-request attribution prefixes and token/timestamp counters injected by
/// Claude Code (`x-anthropic-billing-header`, `cch=...`, `<total_tokens>`, `<budget:token_budget>`)
/// and OpenAI Codex (`<current_time>`, `<current_time_reminder>`, `<timestamp>`, `<context_window>`,
/// `<rollout_budget>`) when computing deterministic `SessionPool` prefix hashes.
#[must_use]
pub fn strip_unstable_harness_noise(input: &str) -> String {
    let base = strip_billing_noise(input);
    let s1 = strip_tag_blocks(&base, "<total_tokens>", "</total_tokens>");
    let s2 = strip_tag_blocks(&s1, "<budget:token_budget>", "</budget:token_budget>");
    let s3 = strip_tag_blocks(&s2, "<context_window>", "</context_window>");
    let s4 = strip_tag_blocks(
        &s3,
        "<context_window_reminder>",
        "</context_window_reminder>",
    );
    let s5 = strip_tag_blocks(&s4, "<rollout_budget>", "</rollout_budget>");
    let s6 = strip_tag_blocks(&s5, "<current_time>", "</current_time>");
    let s7 = strip_tag_blocks(&s6, "<current_time_reminder>", "</current_time_reminder>");
    let s8 = strip_tag_blocks(
        &s7,
        "<current_time_unavailable>",
        "</current_time_unavailable>",
    );
    let s9 = strip_tag_blocks(&s8, "<current_date>", "</current_date>");
    let without_volatile_tags = strip_tag_blocks(&s9, "<timestamp>", "</timestamp>");
    let without_dsh_clock = strip_dsh_sampled_time_lines(&without_volatile_tags);
    let collapsed_rem = collapse_empty_wrapper_blocks(
        &without_dsh_clock,
        "<system-reminder>",
        "</system-reminder>",
    );
    collapse_empty_wrapper_blocks(
        &collapsed_rem,
        "<developer_instructions>",
        "</developer_instructions>",
    )
}

fn strip_dsh_sampled_time_lines(input: &str) -> std::borrow::Cow<'_, str> {
    if !input.contains("Time sampled while preparing turn ")
        && !input.contains("Browser time zone for this request:")
        && !input.contains("Elapsed since the preceding model-visible message:")
    {
        return std::borrow::Cow::Borrowed(input);
    }
    let mut out = String::with_capacity(input.len());
    for line in input.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed.starts_with("Time sampled while preparing turn ")
            || trimmed.starts_with("Browser time zone for this request:")
            || trimmed.starts_with("Elapsed since the preceding model-visible message:")
        {
            continue;
        }
        out.push_str(line);
    }
    std::borrow::Cow::Owned(out)
}

fn collapse_empty_wrapper_blocks(input: &str, open: &str, close: &str) -> String {
    if !input.contains(open) {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find(open) {
        let Some((before, after_open_pos)) = rest.split_at_checked(start) else {
            break;
        };
        out.push_str(before);
        let Some((_, inside_and_after)) = after_open_pos.split_at_checked(open.len()) else {
            rest = "";
            break;
        };
        if let Some(end) = inside_and_after.find(close) {
            let Some((inside, with_close)) = inside_and_after.split_at_checked(end) else {
                rest = "";
                break;
            };
            let Some((_, after_close)) = with_close.split_at_checked(close.len()) else {
                rest = "";
                break;
            };
            if !inside.trim().is_empty() {
                out.push_str(open);
                out.push_str(inside);
                out.push_str(close);
            }
            rest = after_close;
        } else {
            out.push_str(after_open_pos);
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

fn strip_billing_and_cch_tokens(input: &str) -> String {
    let lower_probe_needed = input.contains("x-anthropic-billing-header")
        || input.contains("X-Anthropic-Billing-Header")
        || input.contains("cch=");
    if !lower_probe_needed {
        return input.to_owned();
    }

    let mut out = String::with_capacity(input.len());
    let mut first = true;
    for line in input.lines() {
        let trimmed_start = line.trim_start();
        if trimmed_start
            .get(..27)
            .is_some_and(|p| p.eq_ignore_ascii_case("x-anthropic-billing-header:"))
        {
            continue;
        }
        if !first {
            out.push('\n');
        }
        first = false;
        if line.contains("cch=") {
            out.push_str(&strip_inline_cch(line));
        } else {
            out.push_str(line);
        }
    }
    out
}

fn strip_inline_cch(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(pos) = rest.find("cch=") {
        let Some((before, from_cch)) = rest.split_at_checked(pos) else {
            break;
        };
        // Only strip when `cch=` is a standalone token boundary (start of string or preceded by whitespace/`;`/`,`)
        let valid_boundary = before
            .chars()
            .next_back()
            .is_none_or(|ch| ch.is_whitespace() || matches!(ch, ';' | ',' | '(' | '[' | '|'));
        let Some((_, after_eq)) = from_cch.split_at_checked(4) else {
            break;
        };
        let hex_len = after_eq.bytes().take_while(u8::is_ascii_hexdigit).count();
        if valid_boundary && (4..=16).contains(&hex_len) {
            out.push_str(before.trim_end_matches(' '));
            let Some((_, mut after_hex)) = after_eq.split_at_checked(hex_len) else {
                rest = "";
                break;
            };
            if let Some(stripped_semi) = after_hex.strip_prefix(';') {
                after_hex = stripped_semi.strip_prefix(' ').unwrap_or(stripped_semi);
            }
            rest = after_hex;
        } else {
            out.push_str(before);
            out.push_str("cch=");
            rest = after_eq;
        }
    }
    out.push_str(rest);
    out
}

pub(super) fn strip_tag_blocks(input: &str, open_tag: &str, close_tag: &str) -> String {
    if !input.contains(open_tag) {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find(open_tag) {
        let Some((before, after_start)) = rest.split_at_checked(start) else {
            break;
        };
        out.push_str(before);
        let Some((_, inside_and_after)) = after_start.split_at_checked(open_tag.len()) else {
            rest = "";
            break;
        };
        if let Some(end) = inside_and_after.find(close_tag) {
            let Some((_, after_close)) = inside_and_after.split_at_checked(end + close_tag.len())
            else {
                rest = "";
                break;
            };
            rest = after_close;
        } else {
            out.push_str(after_start);
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}
