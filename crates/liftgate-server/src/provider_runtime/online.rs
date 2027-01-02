//! Which accounts have their CLI running, and making room for another one under a pool's
//! `max_online`.

use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use liftgate_online_accounts::{Account, Step, Turn, next_step};
use liftgate_route_graph::{ErrorClass, Presence};
use liftgate_routing::{OnlineLimit, Pick, Routed};
use liftgate_types::provider::{ProviderDriverKind, ProviderId};
use tokio::time::error::Elapsed;
use tokio::time::{Instant, timeout_at};

use super::ProviderRuntimeRegistry;
use crate::acp_client::AcpBackend;
use crate::agy_instances::AgyBackendPool;
use crate::error::GatewayError;
use crate::session_pool::SessionPool;
use crate::telemetry::unix_timestamp_ms;

/// How often a waiting turn looks again on its own. The end of a turn is signalled, the end of a
/// wait for a tool's result is not, nor is the moment a cancelled turn has left its process.
const LOOK_AGAIN: Duration = Duration::from_millis(100);
/// The same for an account that goes offline once it is free.
const RETIRE_AGAIN: Duration = Duration::from_millis(500);

/// The `agy` side of the accounts. The registry does not know the type of its backends.
pub(crate) trait AgyAccounts: Send + Sync {
    fn presence(&self, id: &ProviderId) -> Presence;

    /// Whether an idle session uses a model that `keeps` accepts.
    fn has_idle_model(&self, id: &ProviderId, keeps: &dyn Fn(&str) -> bool) -> bool;

    /// The next session opens in a process that reads the sign-in again.
    fn sign_in_refused(&self, id: &ProviderId);

    /// Ends the processes that nothing uses.
    fn take_offline<'a>(
        &'a self,
        id: &'a ProviderId,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>>;
}

pub(crate) struct AgyHost<B: AcpBackend> {
    pub(crate) backends: Arc<AgyBackendPool<B>>,
    pub(crate) pool: Arc<SessionPool>,
}

impl<B: AcpBackend> AgyHost<B> {
    /// Both main agents of the built-in account, or the one of another.
    fn backends(&self, id: &ProviderId) -> Vec<Arc<B>> {
        let Some(backend) = self.backends.cached_backend(id.as_str()) else {
            return Vec::new();
        };
        let peer = self.backends.client_workspace_for(&backend).cloned();
        std::iter::once(backend)
            .chain(peer)
            .filter(|backend| backend.running())
            .collect()
    }
}

impl<B: AcpBackend> AgyAccounts for AgyHost<B> {
    fn presence(&self, id: &ProviderId) -> Presence {
        let running = self.backends(id);
        if running.is_empty() {
            Presence::Offline
        } else if running
            .iter()
            .any(|backend| self.pool.is_worker_in_use(id.as_str(), backend.as_ref()))
        {
            Presence::Busy
        } else {
            Presence::Idle
        }
    }

    fn has_idle_model(&self, id: &ProviderId, keeps: &dyn Fn(&str) -> bool) -> bool {
        self.pool.has_idle_model(id.as_str(), keeps)
    }

    fn sign_in_refused(&self, id: &ProviderId) {
        for backend in self.backends(id) {
            backend.sign_in_refused();
        }
    }

    fn take_offline<'a>(
        &'a self,
        id: &'a ProviderId,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            for backend in self.backends(id) {
                self.pool.park_worker(Some(id.as_str()), &backend).await;
            }
        })
    }
}

impl ProviderRuntimeRegistry {
    /// Names the `agy` backends, once the gateway has them.
    pub(crate) fn watch_agy(&self, agy: impl AgyAccounts + 'static) {
        let _ = self.agy_accounts.set(Box::new(agy));
    }

    /// Whether the CLI of `id` runs, and whether something needs it.
    pub(crate) fn presence(&self, id: &ProviderId) -> Presence {
        let presence = if self.driver(id) == Some(ProviderDriverKind::AgyAcp) {
            self.agy_accounts
                .get()
                .map_or(Presence::Offline, |agy| agy.presence(id))
        } else {
            match self.stateful_pool.running(id.as_str()) {
                (_, true) => Presence::Busy,
                (true, false) => Presence::Idle,
                (false, false) => Presence::Offline,
            }
        };
        if self.online.in_turn(id) {
            // Also before its process is up: it has its place already.
            Presence::Busy
        } else {
            presence
        }
    }

    async fn take_offline(&self, id: &ProviderId) {
        if self.driver(id) == Some(ProviderDriverKind::AgyAcp) {
            if let Some(agy) = self.agy_accounts.get() {
                agy.take_offline(id).await;
            }
        } else {
            self.stateful_pool.take_offline(id.as_str());
        }
    }

    /// Starts a turn on the instance of `pick`. Under a limit, an account that is not online
    /// yet first gets a place: an idle one goes offline, or the turn waits for one to finish. All
    /// of that has to happen within the queue timeout.
    pub(crate) async fn begin_turn(
        self: &Arc<Self>,
        routed: &mut Routed,
        pick: &Pick,
    ) -> Result<Turn, GatewayError> {
        let Some(limit) = &pick.online else {
            return Ok(self.online.begin(&pick.instance));
        };
        let began = Instant::now();
        let patience = liftgate_resource_budget::limits().queue_timeout_secs;
        let deadline = began + Duration::from_secs(patience);
        let mut changes = self.online.changes();
        let mut ended = Vec::new();
        let mut waited = false;
        loop {
            let placed = self
                .place(&pick.instance, limit, deadline, &mut ended)
                .await;
            let turn = placed.map_err(|_| GatewayError::accounts_busy(limit.max))?;
            if let Some(turn) = turn {
                let waited_ms = if waited {
                    u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX)
                } else {
                    0
                };
                routed.came_online(ended, waited_ms);
                return Ok(turn);
            }
            waited = true;
            tokio::select! {
                biased;
                () = tokio::time::sleep_until(deadline) => {
                    return Err(GatewayError::accounts_busy(limit.max));
                }
                _ = changes.changed() => {}
                () = tokio::time::sleep(LOOK_AGAIN) => {}
            }
        }
    }

    /// A place for a turn on `id`, after taking idle accounts offline (added to `ended`) when
    /// that is what it takes. `None` while all are busy.
    async fn place(
        self: &Arc<Self>,
        id: &ProviderId,
        limit: &OnlineLimit,
        deadline: Instant,
        ended: &mut Vec<ProviderId>,
    ) -> Result<Option<Turn>, Elapsed> {
        let mut deciding = timeout_at(deadline, self.online.deciding()).await?;
        // One that does not end (its models are being read, say) is as good as busy.
        let mut kept: HashSet<ProviderId> = HashSet::new();
        loop {
            let accounts: Vec<Account> = limit
                .members
                .iter()
                .map(|member| Account {
                    id: member.instance.clone(),
                    presence: match self.presence(&member.instance) {
                        Presence::Idle if kept.contains(&member.instance) => Presence::Busy,
                        presence => presence,
                    },
                    spent: member.spent,
                    last_used: self.online.last_used(&member.instance),
                })
                .collect();
            match next_step(id, limit.max, &accounts) {
                Step::Start => return Ok(Some(self.online.begin(id))),
                Step::Wait => return Ok(None),
                Step::TakeOffline(other) => {
                    // A task of its own: the process ends, and nobody decides before it has,
                    // also when this request gives up meanwhile.
                    let (registry, account) = (Arc::clone(self), other.clone());
                    let ending = tokio::spawn(async move {
                        registry.take_offline(&account).await;
                        deciding
                    });
                    deciding = match timeout_at(deadline, ending).await? {
                        Ok(deciding) => deciding,
                        Err(error) => {
                            tracing::warn!(account = %other, %error, "taking an account offline failed");
                            return Ok(None);
                        }
                    };
                    if self.presence(&other) == Presence::Offline {
                        tracing::info!(account = %other, next = %id, "account went offline for another one");
                        ended.push(other);
                    } else {
                        kept.insert(other);
                    }
                }
            }
        }
    }

    /// What the failure of a turn on `id` means for its processes. `limited`: its pool limits how
    /// many accounts are online.
    pub(crate) fn account_failed(
        self: &Arc<Self>,
        id: &ProviderId,
        class: Option<ErrorClass>,
        limited: bool,
    ) {
        let Some(class) = class.filter(|class| class.outlasts_session()) else {
            return;
        };
        if class == ErrorClass::AuthFailed
            && self.driver(id) == Some(ProviderDriverKind::AgyAcp)
            && let Some(agy) = self.agy_accounts.get()
        {
            agy.sign_in_refused(id);
        }
        if limited {
            self.retire_spent(id);
        }
    }

    /// Takes `id`, which just ran out of quota or is signed out, offline once its turns end. An
    /// account with idle conversations on models that still have quota stays until its place is
    /// needed.
    fn retire_spent(self: &Arc<Self>, id: &ProviderId) {
        let Some(retirement) = self.online.retire(id) else {
            return;
        };
        let registry = Arc::clone(self);
        let id = id.clone();
        tokio::spawn(async move {
            let _retirement = retirement;
            let mut changes = registry.online.changes();
            while registry.routing().spent(&id, None, unix_timestamp_ms()) {
                {
                    let _one = registry.online.deciding().await;
                    match registry.presence(&id) {
                        Presence::Offline => return,
                        Presence::Idle if registry.has_usable_session(&id) => return,
                        Presence::Idle => {
                            registry.take_offline(&id).await;
                            if registry.presence(&id) == Presence::Offline {
                                tracing::info!(account = %id, "account went offline until its quota resets");
                                return;
                            }
                        }
                        Presence::Busy => {}
                    }
                }
                tokio::select! {
                    _ = changes.changed() => {}
                    () = tokio::time::sleep(RETIRE_AGAIN) => {}
                }
            }
        });
    }

    fn has_usable_session(&self, id: &ProviderId) -> bool {
        let now = unix_timestamp_ms();
        let usable = |model: &str| !self.routing().spent(id, Some(model), now);
        if self.driver(id) == Some(ProviderDriverKind::AgyAcp) {
            self.agy_accounts
                .get()
                .is_some_and(|agy| agy.has_idle_model(id, &usable))
        } else {
            self.stateful_pool.has_idle_model(id.as_str(), usable)
        }
    }
}
