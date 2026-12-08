//! Revisioned per-instance worker cache (`GrokBotInstancePool`) coordinating lifecycle,
//! reconfiguration invalidation, graceful `WithdrawGrokBotUserComputerPresence` teardown,
//! turn execution, probes, model discovery, and plan-quota reads.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use liftgate_grok_bot_auth::GrokBotAuthCache;
use liftgate_http_transport::{DefaultHttpTransport, HttpBinaryTransport, HttpSseTransport};
use liftgate_types::provider::ProviderModelEntry;

use crate::{
    client::{GrokBotInstanceConfig, GrokBotRpcClient},
    error::GrokBotRuntimeError,
    probe::{GrokBotProbeReport, discover_models, probe_instance},
    quota::{ProviderQuotaSnapshot, read_plan_quota},
    worker::{GrokBotInstanceWorker, GrokBotPoolOptions, GrokBotTurnRequest, GrokBotTurnStream},
};

struct CachedWorker<T: HttpBinaryTransport + HttpSseTransport + Clone> {
    revision: String,
    worker: Arc<GrokBotInstanceWorker<T>>,
}

fn lock_pool<V>(m: &Mutex<V>) -> MutexGuard<'_, V> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn spawn_background_shutdown<T: HttpBinaryTransport + HttpSseTransport + Clone + 'static>(
    worker: Arc<GrokBotInstanceWorker<T>>,
) {
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(async move {
            worker.shutdown().await;
        });
    }
}

/// Revisioned pool of live [`GrokBotInstanceWorker`] multiplexers keyed by `ProviderId` and
/// [`GrokBotInstanceConfig::revision`].
pub struct GrokBotInstancePool<
    T: HttpBinaryTransport + HttpSseTransport + Clone = DefaultHttpTransport,
> {
    client: Arc<GrokBotRpcClient<T>>,
    options: GrokBotPoolOptions,
    workers: Mutex<HashMap<String, CachedWorker<T>>>,
}

impl<T: HttpBinaryTransport + HttpSseTransport + Clone> std::fmt::Debug for GrokBotInstancePool<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let count = lock_pool(&self.workers).len();
        f.debug_struct("GrokBotInstancePool")
            .field("cached_workers", &count)
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}

impl Default for GrokBotInstancePool<DefaultHttpTransport> {
    fn default() -> Self {
        Self::new()
    }
}

impl GrokBotInstancePool<DefaultHttpTransport> {
    /// Creates a production [`GrokBotInstancePool`] backed by [`DefaultHttpTransport`].
    #[must_use]
    pub fn new() -> Self {
        Self::with_client(Arc::new(GrokBotRpcClient::new()))
    }

    /// Creates a production [`GrokBotInstancePool`] sharing an existing [`GrokBotAuthCache`].
    #[must_use]
    pub fn with_auth_cache(auth_cache: Arc<GrokBotAuthCache<DefaultHttpTransport>>) -> Self {
        Self::with_client(Arc::new(GrokBotRpcClient::with_auth_cache(auth_cache)))
    }
}

impl<T: HttpBinaryTransport + HttpSseTransport + Clone + 'static> GrokBotInstancePool<T> {
    /// Creates a [`GrokBotInstancePool`] backed by a custom [`GrokBotRpcClient`].
    #[must_use]
    pub fn with_client(client: Arc<GrokBotRpcClient<T>>) -> Self {
        Self {
            client,
            options: GrokBotPoolOptions::default(),
            workers: Mutex::new(HashMap::new()),
        }
    }

    /// Creates a [`GrokBotInstancePool`] with a custom transport and default options.
    #[must_use]
    pub fn with_transport(transport: T) -> Self {
        Self::with_client(Arc::new(GrokBotRpcClient::with_transport(transport)))
    }

    /// Replaces the pool tuning options (`GrokBotPoolOptions`) applied to newly created workers.
    #[must_use]
    pub fn with_options(mut self, options: GrokBotPoolOptions) -> Self {
        self.options = options;
        self
    }

    #[must_use]
    pub fn client(&self) -> &Arc<GrokBotRpcClient<T>> {
        &self.client
    }

    #[must_use]
    pub fn auth_cache(&self) -> &Arc<GrokBotAuthCache<T>> {
        self.client.auth_cache()
    }

    #[must_use]
    pub fn options(&self) -> &GrokBotPoolOptions {
        &self.options
    }

    /// Returns the currently cached worker for `instance_id`, if any.
    #[must_use]
    pub fn cached_worker(&self, instance_id: &str) -> Option<Arc<GrokBotInstanceWorker<T>>> {
        lock_pool(&self.workers)
            .get(instance_id)
            .map(|c| Arc::clone(&c.worker))
    }

    /// Resolves the live [`GrokBotInstanceWorker`] for `config`, atomically replacing and
    /// shutting down any older worker if `config.revision()` changed.
    #[must_use]
    pub fn resolve_worker(&self, config: &GrokBotInstanceConfig) -> Arc<GrokBotInstanceWorker<T>> {
        let rev = config.revision();
        let key = config.instance_id.as_str();

        let (worker, replaced) = {
            let mut guard = lock_pool(&self.workers);
            if let Some(existing) = guard.get(key)
                && existing.revision == rev
            {
                return Arc::clone(&existing.worker);
            }
            let fresh = GrokBotInstanceWorker::new(
                Arc::clone(&self.client),
                config.clone(),
                self.options.clone(),
            );
            let old = guard.insert(
                key.to_owned(),
                CachedWorker {
                    revision: rev,
                    worker: Arc::clone(&fresh),
                },
            );
            (fresh, old.map(|c| c.worker))
        };

        if let Some(old_worker) = replaced {
            spawn_background_shutdown(old_worker);
        }

        worker
    }

    /// Executes a turn step on `config`'s multiplexed instance worker.
    pub async fn execute_turn(
        &self,
        config: &GrokBotInstanceConfig,
        turn: GrokBotTurnRequest,
    ) -> Result<GrokBotTurnStream, GrokBotRuntimeError> {
        let worker = self.resolve_worker(config);
        worker.execute_turn(turn).await
    }

    /// Resets a conversation (`StartFreshGrokBotConversation`) on `config`'s Bridge Agent.
    pub async fn start_fresh_conversation(
        &self,
        config: &GrokBotInstanceConfig,
        conversation_or_session_key: Option<&str>,
    ) -> Result<(), GrokBotRuntimeError> {
        let worker = self.resolve_worker(config);
        worker
            .start_fresh_conversation(conversation_or_session_key)
            .await
    }

    /// Runs a live connectivity probe (`GetSandAccessStatus` + `AvailableModels`) for `config`.
    pub async fn probe_instance(
        &self,
        config: &GrokBotInstanceConfig,
    ) -> Result<GrokBotProbeReport, GrokBotRuntimeError> {
        probe_instance(&self.client, config).await
    }

    /// Discovers available models (`AiService/AvailableModels`) for `config`.
    pub async fn discover_models(
        &self,
        config: &GrokBotInstanceConfig,
    ) -> Result<Vec<ProviderModelEntry>, GrokBotRuntimeError> {
        discover_models(&self.client, config).await
    }

    /// Reads plan quota (`DashboardService/GetSandUsageStatus` + `GetCurrentPeriodUsage`) for `config`.
    pub async fn read_plan_quota(
        &self,
        config: &GrokBotInstanceConfig,
    ) -> Result<ProviderQuotaSnapshot, GrokBotRuntimeError> {
        read_plan_quota(&self.client, config).await
    }

    /// Removes and returns the cached worker for `instance_id` (also invalidating its cached auth slot).
    pub fn evict(&self, instance_id: &str) -> Option<Arc<GrokBotInstanceWorker<T>>> {
        self.client.auth_cache().invalidate(instance_id);
        lock_pool(&self.workers)
            .remove(instance_id)
            .map(|c| c.worker)
    }

    /// Evicts `instance_id` and awaits graceful worker shutdown (`WithdrawGrokBotUserComputerPresence`).
    pub async fn evict_and_shutdown(&self, instance_id: &str) -> bool {
        if let Some(worker) = self.evict(instance_id) {
            worker.shutdown().await;
            true
        } else {
            false
        }
    }

    /// Retains only cached workers whose `(instance_id, revision)` matches `live_revisions`,
    /// returning all evicted workers for caller shutdown.
    pub fn retain_matching(
        &self,
        live_revisions: &HashMap<String, String>,
    ) -> Vec<(String, Arc<GrokBotInstanceWorker<T>>)> {
        self.client
            .auth_cache()
            .retain(|id| live_revisions.contains_key(id));
        let mut guard = lock_pool(&self.workers);
        let stale_ids: Vec<String> = guard
            .iter()
            .filter(|(id, entry)| live_revisions.get(id.as_str()) != Some(&entry.revision))
            .map(|(id, _)| id.clone())
            .collect();
        let mut evicted = Vec::with_capacity(stale_ids.len());
        for id in stale_ids {
            if let Some(removed) = guard.remove(&id) {
                evicted.push((id, removed.worker));
            }
        }
        evicted
    }

    /// Retains only matching `(instance_id, revision)` workers and awaits graceful shutdown on evicted ones.
    pub async fn retain_and_shutdown(&self, live_revisions: &HashMap<String, String>) -> usize {
        let evicted = self.retain_matching(live_revisions);
        let count = evicted.len();
        for (_, worker) in evicted {
            worker.shutdown().await;
        }
        count
    }

    /// Drains all cached workers from the pool.
    pub fn drain_all(&self) -> Vec<Arc<GrokBotInstanceWorker<T>>> {
        self.client.auth_cache().retain(|_| false);
        lock_pool(&self.workers)
            .drain()
            .map(|(_, c)| c.worker)
            .collect()
    }

    /// Drains all cached workers and awaits graceful shutdown on each.
    pub async fn shutdown_all(&self) {
        let drained = self.drain_all();
        for worker in drained {
            worker.shutdown().await;
        }
    }
}
