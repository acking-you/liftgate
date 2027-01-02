//! A gateway may drop its oldest screenshot as a new tool result arrives.
//! A live MCP waiter already has that screenshot. Only accept the original
//! pre-pruning prefix and the exact batch that created this waiter.
use super::{ConversationHashes, PooledDialectSession, StatefulDialect};
use liftgate_types::canonical::{
    CanonicalMessage, CanonicalPart, CanonicalRole, NormalizedTurnRequest, RecoveryLink,
    ToolMatchFailure, normalize_tool_call_stem,
};
use std::collections::HashSet;

#[derive(Clone)]
pub(super) struct Pending {
    usage: String,
    scope: String,
    full: String,
    messages: usize,
    input: usize,
    retained: usize,
}

impl PooledDialectSession {
    /// Forget the old binding at each check-in, including on completion.
    /// A detached checkpoint must never stand in for a pending MCP call.
    pub fn remember_pending_history(
        &mut self,
        link: Option<&RecoveryLink>,
        reply: Option<&CanonicalMessage>,
    ) {
        self.pruned_prefix_images = 0;
        self.image_history = None;
        self.waiting_usage = link
            .filter(|_| self.is_suspended())
            .map(|l| l.usage_id.clone());
        self.waiting_batch = reply
            .filter(|_| self.dialect == StatefulDialect::ClaudeCode && self.waiting_usage.is_some())
            .and_then(liftgate_types::session_key::pending_tool_digest);
        if self.dialect == StatefulDialect::ClaudeCode
            && self.is_suspended()
            && !self.pending_tool_call_ids.is_empty()
            && let Some(link) = link
            && let Some(h) = &link.image_history
        {
            self.image_history = Some(Pending {
                usage: link.usage_id.clone(),
                scope: link.scope.clone(),
                full: h.full.clone(),
                messages: h.messages,
                input: h.input,
                retained: h.retained,
            });
        }
    }

    #[must_use]
    pub const fn pruned_prefix_images(&self) -> usize {
        self.pruned_prefix_images
    }
}

impl Pending {
    /// Provider, login, instructions, thread, model and effort have already
    /// matched. The normal one-to-one pending ID check still follows this.
    pub(super) fn match_batch(
        &self,
        request: &NormalizedTurnRequest,
        messages: &[CanonicalMessage],
        hashes: &ConversationHashes,
        expected: (usize, Option<liftgate_types::session_key::ConversationHash>),
        supplied: &HashSet<&str>,
        batch: Option<liftgate_types::session_key::ConversationHash>,
    ) -> Result<usize, ToolMatchFailure> {
        use ToolMatchFailure as Why;
        let link = request.recovery.as_ref().ok_or(Why::ProofMissing)?;
        let h = link.image_history.as_ref().ok_or(Why::ProofMissing)?;
        if link.source != "liftgate"
            || link.ownership != "verified"
            || link.source_usage_id.as_deref() != Some(self.usage.as_str())
            || link.usage_id == self.usage
            || link.scope != self.scope
            || request.auxiliary_task.is_some()
            || request.referenced_scope.is_some()
        {
            return Err(Why::IssuerMismatch);
        }
        if h.parent.as_deref() != Some(self.full.as_str()) {
            return Err(Why::ParentMismatch);
        }
        // Count ingress messages against ingress messages. Normalization can
        // remove a developer-only message. Independently require exactly
        // one new canonical message after the live assistant's boundary.
        if self.messages.checked_add(2) != Some(h.messages)
            || hashes.end(expected.0).checked_add(1) != Some(messages.len())
        {
            return Err(Why::HistoryLength);
        }
        let [.., assistant, user] = messages else {
            return Err(Why::HistoryLength);
        };
        if assistant.role != CanonicalRole::Assistant
            || user.role != CanonicalRole::User
            || batch.is_none()
            || batch != expected.1
        {
            return Err(Why::BatchChanged);
        }
        let mut calls = HashSet::new();
        for part in &assistant.parts {
            if let CanonicalPart::ToolCall { call_id, .. } = part
                && !calls.insert(normalize_tool_call_stem(call_id))
            {
                return Err(Why::BatchChanged);
            }
        }
        if calls != *supplied {
            return Err(Why::BatchChanged);
        }
        let mut added = 0;
        for part in &user.parts {
            match part {
                CanonicalPart::ToolResult { .. } => {}
                CanonicalPart::ImageBase64 {
                    in_tool_result: true,
                    ..
                } => added += 1,
                // A changed instruction or an unrelated attachment must
                // never be mistaken for a screenshot from a pending tool.
                _ => return Err(Why::NotResultsOnly),
            }
        }
        if self.input.checked_add(added) != Some(h.input) || added > h.retained {
            return Err(Why::ImageCount);
        }
        // The byte budget can evict more than one old image, even if
        // only text was added. Never account for a new attachment as old.
        let removed = self
            .retained
            .checked_add(added)
            .and_then(|available| available.checked_sub(h.retained))
            .ok_or(Why::ImageCount)?;
        if removed == 0 {
            return Err(Why::PrefixChanged);
        }
        Ok(removed)
    }
}
