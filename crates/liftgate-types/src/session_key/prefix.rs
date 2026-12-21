//! In-process fingerprints that decide whether a warm provider session continues a request:
//! the conversation it has seen, and the system instructions it was started with.

use std::hash::{DefaultHasher, Hash as _, Hasher as _};

use crate::canonical::{CanonicalMessage, CanonicalPart, CanonicalRole};

/// Strips the `toolu_` / `call_` prefix harnesses add when rewriting provider call ids.
#[must_use]
pub fn normalize_tool_call_stem(call_id: &str) -> &str {
    call_id
        .strip_prefix("toolu_")
        .or_else(|| call_id.strip_prefix("call_"))
        .unwrap_or(call_id)
}

/// Computes a stable 64-bit fingerprint for normalized conversation prefix matching.
#[must_use]
pub fn hash_conversation_prefix(messages: &[CanonicalMessage]) -> u64 {
    let mut hasher = DefaultHasher::new();
    messages.len().hash(&mut hasher);
    for msg in messages {
        match msg.role {
            CanonicalRole::User => 1u8.hash(&mut hasher),
            CanonicalRole::Assistant => 2u8.hash(&mut hasher),
        }
        for part in &msg.parts {
            match part {
                CanonicalPart::Text(t) => {
                    let stable = super::strip_unstable_harness_noise(t);
                    10u8.hash(&mut hasher);
                    stable.trim().hash(&mut hasher);
                }
                CanonicalPart::ImageBase64 {
                    media_type, data, ..
                } => {
                    11u8.hash(&mut hasher);
                    media_type.hash(&mut hasher);
                    data.len().hash(&mut hasher);
                }
                CanonicalPart::ToolCall {
                    call_id,
                    name,
                    arguments: _,
                    is_custom: _,
                } => {
                    12u8.hash(&mut hasher);
                    normalize_tool_call_stem(call_id).hash(&mut hasher);
                    name.hash(&mut hasher);
                }
                CanonicalPart::ToolResult {
                    call_id,
                    output,
                    is_error,
                } => {
                    13u8.hash(&mut hasher);
                    normalize_tool_call_stem(call_id).hash(&mut hasher);
                    output.len().hash(&mut hasher);
                    is_error.hash(&mut hasher);
                }
                CanonicalPart::Reasoning(_)
                | CanonicalPart::SignedThinking { .. }
                | CanonicalPart::RedactedThinking { .. } => {}
            }
        }
    }
    hasher.finish()
}

/// Computes a stable 64-bit fingerprint for system instructions.
#[must_use]
pub fn hash_system_instructions(sys: Option<&str>, hosted_web: bool) -> u64 {
    let mut hasher = DefaultHasher::new();
    // CLI web access is set when starting the thread, not on individual prompts. An
    // otherwise identical prompt must not reuse a process with a different permission.
    hosted_web.hash(&mut hasher);
    if let Some(s) = sys {
        let stable = super::strip_unstable_harness_noise(s);
        stable.trim().hash(&mut hasher);
    }
    hasher.finish()
}
