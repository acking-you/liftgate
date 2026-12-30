use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use liftgate_resumable_sessions::{
    PreparedResumableSnapshot, ResumableSessionConfig, ResumableSessionLedger,
    ResumableSessionRecord,
};
use liftgate_types::session_key::format_conversation_hash_hex;
use serde_json::Map;
use tokio::sync::watch;

use super::IdleSessionEntry;

pub(super) fn open_resumable_ledger(path: &Path) -> ResumableSessionLedger {
    match ResumableSessionLedger::open(path) {
        Ok(ledger) => {
            if !ledger.is_empty() {
                tracing::info!(
                    path = %path.display(),
                    resumable_sessions = ledger.len(),
                    retained_bytes = ledger.retained_bytes(),
                    "loaded persisted resumable ACP sessions"
                );
            }
            ledger
        }
        Err(err) => {
            tracing::warn!(
                path = %path.display(),
                error = ?err,
                "ignoring invalid persisted resumable sessions store; starting empty"
            );
            ResumableSessionLedger::empty_at(path)
        }
    }
}

#[must_use]
pub(super) fn record_from_idle_entry(entry: &IdleSessionEntry) -> ResumableSessionRecord {
    ResumableSessionRecord {
        session_id: entry.session_id.clone(),
        provider_id: entry.provider_id.clone(),
        tool_nonce: Arc::clone(&entry.tool_nonce),
        system_append: Arc::clone(&entry.system_append),
        model_id: entry.model_id.clone(),
        post_turn_hash_hex: format_conversation_hash_hex(&entry.post_turn_hash),
        alt_post_turn_hash_hex: entry
            .alt_post_turn_hash
            .as_ref()
            .map(format_conversation_hash_hex),
        post_turn_dialogue_hash_hex: format_conversation_hash_hex(&entry.post_turn_dialogue_hash),
        declared_tools: Arc::from(entry.declared_tools.as_slice()),
        config: ResumableSessionConfig {
            called_mcp_tools: entry.resumable_config.called_mcp_tools
                || entry
                    .mcp_handle
                    .as_ref()
                    .is_some_and(|handle| handle.was_called()),
            ..entry.resumable_config
        },
        last_context_used: entry.last_context_used,
        total_prompt_tokens: entry.total_prompt_tokens,
        total_cached_read_tokens: entry.total_cached_read_tokens,
        message_count: entry.message_count,
        turn_count: entry.turn_count,
        created_at_unix_ms: entry.created_at_unix_ms,
        last_active_unix_ms: entry.last_active_unix_ms,
        extra: Map::new(),
    }
}

#[derive(Default)]
struct FlusherState {
    newest_seq: u64,
    waiting: Option<(u64, PreparedResumableSnapshot)>,
    running: bool,
}

/// Single-flight coalescing background writer for `resumable-sessions.json`.
///
/// Mutations on `SessionPool` enqueue cheap `Arc`-backed snapshots in nanoseconds and never block
/// Tokio async request workers on JSON serialization or `sync_all` disk writes.
pub(super) struct ResumableFlusher {
    state: Mutex<FlusherState>,
    settled_tx: watch::Sender<u64>,
}

impl ResumableFlusher {
    #[must_use]
    pub(super) fn new() -> Self {
        let (settled_tx, _) = watch::channel(0u64);
        Self {
            state: Mutex::new(FlusherState::default()),
            settled_tx,
        }
    }

    /// Stages `(seq, snapshot)` as the newest pending write. Returns `true` when the caller
    /// should start the single-flight drain worker after releasing `PoolInner`.
    #[must_use]
    pub(super) fn enqueue(&self, seq: u64, snapshot: PreparedResumableSnapshot) -> bool {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if seq <= state.newest_seq {
            return false;
        }
        state.newest_seq = seq;
        state.waiting = Some((seq, snapshot));
        if state.running {
            false
        } else {
            state.running = true;
            true
        }
    }

    pub(super) fn spawn_drain(self: &Arc<Self>) {
        let writer = Arc::clone(self);
        let job = move || writer.drain();
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => drop(handle.spawn_blocking(job)),
            Err(_) => job(),
        }
    }

    pub(super) async fn flush(&self) {
        let target_seq = self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .newest_seq;
        if target_seq == 0 {
            return;
        }
        let mut rx = self.settled_tx.subscribe();
        let _ = rx.wait_for(|&settled| settled >= target_seq).await;
    }

    fn drain(&self) {
        loop {
            let Some((seq, snapshot)) = ({
                let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                let next = state.waiting.take();
                if next.is_none() {
                    state.running = false;
                }
                next
            }) else {
                return;
            };
            if let Err(err) = snapshot.persist() {
                tracing::warn!(
                    path = %snapshot.path().display(),
                    error = ?err,
                    "failed to persist resumable ACP sessions store"
                );
            }
            self.settled_tx.send_if_modified(|settled| {
                if seq > *settled {
                    *settled = seq;
                    true
                } else {
                    false
                }
            });
        }
    }
}
