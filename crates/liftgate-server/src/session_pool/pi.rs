//! Scoped Pi checkouts share the normal lease lifecycle, but must never be
//! found through a model-agnostic, normalized prefix or restart index.
use super::*;
use liftgate_pi_replay::Replay;
use liftgate_resumable_sessions::{MAX_RECORD_BYTES, MAX_RETAINED_BYTES, ResumableSessionRecord};
use liftgate_types::{
    canonical::{CanonicalPart, PiReplayMarker},
    telemetry::{CacheMissDetails, CacheMissReason, PriorSessionState},
};
use std::collections::HashSet;

pub(crate) enum PiCheckout<B: AcpBackend> {
    Idle(IdleCheckoutGuard<B>),
    Suspended(SuspendedCheckoutGuard<B>),
    /// The worker is gone. `session/resume` has to restore the session first.
    Stored(ResumableSessionRecord),
}

/// Completed branches whose sessions `session/resume` can restore after the
/// pool closed them. They stay in memory with their proof, and out of the
/// restart ledger and every prefix lookup.
#[derive(Default)]
pub(super) struct StoredBranches(VecDeque<StoredBranch>);

struct StoredBranch {
    record: ResumableSessionRecord,
    proof: Replay,
}

const MAX_STORED_BRANCHES: usize = 16;
const _: () = assert!(
    MAX_STORED_BRANCHES * MAX_RECORD_BYTES <= MAX_RETAINED_BYTES,
    "stored branches must fit the byte budget of the restart ledger"
);

impl StoredBranches {
    pub(super) fn remember(&mut self, record: ResumableSessionRecord, proof: Replay) {
        self.forget(record.session_id.as_str());
        let bytes = record
            .estimated_bytes()
            .saturating_add(proof.retained_bytes());
        if bytes > MAX_RECORD_BYTES {
            return;
        }
        if self.0.len() >= MAX_STORED_BRANCHES {
            self.0.pop_front();
        }
        self.0.push_back(StoredBranch { record, proof });
    }

    pub(super) fn forget(&mut self, session_id: &str) {
        self.0
            .retain(|branch| branch.record.session_id.as_str() != session_id);
    }

    pub(super) fn retain_providers(&mut self, mut keep: impl FnMut(&str) -> bool) {
        self.0.retain(|branch| keep(&branch.record.provider_id));
    }

    fn find(
        &self,
        provider: &str,
        matches: impl Fn(&Replay) -> bool,
    ) -> Result<(usize, &StoredBranch), CacheMissDetails> {
        let owned = |branch: &StoredBranch| branch.record.provider_id == provider;
        unique(
            self.0
                .iter()
                .enumerate()
                .filter(|(_, branch)| owned(branch) && matches(&branch.proof)),
        )
    }

    fn take(
        &mut self,
        provider: &str,
        matches: impl Fn(&Replay) -> bool,
    ) -> Result<StoredBranch, CacheMissDetails> {
        let (index, _) = self.find(provider, matches)?;
        self.0.remove(index).ok_or_else(missing)
    }
}

struct Predecessor<'a> {
    index: usize,
    proof: &'a Replay,
    model: &'a ModelId,
    config: ResumableSessionConfig,
    pending: Option<&'a [PendingMcpCallInfo]>,
}

fn missing() -> CacheMissDetails {
    CacheMissDetails {
        prior_session_state: PriorSessionState::Missing,
        ..Default::default()
    }
}

fn unique<T>(mut candidates: impl Iterator<Item = T>) -> Result<T, CacheMissDetails> {
    let entry = candidates.next().ok_or_else(missing)?;
    if candidates.next().is_some() {
        return Err(CacheMissDetails {
            prior_session_state: PriorSessionState::Ambiguous,
            close_reason: CacheMissReason::Ambiguous,
            ..Default::default()
        });
    }
    Ok(entry)
}

fn is_missing(miss: &CacheMissDetails) -> bool {
    miss.prior_session_state == PriorSessionState::Missing
}

impl PoolInner {
    pub(super) fn pi_workspace_for(&self, provider: &str, marker: &PiReplayMarker) -> Option<bool> {
        let precedes = |prior: &Replay| prior.precedes(marker);
        let config = match self.pi_predecessor(provider, precedes) {
            Ok(live) => live.config,
            Err(miss) if is_missing(&miss) => {
                let (_, stored) = self.pi_branches.find(provider, precedes).ok()?;
                stored.record.config
            }
            Err(_) => return None,
        };
        Some(config.client_workspace)
    }

    fn pi_predecessor(
        &self,
        provider: &str,
        matches: impl Fn(&Replay) -> bool,
    ) -> Result<Predecessor<'_>, CacheMissDetails> {
        let idle = self
            .idle_sessions
            .iter()
            .enumerate()
            .filter_map(|(index, e)| {
                let proof = e.pi_replay.as_ref()?;
                (e.provider_id == provider && matches(proof)).then_some(Predecessor {
                    index,
                    proof,
                    model: &e.model_id,
                    config: e.resumable_config,
                    pending: None,
                })
            });
        let suspended =
            self.suspended_sessions
                .iter()
                .enumerate()
                .filter_map(|(index, e)| {
                    let proof = e.pi_replay.as_ref()?;
                    (e.provider_id == provider && !e.cmd_tx.is_closed() && matches(proof))
                        .then_some(Predecessor {
                            index,
                            proof,
                            model: &e.model_id,
                            config: e.resumable_config,
                            pending: Some(&e.pending_calls),
                        })
                });
        unique(idle.chain(suspended))
    }
}

impl SessionPool {
    /// Check and remove the unique predecessor under one lock. A rejected
    /// transcript also consumes it so a stale response cannot claim it later.
    pub(crate) fn checkout_pi<B: AcpBackend>(
        self: &Arc<Self>,
        backend: Arc<B>,
        provider: &str,
        current: &Replay,
        assistant: &CanonicalMessage,
        delta: &[CanonicalMessage],
        compatible: impl Fn(&ModelId, ResumableSessionConfig) -> bool,
    ) -> Result<PiCheckout<B>, CacheMissDetails> {
        // XML calls complete the prompt and park an idle session. Their IDs
        // are in the assistant message covered by the replay proof. For MCP
        // the same set must also match the live responder handles.
        let mut declared = HashSet::new();
        let unique_calls = assistant.parts.iter().all(|part| match part {
            CanonicalPart::ToolCall { call_id, .. } => {
                !call_id.is_empty() && declared.insert(call_id.as_str())
            }
            _ => true,
        });
        let mut results = delta.iter().flat_map(|m| &m.parts).filter_map(|part| {
            if let CanonicalPart::ToolResult { call_id, .. } = part {
                Some(call_id.as_str())
            } else {
                None
            }
        });
        let mut ids = HashSet::new();
        let matched = unique_calls && results.all(|id| ids.insert(id)) && ids == declared;
        let mut pool = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        pool.purge_closed_suspended();
        let follows = |prior: &Replay| current.follows(prior);
        let Predecessor {
            index,
            proof,
            model,
            config,
            pending,
        } = match pool.pi_predecessor(provider, follows) {
            Ok(live) => live,
            // The pool closed the worker of a completed branch. Its record
            // must pass the same checks, and is consumed either way.
            Err(miss) if is_missing(&miss) => {
                let StoredBranch { record, proof } = pool.pi_branches.take(provider, follows)?;
                let same_config = record.config.client_workspace == backend.uses_client_workspace()
                    && compatible(&record.model_id, record.config);
                current.check(&proof, PriorSessionState::Idle, same_config, matched)?;
                return Ok(PiCheckout::Stored(record));
            }
            Err(miss) => return Err(miss),
        };
        let state = if pending.is_some() {
            PriorSessionState::Suspended
        } else {
            PriorSessionState::Idle
        };
        // A worker upgrade or eviction can race the owner lookup. Never
        // remove or abort an ACP session through another worker.
        if config.client_workspace != backend.uses_client_workspace() {
            return Err(CacheMissDetails {
                prior_session_state: state,
                close_reason: CacheMissReason::ConfigurationChanged,
                ..Default::default()
            });
        }
        let pending_match = matched
            && pending.is_none_or(|calls| {
                calls.len() == ids.len() && calls.iter().all(|c| ids.remove(c.call_id.as_str()))
            });
        let comparison = current.check(proof, state, compatible(model, config), pending_match);
        let (checkout, bytes) = if pending.is_some() {
            let entry = pool.suspended_sessions.remove(index).ok_or_else(missing)?;
            let bytes = entry.retained_bytes;
            (
                PiCheckout::Suspended(SuspendedCheckoutGuard::new(
                    entry,
                    Arc::clone(self),
                    backend,
                )),
                bytes,
            )
        } else {
            let entry = pool.idle_sessions.remove(index).ok_or_else(missing)?;
            // Take the stored copy under the same lock, so a duplicate request
            // cannot restore a session that this one is about to prompt.
            pool.pi_branches.forget(entry.session_id.as_str());
            let bytes = entry.retained_bytes;
            if comparison.is_ok() {
                pool.total_sessions_reused += 1;
            }
            (
                PiCheckout::Idle(IdleCheckoutGuard::new(entry, Arc::clone(self), backend)),
                bytes,
            )
        };
        pool.last_activity_unix_ms = unix_timestamp_ms();
        pool.retained_idle_bytes = pool.retained_idle_bytes.saturating_sub(bytes);
        drop(pool);
        if let Err(miss) = comparison {
            match checkout {
                PiCheckout::Stored(_) => {}
                PiCheckout::Idle(guard) => guard.into_lease_guard(0).0.finish_ephemeral(),
                PiCheckout::Suspended(guard) => {
                    let backend = Arc::clone(&guard.backend);
                    let entry = guard.take_for_unwind();
                    backend.abort_session_nonblocking(&entry.session_id);
                }
            }
            return Err(miss);
        }
        Ok(checkout)
    }
}
