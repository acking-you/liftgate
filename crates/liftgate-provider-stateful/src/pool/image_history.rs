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
        // A moving screenshot window can coincide with appended CC system
        // notes. Verify the pre-pruning parent and the assistant at the
        // original boundary. Only the validated tail is delivered as delta.
        let delta = hashes.end(expected.0);
        let [.., assistant] = messages.get(..delta).ok_or(Why::HistoryLength)? else {
            return Err(Why::HistoryLength);
        };
        let tail = &messages[delta..];
        if tail.is_empty() || self.messages.checked_add(1 + tail.len()) != Some(h.messages) {
            return Err(Why::HistoryLength);
        }
        if assistant.role != CanonicalRole::Assistant || batch.is_none() || batch != expected.1 {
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
        let added = super::retired::result_images(tail).ok_or(Why::NotResultsOnly)?;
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
