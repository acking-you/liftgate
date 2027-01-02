//! Small, single-use proofs for client tools that outlive the local PTY.
//! A proof can admit an entire, independently validated history to P2.
//! It cannot revive a dead MCP channel, authorize a tool or deliver a result.
use super::{
    CanonicalPart, CanonicalRole, ConversationHashes, DialectSessionHandle, PooledDialectSession,
    StatefulLookup, normalize_tool_call_stem,
};
use liftgate_types::canonical::{CanonicalMessage, ToolMatchFailure};
use liftgate_types::session_key::{ConversationHash, pending_tool_digest};
use std::collections::{HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

const LIMIT: usize = 512;
const LIFETIME: Duration = Duration::from_secs(30 * 60);

#[derive(Default)]
pub(super) struct Retired {
    pending: VecDeque<Binding>,
    received: VecDeque<Receipt>,
}

// Diagnostic tombstones only. A duplicate cannot consume a different
// waiter, reconstruct an answer, or authorize a fresh MCP turn.
struct Receipt {
    until: Instant,
    instance: String,
    generation: u64,
    thread: Arc<str>,
    parent: String,
    batch: ConversationHash,
}

/// A weak reservation leaves the original expiry and revocation in the pool.
/// Dropping the sole strong reference releases an unsubmitted batch.
pub struct Claim(Arc<()>);

struct Binding {
    claim: std::sync::Weak<()>,
    until: Instant,
    instance: String,
    generation: u64,
    model: String,
    system: u64,
    tools: u64,
    image: Option<super::image_history::Pending>,
    thread: Arc<str>,
    previous_usage: String,
    prefix: (usize, u64),
    batch: Option<ConversationHash>,
    ids: Vec<String>,
}

/// Claude Code may compact while a tool is running. The marker identifies
/// the shape only. Ownership requires the authenticated handoff, a shorter
/// prefix and an independent digest of the original assistant calls.
pub(super) struct Compact<'a> {
    parent: &'a str,
    scope: &'a str,
    batch: ConversationHash,
    delta: usize,
    live_tail: bool,
}

// CC can attach a reminder and developer context after the results while
// compacting. These go through the normal follow-up queue, never into MCP.
// A wrapper is only a shape check. The issuer, scope and exact calls must
// independently match. Do not reorder interleaved notes and results.
pub(super) fn result_images(messages: &[CanonicalMessage]) -> Option<usize> {
    let mut images = 0;
    let mut result = false;
    let mut notes = 0usize;
    for msg in messages {
        if msg.role != CanonicalRole::User || msg.parts.is_empty() {
            return None;
        }
        let mut attached = false;
        for part in &msg.parts {
            match part {
                CanonicalPart::ToolResult { .. } if notes == 0 => {
                    result = true;
                    attached = true;
                }
                CanonicalPart::ImageBase64 {
                    in_tool_result: true,
                    ..
                } if attached => images += 1,
                CanonicalPart::Text(t) if result => {
                    attached = false;
                    let text = t.trim();
                    if !(text.starts_with("<system-reminder>")
                        && text.ends_with("</system-reminder>")
                        || text.starts_with("<developer_instructions>")
                            && text.ends_with("</developer_instructions>"))
                    {
                        return None;
                    }
                    notes = notes.saturating_add(text.len()).saturating_add(2);
                    if notes > liftgate_claude_tui::MAX_INPUT {
                        return None;
                    }
                }
                _ => return None,
            }
        }
    }
    result.then_some(images)
}

impl<'a> Compact<'a> {
    // Run before locking the pool. Never parse tool JSON under its mutex.
    pub(super) fn inspect(lookup: &StatefulLookup<'a>) -> Option<Self> {
        let req = lookup.request;
        let link = req.recovery.as_ref()?;
        let parent = link.source_usage_id.as_deref()?;
        if link.source != "liftgate"
            || link.ownership != "verified"
            || link.usage_id == parent
            || req.previous_response_id.is_some()
            || req.auxiliary_task.is_some()
            || req.referenced_scope.is_some()
        {
            return None;
        }
        let all = lookup.conv_msgs;
        let last = all
            .iter()
            .rposition(|m| m.role == CanonicalRole::Assistant)?;
        let delta = last + 1;
        if delta >= all.len() || !all[..last].iter().take(3).any(|m| {
            m.role == CanonicalRole::User && m.parts.iter().any(|p| {
                matches!(p, CanonicalPart::Text(t)
                    if t.starts_with("This session is being continued from a previous conversation that ran out of context")
                        && t.as_bytes().windows(8).take(1024).any(|w| w == b"Summary:"))
            })
        }) {
            return None;
        }
        Some(Self {
            parent,
            scope: &link.scope,
            batch: pending_tool_digest(&all[last])?,
            delta,
            live_tail: result_images(&all[delta..]).is_some(),
        })
    }

    fn matches(
        &self,
        hashes: &ConversationHashes,
        len: usize,
        batch: Option<ConversationHash>,
    ) -> bool {
        hashes.len() < len && batch == Some(self.batch)
    }

    // The live path already checked provider, generation, effective model,
    // instructions, thread and the shortened history.
    pub(super) fn live(&self, entry: &PooledDialectSession) -> Result<usize, ToolMatchFailure> {
        if entry
            .codex_thread
            .as_deref()
            .and_then(|v| v.strip_prefix("lg-service/"))
            != Some(self.scope)
        {
            return Err(ToolMatchFailure::IssuerMismatch);
        }
        if entry.waiting_usage.as_deref() != Some(self.parent) {
            return Err(ToolMatchFailure::ParentMismatch);
        }
        if entry.waiting_batch != Some(self.batch) {
            return Err(ToolMatchFailure::BatchChanged);
        }
        if !self.live_tail {
            return Err(ToolMatchFailure::NotResultsOnly);
        }
        Ok(self.delta)
    }
}

impl Retired {
    pub fn forget(&mut self, provider: &str) {
        self.pending.retain(|b| b.instance != provider);
        self.received.retain(|b| b.instance != provider);
    }

    fn prune(&mut self) {
        let now = Instant::now();
        while self.pending.front().is_some_and(|b| b.until <= now) {
            self.pending.pop_front();
        }
        while self.received.front().is_some_and(|b| b.until <= now) {
            self.received.pop_front();
        }
    }

    fn remember(&mut self, receipt: Receipt) {
        self.prune();
        if self.received.len() >= LIMIT {
            self.received.pop_front();
        }
        self.received.push_back(receipt);
    }

    pub fn record_receipt(&mut self, session: &PooledDialectSession) {
        if let (Some(thread), Some(parent), Some(batch)) = (
            &session.codex_thread,
            &session.waiting_usage,
            session.waiting_batch,
        ) && thread.starts_with("lg-service/")
        {
            self.remember(Receipt {
                until: Instant::now() + LIFETIME,
                instance: session.provider_id.clone(),
                generation: session.account_generation,
                thread: thread.clone(),
                parent: parent.clone(),
                batch,
            });
        }
    }

    pub fn received(
        &mut self,
        lookup: &StatefulLookup<'_>,
        batch: Option<ConversationHash>,
    ) -> bool {
        let req = lookup.request;
        let Some(link) = req.recovery.as_ref() else {
            return false;
        };
        self.prune();
        link.source == "liftgate"
            && link.ownership == "verified"
            && self.received.iter().any(|r| {
                link.source_usage_id.as_deref() == Some(&r.parent)
                    && link.usage_id != r.parent
                    && r.instance == lookup.provider_id
                    && r.generation == lookup.account_generation
                    && req.codex_thread.as_ref() == Some(&r.thread)
                    && r.thread.strip_prefix("lg-service/") == Some(link.scope.as_str())
                    && batch == Some(r.batch)
            })
    }

    // Called under the same lock as the eviction. Removal for revocation,
    // manual cleanup, cancellation or a disconnected peer never comes here.
    pub fn expire(&mut self, session: &PooledDialectSession) {
        let (
            Some(thread),
            Some(usage),
            DialectSessionHandle::ClaudeCode {
                stop,
                bridge_closed,
                ..
            },
        ) = (
            &session.codex_thread,
            &session.waiting_usage,
            &session.handle,
        )
        else {
            return;
        };
        let ids = &session.pending_tool_call_ids;
        if stop.is_cancelled()
            || bridge_closed.is_cancelled()
            || session.peer.is_closed()
            || !session.is_suspended()
            || !thread.starts_with("lg-service/")
            || !(1..=128).contains(&ids.len())
            || session.conversation_len == 0
            || ids.iter().any(|id| id.len() > 128)
        {
            return;
        }
        self.prune();
        if self.pending.len() >= LIMIT {
            self.pending.pop_front();
        }
        self.pending.push_back(Binding {
            claim: Default::default(),
            until: Instant::now() + LIFETIME,
            instance: session.provider_id.clone(),
            generation: session.account_generation,
            model: session.handle.active_model().to_owned(),
            system: session.system_fingerprint,
            tools: session.tools_fingerprint,
            image: session.image_history.clone(),
            thread: thread.clone(),
            previous_usage: usage.clone(),
            prefix: (session.conversation_len, session.conversation_hash),
            batch: session.waiting_batch,
            ids: ids.clone(),
        });
    }

    pub fn claim(
        &mut self,
        lookup: &StatefulLookup<'_>,
        hashes: &ConversationHashes,
        supplied: &HashSet<&str>,
        compact: Option<&Compact<'_>>,
        batch: Option<ConversationHash>,
    ) -> Option<Claim> {
        self.prune();
        let link = lookup.request.recovery.as_ref()?;
        let parent = link.source_usage_id.as_deref()?;
        if link.source != "liftgate" || link.ownership != "verified" || link.usage_id == parent {
            return None;
        }
        let mut matches = self.pending.iter().enumerate().filter(|(_, b)| {
            parent == b.previous_usage
                && b.instance == lookup.provider_id
                && b.generation == lookup.account_generation
                && b.model == lookup.model
                && b.system == lookup.system_fingerprint
                && b.tools == lookup.tools_fingerprint
                && lookup.request.codex_thread.as_ref() == Some(&b.thread)
                && b.thread.strip_prefix("lg-service/") == Some(link.scope.as_str())
                && (hashes.after(b.prefix.0, b.prefix.1).is_some()
                    || compact.is_some_and(|c| c.matches(hashes, b.prefix.0, b.batch))
                    || b.image.as_ref().is_some_and(|image| {
                        image
                            .match_batch(
                                lookup.request,
                                lookup.conv_msgs,
                                hashes,
                                (b.prefix.0, b.batch),
                                supplied,
                                batch,
                            )
                            .is_ok()
                    }))
                && b.ids.len() == supplied.len()
                && b.ids
                    .iter()
                    .all(|id| supplied.contains(normalize_tool_call_stem(id)))
        });
        let (i, binding) = matches.next()?;
        if binding.claim.strong_count() != 0 || matches.next().is_some() {
            return None;
        }
        let claim = Claim(Arc::new(()));
        self.pending.get_mut(i)?.claim = Arc::downgrade(&claim.0);
        Some(claim)
    }
}

impl super::StatefulSessionPool {
    pub fn consume_retired(&self, claim: Claim) -> Option<String> {
        let mut pool = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        pool.retired.prune();
        let key = Arc::downgrade(&claim.0);
        let rows = &mut pool.retired.pending;
        let binding = rows
            .iter()
            .position(|b| b.claim.ptr_eq(&key))
            .and_then(|i| rows.remove(i))?;
        if let Some(batch) = binding.batch {
            pool.retired.remember(Receipt {
                until: Instant::now() + LIFETIME,
                instance: binding.instance,
                generation: binding.generation,
                thread: binding.thread,
                parent: binding.previous_usage.clone(),
                batch,
            });
        }
        Some(binding.previous_usage)
    }
}
