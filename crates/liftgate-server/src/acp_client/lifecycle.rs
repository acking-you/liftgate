use super::*;
use liftgate_provider_instances::HomeError;

/// How many earlier processes may keep idle sessions beside the one that takes the new ones.
const EARLIER_PROCESSES: usize = 2;

impl LiveAcpClient {
    /// Starts the supervised CLI and probes its catalog, deferring both on small hosts.
    pub async fn spawn_and_init(cfg: LiveAcpConfig) -> Result<Self, AcpError> {
        // A capped eager pool must still be able to resolve a new instance
        // and reclaim a slot before the first handshake.
        let limits = liftgate_resource_budget::limits();
        let slot = if limits.lazy_workers {
            None
        } else {
            WorkerPermit::try_acquire().map_err(|source| AcpError::SpawnProcess {
                path: cfg.binary_path.clone(),
                source,
            })?
        };
        let client = Self::standby(cfg);
        if let Some(slot) = slot {
            match LiveAcpGeneration::start(1, &client.cfg, slot, client.leaving.clone()).await {
                Ok(worker) => {
                    client.install(Arc::new(worker));
                    let _ = client.probe_catalog().await;
                }
                // The other providers work without it. Each turn tries again and says why.
                Err(err @ AcpError::NotIsolated { .. }) => {
                    tracing::warn!(error = %format_error_chain(&err), "Antigravity cannot be used");
                    client.replace_worker(WorkerState::Offline);
                }
                Err(err) => return Err(err),
            }
        }
        Ok(client)
    }

    /// Register a second profile without starting a process or reserving a worker.
    #[must_use]
    pub fn add_workspace_peer(&mut self) -> Arc<Self> {
        let cfg = LiveAcpConfig {
            client_workspace: true,
            ..self.cfg.clone()
        };
        let peer = Arc::new(Self::standby(cfg));
        self.workspace_peer = Some(Arc::clone(&peer));
        peer
    }

    /// The CLI without a process: the first turn or catalog read starts it.
    #[must_use]
    pub fn standby(cfg: LiveAcpConfig) -> Self {
        let (models_tx, models_rx) = watch::channel::<Arc<[AvailableModel]>>(Arc::from([]));
        let initial_auto_update = cfg.auto_update_enabled;

        Self {
            cfg,
            workspace_peer: None,
            auto_update_enabled: std::sync::atomic::AtomicBool::new(initial_auto_update),
            next_gen_id: AtomicU64::new(2),
            workers: Mutex::new(Workers {
                state: WorkerState::Standby,
                open: OpenSessions::default(),
            }),
            leaving: Leaving::default(),
            worker_gate: WorkerGate::default(),
            respawn_lock: tokio::sync::Mutex::new(()),
            catalog_probe: tokio::sync::Mutex::new(None),
            stopped: std::sync::atomic::AtomicBool::new(false),
            models_tx,
            models_rx,
            auto_update_state: Mutex::new(AutoUpdateTelemetryState::default()),
        }
    }

    #[must_use]
    pub fn binary_path(&self) -> &Path {
        &self.cfg.binary_path
    }

    #[must_use]
    pub fn agy_proxy(&self) -> Option<&ProxyUrl> {
        self.cfg.agy_proxy.as_ref()
    }

    /// Dynamically updates the advertised `agy` idle auto-update toggle without restarting `agy acp`.
    pub fn set_auto_update_enabled(&self, enabled: bool) {
        self.auto_update_enabled
            .store(enabled, std::sync::atomic::Ordering::Relaxed);
    }

    #[must_use]
    pub fn is_auto_update_enabled(&self) -> bool {
        self.auto_update_enabled
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Returns the `agentInfo.version` reported by the active `agy acp` handshake, if available.
    #[must_use]
    pub fn current_agent_version(&self) -> Option<String> {
        Self::agent_version(self.active_gen()?.as_ref())
    }

    fn agent_version(generation: &LiveAcpGeneration) -> Option<String> {
        let guard = match generation.inner.agent_meta.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        guard.2.clone()
    }

    /// Returns `(rpc_pending_in_flight, active_prompt_streams)` of all its processes. A
    /// request whose caller has gone is not in flight, even if `agy` never answers it.
    #[must_use]
    pub fn active_activity_counts(&self) -> (usize, usize) {
        let processes: Vec<_> = self.workers().open.processes().collect();
        let counts = processes.iter().map(|process| process.activity());
        counts.fold((0, 0), |sum, one| (sum.0 + one.0, sum.1 + one.1))
    }

    pub fn record_auto_update_check(&self, latest_version: Option<String>, note: Option<String>) {
        let mut guard = match self.auto_update_state.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        guard.last_update_check_unix_ms = Some(unix_timestamp_ms());
        if latest_version.is_some() {
            guard.latest_known_version = latest_version;
        }
        guard.auto_update_note = note;
    }

    pub fn record_auto_update_applied(
        &self,
        previous_version: String,
        new_version: String,
        note: Option<String>,
    ) {
        let now = unix_timestamp_ms();
        let mut guard = match self.auto_update_state.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        guard.last_update_check_unix_ms = Some(now);
        guard.last_auto_update_unix_ms = Some(now);
        guard.last_auto_updated_from = Some(previous_version);
        guard.latest_known_version = Some(new_version);
        guard.auto_update_note = note;
    }

    /// Safely shuts down the active `agy acp` process tree while the gateway is completely idle,
    /// runs `swap_binary` to replace the executable on disk (releasing Windows `.exe` locks),
    /// and immediately spawns & handshakes a fresh `agy acp` generation with automatic rollback.
    pub async fn hot_swap_binary_when_idle<CheckIdle, SwapFn>(
        &self,
        pool: &SessionPool,
        auto_update_record: Option<(String, String, Option<String>)>,
        is_still_idle: CheckIdle,
        swap_binary: SwapFn,
    ) -> Result<Option<String>, AcpError>
    where
        CheckIdle: Fn() -> bool,
        SwapFn: FnOnce(&Path) -> std::io::Result<BinarySwapGuard>,
    {
        // Catalog probes acquire the catalog lock before the respawn lock.
        // Defer a swap if either worker is already refreshing its models.
        let Ok(mut catalog) = self.catalog_probe.try_lock() else {
            return Ok(None);
        };
        let mut peer_state = if let Some(peer) = &self.workspace_peer {
            let Ok(retry) = peer.catalog_probe.try_lock() else {
                return Ok(None);
            };
            Some((peer, retry, peer.respawn_lock.lock().await))
        } else {
            None
        };
        let _guard = self.respawn_lock.lock().await;
        let busy = || {
            !is_still_idle()
                || self.active_activity_counts() != (0, 0)
                || self
                    .workspace_peer
                    .as_ref()
                    .is_some_and(|p| p.active_activity_counts() != (0, 0))
                || pool.has_in_use_sessions()
        };
        if busy() {
            return Ok(None);
        }

        let idle_entries = pool.take_all_idle_sessions();
        for entry in &idle_entries {
            let owner = self
                .workspace_peer
                .as_deref()
                .filter(|_| entry.resumable_config.client_workspace)
                .unwrap_or(self);
            let _ = owner.close_session_inner(&entry.session_id).await;
        }

        if busy() {
            return Ok(None);
        }

        let standby = matches!(self.worker_state(), WorkerState::Standby);
        if let Some(peer) = &self.workspace_peer {
            peer.stop_all().await;
        }
        self.stop_all().await;

        let swap_guard = match swap_binary(&self.cfg.binary_path) {
            Ok(g) => g,
            Err(source) => {
                self.recover_generation(standby).await;
                return Err(AcpError::SpawnProcess {
                    path: self.cfg.binary_path.clone(),
                    source,
                });
            }
        };

        let new_id = self.next_gen_id.fetch_add(1, Ordering::Relaxed);
        match self.spawn_and_handshake(new_id, None).await {
            Ok(fresh_raw) => {
                swap_guard.commit();
                *catalog = None;
                self.models_tx.send_replace(Arc::from([]));
                if let Some((peer, retry, _)) = &mut peer_state {
                    **retry = None;
                    peer.models_tx.send_replace(Arc::from([]));
                }
                let fresh = Arc::new(fresh_raw);
                if !liftgate_resource_budget::limits().lazy_workers
                    && let Ok(probe) = fresh.create_session_once("", &[], &self.models_tx).await
                {
                    let _: Result<serde::de::IgnoredAny, AcpError> = fresh
                        .inner
                        .call_rpc(
                            "session/close",
                            SessionCloseParams {
                                session_id: probe.session_id.as_str(),
                            },
                        )
                        .await;
                }
                if let Some((previous_version, new_version, note)) = auto_update_record {
                    self.record_auto_update_applied(previous_version, new_version, note);
                }
                let version = Self::agent_version(&fresh).unwrap_or_else(|| "updated".to_owned());
                if standby {
                    // It only proved the new version: nothing ran before.
                    fresh.shutdown().await;
                    self.replace_worker(WorkerState::Standby);
                } else {
                    self.install(fresh);
                }
                Ok(Some(version))
            }
            Err(spawn_err) => {
                drop(swap_guard);
                self.recover_generation(standby).await;
                Err(spawn_err)
            }
        }
    }

    /// Puts back what ran before a failed swap: a fresh process, or none in `standby`.
    async fn recover_generation(&self, standby: bool) {
        if standby {
            self.replace_worker(WorkerState::Standby);
            return;
        }
        let id = self.next_gen_id.fetch_add(1, Ordering::Relaxed);
        if let Ok(recovered) = self.spawn_and_handshake(id, None).await {
            self.install(Arc::new(recovered));
        }
    }

    fn workers(&self) -> std::sync::MutexGuard<'_, Workers> {
        self.workers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn worker_state(&self) -> WorkerState {
        self.workers().state.clone()
    }

    /// The process that takes the new sessions.
    fn active_gen(&self) -> Option<Arc<LiveAcpGeneration>> {
        self.worker_state().active()
    }

    /// The process that a session is open in.
    fn process_of(&self, session_id: &SessionId) -> Option<Arc<LiveAcpGeneration>> {
        let workers = self.workers();
        let own = workers.open.process_of(session_id).cloned();
        own.or_else(|| workers.state.clone().active())
    }

    /// Like [`Self::process_of`], for a session that ends now.
    fn leave_process(&self, session_id: &SessionId) -> Option<Arc<LiveAcpGeneration>> {
        let mut workers = self.workers();
        let own = workers.open.closed(session_id);
        own.or_else(|| workers.state.clone().active())
    }

    fn replace_worker(&self, next: WorkerState) -> WorkerState {
        std::mem::replace(&mut self.workers().state, next)
    }

    /// New sessions open in `generation` from now on.
    fn install(&self, generation: Arc<LiveAcpGeneration>) {
        let mut workers = self.workers();
        workers
            .open
            .started(&generation, LiveAcpGeneration::has_ended);
        workers.state = WorkerState::Running(generation);
    }

    /// Ends every process with all its sessions. Serialized with startup and binary replacement
    /// by respawn_lock. Never hold the synchronous lock over child I/O.
    async fn stop_all(&self) {
        for process in self.take_all(WorkerState::Offline) {
            process.shutdown().await;
        }
        self.leaving.all_gone().await;
    }

    /// The processes that run, for the caller to end them. `next` is the state from now on.
    fn take_all(&self, next: WorkerState) -> Vec<Arc<LiveAcpGeneration>> {
        let mut workers = self.workers();
        // First, because the state can be all that holds a process.
        let processes = workers.open.take_all();
        workers.state = next;
        processes
    }

    pub(super) async fn ensure_generation(&self) -> Result<Arc<LiveAcpGeneration>, AcpError> {
        let failed = match self.active_gen() {
            Some(active) if !active.has_ended() => {
                // Every session runs with what is in the folder now, and a new `agy` has to show
                // first that it takes the folder's agents.
                LiveAcpGeneration::prepare(&self.cfg, None).await?;
                return match active.due(&self.cfg) {
                    None => Ok(active),
                    Some(due) => self.relieve(active, due).await,
                };
            }
            Some(active) => Some(active.id),
            None => None,
        };
        self.respawn_if_still_on(failed).await
    }

    /// Lets another process take the new sessions of `current`, which ends with its last one.
    async fn relieve(
        &self,
        current: Arc<LiveAcpGeneration>,
        due: Due,
    ) -> Result<Arc<LiveAcpGeneration>, AcpError> {
        let _guard = match due {
            Due::Now => self.respawn_lock.lock().await,
            Due::Soon => match self.respawn_lock.try_lock() {
                Ok(guard) => guard,
                // Someone else starts one.
                Err(_) => return Ok(current),
            },
        };
        if self.stopped.load(Ordering::Acquire) {
            return Err(AcpError::TransportClosed);
        }
        if let Some(other) = self.active_gen()
            && other.id != current.id
            && !other.has_ended()
        {
            return Ok(other);
        }
        let id = self.next_gen_id.fetch_add(1, Ordering::Relaxed);
        match self.spawn_and_handshake(id, None).await {
            Ok(fresh) => {
                tracing::info!(
                    previous_generation = current.id,
                    new_generation = id,
                    ?due,
                    "another Antigravity process takes the new sessions"
                );
                let fresh = Arc::new(fresh);
                self.install(Arc::clone(&fresh));
                Ok(fresh)
            }
            Err(err) if due == Due::Now => Err(err),
            Err(err) => {
                tracing::debug!(
                    error = %format_error_chain(&err),
                    "no other Antigravity process could start, so this one goes on"
                );
                current.shift.keep();
                Ok(current)
            }
        }
    }

    async fn respawn_if_still_on(
        &self,
        failed_gen_id: Option<u64>,
    ) -> Result<Arc<LiveAcpGeneration>, AcpError> {
        let _guard = self.respawn_lock.lock().await;
        if self.stopped.load(Ordering::Acquire) {
            return Err(AcpError::TransportClosed);
        }
        if let Some(current) = self.active_gen()
            && Some(current.id) != failed_gen_id
            && !current.has_ended()
        {
            return Ok(current);
        }
        // Its place has to be free. Earlier processes go on with their sessions.
        if let Some(failed) = self.active_gen()
            && (failed.has_ended()
                || liftgate_resource_budget::limits().max_workers > 0
                    && failed.activity() == (0, 0))
        {
            failed.shutdown().await;
        }
        let new_id = self.next_gen_id.fetch_add(1, Ordering::Relaxed);
        tracing::info!(
            previous_generation = ?failed_gen_id,
            new_generation = new_id,
            "starting supervised Antigravity process"
        );
        let gate = Some(&self.worker_gate);
        let fresh = match self.spawn_and_handshake(new_id, gate).await {
            Ok(worker) => Arc::new(worker),
            Err(err) => {
                if !has_no_place(&err)
                    && (liftgate_resource_budget::limits().lazy_workers
                        || self.active_gen().is_none())
                {
                    self.replace_worker(WorkerState::Offline);
                }
                return Err(err);
            }
        };
        self.install(Arc::clone(&fresh));
        Ok(fresh)
    }

    async fn probe_catalog(&self) -> Result<(), liftgate_route_graph::ErrorClass> {
        use liftgate_route_graph::ErrorClass;
        use tokio::time::{Duration, Instant, timeout};

        let mut retry = self.catalog_probe.lock().await;
        if !self.models_rx.borrow().is_empty() {
            return Ok(());
        }
        if let Some(failed) = &*retry
            && Instant::now() < failed.until
        {
            return Err(failed.class);
        }
        // The mutex already serializes probes. Record only a completed failure:
        // a shorter picker deadline or disconnect must not block the next turn.
        let policy = liftgate_resource_budget::limits();
        let probe = async {
            let active = self.ensure_generation().await?;
            let session = active.create_session_once("", &[], &self.models_tx).await?;
            let _ = active.inner.close(&session.session_id).await;
            Ok::<_, AcpError>(())
        };
        let mut reason = String::from("agy did not answer in time");
        let class = match timeout(Duration::from_secs(policy.catalog_timeout_secs), probe).await {
            Ok(Ok(())) => {
                *retry = None;
                return Ok(());
            }
            // Contention says nothing about this provider’s health. The next
            // turn can park the previous worker and immediately try again.
            Ok(Err(AcpError::SpawnProcess { source, .. }))
                if source.kind() == std::io::ErrorKind::WouldBlock =>
            {
                *retry = None;
                return Err(ErrorClass::UpstreamUnavailable);
            }
            // The turn itself says what to do.
            Ok(Err(AcpError::NotIsolated {
                source: HomeError::NoAgents,
                ..
            })) => {
                *retry = None;
                return Err(ErrorClass::Connection);
            }
            Ok(Err(err)) => {
                reason = format_error_chain(&err);
                crate::error::acp_error_class(&err).unwrap_or(ErrorClass::Connection)
            }
            Err(_) => ErrorClass::Timeout,
        };
        tracing::warn!(
            ?class,
            reason,
            "Antigravity catalog unavailable. Check Providers in `lg web`"
        );
        *retry = Some(CatalogBackoff {
            until: Instant::now() + Duration::from_secs(policy.catalog_backoff_secs),
            class,
            reason: reason.into(),
        });
        if liftgate_resource_budget::limits().lazy_workers {
            let _guard = self.respawn_lock.lock().await;
            if self.active_activity_counts() == (0, 0) {
                self.stop_all().await;
            } else {
                // Its turns go on.
                self.replace_worker(WorkerState::Offline);
            }
        }
        Err(class)
    }

    /// On an empty catalog a turn has just attempted session/new. Do not
    /// immediately repeat that same failed login or launch another process.
    async fn generation_for_session(&self) -> Result<Arc<LiveAcpGeneration>, AcpError> {
        if liftgate_resource_budget::limits().lazy_workers
            && self.models_rx.borrow().is_empty()
            && let Some(failed) = &*self.catalog_probe.lock().await
            && tokio::time::Instant::now() < failed.until
        {
            return Err(AcpError::UpstreamFailed {
                class: failed.class,
                detail: format!(
                    "Antigravity catalog unavailable: {}. Check Providers in `lg web` and retry shortly.",
                    failed.reason
                ),
            });
        }
        self.ensure_generation().await
    }

    /// Gracefully shuts down background tasks and terminates the active ACP process group.
    pub async fn shutdown(&self) {
        self.stopped.store(true, Ordering::Release);
        let _guard = self.respawn_lock.lock().await;
        self.stop_all().await;
    }

    /// Gracefully shuts down background tasks and terminates the ACP process group.
    pub async fn close(self) -> Result<(), AcpError> {
        self.shutdown().await;
        Ok(())
    }

    async fn create_session_resilient(
        &self,
        system_append: &str,
        mcp_servers: &[McpServerConfig],
    ) -> Result<SessionNewResult, AcpError> {
        let mut process = self.generation_for_session().await?;
        let mut opened = process
            .create_session_once(system_append, mcp_servers, &self.models_tx)
            .await;
        if opened
            .as_ref()
            .is_err_and(should_respawn_on_session_new_error)
        {
            match self.respawn_if_still_on(Some(process.id)).await {
                Ok(other) => {
                    process = other;
                    opened = process
                        .create_session_once(system_append, mcp_servers, &self.models_tx)
                        .await;
                }
                // It goes on for others, and what it said is the reason.
                Err(err) if has_no_place(&err) && !process.has_ended() => {}
                Err(err) => return Err(err),
            }
        }
        let opened = opened?;
        self.workers()
            .open
            .opened(opened.session_id.clone(), &process);
        Ok(opened)
    }

    async fn resume_session_resilient(
        &self,
        session_id: &SessionId,
        system_append: &str,
        mcp_servers: &[McpServerConfig],
    ) -> Result<SessionNewResult, AcpError> {
        let mut process = self.generation_for_session().await?;
        let mut opened = process
            .resume_session_once(session_id, system_append, mcp_servers, &self.models_tx)
            .await;
        if opened
            .as_ref()
            .is_err_and(should_respawn_on_session_new_error)
        {
            match self.respawn_if_still_on(Some(process.id)).await {
                Ok(other) => {
                    process = other;
                    opened = process
                        .resume_session_once(
                            session_id,
                            system_append,
                            mcp_servers,
                            &self.models_tx,
                        )
                        .await;
                }
                Err(err) if has_no_place(&err) && !process.has_ended() => {}
                Err(err) => return Err(err),
            }
        }
        let opened = opened?;
        self.workers().open.opened(session_id.clone(), &process);
        Ok(opened)
    }

    async fn close_session_inner(&self, session_id: &SessionId) -> Result<(), AcpError> {
        let process = self
            .leave_process(session_id)
            .ok_or(AcpError::TransportClosed)?;
        process.inner.close(session_id).await
    }
}

/// Whether as many processes run as may run.
fn has_no_place(err: &AcpError) -> bool {
    matches!(err, AcpError::SpawnProcess { source, .. }
        if source.kind() == std::io::ErrorKind::WouldBlock)
}

fn should_respawn_on_session_new_error(err: &AcpError) -> bool {
    matches!(err, AcpError::TransportClosed)
        || (!liftgate_resource_budget::limits().lazy_workers
            && matches!(err, AcpError::Rpc { code: -32000, .. }))
}

impl liftgate_agy_instances::ManagedAgyBackend for LiveAcpClient {
    async fn shutdown(&self) {
        LiveAcpClient::shutdown(self).await;
    }
}

impl AcpBackend for Arc<LiveAcpClient> {
    fn uses_client_workspace(&self) -> bool {
        self.cfg.client_workspace
    }

    fn available_models(&self) -> Vec<AvailableModel> {
        self.models_rx.borrow().to_vec()
    }

    async fn clear_login_catalog(&self) {
        // Wait for a stale catalog read to finish before clearing its result.
        let mut retry = self.catalog_probe.lock().await;
        *retry = None;
        self.models_tx.send_replace(Arc::from([]));
    }

    async fn read_plan_quota(
        &self,
        _permit: &liftgate_resource_budget::Permit,
    ) -> Result<QuotaSnapshot, QuotaFailure> {
        self.quota_session().await
    }

    fn needs_worker(&self) -> bool {
        self.active_gen().is_none_or(|worker| worker.has_ended())
    }

    fn running(&self) -> bool {
        let mut processes = self.workers().open.processes().collect::<Vec<_>>();
        processes.retain(|process| !process.has_ended());
        !processes.is_empty() || !self.leaving.tasks.is_empty()
    }

    fn is_worn(&self) -> bool {
        self.active_gen()
            .is_some_and(|worker| !worker.has_ended() && worker.due(&self.cfg).is_some())
    }

    fn release_if_lost(&self, session_id: &SessionId) -> bool {
        let process = {
            let mut workers = self.workers();
            let Some(process) = workers.open.process_of(session_id) else {
                return true;
            };
            if !process.has_ended()
                && process.shift.account_due().is_none()
                && !workers.open.is_behind(process, EARLIER_PROCESSES)
            {
                return false;
            }
            workers.open.closed(session_id)
        };
        if let Some(process) = process {
            let close = AbortCommand::CancelAndClose(session_id.clone());
            let _ = process.inner.abort_tx.try_send(close);
        }
        true
    }

    fn sign_in_changed(&self) {
        let processes: Vec<_> = self.workers().open.processes().collect();
        for process in processes {
            process.shift.account_changed();
        }
    }

    fn sign_in_refused(&self) {
        if let Some(active) = self.active_gen() {
            active.shift.sign_in_refused();
        }
    }

    fn worker_gate(&self) -> Option<&WorkerGate> {
        Some(&self.worker_gate)
    }

    async fn park_if_idle(&self, on_park: impl FnOnce() + Send) {
        let Ok(_probe) = self.catalog_probe.try_lock() else {
            return;
        };
        let Ok(_start) = self.respawn_lock.try_lock() else {
            return;
        };
        if self.active_activity_counts() != (0, 0) || !AcpBackend::running(self) {
            return;
        }
        let processes = self.take_all(WorkerState::Standby);
        on_park();
        for process in processes {
            process.shutdown().await;
        }
        self.leaving.all_gone().await;
        tracing::info!("released idle Antigravity process");
    }

    fn agy_launch(&self) -> Option<AgyLaunch> {
        Some(AgyLaunch {
            binary: self.cfg.binary_path.clone(),
            proxy: self.cfg.agy_proxy.clone(),
            home: self.cfg.home.as_ref().map(|home| home.dir().to_owned()),
            folder: self.cfg.folder.clone(),
        })
    }

    async fn live_catalog(&self) -> Result<Vec<AvailableModel>, liftgate_route_graph::ErrorClass> {
        if self.models_rx.borrow().is_empty() {
            self.probe_catalog().await?;
        }
        Ok(self.available_models())
    }

    async fn create_session(&self, system_append: &str) -> Result<SessionNewResult, AcpError> {
        self.create_session_resilient(system_append, &[]).await
    }

    async fn create_session_with_mcp(
        &self,
        system_append: &str,
        mcp_servers: &[McpServerConfig],
    ) -> Result<SessionNewResult, AcpError> {
        self.create_session_resilient(system_append, mcp_servers)
            .await
    }

    async fn resume_session_with_mcp(
        &self,
        session_id: &SessionId,
        system_append: &str,
        mcp_servers: &[McpServerConfig],
    ) -> Result<SessionNewResult, AcpError> {
        self.resume_session_resilient(session_id, system_append, mcp_servers)
            .await
    }

    async fn set_session_model(
        &self,
        session_id: &SessionId,
        model_id: &ModelId,
    ) -> Result<(), AcpError> {
        let process = self
            .process_of(session_id)
            .ok_or(AcpError::TransportClosed)?;
        let _: serde::de::IgnoredAny = process
            .inner
            .call_rpc(
                "session/set_model",
                SessionSetModelParams {
                    session_id: session_id.as_str(),
                    model_id: model_id.as_str(),
                },
            )
            .await?;
        Ok(())
    }

    async fn set_session_mode(
        &self,
        session_id: &SessionId,
        mode_id: &AcpModeId,
    ) -> Result<(), AcpError> {
        let process = self
            .process_of(session_id)
            .ok_or(AcpError::TransportClosed)?;
        let _: serde::de::IgnoredAny = process
            .inner
            .call_rpc(
                "session/set_mode",
                SessionSetModeParams {
                    session_id: session_id.as_str(),
                    mode_id: mode_id.as_str(),
                },
            )
            .await?;
        Ok(())
    }

    async fn start_prompt(
        &self,
        session_id: &SessionId,
        prompt: &[AcpPromptBlock],
        updates_tx: mpsc::Sender<SessionUpdatePayload>,
    ) -> Result<PromptTurnResult, AcpError> {
        self.start_prompt_with_tools(session_id, prompt, updates_tx, PromptTools::default())
            .await
    }

    async fn start_prompt_with_tools(
        &self,
        session_id: &SessionId,
        prompt: &[AcpPromptBlock],
        updates_tx: mpsc::Sender<SessionUpdatePayload>,
        mut tools: PromptTools,
    ) -> Result<PromptTurnResult, AcpError> {
        // The provider searches and reads the web, not this machine. Only the client agent waits
        // for a client that asks for it.
        if !self.cfg.client_workspace && !tools.deny_all {
            tools.web.enable_native_web_search = true;
            tools.web.enable_native_web_fetch = true;
        }
        let process = self
            .process_of(session_id)
            .ok_or(AcpError::TransportClosed)?;
        process
            .inner
            .prompt(session_id, prompt, updates_tx, tools)
            .await
    }

    fn cancel_prompt_nonblocking(&self, session_id: &SessionId) {
        let Some(process) = self.process_of(session_id) else {
            return;
        };
        let _ = process
            .inner
            .abort_tx
            .try_send(AbortCommand::CancelOnly(session_id.clone()));
    }

    fn cancel_prompt_for_reuse(&self, session_id: &SessionId) -> bool {
        let Some(process) = self.process_of(session_id) else {
            return false;
        };
        // Dropping the parked MCP reply can finish the old prompt immediately.
        // Order its cancellation on the same queue as the next prompt. The
        // abort worker may still be waiting for an unrelated session/close.
        let inner = &process.inner;
        !inner.closed.is_cancelled()
            && cancel_frame(session_id).is_some_and(|frame| inner.stdin_tx.try_send(frame).is_ok())
    }

    fn abort_session_nonblocking(&self, session_id: &SessionId) {
        let Some(process) = self.leave_process(session_id) else {
            return;
        };
        let _ = process
            .inner
            .abort_tx
            .try_send(AbortCommand::CancelAndClose(session_id.clone()));
    }

    async fn close_session(&self, session_id: &SessionId) -> Result<(), AcpError> {
        self.close_session_inner(session_id).await
    }

    fn recent_stderr_since(&self, since_unix_ms: u64) -> Vec<String> {
        let processes: Vec<_> = self.workers().open.processes().collect();
        let mut lines = Vec::new();
        for process in processes {
            let log = process
                .inner
                .stderr_log
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let recent = log
                .iter()
                .filter(|entry| entry.timestamp_unix_ms >= since_unix_ms);
            lines.extend(recent.map(|entry| entry.line.clone()));
        }
        lines
    }

    fn process_telemetry(&self, default_model: &str, acp_mode: &str) -> AcpProcessTelemetry {
        (**self).process_telemetry(default_model, acp_mode)
    }
}

impl LiveAcpClient {
    #[must_use]
    pub fn process_telemetry(&self, default_model: &str, acp_mode: &str) -> AcpProcessTelemetry {
        let state = self.worker_state();
        let WorkerState::Running(active) = state else {
            return AcpProcessTelemetry {
                standby: matches!(state, WorkerState::Standby),
                binary_path: self.cfg.binary_path.display().to_string(),
                session_cwd: self.cfg.session_cwd.display().to_string(),
                agy_proxy: self
                    .cfg
                    .agy_proxy
                    .as_ref()
                    .map(|p| p.redacted_display().into_owned()),
                auto_update_enabled: self.is_auto_update_enabled(),
                ..Option::<Arc<LiveAcpClient>>::None.process_telemetry(default_model, acp_mode)
            };
        };
        let inner = &active.inner;
        let now_ms = unix_timestamp_ms();
        let uptime_secs = now_ms.saturating_sub(inner.started_at_unix_ms) / 1000;
        let (protocol_version, agent_name, agent_version) = match inner.agent_meta.lock() {
            Ok(g) => g.clone(),
            Err(p) => p.into_inner().clone(),
        };
        let (rpc_pending_in_flight, active_prompt_streams) = self.active_activity_counts();
        let recent_stderr = match inner.stderr_log.lock() {
            Ok(g) => g.iter().cloned().collect(),
            Err(p) => p.into_inner().iter().cloned().collect(),
        };
        let auto_meta = match self.auto_update_state.lock() {
            Ok(g) => g.clone(),
            Err(p) => p.into_inner().clone(),
        };

        AcpProcessTelemetry {
            connected: !inner.stdin_tx.is_closed() && !active.cancel.is_cancelled(),
            standby: false,
            pid: inner.child_pid,
            binary_path: inner.binary_path.as_ref().to_owned(),
            session_cwd: inner.session_cwd.as_ref().to_owned(),
            os: Cow::Borrowed(std::env::consts::OS),
            arch: Cow::Borrowed(std::env::consts::ARCH),
            supervision_strategy: Cow::Borrowed(supervision_strategy_name()),
            protocol_version,
            agent_name,
            agent_version,
            started_at_unix_ms: inner.started_at_unix_ms,
            uptime_secs,
            default_model: default_model.to_owned(),
            acp_mode: acp_mode.to_owned(),
            rpc_requests_sent: inner.rpc_stats.requests_sent.load(Ordering::Relaxed),
            rpc_responses_received: inner.rpc_stats.responses_received.load(Ordering::Relaxed),
            rpc_notifications_received: inner
                .rpc_stats
                .notifications_received
                .load(Ordering::Relaxed),
            rpc_pending_in_flight,
            active_prompt_streams,
            recent_stderr,
            agy_proxy: self
                .cfg
                .agy_proxy
                .as_ref()
                .map(|p| p.redacted_display().into_owned()),
            auto_update_enabled: self.is_auto_update_enabled(),
            latest_known_version: auto_meta.latest_known_version,
            last_update_check_unix_ms: auto_meta.last_update_check_unix_ms,
            last_auto_update_unix_ms: auto_meta.last_auto_update_unix_ms,
            last_auto_updated_from: auto_meta.last_auto_updated_from,
            auto_update_note: auto_meta.auto_update_note,
        }
    }
}

impl LiveAcpInner {
    pub(super) async fn prompt(
        &self,
        session_id: &SessionId,
        prompt: &[AcpPromptBlock],
        updates_tx: mpsc::Sender<SessionUpdatePayload>,
        tools: PromptTools,
    ) -> Result<PromptTurnResult, AcpError> {
        let _slot_guard = {
            self.session_streams
                .prompts
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(
                    session_id.clone(),
                    ActivePrompt {
                        updates: updates_tx,
                        tools,
                    },
                );
            StreamSlotGuard {
                map: Arc::clone(&self.session_streams),
                session_id: session_id.clone(),
            }
        };

        let split_compact = self
            .agent_meta
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .2
            .as_deref()
            == Some("1.6.1");
        self.call_rpc(
            "session/prompt",
            SessionPromptParams {
                session_id: session_id.as_str(),
                prompt: AgyPrompt {
                    blocks: prompt,
                    split_compact,
                },
            },
        )
        .await
    }

    pub(super) async fn close(&self, session_id: &SessionId) -> Result<(), AcpError> {
        let _: serde::de::IgnoredAny = self
            .call_rpc(
                "session/close",
                SessionCloseParams {
                    session_id: session_id.as_str(),
                },
            )
            .await?;
        Ok(())
    }
}

/// agy 1.6.1 expands a standalone /compact anywhere in a text block by
/// appending it again to the user request. It scans each block separately,
/// then concatenates the text without separators. Split inside the token
/// only on the wire, preserving literal code, paths, archives and hashes.
struct AgyPrompt<'a> {
    blocks: &'a [AcpPromptBlock],
    split_compact: bool,
}

impl Serialize for AgyPrompt<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        #[derive(Serialize)]
        #[serde(tag = "type", rename = "text")]
        struct Text<'a> {
            text: &'a str,
        }

        if !self.split_compact {
            return self.blocks.serialize(serializer);
        }
        let mut seq = serializer.serialize_seq(None)?;
        for block in self.blocks {
            let AcpPromptBlock::Text { text } = block else {
                seq.serialize_element(block)?;
                continue;
            };
            let mut start = 0;
            for (at, token) in text.match_indices("/compact") {
                let after = &text[at + token.len()..];
                if (at == 0 || text[..at].ends_with(char::is_whitespace))
                    && (after.is_empty() || after.starts_with(char::is_whitespace))
                {
                    let end = at + "/com".len();
                    seq.serialize_element(&Text {
                        text: &text[start..end],
                    })?;
                    start = end;
                }
            }
            seq.serialize_element(&Text {
                text: &text[start..],
            })?;
        }
        seq.end()
    }
}
