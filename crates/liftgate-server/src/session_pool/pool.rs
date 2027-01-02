use super::*;

impl SessionPool {
    #[must_use]
    pub fn new(limits: GatewayLimits) -> Self {
        Self::build(limits, ResumableSessionLedger::disabled())
    }

    /// Creates a [`SessionPool`] backed by an on-disk LRU index of cleanly completed ACP
    /// sessions so conversations can resume via `session/resume` after idle reap or restart.
    #[must_use]
    pub fn with_resumable_store_path(limits: GatewayLimits, path: std::path::PathBuf) -> Self {
        Self::build(limits, resumable::open_resumable_ledger(&path))
    }

    #[must_use]
    fn build(limits: GatewayLimits, resumable_ledger: ResumableSessionLedger) -> Self {
        let max_body = limits.max_body_bytes().get();
        let max_idle_retained_bytes = max_body
            .saturating_mul(6)
            .min(MAX_IDLE_RETAINED_CAP_BYTES)
            .max(max_body);
        let max_stored_response_bytes = max_body
            .saturating_mul(2)
            .min(MAX_STORED_RESPONSES_CAP_BYTES)
            .max(max_body);
        let (lifecycle_seq, _) = watch::channel(0u64);
        let resumable_enabled = resumable_ledger.is_enabled();

        Self {
            limits,
            max_idle_retained_bytes,
            max_stored_response_bytes,
            lifecycle_seq,
            inner: Mutex::new(PoolInner {
                active_leases: BTreeMap::new(),
                suspended_sessions: VecDeque::with_capacity(limits.max_idle_sessions().get()),
                idle_sessions: VecDeque::with_capacity(limits.max_idle_sessions().get()),
                pending_checkins: Vec::new(),
                next_pending_id: 1,
                retained_idle_bytes: 0,
                stored_responses: VecDeque::with_capacity(limits.max_stored_responses().get()),
                retained_response_bytes: 0,
                mcp_continuations: 0,
                total_sessions_created: 0,
                total_sessions_reused: 0,
                total_sessions_closed_or_evicted: 0,
                last_activity_unix_ms: unix_timestamp_ms(),
                resumable_ledger,
                resumable_persist_seq: 0,
                pending_snapshot: Default::default(),
                pi_branches: Default::default(),
                records_cleared_at: Default::default(),
            }),
            worker_end: tokio::sync::Mutex::default(),
            codex_rollovers: RolloverLedger::default(),
            resumable_enabled,
            resumable_flusher: Arc::new(ResumableFlusher::new()),
        }
    }

    /// Returns `true` when on-disk `session/resume` persistence is enabled on this pool.
    #[must_use]
    pub const fn has_resumable_store(&self) -> bool {
        self.resumable_enabled
    }

    pub(crate) fn set_snapshot_wake(&self, wake: Option<Arc<tokio::sync::Notify>>) {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pending_snapshot
            .set_wake(wake);
    }

    pub(crate) fn stage_pending_resumable(&self) {
        let should_spawn = {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !guard.pending_snapshot.take() {
                return;
            }
            let snapshot = guard.resumable_ledger.snapshot();
            guard.stage_resumable_snapshot(&self.resumable_flusher, snapshot)
        };
        if should_spawn {
            self.resumable_flusher.spawn_drain();
        }
    }

    /// Waits for any queued background writes to `resumable-sessions.json` to reach disk.
    pub async fn flush_resumable_sessions(&self) {
        self.stage_pending_resumable();
        self.resumable_flusher.flush().await;
    }

    /// Atomically pops a persisted session snapshot matching `hash` for `provider_id`
    /// (skipping any session still live in RAM) so the caller can invoke `session/resume`.
    #[must_use]
    pub fn take_resumable_by_hash(
        &self,
        provider_id: &str,
        hash: &ConversationHash,
    ) -> Option<ResumableSessionRecord> {
        self.take_resumable_by_hash_if(provider_id, hash, |_| true)
    }

    /// Atomically pops a persisted session snapshot matching `hash` for `provider_id` when
    /// `can_take` approves it (skipping sessions still live in RAM without removing incompatible entries).
    #[must_use]
    pub fn take_resumable_by_hash_if<F>(
        &self,
        provider_id: &str,
        hash: &ConversationHash,
        mut can_take: F,
    ) -> Option<ResumableSessionRecord>
    where
        F: FnMut(&ResumableSessionRecord) -> bool,
    {
        self.take_resumable_with(|ledger, is_live| {
            ledger.take_by_hash(provider_id, hash, |rec| {
                !is_live(&rec.session_id) && can_take(rec)
            })
        })
    }

    /// Atomically pops a persisted session snapshot matching secondary merged-text `hash` for `provider_id`.
    #[must_use]
    pub fn take_resumable_by_alt_hash(
        &self,
        provider_id: &str,
        hash: &ConversationHash,
    ) -> Option<ResumableSessionRecord> {
        self.take_resumable_by_alt_hash_if(provider_id, hash, |_| true)
    }

    /// Atomically pops a persisted session snapshot matching secondary `alt_post_turn_hash` when `can_take` approves it.
    #[must_use]
    pub fn take_resumable_by_alt_hash_if<F>(
        &self,
        provider_id: &str,
        hash: &ConversationHash,
        mut can_take: F,
    ) -> Option<ResumableSessionRecord>
    where
        F: FnMut(&ResumableSessionRecord) -> bool,
    {
        self.take_resumable_with(|ledger, is_live| {
            ledger.take_by_alt_hash(provider_id, hash, |rec| {
                !is_live(&rec.session_id) && can_take(rec)
            })
        })
    }

    /// Atomically pops a persisted pre-compaction session snapshot matching pure dialogue `hash` for `provider_id`.
    #[must_use]
    pub fn take_resumable_by_dialogue_hash(
        &self,
        provider_id: &str,
        hash: &ConversationHash,
    ) -> Option<ResumableSessionRecord> {
        self.take_resumable_by_dialogue_hash_if(provider_id, hash, |_| true)
    }

    /// Atomically pops a persisted pre-compaction session snapshot matching pure dialogue `hash` when `can_take` approves it.
    #[must_use]
    pub fn take_resumable_by_dialogue_hash_if<F>(
        &self,
        provider_id: &str,
        hash: &ConversationHash,
        mut can_take: F,
    ) -> Option<ResumableSessionRecord>
    where
        F: FnMut(&ResumableSessionRecord) -> bool,
    {
        self.take_resumable_with(|ledger, is_live| {
            ledger.take_by_dialogue_hash(provider_id, hash, |rec| {
                !is_live(&rec.session_id) && can_take(rec)
            })
        })
    }

    fn take_resumable_with<T>(&self, take_fn: T) -> Option<ResumableSessionRecord>
    where
        T: FnOnce(
            &mut ResumableSessionLedger,
            &dyn Fn(&SessionId) -> bool,
        ) -> Option<(ResumableSessionRecord, PreparedResumableSnapshot)>,
    {
        if !self.resumable_enabled {
            return None;
        }
        let (record, should_spawn) = {
            let mut guard = match self.inner.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            let PoolInner {
                active_leases,
                idle_sessions,
                suspended_sessions,
                resumable_ledger,
                ..
            } = &mut *guard;
            let is_live = |sid: &SessionId| {
                active_leases.contains_key(sid.as_str())
                    || idle_sessions
                        .iter()
                        .any(|e| e.session_id.as_str() == sid.as_str())
                    || suspended_sessions
                        .iter()
                        .any(|e| e.session_id.as_str() == sid.as_str())
            };
            let (rec, snap) = take_fn(resumable_ledger, &is_live)?;
            let should_spawn = guard.stage_resumable_snapshot(&self.resumable_flusher, Some(snap));
            (rec, should_spawn)
        };
        if should_spawn {
            self.resumable_flusher.spawn_drain();
        }
        Some(record)
    }

    /// Puts back a record that was taken for a session that did not open.
    pub(crate) fn keep_resumable(&self, record: ResumableSessionRecord) {
        let should_spawn = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .record_completion(&self.resumable_flusher, Some(record), None);
        if should_spawn {
            self.resumable_flusher.spawn_drain();
        }
    }

    /// Purges persisted `session/resume` snapshots owned by `provider_id` (when it signs in again
    /// or is removed), and keeps sessions that are still running from adding new ones.
    pub fn forget_provider_resumable_sessions(&self, provider_id: &str) {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .records_cleared_at
            .insert(provider_id.to_owned(), unix_timestamp_ms());
        self.retain_resumable_providers(|pid| pid != provider_id);
    }

    /// Retains persisted `session/resume` snapshots only for provider IDs satisfying `keep`.
    pub fn retain_resumable_providers<F>(&self, mut keep: F)
    where
        F: FnMut(&str) -> bool,
    {
        if !self.resumable_enabled {
            return;
        }
        let should_spawn = {
            let mut guard = match self.inner.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard.pi_branches.retain_providers(&mut keep);
            let snap = guard.resumable_ledger.retain_providers(keep);
            guard.stage_resumable_snapshot(&self.resumable_flusher, snap)
        };
        if should_spawn {
            self.resumable_flusher.spawn_drain();
        }
    }

    /// Records that a persisted session snapshot was successfully rehydrated via `session/resume`.
    pub(crate) fn record_persisted_session_resumed(&self) {
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.total_sessions_reused += 1;
    }

    /// Requests that recently got a context-overflow rollover (see `codex_rollover`).
    pub(crate) const fn codex_rollovers(&self) -> &RolloverLedger {
        &self.codex_rollovers
    }

    /// Global byte ceiling across cached idle ACP sessions.
    #[must_use]
    pub const fn max_idle_retained_bytes(&self) -> usize {
        self.max_idle_retained_bytes
    }

    /// Global byte ceiling across cached `GET /v1/responses/{id}` objects.
    #[must_use]
    pub const fn max_stored_response_bytes(&self) -> usize {
        self.max_stored_response_bytes
    }

    /// Returns `(retained_idle_session_bytes, retained_stored_response_bytes)` currently held.
    #[must_use]
    pub fn retained_memory_bytes(&self) -> (usize, usize) {
        let guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        (guard.retained_idle_bytes, guard.retained_response_bytes)
    }

    pub(crate) fn checkout_suspended_by_mail<B: AcpBackend>(
        self: &Arc<Self>,
        provider_id: &str,
        key: &CodexWait,
        backend: Arc<B>,
    ) -> Option<SuspendedCheckoutGuard<B>> {
        self.checkout_suspended_where(backend, |e| {
            e.provider_id == provider_id
                && e.codex_wait.as_ref() == Some(key)
                && e.pending_calls.len() == 1
        })
    }

    /// Atomically checks out a suspended MCP session matching `previous_response_id` for `provider_id`.
    #[must_use]
    pub fn checkout_suspended_by_response_id<B: AcpBackend>(
        self: &Arc<Self>,
        provider_id: &str,
        codex_thread: Option<&str>,
        response_id: &str,
        backend: Arc<B>,
    ) -> Option<SuspendedCheckoutGuard<B>> {
        self.checkout_suspended_where(backend, |e| {
            e.provider_id == provider_id
                && e.codex_thread.as_deref() == codex_thread
                && e.last_response_id.as_deref() == Some(response_id)
        })
    }

    /// Atomically checks out a suspended MCP session whose `post_turn_hash` matches `hash` for `provider_id`.
    #[must_use]
    pub fn checkout_suspended_by_post_hash<B: AcpBackend>(
        self: &Arc<Self>,
        provider_id: &str,
        codex_thread: Option<&str>,
        hash: &ConversationHash,
        backend: Arc<B>,
    ) -> Option<SuspendedCheckoutGuard<B>> {
        self.checkout_suspended_where(backend, |e| {
            e.provider_id == provider_id
                && e.codex_thread.as_deref() == codex_thread
                && &e.post_turn_hash == hash
        })
    }

    /// Atomically checks out a suspended MCP session whose waiting calls all have their results at
    /// the end of `messages`, when `answered` is the history before those calls. Another
    /// conversation can have the same history, but not the same calls.
    #[must_use]
    pub fn checkout_suspended_by_results<B: AcpBackend>(
        self: &Arc<Self>,
        provider_id: &str,
        codex_thread: Option<&str>,
        answered: &ConversationHash,
        messages: &[CanonicalMessage],
        backend: Arc<B>,
    ) -> Option<SuspendedCheckoutGuard<B>> {
        self.checkout_suspended_where(backend, |e| {
            e.provider_id == provider_id
                && e.codex_thread.as_deref() == codex_thread
                && &e.pre_step_hash == answered
                && e.gets_its_results(messages)
        })
    }

    /// Atomically checks out a suspended MCP session whose `pre_step_hash` matches `hash`
    /// (e.g. client cancelled/discarded the pending assistant tool turn and sent a new prompt).
    #[must_use]
    pub fn checkout_suspended_by_pre_hash<B: AcpBackend>(
        self: &Arc<Self>,
        provider_id: &str,
        codex_thread: Option<&str>,
        hash: &ConversationHash,
        backend: Arc<B>,
    ) -> Option<SuspendedCheckoutGuard<B>> {
        self.checkout_suspended_where(backend, |e| {
            e.provider_id == provider_id
                && e.codex_thread.as_deref() == codex_thread
                && &e.pre_step_hash == hash
        })
    }

    /// Atomically checks out a suspended MCP session whose `alt_pre_user_hash` matches `hash`
    /// (e.g. client rolled back both the assistant tool turn and its triggering user message).
    #[must_use]
    pub fn checkout_suspended_by_alt_pre_user_hash<B: AcpBackend>(
        self: &Arc<Self>,
        provider_id: &str,
        codex_thread: Option<&str>,
        hash: &ConversationHash,
        backend: Arc<B>,
    ) -> Option<SuspendedCheckoutGuard<B>> {
        self.checkout_suspended_where(backend, |e| {
            e.provider_id == provider_id
                && e.codex_thread.as_deref() == codex_thread
                && e.alt_pre_user_hash.as_ref() == Some(hash)
        })
    }

    /// Atomically checks out a suspended MCP session matching a pure dialogue hash (`/compact`).
    #[must_use]
    pub fn checkout_suspended_by_dialogue_hash<B: AcpBackend>(
        self: &Arc<Self>,
        provider_id: &str,
        codex_thread: Option<&str>,
        hash: &ConversationHash,
        backend: Arc<B>,
    ) -> Option<SuspendedCheckoutGuard<B>> {
        self.checkout_suspended_where(backend, |e| {
            e.provider_id == provider_id
                && e.codex_thread.as_deref() == codex_thread
                && (&e.post_turn_dialogue_hash == hash || &e.pre_step_dialogue_hash == hash)
        })
    }

    fn checkout_suspended_where<B, F>(
        self: &Arc<Self>,
        backend: Arc<B>,
        predicate: F,
    ) -> Option<SuspendedCheckoutGuard<B>>
    where
        B: AcpBackend,
        F: Fn(&SuspendedMcpEntry) -> bool,
    {
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.purge_closed_suspended();
        let pos = guard.suspended_sessions.iter().rposition(|e| {
            e.pi_replay.is_none()
                && !e.cmd_tx.is_closed()
                && e.resumable_config.client_workspace == backend.uses_client_workspace()
                && predicate(e)
        })?;
        guard.last_activity_unix_ms = unix_timestamp_ms();
        let entry = guard.suspended_sessions.remove(pos)?;
        guard.retained_idle_bytes = guard
            .retained_idle_bytes
            .saturating_sub(entry.retained_bytes);
        drop(guard);
        Some(SuspendedCheckoutGuard::new(
            entry,
            Arc::clone(self),
            backend,
        ))
    }

    /// Purges a suspended MCP session whose background `session/prompt` exited unexpectedly while parked.
    pub fn remove_dead_suspended(&self, session_id: &SessionId) {
        let removed = {
            let mut guard = match self.inner.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            let Some(pos) = guard
                .suspended_sessions
                .iter()
                .position(|e| &e.session_id == session_id)
            else {
                return;
            };
            guard.total_sessions_closed_or_evicted += 1;
            let entry = guard.suspended_sessions.remove(pos);
            if let Some(ref e) = entry {
                guard.retained_idle_bytes =
                    guard.retained_idle_bytes.saturating_sub(e.retained_bytes);
            }
            entry.is_some()
        };
        if removed {
            self.bump_lifecycle_seq();
        }
    }

    fn checkout_idle_where<B: AcpBackend>(
        self: &Arc<Self>,
        provider_id: &str,
        backend: Arc<B>,
        matches: impl Fn(&IdleSessionEntry) -> bool,
    ) -> Option<IdleCheckoutGuard<B>> {
        let mut pool = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let pos = pool.idle_sessions.iter().rposition(|entry| {
            entry.pi_replay.is_none()
                && entry.provider_id == provider_id
                && entry.resumable_config.client_workspace == backend.uses_client_workspace()
                && matches(entry)
        })?;
        let entry = pool.idle_sessions.remove(pos)?;
        // Take the stored copy under the same lock. A second request for this state that comes at
        // once would resume the session from it, while this one is about to prompt.
        let snap = pool
            .resumable_ledger
            .forget_session(entry.session_id.as_str());
        let should_spawn = pool.stage_resumable_snapshot(&self.resumable_flusher, snap);
        pool.total_sessions_reused += 1;
        pool.last_activity_unix_ms = unix_timestamp_ms();
        pool.retained_idle_bytes = pool
            .retained_idle_bytes
            .saturating_sub(entry.retained_bytes);
        drop(pool);
        if should_spawn {
            self.resumable_flusher.spawn_drain();
        }
        Some(IdleCheckoutGuard::new(entry, Arc::clone(self), backend))
    }

    /// Atomically removes an idle session matching `previous_response_id` wrapped in a
    /// cancel-safe [`IdleCheckoutGuard`].
    #[must_use]
    pub fn checkout_by_response_id<B: AcpBackend>(
        self: &Arc<Self>,
        provider_id: &str,
        response_id: &str,
        backend: Arc<B>,
    ) -> Option<IdleCheckoutGuard<B>> {
        self.checkout_idle_where(provider_id, backend, |e| {
            e.last_response_id.as_deref() == Some(response_id)
        })
    }

    /// Atomically removes an idle session matching a canonical prefix hash wrapped in a
    /// cancel-safe [`IdleCheckoutGuard`].
    #[must_use]
    pub fn checkout_by_hash<B: AcpBackend>(
        self: &Arc<Self>,
        provider_id: &str,
        hash: &ConversationHash,
        backend: Arc<B>,
    ) -> Option<IdleCheckoutGuard<B>> {
        self.checkout_idle_where(provider_id, backend, |e| &e.post_turn_hash == hash)
    }

    /// Atomically removes an idle session whose secondary `alt_post_turn_hash` matches `hash`
    /// (for example when a prior turn was cancelled mid-flight and the client harness rolled back
    /// the cancelled turn's user message before submitting a replacement prompt).
    #[must_use]
    pub fn checkout_by_alt_hash<B: AcpBackend>(
        self: &Arc<Self>,
        provider_id: &str,
        hash: &ConversationHash,
        backend: Arc<B>,
    ) -> Option<IdleCheckoutGuard<B>> {
        self.checkout_idle_where(provider_id, backend, |e| {
            e.alt_post_turn_hash.as_ref() == Some(hash)
        })
    }

    /// Registers an in-flight soft-cancelled session drain so an immediate follow-up turn
    /// arriving within milliseconds waits briefly for `session/cancel` to finish instead of
    /// spawning a duplicate cold session.
    #[must_use]
    pub fn register_pending_checkin(
        self: &Arc<Self>,
        hashes: Vec<ConversationHash>,
    ) -> PendingCheckinGuard {
        let id = {
            let mut guard = match self.inner.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            let id = guard.next_pending_id;
            guard.next_pending_id = guard.next_pending_id.wrapping_add(1);
            guard.pending_checkins.push((id, hashes));
            id
        };
        PendingCheckinGuard {
            id,
            pool: Arc::clone(self),
        }
    }

    /// A cancelled turn can still own the worker we are about to select.
    pub(crate) async fn wait_for_routing(&self, plan: &SessionRoutingPlan) {
        let mut hashes = [plan.base_state_hash_before_reply; 4];
        let mut len = 1;
        for (hash, _) in [
            plan.prefix_lookup,
            plan.cancelled_turn_lookup,
            plan.compaction_lookup,
        ]
        .into_iter()
        .flatten()
        {
            hashes[len] = hash;
            len += 1;
        }
        self.wait_for_pending_checkin(&hashes[..len], Duration::from_secs(2))
            .await;
    }

    /// Waits up to `max_wait` if a warm session matching any hash in `candidates` is currently
    /// active or completing a non-destructive `session/cancel` drain.
    pub async fn wait_for_pending_checkin(
        &self,
        candidates: &[ConversationHash],
        max_wait: Duration,
    ) {
        if candidates.is_empty() {
            return;
        }
        let deadline = tokio::time::Instant::now() + max_wait;
        let mut rx = self.lifecycle_seq.subscribe();
        loop {
            {
                let guard = match self.inner.lock() {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };
                let _ = *rx.borrow_and_update();
                let already_idle = guard.idle_sessions.iter().any(|e| {
                    e.pi_replay.is_none()
                        && (candidates.contains(&e.post_turn_hash)
                            || e.alt_post_turn_hash
                                .as_ref()
                                .is_some_and(|alt| candidates.contains(alt))
                            || candidates.contains(&e.post_turn_dialogue_hash))
                }) || guard.suspended_sessions.iter().any(|e| {
                    e.pi_replay.is_none()
                        && !e.cmd_tx.is_closed()
                        && (candidates.contains(&e.post_turn_hash)
                            || candidates.contains(&e.pre_step_hash)
                            || e.alt_pre_user_hash
                                .as_ref()
                                .is_some_and(|alt| candidates.contains(alt))
                            || candidates.contains(&e.post_turn_dialogue_hash)
                            || candidates.contains(&e.pre_step_dialogue_hash))
                });
                if already_idle {
                    return;
                }
                let in_flight_or_draining = guard
                    .pending_checkins
                    .iter()
                    .any(|(_, hashes)| hashes.iter().any(|h| candidates.contains(h)))
                    || guard
                        .active_leases
                        .values()
                        .any(|meta| meta.in_flight_hashes.iter().any(|h| candidates.contains(h)));
                if !in_flight_or_draining {
                    return;
                }
            }

            if !matches!(
                tokio::time::timeout_at(deadline, rx.changed()).await,
                Ok(Ok(()))
            ) {
                return;
            }
        }
    }

    /// Atomically removes an idle session matching a pure dialogue hash wrapped in a
    /// cancel-safe [`IdleCheckoutGuard`]
    /// (used to run `/compact` summarization against the warm pre-compaction ACP session).
    #[must_use]
    pub fn checkout_by_dialogue_hash<B: AcpBackend>(
        self: &Arc<Self>,
        provider_id: &str,
        hash: &ConversationHash,
        backend: Arc<B>,
    ) -> Option<IdleCheckoutGuard<B>> {
        self.checkout_idle_where(provider_id, backend, |e| &e.post_turn_dialogue_hash == hash)
    }

    /// Returns `(active_leased_sessions, idle_cached_sessions)` without cloning session entries.
    #[must_use]
    pub fn idle_and_active_counts(&self) -> (usize, usize) {
        let guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        (guard.active_leases.len(), guard.idle_sessions.len())
    }

    /// The agent that the conversation of `req` runs on. A continuation may omit or temporarily
    /// restrict the original tools. Peek before pinning a worker. Checkout rechecks the owner
    /// under the lock.
    pub(crate) fn owner_of(
        &self,
        provider: &str,
        req: &NormalizedTurnRequest,
        plan: Option<&SessionRoutingPlan>,
    ) -> Option<Owner> {
        let pool = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(marker) = req.pi_replay.as_ref().filter(|m| m.step > 1) {
            return pool.pi_owner(provider, marker);
        }
        let suspended = pool.suspended_sessions.iter().rev().filter(|s| {
            s.pi_replay.is_none()
                && s.provider_id == provider
                && s.codex_thread == req.codex_thread
                && !s.cmd_tx.is_closed()
        });
        let idle = pool
            .idle_sessions
            .iter()
            .rev()
            .filter(|s| s.pi_replay.is_none() && s.provider_id == provider);
        let waiting = |client_agent| Owner {
            client_agent,
            waiting: true,
        };
        let resting = |client_agent| Owner {
            client_agent,
            waiting: false,
        };
        let named = req.previous_response_id.as_deref();
        if let Some(id) = named {
            let owner = suspended
                .clone()
                .filter(|s| s.last_response_id.as_deref() == Some(id))
                .map(|s| waiting(s.resumable_config.client_workspace))
                .chain(
                    idle.clone()
                        .filter(|s| s.last_response_id.as_deref() == Some(id))
                        .map(|s| resting(s.resumable_config.client_workspace)),
                )
                .next();
            if owner.is_some() {
                return owner;
            }
        }
        let plan = plan?;
        let prefix = plan.prefix_lookup.map(|p| p.0);
        let cancelled = plan.cancelled_turn_lookup.map(|p| p.0);
        let compact = plan.compaction_lookup.map(|p| p.0);
        if prefix.is_none() && cancelled.is_none() && compact.is_none() {
            return None;
        }
        suspended
            .filter(|s| {
                let gets_its_results = || s.gets_its_results(&req.messages);
                plan.answered_lookup == Some(s.pre_step_hash) && gets_its_results()
                    // Next to a name, any other call is someone else's. See the checkout.
                    || named.is_none()
                        && (prefix == Some(s.post_turn_hash)
                            || prefix == Some(s.pre_step_hash)
                            || cancelled == Some(s.pre_step_hash)
                            || (prefix.is_some() && prefix == s.alt_pre_user_hash)
                            || compact == Some(s.post_turn_dialogue_hash)
                            || compact == Some(s.pre_step_dialogue_hash))
            })
            .map(|s| waiting(s.resumable_config.client_workspace))
            .chain(
                idle.filter(|s| {
                    prefix == Some(s.post_turn_hash)
                        || cancelled == Some(s.post_turn_hash)
                        || (named.is_none() && prefix.is_some() && prefix == s.alt_post_turn_hash)
                        || compact == Some(s.post_turn_dialogue_hash)
                })
                .map(|s| resting(s.resumable_config.client_workspace)),
            )
            .next()
            .or_else(|| {
                pool.resumable_ledger
                    .client_workspace_for(provider, plan)
                    .map(resting)
            })
    }

    /// Pin before looking for an idle victim. Another cold checkout can
    /// neither park this instance nor use its sessions during a handoff.
    pub(crate) async fn prepare_worker<B: AcpBackend>(
        &self,
        selected: &Arc<B>,
        backends: Option<&crate::agy_instances::AgyBackendPool<B>>,
        permit: liftgate_resource_budget::Permit,
    ) -> liftgate_resource_budget::WorkerTurn {
        liftgate_resource_budget::WorkerTurn::prepare(
            permit,
            selected.worker_gate(),
            || selected.needs_worker(),
            async {
                if let Some(backends) = backends {
                    self.park_one_idle_worker(backends).await;
                }
            },
        )
        .await
    }

    /// Only a full pool needs a handoff. Prefer a worker without sessions,
    /// then the least recently used idle instance. A live lease, checkout
    /// or suspended tool call pins that instance, not every worker.
    pub(crate) async fn park_one_idle_worker<B: AcpBackend>(
        &self,
        backends: &crate::agy_instances::AgyBackendPool<B>,
    ) {
        let _end = match self.worker_end.try_lock() {
            Ok(end) => end,
            Err(_) => {
                // If the cleanup is ending one, that makes room, too.
                let end = self.worker_end.lock().await;
                let place = liftgate_resource_budget::WorkerPermit::try_acquire();
                if place.is_ok_and(|place| place.is_some()) {
                    return;
                }
                end
            }
        };
        let mut candidates = backends.worker_candidates();
        candidates.retain(|(_, backend)| backend.running());
        {
            let mut pool = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            pool.purge_closed_suspended();
            candidates.sort_by_cached_key(|(id, backend)| {
                pool.idle_sessions.iter().rposition(|entry| {
                    Some(&entry.provider_id) == id.as_ref()
                        && entry.resumable_config.client_workspace
                            == backend.uses_client_workspace()
                })
            });
        }
        for (id, backend) in candidates {
            let Some(gate) = backend.worker_gate() else {
                continue;
            };
            let Some(_exclusive) = gate.try_park() else {
                continue;
            };
            if id
                .as_ref()
                .is_some_and(|id| self.is_worker_in_use(id, backend.as_ref()))
            {
                continue;
            }
            let mut released = false;
            backend
                .park_if_idle(|| {
                    if let Some(id) = &id {
                        self.evict_provider_sessions(id, backend.as_ref());
                    }
                    released = true;
                })
                .await;
            if released {
                break;
            }
        }
    }

    /// Whether a live lease or a pending tool result needs the worker of this instance.
    pub(crate) fn is_worker_in_use<B: AcpBackend>(&self, id: &str, backend: &B) -> bool {
        let client = backend.uses_client_workspace();
        let pool = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        pool.active_leases
            .values()
            .any(|lease| lease.provider_id == id && lease.client_workspace == client)
            || pool.suspended_sessions.iter().any(|entry| {
                entry.provider_id == id && entry.resumable_config.client_workspace == client
            })
    }

    /// Whether the worker of this instance has no session at all, not even an idle one.
    pub(crate) fn is_worker_unused<B: AcpBackend>(&self, id: &str, backend: &B) -> bool {
        let client = backend.uses_client_workspace();
        let idle = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .idle_sessions
            .iter()
            .any(|e| e.provider_id == id && e.resumable_config.client_workspace == client);
        !idle && !self.is_worker_in_use(id, backend)
    }

    /// Lets go of the idle sessions that cannot go on in their process. The next turn of each
    /// resumes it in another one, from its record or from the client's history.
    pub(crate) fn release_lost_sessions<B: AcpBackend>(&self, id: &str, backend: &B) {
        let client = backend.uses_client_workspace();
        let mut lost = Vec::new();
        {
            let mut pool = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let pool = &mut *pool;
            pool.idle_sessions.retain(|entry| {
                let keep = entry.provider_id != id
                    || entry.resumable_config.client_workspace != client
                    || !backend.has_lost(&entry.session_id);
                if !keep {
                    pool.retained_idle_bytes = pool
                        .retained_idle_bytes
                        .saturating_sub(entry.retained_bytes);
                    pool.total_sessions_closed_or_evicted += 1;
                    lost.push(entry.session_id.clone());
                }
                keep
            });
        }
        if lost.is_empty() {
            return;
        }
        tracing::info!(
            provider_id = id,
            sessions = lost.len(),
            "idle sessions go on in another Antigravity process"
        );
        self.bump_lifecycle_seq();
        for session in &lost {
            backend.abort_session_nonblocking(session);
        }
    }

    /// Whether an idle session of `id` uses a model that `keeps` accepts.
    pub(crate) fn has_idle_model(&self, id: &str, keeps: &dyn Fn(&str) -> bool) -> bool {
        let pool = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut own = pool.idle_sessions.iter().filter(|e| e.provider_id == id);
        own.any(|e| keeps(e.model_id.as_str()))
    }

    /// Ends the process of a worker and the cached sessions of its instance, unless something uses
    /// it. No instance owns a worker whose place another one has taken.
    pub(crate) async fn park_worker<B: AcpBackend>(&self, id: Option<&str>, backend: &Arc<B>) {
        // Whoever needs the place of this process waits until it has ended.
        let _end = self.worker_end.lock().await;
        // A turn pins the worker before it has its first lease.
        let exclusive = backend.worker_gate().map(|gate| gate.try_park());
        if matches!(exclusive, Some(None))
            || id.is_some_and(|id| self.is_worker_in_use(id, backend.as_ref()))
        {
            return;
        }
        backend
            .park_if_idle(|| {
                if let Some(id) = id {
                    self.evict_provider_sessions(id, backend.as_ref());
                }
            })
            .await;
    }

    /// Whether retiring the idle cache would interrupt a live lease or a
    /// pending tool result. Cached, completed sessions do not block a handoff.
    #[must_use]
    pub(crate) fn has_in_use_sessions(&self) -> bool {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.purge_closed_suspended();
        !guard.active_leases.is_empty() || !guard.suspended_sessions.is_empty()
    }

    /// Returns the number of currently parked MCP-suspended sessions.
    #[must_use]
    pub fn suspended_count(&self) -> usize {
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.purge_closed_suspended();
        guard.suspended_sessions.len()
    }

    /// Returns the Unix millisecond timestamp of the most recent turn lease checkout or checkin.
    #[must_use]
    pub fn last_activity_unix_ms(&self) -> u64 {
        let guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.last_activity_unix_ms
    }

    /// Drains all cached idle and MCP-suspended sessions during gateway shutdown so parked
    /// session driver tasks exit cleanly and release their capability handles.
    pub fn clear_for_shutdown(&self) {
        let (dropped_suspended, dropped_idle) = {
            let mut guard = match self.inner.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            let removed = guard
                .suspended_sessions
                .len()
                .saturating_add(guard.idle_sessions.len());
            guard.total_sessions_closed_or_evicted = guard
                .total_sessions_closed_or_evicted
                .saturating_add(removed as u64);
            guard.retained_idle_bytes = 0;
            (
                std::mem::take(&mut guard.suspended_sessions),
                std::mem::take(&mut guard.idle_sessions),
            )
        };
        let had_entries = !dropped_suspended.is_empty() || !dropped_idle.is_empty();
        drop(dropped_suspended);
        drop(dropped_idle);
        if had_entries {
            self.bump_lifecycle_seq();
        }
    }

    /// Atomically drains all idle cached sessions (used before an idle `agy` binary hot-swap).
    pub fn take_all_idle_sessions(&self) -> Vec<IdleSessionEntry> {
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let mut idle_bytes = 0usize;
        for e in &guard.idle_sessions {
            idle_bytes = idle_bytes.saturating_add(e.retained_bytes);
        }
        let count = guard.idle_sessions.len() as u64;
        guard.total_sessions_closed_or_evicted += count;
        guard.retained_idle_bytes = guard.retained_idle_bytes.saturating_sub(idle_bytes);
        guard.idle_sessions.drain(..).collect()
    }

    fn take_idle_or_suspended_session(&self, session_id: &str) -> Option<RetiredSession> {
        let (taken, should_spawn) = {
            let mut guard = match self.inner.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            let found = if let Some(pos) = guard
                .idle_sessions
                .iter()
                .position(|e| e.session_id.as_str() == session_id)
            {
                guard.total_sessions_closed_or_evicted += 1;
                let entry = guard.idle_sessions.remove(pos)?;
                guard.retained_idle_bytes = guard
                    .retained_idle_bytes
                    .saturating_sub(entry.retained_bytes);
                Some(RetiredSession {
                    provider_id: entry.provider_id,
                    client_workspace: entry.resumable_config.client_workspace,
                    id: entry.session_id,
                })
            } else if let Some(pos) = guard
                .suspended_sessions
                .iter()
                .position(|e| e.session_id.as_str() == session_id)
            {
                guard.total_sessions_closed_or_evicted += 1;
                let entry = guard.suspended_sessions.remove(pos)?;
                guard.retained_idle_bytes = guard
                    .retained_idle_bytes
                    .saturating_sub(entry.retained_bytes);
                Some(RetiredSession {
                    provider_id: entry.provider_id,
                    client_workspace: entry.resumable_config.client_workspace,
                    id: entry.session_id,
                })
            } else {
                None
            };
            if let Some(session) = &found {
                guard.pi_branches.forget(session.id.as_str());
            }
            let snap = found
                .as_ref()
                .and_then(|session| guard.resumable_ledger.forget_session(session.id.as_str()));
            let should_spawn = guard.stage_resumable_snapshot(&self.resumable_flusher, snap);
            (found, should_spawn)
        };
        if should_spawn {
            self.resumable_flusher.spawn_drain();
        }
        taken
    }

    /// Manually closes and evicts an idle or suspended session from the pool (used by operator dashboard).
    pub fn close_idle_session<B: AcpBackend>(&self, session_id: &str, backend: &B) -> bool {
        if let Some(session) = self.take_idle_or_suspended_session(session_id) {
            backend.abort_session_nonblocking(&session.id);
            self.bump_lifecycle_seq();
            true
        } else {
            false
        }
    }

    /// Manually closes and evicts an idle or suspended session, routing the abort to the
    /// owning provider instance's cached backend in `backends` (skipping abort if already evicted).
    pub fn close_idle_session_with_pool<B: AcpBackend>(
        &self,
        session_id: &str,
        backends: &crate::agy_instances::AgyBackendPool<B>,
    ) -> bool {
        if let Some(session) = self.take_idle_or_suspended_session(session_id) {
            session.abort(backends);
            self.bump_lifecycle_seq();
            true
        } else {
            false
        }
    }

    /// Returns the `provider_id` owning `session_id` across active, suspended, and idle sessions.
    #[must_use]
    pub fn session_provider_id(&self, session_id: &str) -> Option<String> {
        let guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(meta) = guard.active_leases.get(session_id) {
            return Some(meta.provider_id.clone());
        }
        if let Some(susp) = guard
            .suspended_sessions
            .iter()
            .find(|e| e.session_id.as_str() == session_id)
        {
            return Some(susp.provider_id.clone());
        }
        guard
            .idle_sessions
            .iter()
            .find(|e| e.session_id.as_str() == session_id)
            .map(|e| e.provider_id.clone())
    }

    /// Evicts all idle and suspended sessions owned by `provider_id` and aborts them on `backend`.
    pub fn evict_provider_sessions<B: AcpBackend>(&self, provider_id: &str, backend: &B) -> usize {
        let evicted_sids = {
            let mut guard = match self.inner.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard.purge_closed_suspended();
            let mut evicted = Vec::new();
            let mut kept_idle = VecDeque::with_capacity(guard.idle_sessions.len());
            while let Some(entry) = guard.idle_sessions.pop_front() {
                if entry.provider_id == provider_id
                    && entry.resumable_config.client_workspace == backend.uses_client_workspace()
                {
                    guard.retained_idle_bytes = guard
                        .retained_idle_bytes
                        .saturating_sub(entry.retained_bytes);
                    guard.total_sessions_closed_or_evicted += 1;
                    evicted.push(entry.session_id);
                } else {
                    kept_idle.push_back(entry);
                }
            }
            guard.idle_sessions = kept_idle;

            let mut kept_susp = VecDeque::with_capacity(guard.suspended_sessions.len());
            while let Some(entry) = guard.suspended_sessions.pop_front() {
                if entry.provider_id == provider_id
                    && entry.resumable_config.client_workspace == backend.uses_client_workspace()
                {
                    guard.retained_idle_bytes = guard
                        .retained_idle_bytes
                        .saturating_sub(entry.retained_bytes);
                    guard.total_sessions_closed_or_evicted += 1;
                    evicted.push(entry.session_id);
                } else {
                    kept_susp.push_back(entry);
                }
            }
            guard.suspended_sessions = kept_susp;
            evicted
        };

        let count = evicted_sids.len();
        if count > 0 {
            self.bump_lifecycle_seq();
        }
        for sid in evicted_sids {
            backend.abort_session_nonblocking(&sid);
        }
        count
    }

    /// Stores a completed OpenAI `ResponseObject` for `GET /v1/responses/{id}` inspection.
    pub fn store_response(&self, response: &ResponseObject) {
        self.store_response_for(response, &liftgate_types::canonical::HistoryScope::Shared);
    }

    pub(crate) fn store_response_for(
        &self,
        response: &ResponseObject,
        scope: &liftgate_types::canonical::HistoryScope,
    ) {
        if !response.store || *scope == liftgate_types::canonical::HistoryScope::Unverified {
            return;
        }
        let Ok(serialized) = serde_json::to_vec(response) else {
            return;
        };
        let raw_json = Bytes::from(serialized);
        let resp_bytes = std::mem::size_of::<StoredResponseEntry>()
            .saturating_add(response.id.len())
            .saturating_add(raw_json.len());
        if resp_bytes > self.max_stored_response_bytes {
            return;
        }
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        while guard.stored_responses.len() >= self.limits.max_stored_responses().get()
            || (!guard.stored_responses.is_empty()
                && guard.retained_response_bytes.saturating_add(resp_bytes)
                    > self.max_stored_response_bytes)
        {
            if let Some(old) = guard.stored_responses.pop_front() {
                guard.retained_response_bytes = guard
                    .retained_response_bytes
                    .saturating_sub(old.retained_bytes);
            } else {
                break;
            }
        }
        guard.retained_response_bytes = guard.retained_response_bytes.saturating_add(resp_bytes);
        guard.stored_responses.push_back(StoredResponseEntry {
            id: response.id.clone(),
            scope: scope.clone(),
            retained_bytes: resp_bytes,
            raw_json,
        });
    }

    #[must_use]
    pub fn get_response_json(&self, response_id: &str) -> Option<Bytes> {
        let (scope, bytes) = self.stored_response(response_id)?;
        scope.shared().then_some(bytes)
    }

    /// Snapshot both fields together. No lock is held during the login check.
    pub(crate) fn stored_response(
        &self,
        response_id: &str,
    ) -> Option<(liftgate_types::canonical::HistoryScope, Bytes)> {
        let guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard
            .stored_responses
            .iter()
            .rev()
            .find(|entry| entry.id == response_id)
            .map(|entry| (entry.scope.clone(), entry.raw_json.clone()))
    }

    fn take_expired_idle_sessions(
        &self,
        now_unix_ms: u64,
        max_idle_age_ms: u64,
    ) -> Vec<RetiredSession> {
        if max_idle_age_ms == 0 {
            return Vec::new();
        }
        let expired = {
            let mut guard = match self.inner.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard.purge_closed_suspended();
            let mut reaped = Vec::new();
            let mut kept_idle = VecDeque::with_capacity(guard.idle_sessions.len());
            while let Some(entry) = guard.idle_sessions.pop_front() {
                if now_unix_ms.saturating_sub(entry.last_active_unix_ms) >= max_idle_age_ms {
                    guard.retained_idle_bytes = guard
                        .retained_idle_bytes
                        .saturating_sub(entry.retained_bytes);
                    guard.total_sessions_closed_or_evicted += 1;
                    reaped.push(RetiredSession {
                        provider_id: entry.provider_id,
                        client_workspace: entry.resumable_config.client_workspace,
                        id: entry.session_id,
                    });
                } else {
                    kept_idle.push_back(entry);
                }
            }
            guard.idle_sessions = kept_idle;

            let mut kept_susp = VecDeque::with_capacity(guard.suspended_sessions.len());
            while let Some(entry) = guard.suspended_sessions.pop_front() {
                if now_unix_ms.saturating_sub(entry.last_active_unix_ms) >= max_idle_age_ms {
                    guard.retained_idle_bytes = guard
                        .retained_idle_bytes
                        .saturating_sub(entry.retained_bytes);
                    guard.total_sessions_closed_or_evicted += 1;
                    reaped.push(RetiredSession {
                        provider_id: entry.provider_id,
                        client_workspace: entry.resumable_config.client_workspace,
                        id: entry.session_id,
                    });
                } else {
                    kept_susp.push_back(entry);
                }
            }
            guard.suspended_sessions = kept_susp;
            reaped
        };

        if !expired.is_empty() {
            self.bump_lifecycle_seq();
        }
        expired
    }

    /// Closes and evicts idle or suspended sessions whose `last_active_unix_ms` is at least
    /// `max_idle_age_ms` behind `now_unix_ms`, returning the number of reaped sessions.
    pub fn reap_expired_idle_sessions<B: AcpBackend>(
        &self,
        now_unix_ms: u64,
        max_idle_age_ms: u64,
        backend: &B,
    ) -> usize {
        let expired = self.take_expired_idle_sessions(now_unix_ms, max_idle_age_ms);
        let count = expired.len();
        for session in expired {
            backend.abort_session_nonblocking(&session.id);
        }
        count
    }

    /// Closes and evicts expired idle or suspended sessions, routing each abort to the
    /// owning provider instance's cached backend in `backends` (skipping abort if already evicted).
    pub fn reap_expired_idle_sessions_with_pool<B: AcpBackend>(
        &self,
        now_unix_ms: u64,
        max_idle_age_ms: u64,
        backends: &crate::agy_instances::AgyBackendPool<B>,
    ) -> usize {
        let expired = self.take_expired_idle_sessions(now_unix_ms, max_idle_age_ms);
        let count = expired.len();
        for session in expired {
            session.abort(backends);
        }
        count
    }

    pub(super) fn register_lease(&self, sid: &SessionId, meta: ActiveLeaseMeta, is_new: bool) {
        let should_spawn = {
            let mut guard = match self.inner.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            if is_new {
                guard.total_sessions_created += 1;
            }
            guard.last_activity_unix_ms = meta.last_active_unix_ms;
            guard.active_leases.insert(sid.as_str().to_owned(), meta);
            if is_new {
                false
            } else {
                // While an existing session has a turn in flight (or parked on MCP), drop its
                // prior persisted snapshot so a mid-turn crash never resumes a half-written turn.
                guard.pi_branches.forget(sid.as_str());
                let snap = guard.resumable_ledger.forget_session(sid.as_str());
                guard.stage_resumable_snapshot(&self.resumable_flusher, snap)
            }
        };
        if should_spawn {
            self.resumable_flusher.spawn_drain();
        }
    }

    pub(super) fn update_lease_model(&self, sid: &SessionId, model_id: &ModelId) {
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(meta) = guard.active_leases.get_mut(sid.as_str()) {
            meta.model_id = model_id.clone();
        }
    }

    pub(super) fn update_lease_mcp_summary(
        &self,
        sid: &SessionId,
        summary: Option<SessionMcpSummary>,
    ) {
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(meta) = guard.active_leases.get_mut(sid.as_str()) {
            meta.mcp_summary = summary;
        }
    }

    pub(super) fn update_lease_mcp(
        &self,
        sid: &SessionId,
        summary: Option<SessionMcpSummary>,
        handle: Option<Arc<McpSessionHandle>>,
    ) {
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(meta) = guard.active_leases.get_mut(sid.as_str()) {
            meta.mcp_summary = summary;
            meta.mcp_handle = handle;
        }
    }

    /// MCP handle and model of a running, suspended, or idle session, for the tool catalog view.
    #[must_use]
    pub fn mcp_handle_for(&self, session_id: &str) -> Option<(Arc<McpSessionHandle>, String)> {
        let guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(meta) = guard.active_leases.get(session_id)
            && let Some(handle) = meta.mcp_handle.as_ref()
        {
            return Some((Arc::clone(handle), meta.model_id.as_str().to_owned()));
        }
        if let Some(entry) = guard
            .suspended_sessions
            .iter()
            .find(|e| e.session_id.as_str() == session_id)
        {
            return Some((
                Arc::clone(&entry.mcp_handle),
                entry.model_id.as_str().to_owned(),
            ));
        }
        guard
            .idle_sessions
            .iter()
            .find(|e| e.session_id.as_str() == session_id)
            .and_then(|e| {
                e.mcp_handle
                    .as_ref()
                    .map(|h| (Arc::clone(h), e.model_id.as_str().to_owned()))
            })
    }

    pub(super) fn set_lease_in_flight_hashes(
        &self,
        sid: &SessionId,
        hashes: Vec<ConversationHash>,
    ) {
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(meta) = guard.active_leases.get_mut(sid.as_str()) {
            meta.in_flight_hashes = hashes;
        }
    }

    pub(super) fn unregister_aborted_lease(&self, sid: &SessionId) {
        let should_spawn = {
            let mut guard = match self.inner.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            let _ = guard.active_leases.remove(sid.as_str());
            guard.total_sessions_closed_or_evicted += 1;
            guard.last_activity_unix_ms = unix_timestamp_ms();
            let snap = guard.resumable_ledger.forget_session(sid.as_str());
            guard.stage_resumable_snapshot(&self.resumable_flusher, snap)
        };
        if should_spawn {
            self.resumable_flusher.spawn_drain();
        }
        self.bump_lifecycle_seq();
    }

    fn abort_evicted_sessions<B: AcpBackend>(
        incoming_provider_id: &str,
        incoming_backend: &B,
        agy_backends: Option<&AgyBackendPool<B>>,
        evicted: Vec<RetiredSession>,
    ) {
        for session in evicted {
            if session.provider_id == incoming_provider_id
                && session.client_workspace == incoming_backend.uses_client_workspace()
            {
                incoming_backend.abort_session_nonblocking(&session.id);
            } else if let Some(backends) = agy_backends {
                session.abort(backends);
            }
        }
    }

    /// Returns a checked-out idle session back to the LRU pool when turn admission is rejected
    /// before any RPC mutates the underlying ACP session.
    pub(crate) fn restore_idle_on_reject<B: AcpBackend>(
        &self,
        entry: IdleSessionEntry,
        backend: &B,
        agy_backends: Option<&AgyBackendPool<B>>,
    ) {
        {
            let mut guard = match self.inner.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard.total_sessions_reused = guard.total_sessions_reused.saturating_sub(1);
        }
        self.checkin(entry, backend, agy_backends);
    }

    pub(super) fn checkin<B: AcpBackend>(
        &self,
        mut entry: IdleSessionEntry,
        backend: &B,
        agy_backends: Option<&AgyBackendPool<B>>,
    ) {
        let entry_bytes = entry.estimated_retained_bytes();
        entry.retained_bytes = entry_bytes;

        let record = self
            .resumable_enabled
            .then(|| resumable::record_from_idle_entry(&entry));
        let pi_replay = entry.pi_replay.clone();

        if entry_bytes > self.max_idle_retained_bytes {
            let should_spawn = {
                let mut guard = match self.inner.lock() {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };
                guard.last_activity_unix_ms = entry.last_active_unix_ms;
                let _ = guard.active_leases.remove(entry.session_id.as_str());
                guard.total_sessions_closed_or_evicted += 1;
                guard.record_completion(&self.resumable_flusher, record, pi_replay)
            };
            if should_spawn {
                self.resumable_flusher.spawn_drain();
            }
            backend.abort_session_nonblocking(&entry.session_id);
            self.bump_lifecycle_seq();
            return;
        }

        let incoming_provider_id = entry.provider_id.clone();

        let (evicted, should_spawn) = {
            let mut guard = match self.inner.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard.purge_closed_suspended();
            guard.last_activity_unix_ms = entry.last_active_unix_ms;
            let _ = guard.active_leases.remove(entry.session_id.as_str());
            let should_spawn = guard.record_completion(&self.resumable_flusher, record, pi_replay);
            let mut evicted = Vec::new();
            while guard.cached_slot_count() >= self.limits.max_idle_sessions().get()
                || (guard.cached_slot_count() > 0
                    && guard
                        .retained_idle_bytes
                        .saturating_add(entry.retained_bytes)
                        > self.max_idle_retained_bytes)
            {
                if let Some(old_slot) = guard.evict_oldest_cached_slot() {
                    evicted.push(old_slot);
                } else {
                    break;
                }
            }
            guard.retained_idle_bytes = guard
                .retained_idle_bytes
                .saturating_add(entry.retained_bytes);
            guard.idle_sessions.push_back(entry);
            (evicted, should_spawn)
        };
        if should_spawn {
            self.resumable_flusher.spawn_drain();
        }

        self.bump_lifecycle_seq();
        Self::abort_evicted_sessions(&incoming_provider_id, backend, agy_backends, evicted);
    }

    pub(super) fn park_suspended<B: AcpBackend>(
        &self,
        mut entry: SuspendedMcpEntry,
        backend: &B,
        agy_backends: Option<&AgyBackendPool<B>>,
    ) {
        if entry.cmd_tx.is_closed() {
            {
                let mut guard = match self.inner.lock() {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };
                let _ = guard.active_leases.remove(entry.session_id.as_str());
                guard.total_sessions_closed_or_evicted += 1;
            }
            backend.abort_session_nonblocking(&entry.session_id);
            self.bump_lifecycle_seq();
            return;
        }

        let entry_bytes = entry.estimated_retained_bytes();
        entry.retained_bytes = entry_bytes;

        if entry_bytes > self.max_idle_retained_bytes {
            let abort_sid = entry.session_id.clone();
            {
                let mut guard = match self.inner.lock() {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };
                guard.last_activity_unix_ms = entry.last_active_unix_ms;
                let _ = guard.active_leases.remove(abort_sid.as_str());
                guard.total_sessions_closed_or_evicted += 1;
            }
            drop(entry);
            backend.abort_session_nonblocking(&abort_sid);
            self.bump_lifecycle_seq();
            return;
        }

        let incoming_provider_id = entry.provider_id.clone();
        let evicted = {
            let mut guard = match self.inner.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard.purge_closed_suspended();
            guard.last_activity_unix_ms = entry.last_active_unix_ms;
            let _ = guard.active_leases.remove(entry.session_id.as_str());
            let mut evicted = Vec::new();
            while guard.cached_slot_count() >= self.limits.max_idle_sessions().get()
                || (guard.cached_slot_count() > 0
                    && guard
                        .retained_idle_bytes
                        .saturating_add(entry.retained_bytes)
                        > self.max_idle_retained_bytes)
            {
                if let Some(old_slot) = guard.evict_oldest_cached_slot() {
                    evicted.push(old_slot);
                } else {
                    break;
                }
            }
            guard.retained_idle_bytes = guard
                .retained_idle_bytes
                .saturating_add(entry.retained_bytes);
            guard.suspended_sessions.push_back(entry);
            evicted
        };

        self.bump_lifecycle_seq();
        Self::abort_evicted_sessions(&incoming_provider_id, backend, agy_backends, evicted);
    }

    pub(super) fn record_mcp_continuation(&self) {
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.mcp_continuations += 1;
        guard.total_sessions_reused += 1;
    }

    pub(super) fn record_unwound_session_reused(&self) {
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.total_sessions_reused += 1;
    }

    pub(super) fn bump_lifecycle_seq(&self) {
        self.lifecycle_seq
            .send_modify(|seq| *seq = seq.wrapping_add(1));
    }
}

mod snapshot;
