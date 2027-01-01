//! Small, single-use proofs for client tools that outlive the local PTY.
//! A proof can admit an entire, independently validated history to P2.
//! It cannot revive a dead MCP channel, authorize a tool or deliver a result.
use super::{
    CanonicalPart, CanonicalRole, ConversationHashes, DialectSessionHandle, PooledDialectSession,
    StatefulLookup, normalize_tool_call_stem,
};
use liftgate_types::session_key::{ConversationHash, pending_tool_digest};
use std::collections::{HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

const LIMIT: usize = 512;
const LIFETIME: Duration = Duration::from_secs(30 * 60);

#[derive(Default)]
pub(super) struct Retired(VecDeque<Binding>);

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
    results_only: bool,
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
        let results_only = all[delta..].iter().all(|m| {
            m.role == CanonicalRole::User
                && m.parts.iter().all(|p| {
                    matches!(
                        p,
                        CanonicalPart::ToolResult { .. }
                            | CanonicalPart::ImageBase64 {
                                in_tool_result: true,
                                ..
                            }
                    )
                })
        });
        Some(Self {
            parent,
            scope: &link.scope,
            batch: pending_tool_digest(&all[last])?,
            delta,
            results_only,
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
    // instructions and thread. It may only deliver the results themselves.
    pub(super) fn live(
        &self,
        hashes: &ConversationHashes,
        entry: &PooledDialectSession,
    ) -> Option<usize> {
        (self.results_only
            && entry.waiting_usage.as_deref() == Some(self.parent)
            && entry.codex_thread.as_deref()?.strip_prefix("lg-service/")? == self.scope
            && self.matches(hashes, entry.conversation_len, entry.waiting_batch))
        .then_some(self.delta)
    }
}

impl Retired {
    pub fn forget(&mut self, provider: &str) {
        self.0.retain(|b| b.instance != provider);
    }

    fn prune(&mut self) {
        let now = Instant::now();
        while self.0.front().is_some_and(|b| b.until <= now) {
            self.0.pop_front();
        }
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
        if self.0.len() >= LIMIT {
            self.0.pop_front();
        }
        self.0.push_back(Binding {
            claim: Default::default(),
            until: Instant::now() + LIFETIME,
            instance: session.provider_id.clone(),
            generation: session.account_generation,
            model: session.handle.active_model().to_owned(),
            system: session.system_fingerprint,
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
    ) -> Option<Claim> {
        self.prune();
        let link = lookup.request.recovery.as_ref()?;
        let parent = link.source_usage_id.as_deref()?;
        if link.source != "liftgate" || link.ownership != "verified" || link.usage_id == parent {
            return None;
        }
        let mut matches = self.0.iter().enumerate().filter(|(_, b)| {
            parent == b.previous_usage
                && b.instance == lookup.provider_id
                && b.generation == lookup.account_generation
                && b.model == lookup.model
                && b.system == lookup.system_fingerprint
                && lookup.request.codex_thread.as_ref() == Some(&b.thread)
                && b.thread.strip_prefix("lg-service/") == Some(link.scope.as_str())
                && (hashes.after(b.prefix.0, b.prefix.1).is_some()
                    || compact.is_some_and(|c| c.matches(hashes, b.prefix.0, b.batch)))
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
        self.0.get_mut(i)?.claim = Arc::downgrade(&claim.0);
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
        let rows = &mut pool.retired.0;
        rows.iter()
            .position(|b| b.claim.ptr_eq(&key))
            .and_then(|i| rows.remove(i))
            .map(|binding| binding.previous_usage)
    }
}
