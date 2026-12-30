//! Small, single-use proofs for client tools that outlive the local PTY.
//! A proof can admit an entire, independently validated history to P2.
//! It cannot revive a dead MCP channel, authorize a tool or deliver a result.
use super::{
    ConversationHashes, DialectSessionHandle, PooledDialectSession, StatefulLookup,
    normalize_tool_call_stem,
};
use std::collections::{HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

const LIMIT: usize = 512;
const LIFETIME: Duration = Duration::from_secs(30 * 60);

#[derive(Default)]
pub(super) struct Retired(VecDeque<Binding>);

struct Binding {
    until: Instant,
    instance: String,
    generation: u64,
    model: String,
    system: u64,
    thread: Arc<str>,
    previous_usage: String,
    prefix: (usize, u64),
    ids: Vec<String>,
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
        let (Some(thread), Some(usage), DialectSessionHandle::ClaudeCode { stop, .. }) = (
            &session.codex_thread,
            &session.waiting_usage,
            &session.handle,
        ) else {
            return;
        };
        let ids = &session.pending_tool_call_ids;
        if stop.is_cancelled()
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
            until: Instant::now() + LIFETIME,
            instance: session.provider_id.clone(),
            generation: session.account_generation,
            model: session.handle.active_model().to_owned(),
            system: session.system_fingerprint,
            thread: thread.clone(),
            previous_usage: usage.clone(),
            prefix: (session.conversation_len, session.conversation_hash),
            ids: ids.clone(),
        });
    }

    pub fn claim(
        &mut self,
        lookup: &StatefulLookup<'_>,
        hashes: &ConversationHashes,
        supplied: &HashSet<&str>,
    ) -> bool {
        self.prune();
        let Some(link) = &lookup.request.recovery else {
            return false;
        };
        let Some(parent) = link.source_usage_id.as_deref() else {
            return false;
        };
        if link.source != "liftgate" || link.ownership != "verified" || link.usage_id == parent {
            return false;
        }
        let mut matches = self.0.iter().enumerate().filter(|(_, b)| {
            parent == b.previous_usage
                && b.instance == lookup.provider_id
                && b.generation == lookup.account_generation
                && b.model == lookup.model
                && b.system == lookup.system_fingerprint
                && lookup.request.codex_thread.as_ref() == Some(&b.thread)
                && b.thread.strip_prefix("lg-service/") == Some(link.scope.as_str())
                && hashes.after(b.prefix.0, b.prefix.1).is_some()
                && b.ids.len() == supplied.len()
                && b.ids
                    .iter()
                    .all(|id| supplied.contains(normalize_tool_call_stem(id)))
        });
        let Some((i, _)) = matches.next() else {
            return false;
        };
        if matches.next().is_some() {
            return false;
        }
        self.0.remove(i).is_some()
    }
}
