//! Per-instance `agy acp` backend coordinator.
//!
//! Owns factory dispatch, revisioned backend caching, cancel-safe pending-spawn invalidation
//! fencing, and graceful shutdown handoff so `liftgate-server` does not absorb another coordinator
//! into its compilation unit.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use liftgate_provider_registry::{ProviderRegistry, launch_revision};
use liftgate_route_graph::ErrorClass;
use liftgate_types::acp::AvailableModel;
use liftgate_types::config::ProxyUrl;
use liftgate_types::provider::{ProviderId, ProviderProfileConfig};
use thiserror::Error;
use tokio::{sync::watch, task::JoinSet};

// Retain the existing public API for downstream callers.
pub use liftgate_provider_instances::{build_agy_extra_args, ensure_instance_dir};

/// Minimal lifecycle contract for an `agy acp` backend managed by [`AgyBackendPool`].
pub trait ManagedAgyBackend: Send + Sync + 'static {
    /// Gracefully shuts down any background tasks and child subprocesses owned by this backend.
    fn shutdown(&self) -> impl Future<Output = ()> + Send {
        async {}
    }
}

impl<T: ManagedAgyBackend> ManagedAgyBackend for Arc<T> {
    fn shutdown(&self) -> impl Future<Output = ()> + Send {
        T::shutdown(self)
    }
}

impl<T: ManagedAgyBackend> ManagedAgyBackend for Option<T> {
    fn shutdown(&self) -> impl Future<Output = ()> + Send {
        let fut = self.as_ref().map(T::shutdown);
        async move {
            if let Some(f) = fut {
                f.await;
            }
        }
    }
}

/// Async factory spawning or connecting a dedicated `agy acp` backend for a custom instance.
pub type AgyBackendFactory<B, E> = Arc<
    dyn Fn(
            ProviderProfileConfig,
            Option<PathBuf>,
            Option<ProxyUrl>,
        ) -> Pin<Box<dyn Future<Output = Result<Arc<B>, E>> + Send>>
        + Send
        + Sync,
>;

/// Failure returned by [`AgyBackendPool::resolve`].
#[derive(Debug, Error)]
pub enum AgyBackendResolveError<E> {
    /// A linked login may only run on its own backend.
    #[error("the linked account requires a dedicated agy backend and home")]
    LocalAccountUnavailable,
    /// The backend factory failed to spawn or initialize the instance.
    #[error(transparent)]
    Factory(E),
    /// The provider profile was edited, removed, or drained while its backend was starting.
    #[error("agy instance `{provider_id}` was invalidated while starting")]
    Invalidated { provider_id: String },
}

#[derive(Clone)]
struct CachedAgyInstance<B> {
    launch_revision: String,
    backend: Arc<B>,
}

struct PendingSpawn {
    token: u64,
    provider_id: String,
    launch_revision: String,
    invalidated: bool,
    /// Gone once this call has ended, either way.
    ending: watch::Sender<()>,
}

type Catalog = Result<Vec<AvailableModel>, ErrorClass>;

struct CatalogProbe<B> {
    backend: Weak<B>,
    result: Weak<watch::Sender<Option<Catalog>>>,
}

struct AgyBackendPoolInner<B> {
    instances: HashMap<String, CachedAgyInstance<B>>,
    pending: Vec<PendingSpawn>,
    next_spawn_token: u64,
    probes: Vec<CatalogProbe<B>>,
    tasks: JoinSet<()>,
}

impl<B> AgyBackendPoolInner<B> {
    fn new() -> Self {
        Self {
            instances: HashMap::new(),
            pending: Vec::new(),
            next_spawn_token: 1,
            probes: Vec::new(),
            tasks: JoinSet::new(),
        }
    }

    fn take_pending(&mut self, token: u64) -> Option<PendingSpawn> {
        let pos = self.pending.iter().position(|p| p.token == token)?;
        Some(self.pending.swap_remove(pos))
    }
}

/// Cancel-safe RAII guard ensuring an abandoned `resolve` future removes its pending spawn record.
struct PendingSpawnGuard<'a, B> {
    inner: &'a Mutex<AgyBackendPoolInner<B>>,
    token: u64,
    armed: bool,
}

impl<'a, B> PendingSpawnGuard<'a, B> {
    fn new(inner: &'a Mutex<AgyBackendPoolInner<B>>, token: u64) -> Self {
        Self {
            inner,
            token,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl<B> Drop for PendingSpawnGuard<'_, B> {
    fn drop(&mut self) {
        if self.armed {
            let mut guard = lock_inner(self.inner);
            let _ = guard.take_pending(self.token);
        }
    }
}

/// Pool of live `agy acp` backends keyed by provider instance ID and launch revision.
pub struct AgyBackendPool<B: ManagedAgyBackend, E> {
    default_backend: Arc<B>,
    /// Optional second main agent for the same built-in account. Custom instances
    /// and overrides keep their own home, proxy, and launch arguments.
    client_workspace: Option<Arc<B>>,
    /// The proxy `default_backend` runs with: the built-in instance asking for another one gets
    /// a backend of its own.
    default_proxy: Option<ProxyUrl>,
    factory: Option<AgyBackendFactory<B, E>>,
    inner: Mutex<AgyBackendPoolInner<B>>,
}

impl<B: ManagedAgyBackend, E> std::fmt::Debug for AgyBackendPool<B, E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (cached, pending) = {
            let guard = lock_inner(&self.inner);
            (guard.instances.len(), guard.pending.len())
        };
        f.debug_struct("AgyBackendPool")
            .field("has_factory", &self.factory.is_some())
            .field("cached_instances", &cached)
            .field("pending_spawns", &pending)
            .finish_non_exhaustive()
    }
}

fn lock_inner<B>(mutex: &Mutex<AgyBackendPoolInner<B>>) -> MutexGuard<'_, AgyBackendPoolInner<B>> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl<B: ManagedAgyBackend, E> AgyBackendPool<B, E> {
    /// Creates a pool that always returns `default_backend` (used in tests and single-instance mode).
    #[must_use]
    pub fn single(default_backend: Arc<B>) -> Self {
        Self {
            default_backend,
            client_workspace: None,
            default_proxy: None,
            factory: None,
            inner: Mutex::new(AgyBackendPoolInner::new()),
        }
    }

    /// Creates a pool that spawns per-instance backends on demand using `factory`.
    #[must_use]
    pub fn with_factory(default_backend: Arc<B>, factory: AgyBackendFactory<B, E>) -> Self {
        Self {
            factory: Some(factory),
            ..Self::single(default_backend)
        }
    }

    #[must_use]
    pub fn with_client_workspace(mut self, backend: Option<Arc<B>>) -> Self {
        self.client_workspace = backend;
        self
    }

    /// Only a turn routed to the unmodified built-in backend can opt in.
    #[must_use]
    pub fn client_workspace_for(&self, backend: &Arc<B>) -> Option<&Arc<B>> {
        self.client_workspace
            .as_ref()
            .filter(|_| Arc::ptr_eq(backend, &self.default_backend))
    }

    /// Records the proxy `default_backend` was started with.
    #[must_use]
    pub fn with_default_proxy(mut self, proxy: Option<ProxyUrl>) -> Self {
        self.default_proxy = proxy;
        self
    }

    #[must_use]
    pub fn default_backend(&self) -> &Arc<B> {
        &self.default_backend
    }

    /// Own one cold read per live backend. A short-lived picker can stop
    /// waiting while ACP finishes session/new, caches the reply and closes
    /// that session under its own deadline. Never share across replacements.
    pub async fn probe_catalog<Fut>(
        &self,
        backend: &Arc<B>,
        read: impl FnOnce(Arc<B>) -> Fut + Send + 'static,
    ) -> Result<Vec<AvailableModel>, ErrorClass>
    where
        Fut: Future<Output = Catalog> + Send + 'static,
    {
        let mut result = {
            let mut inner = lock_inner(&self.inner);
            while inner.tasks.try_join_next().is_some() {}
            inner
                .probes
                .retain(|probe| probe.result.strong_count() != 0);
            let key = Arc::downgrade(backend);
            if let Some(sender) = inner
                .probes
                .iter()
                .find(|probe| probe.backend.ptr_eq(&key))
                .and_then(|probe| probe.result.upgrade())
            {
                sender.subscribe()
            } else {
                let (sender, receiver) = watch::channel(None);
                let sender = Arc::new(sender);
                inner.probes.push(CatalogProbe {
                    backend: key,
                    result: Arc::downgrade(&sender),
                });
                let backend = Arc::clone(backend);
                inner.tasks.spawn(async move {
                    sender.send_replace(Some(read(backend).await));
                });
                receiver
            }
        };
        result
            .wait_for(Option::is_some)
            .await
            .ok()
            .and_then(|value| value.clone())
            .unwrap_or(Err(ErrorClass::UpstreamUnavailable))
    }

    /// Returns the cached backend for `provider_id`, or `default_backend` for the built-in
    /// `agy` provider if not overridden.
    #[must_use]
    pub fn cached_backend(&self, provider_id: &str) -> Option<Arc<B>> {
        if let Some(entry) = lock_inner(&self.inner).instances.get(provider_id) {
            return Some(Arc::clone(&entry.backend));
        }
        if provider_id == ProviderId::AGY {
            return Some(Arc::clone(&self.default_backend));
        }
        None
    }

    fn factory_for(
        &self,
        profile: &ProviderProfileConfig,
        data_dir: Option<&Path>,
        proxy: Option<&ProxyUrl>,
    ) -> Option<&AgyBackendFactory<B, E>> {
        if profile.is_builtin_default()
            && data_dir.is_none()
            && profile.command.is_none()
            && profile.command_args.is_empty()
            && proxy == self.default_proxy.as_ref()
        {
            return None;
        }
        self.factory.as_ref()
    }

    /// The backend that `resolve` would reuse for this launch, without spawning.
    /// The same id may still have a worker for a previously configured account.
    #[must_use]
    pub fn cached_for(
        &self,
        registry: &ProviderRegistry,
        profile: &ProviderProfileConfig,
    ) -> Option<Arc<B>> {
        let proxy = registry.effective_proxy_for(profile);
        let data_dir = registry.checked_data_dir(profile).ok()?;
        if self
            .factory_for(profile, data_dir.as_deref(), proxy.as_ref())
            .is_none()
        {
            return profile
                .local_account
                .is_none()
                .then(|| Arc::clone(&self.default_backend));
        }
        let revision = launch_revision(profile, proxy.as_ref());
        lock_inner(&self.inner)
            .instances
            .get(profile.id.as_str())
            .filter(|entry| entry.launch_revision == revision)
            .map(|entry| Arc::clone(&entry.backend))
    }

    /// Resolves the backend for `profile`, spawning a new one via `factory` when needed or
    /// when `launch_revision` changed.
    ///
    /// Pending spawns are fenced against concurrent [`Self::evict`], [`Self::retain_matching`],
    /// [`Self::drain_all`], and newer revision installs so a stale spawn can never overwrite a
    /// newer backend or resurrect a removed provider.
    pub async fn resolve(
        &self,
        profile: &ProviderProfileConfig,
        data_dir: Option<&Path>,
        proxy: Option<&ProxyUrl>,
    ) -> Result<Arc<B>, AgyBackendResolveError<E>> {
        if profile.local_account.is_some()
            && (self.factory.is_none()
                || !data_dir.is_some_and(liftgate_provider_instances::account_dir_available))
        {
            return Err(AgyBackendResolveError::LocalAccountUnavailable);
        }
        let Some(factory) = self.factory_for(profile, data_dir, proxy) else {
            return Ok(Arc::clone(&self.default_backend));
        };
        let rev = launch_revision(profile, proxy);
        let key = profile.id.as_str();

        let token = {
            let mut guard = lock_inner(&self.inner);
            if let Some(entry) = guard.instances.get(key)
                && entry.launch_revision == rev
            {
                return Ok(Arc::clone(&entry.backend));
            }
            let token = guard.next_spawn_token;
            guard.next_spawn_token = guard.next_spawn_token.wrapping_add(1);
            guard.pending.push(PendingSpawn {
                token,
                provider_id: key.to_owned(),
                launch_revision: rev.clone(),
                invalidated: false,
                ending: watch::channel(()).0,
            });
            token
        };

        let mut pending_guard = PendingSpawnGuard::new(&self.inner, token);
        // The first requests of an instance often come together. The one that came first starts
        // it. The others are registered as well, so an eviction reaches them while they wait.
        loop {
            let mut first = {
                let guard = lock_inner(&self.inner);
                let own = guard.pending.iter().find(|p| p.token == token);
                if own.is_none_or(|own| own.invalidated) {
                    return Err(AgyBackendResolveError::Invalidated {
                        provider_id: key.to_owned(),
                    });
                }
                if let Some(entry) = guard.instances.get(key)
                    && entry.launch_revision == rev
                {
                    return Ok(Arc::clone(&entry.backend));
                }
                let same = guard
                    .pending
                    .iter()
                    .filter(|p| p.provider_id == key && p.launch_revision == rev && !p.invalidated);
                match same.min_by_key(|p| p.token) {
                    Some(first) if first.token != token => first.ending.subscribe(),
                    _ => break,
                }
            };
            let _ = first.changed().await;
        }
        let spawned = factory(
            profile.clone(),
            data_dir.map(Path::to_path_buf),
            proxy.cloned(),
        )
        .await
        .map_err(AgyBackendResolveError::Factory)?;

        enum CommitOutcome<B> {
            Installed { replaced: Option<Arc<B>> },
            SameRevisionWinner { existing: Arc<B> },
            Invalidated,
        }

        let outcome = {
            let mut guard = lock_inner(&self.inner);
            pending_guard.disarm();
            let was_invalidated = guard
                .take_pending(token)
                .is_none_or(|pending| pending.invalidated);
            if was_invalidated {
                CommitOutcome::Invalidated
            } else if let Some(existing) = guard.instances.get(key)
                && existing.launch_revision == rev
            {
                CommitOutcome::SameRevisionWinner {
                    existing: Arc::clone(&existing.backend),
                }
            } else {
                // Fence any other still-running spawns for older/different revisions of this provider.
                for pending in &mut guard.pending {
                    if pending.provider_id == key && pending.launch_revision != rev {
                        pending.invalidated = true;
                    }
                }
                let old = guard.instances.insert(
                    key.to_owned(),
                    CachedAgyInstance {
                        launch_revision: rev,
                        backend: Arc::clone(&spawned),
                    },
                );
                CommitOutcome::Installed {
                    replaced: old.map(|entry| entry.backend),
                }
            }
        };

        match outcome {
            CommitOutcome::Installed { replaced } => {
                if let Some(old_backend) = replaced {
                    tokio::spawn(async move {
                        old_backend.shutdown().await;
                    });
                }
                Ok(spawned)
            }
            CommitOutcome::SameRevisionWinner { existing } => {
                tokio::spawn(async move {
                    spawned.shutdown().await;
                });
                Ok(existing)
            }
            CommitOutcome::Invalidated => {
                tokio::spawn(async move {
                    spawned.shutdown().await;
                });
                Err(AgyBackendResolveError::Invalidated {
                    provider_id: key.to_owned(),
                })
            }
        }
    }

    /// Evicts the cached backend for `provider_id`, invalidating any in-flight spawns for it,
    /// and returns the cached backend (if any) so the caller can evict its sessions and shut it down.
    pub fn evict(&self, provider_id: &str) -> Option<Arc<B>> {
        let mut guard = lock_inner(&self.inner);
        for pending in &mut guard.pending {
            if pending.provider_id == provider_id {
                pending.invalidated = true;
            }
        }
        guard.instances.remove(provider_id).map(|e| e.backend)
    }

    /// Removes any cached backend whose `(id, launch_revision)` is absent from `live_revisions`,
    /// invalidates any pending spawns whose revision no longer matches, and returns evicted backends.
    pub fn retain_matching(
        &self,
        live_revisions: &HashMap<String, String>,
    ) -> Vec<(String, Arc<B>)> {
        let mut guard = lock_inner(&self.inner);
        for pending in &mut guard.pending {
            if live_revisions.get(&pending.provider_id) != Some(&pending.launch_revision) {
                pending.invalidated = true;
            }
        }
        let stale_keys: Vec<String> = guard
            .instances
            .iter()
            .filter(|(id, entry)| live_revisions.get(id.as_str()) != Some(&entry.launch_revision))
            .map(|(id, _)| id.clone())
            .collect();
        let mut evicted = Vec::with_capacity(stale_keys.len());
        for key in stale_keys {
            if let Some(entry) = guard.instances.remove(&key) {
                evicted.push((key, entry.backend));
            }
        }
        evicted
    }

    /// Snapshot ownership only on a cold handoff or for cleanup. An overridden default no
    /// longer owns the sessions of the replacement with the same provider ID.
    #[must_use]
    pub fn worker_candidates(&self) -> Vec<(Option<String>, Arc<B>)> {
        let inner = lock_inner(&self.inner);
        let default_id =
            (!inner.instances.contains_key(ProviderId::AGY)).then(|| ProviderId::AGY.to_owned());
        std::iter::once(&self.default_backend)
            .chain(self.client_workspace.iter())
            .map(|backend| (default_id.clone(), Arc::clone(backend)))
            .chain(
                inner
                    .instances
                    .iter()
                    .map(|(id, instance)| (Some(id.clone()), Arc::clone(&instance.backend))),
            )
            .collect()
    }

    /// Drains all cached custom-instance backends and invalidates all in-flight spawns (used on daemon shutdown).
    pub fn drain_all(&self) -> Vec<Arc<B>> {
        let mut guard = lock_inner(&self.inner);
        for pending in &mut guard.pending {
            pending.invalidated = true;
        }
        guard
            .instances
            .drain()
            .map(|(_, entry)| entry.backend)
            .chain(self.client_workspace.iter().cloned())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Backend;
    impl ManagedAgyBackend for Backend {}

    /// Requests that come together start one process, and none of them brings back an instance
    /// that was changed while it waited.
    #[tokio::test]
    async fn waiting_requests_share_a_start_and_its_eviction() {
        let starts = Arc::new(AtomicUsize::new(0));
        let (release, held) = watch::channel(false);
        let factory: AgyBackendFactory<Backend, std::convert::Infallible> = {
            let starts = Arc::clone(&starts);
            Arc::new(move |_, _, _| {
                starts.fetch_add(1, Ordering::Relaxed);
                let mut held = held.clone();
                Box::pin(async move {
                    let _ = held.wait_for(|go| *go).await;
                    Ok(Arc::new(Backend))
                })
            })
        };
        let pool = AgyBackendPool::with_factory(Arc::new(Backend), factory);
        let profile = ProviderProfileConfig::builtin(
            ProviderId::try_new("agy-2").unwrap(),
            liftgate_types::provider::ProviderDriverKind::AgyAcp,
        );
        let request = || pool.resolve(&profile, None, None);

        let (first, second, ()) = tokio::join!(request(), request(), async {
            tokio::task::yield_now().await;
            assert!(pool.evict("agy-2").is_none());
            release.send_replace(true);
        });
        for refused in [first, second] {
            assert!(matches!(
                refused,
                Err(AgyBackendResolveError::Invalidated { .. })
            ));
        }
        assert!(pool.cached_backend("agy-2").is_none());
        assert_eq!(starts.load(Ordering::Relaxed), 1);

        let (first, second) = tokio::join!(request(), request());
        assert!(Arc::ptr_eq(&first.unwrap(), &second.unwrap()));
        assert_eq!(starts.load(Ordering::Relaxed), 2);
    }
}
