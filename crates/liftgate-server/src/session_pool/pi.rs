//! Scoped Pi checkouts share the normal lease lifecycle, but must never be
//! found through a model-agnostic, normalized prefix or restart index.
use super::*;
use liftgate_pi_replay::Replay;
use liftgate_types::{
    canonical::{CanonicalPart, PiReplayMarker},
    telemetry::{CacheMissDetails, CacheMissReason, PriorSessionState},
};
use std::collections::HashSet;

pub(crate) enum PiCheckout<B: AcpBackend> {
    Idle(IdleCheckoutGuard<B>),
    Suspended(SuspendedCheckoutGuard<B>),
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

impl PoolInner {
    pub(super) fn pi_workspace_for(&self, provider: &str, marker: &PiReplayMarker) -> Option<bool> {
        self.pi_predecessor(provider, |prior| prior.precedes(marker))
            .ok()
            .map(|entry| entry.config.client_workspace)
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
        let mut candidates = idle.chain(suspended);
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
        let Predecessor {
            index,
            proof,
            model,
            config,
            pending,
        } = pool.pi_predecessor(provider, |prior| current.follows(prior))?;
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
