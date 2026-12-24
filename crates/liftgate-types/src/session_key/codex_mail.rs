//! A collab mailbox notification may interrupt a Codex wait before its
//! call and result enter the client's history. Preserve the client's real
//! transcript. Only the paused provider needs a reply to its outstanding RPC.

use std::sync::Arc;

use super::{
    CanonicalMessage, CanonicalPart, CanonicalRole, ConversationHash, Digest, Sha256,
    feed_message_hash,
};
use crate::canonical::NormalizedTurnRequest;

/// Secondary lookup key kept only for a single pending Codex wait.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexWait {
    thread: Arc<str>,
    prefix: ConversationHash,
}

/// Typed mail at the end of a full-history Responses request.
pub struct CodexDelivery<'a> {
    pub key: CodexWait,
    messages: &'a [CanonicalMessage],
}

impl CodexWait {
    fn key(
        req: &NormalizedTurnRequest,
        model: &str,
        messages: &[CanonicalMessage],
        visible: Option<&CanonicalMessage>,
    ) -> Option<Self> {
        let thread = req.codex_thread.clone()?;
        let mut hash = Sha256::new();
        for field in [
            model,
            req.model_selection_effort().map_or("", |e| e.as_suffix()),
            req.system_instructions.as_deref().unwrap_or_default(),
        ] {
            hash.update(field.len().to_le_bytes());
            hash.update(field.as_bytes());
        }
        let history = super::ResentHistory::of(messages);
        for message in messages.iter().chain(visible) {
            feed_message_hash(history, &mut hash, message);
            // A fork may have identical prompts and outputs but different tool calls.
            for part in &message.parts {
                if let CanonicalPart::ToolCall { call_id, .. }
                | CanonicalPart::ToolResult { call_id, .. } = part
                {
                    hash.update(call_id.len().to_le_bytes());
                    hash.update(call_id.as_bytes());
                }
            }
        }
        Some(Self {
            thread,
            prefix: hash.finalize().into(),
        })
    }

    /// A wait cannot stand in for a command, approval, or a parallel call.
    #[must_use]
    pub fn pending(
        req: &NormalizedTurnRequest,
        model: &str,
        messages: &[CanonicalMessage],
        reply: &CanonicalMessage,
    ) -> Option<Self> {
        req.codex_thread.as_ref()?;
        let (
            CanonicalPart::ToolCall {
                name,
                is_custom: false,
                ..
            },
            earlier,
        ) = reply.parts.split_last()?
        else {
            return None;
        };
        if !matches!(name.as_str(), "collaboration.wait_agent" | "wait_agent")
            || earlier
                .iter()
                .any(|p| !matches!(p, CanonicalPart::Text(_) | CanonicalPart::Reasoning(_)))
        {
            return None;
        }
        // Codex retains any commentary that preceded the interrupted call.
        let visible = earlier
            .iter()
            .any(|p| matches!(p, CanonicalPart::Text(_)))
            .then(|| CanonicalMessage {
                role: CanonicalRole::Assistant,
                parts: earlier
                    .iter()
                    .filter(|p| matches!(p, CanonicalPart::Text(_)))
                    .cloned()
                    .collect(),
            });
        Self::key(req, model, messages, visible.as_ref())
    }

    /// Never infer mail from user-supplied markup, session aliases or a
    /// previous response ID. A normal tool return uses the usual ID path.
    #[must_use]
    pub fn delivery<'a>(req: &'a NormalizedTurnRequest, model: &str) -> Option<CodexDelivery<'a>> {
        if req.trailing_agent_messages == 0 || req.previous_response_id.is_some() {
            return None;
        }
        let start = req
            .messages
            .len()
            .checked_sub(req.trailing_agent_messages)?;
        let (prefix, messages) = req.messages.split_at_checked(start)?;
        if prefix.is_empty() || !messages.iter().all(|m| m.role == CanonicalRole::User && matches!(m.parts.as_slice(),[CanonicalPart::Text(t)] if t.starts_with("<agent_message") && t.ends_with("</agent_message>"))) {
            return None;
        }
        Some(CodexDelivery {
            key: Self::key(req, model, prefix, None)?,
            messages,
        })
    }
}

impl CodexDelivery<'_> {
    #[must_use]
    pub const fn message_count(&self) -> usize {
        self.messages.len()
    }

    /// Build an ephemeral reply for the parked RPC, retaining attribution.
    #[must_use]
    pub fn reply(&self, call_id: &str) -> CanonicalMessage {
        let mut output = String::new();
        for message in self.messages {
            if let [CanonicalPart::Text(text)] = message.parts.as_slice() {
                if !output.is_empty() {
                    output.push_str("\n\n");
                }
                output.push_str(text);
            }
        }
        CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::ToolResult {
                call_id: call_id.to_owned(),
                output,
                is_error: false,
            }],
        }
    }
}
