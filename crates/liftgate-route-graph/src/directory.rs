//! What routing needs to know about instances, supplied by whoever owns them.

use std::sync::Arc;

use liftgate_quota_groups::QuotaScope;
use liftgate_types::provider::ProviderId;
#[cfg(any(test, feature = "test-support"))]
use liftgate_types::quota::QuotaSnapshot;
use serde::{Deserialize, Serialize};

/// Whether an instance's local CLI runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Presence {
    #[default]
    Offline,
    /// It runs, and nothing needs it: it can go offline.
    Idle,
    /// A turn runs on it, or waits there for a tool's result.
    Busy,
}

/// The instances a graph orchestrates, as the gateway sees them right now.
pub trait InstanceDirectory {
    /// Every instance, in the order automatic members list them.
    fn instances(&self) -> Vec<ProviderId>;

    fn exists(&self, id: &ProviderId) -> bool {
        self.instances().contains(id)
    }

    /// Enabled, signed in or holding its key, its CLI present.
    fn ready(&self, id: &ProviderId) -> bool;

    /// The instances automatic pools take in, in order (every instance unless the directory
    /// knows better).
    fn automatic(&self) -> Vec<ProviderId> {
        self.instances()
    }

    /// Keeps upstream sessions (`agy`, Codex, Grok): moving its sessions costs warm state.
    fn stateful(&self, _id: &ProviderId) -> bool {
        false
    }

    /// Runs a CLI on this machine, which a pool's `max_online` counts.
    fn local_cli(&self, _id: &ProviderId) -> bool {
        false
    }

    /// Whether the instance's CLI runs now.
    fn presence(&self, _id: &ProviderId) -> Presence {
        Presence::Offline
    }

    /// The other instances that sign in to the same account (forks, say): they share its plan
    /// quota.
    fn same_account(&self, _id: &ProviderId) -> Vec<ProviderId> {
        Vec::new()
    }

    /// The instance's model catalog, shared rather than copied; empty when it is not known.
    fn models(&self, id: &ProviderId) -> Arc<[String]>;

    /// Whether the catalog lists `model`; `None` when the catalog is not known.
    fn serves(&self, id: &ProviderId, model: &str) -> Option<bool> {
        let models = self.models(id);
        (!models.is_empty()).then(|| models.iter().any(|m| m == model))
    }

    /// Requests running on the instance now.
    fn in_flight(&self, _id: &ProviderId) -> u32 {
        0
    }

    /// The share of plan quota left (`0..=1`) for `model`, or for the whole instance without
    /// one, when a quota read knows it.
    fn quota_remaining(&self, _id: &ProviderId, _model: Option<&str>) -> Option<f64> {
        None
    }

    /// When the exhausted plan quota `model` draws on, or the instance's without one, resets
    /// after `now_ms` (Unix ms), when a quota read knows it.
    fn quota_resets_at_ms(
        &self,
        _id: &ProviderId,
        _model: Option<&str>,
        _now_ms: u64,
    ) -> Option<u64> {
        None
    }

    /// The quota group `model` draws on when the instance meters its models in several; `None`
    /// when a used-up quota stops the whole instance.
    fn quota_group(&self, _id: &ProviderId, _model: &str) -> Option<QuotaScope> {
        None
    }

    /// The instance the default graph prefers unless it names one (the active provider).
    fn default_preferred(&self) -> Option<ProviderId> {
        None
    }

    /// When the instance last proved its sign-in or key (a sign-in or a passing test), Unix ms.
    fn verified_ms(&self, _id: &ProviderId) -> Option<u64> {
        None
    }
}

/// A fixed directory, for tests (the `test-support` feature).
#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Debug, Default)]
pub struct StaticDirectory {
    pub entries: Vec<StaticInstance>,
    pub preferred: Option<ProviderId>,
}

/// One instance of a [`StaticDirectory`].
#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Debug)]
pub struct StaticInstance {
    pub id: ProviderId,
    pub ready: bool,
    pub stateful: bool,
    pub models: Arc<[String]>,
    pub verified_ms: Option<u64>,
    pub quota: Option<QuotaSnapshot>,
    /// The account it signs in to, when others may share it.
    pub account: Option<&'static str>,
    /// A local CLI, and whether it runs.
    pub cli: Option<Presence>,
}

#[cfg(any(test, feature = "test-support"))]
impl StaticDirectory {
    /// Adds a ready, stateless instance serving `models`.
    #[must_use]
    pub fn with(mut self, id: ProviderId, models: &[&str]) -> Self {
        self.entries.push(StaticInstance {
            id,
            ready: true,
            stateful: false,
            models: models.iter().map(|m| (*m).to_owned()).collect(),
            verified_ms: None,
            quota: None,
            account: None,
            cli: None,
        });
        self
    }

    /// Makes instance `id` a local CLI signed in to `account`.
    #[must_use]
    pub fn with_cli(mut self, id: &ProviderId, account: &'static str, presence: Presence) -> Self {
        if let Some(entry) = self.entries.iter_mut().find(|e| &e.id == id) {
            entry.account = Some(account);
            entry.cli = Some(presence);
        }
        self
    }

    /// Gives instance `id` a plan quota.
    #[must_use]
    pub fn with_quota(mut self, id: &ProviderId, quota: QuotaSnapshot) -> Self {
        if let Some(entry) = self.entries.iter_mut().find(|e| &e.id == id) {
            entry.quota = Some(quota);
        }
        self
    }

    fn entry(&self, id: &ProviderId) -> Option<&StaticInstance> {
        self.entries.iter().find(|e| &e.id == id)
    }
}

#[cfg(any(test, feature = "test-support"))]
impl InstanceDirectory for StaticDirectory {
    fn instances(&self) -> Vec<ProviderId> {
        self.entries.iter().map(|e| e.id.clone()).collect()
    }

    fn ready(&self, id: &ProviderId) -> bool {
        self.entry(id).is_some_and(|e| e.ready)
    }

    fn stateful(&self, id: &ProviderId) -> bool {
        self.entry(id).is_some_and(|e| e.stateful)
    }

    fn local_cli(&self, id: &ProviderId) -> bool {
        self.entry(id).is_some_and(|e| e.cli.is_some())
    }

    fn presence(&self, id: &ProviderId) -> Presence {
        self.entry(id).and_then(|e| e.cli).unwrap_or_default()
    }

    fn same_account(&self, id: &ProviderId) -> Vec<ProviderId> {
        let account = self.entry(id).and_then(|e| e.account);
        self.entries
            .iter()
            .filter(|e| account.is_some() && e.account == account && &e.id != id)
            .map(|e| e.id.clone())
            .collect()
    }

    fn models(&self, id: &ProviderId) -> Arc<[String]> {
        self.entry(id)
            .map(|e| Arc::clone(&e.models))
            .unwrap_or_default()
    }

    fn quota_remaining(&self, id: &ProviderId, model: Option<&str>) -> Option<f64> {
        liftgate_quota_groups::remaining_share(self.entry(id)?.quota.as_ref()?, model)
    }

    fn quota_resets_at_ms(&self, id: &ProviderId, model: Option<&str>, now_ms: u64) -> Option<u64> {
        liftgate_quota_groups::resets_at(self.entry(id)?.quota.as_ref()?, model, now_ms)
    }

    fn quota_group(&self, id: &ProviderId, model: &str) -> Option<QuotaScope> {
        QuotaScope::of(self.entry(id)?.quota.as_ref()?, model)
    }

    fn default_preferred(&self) -> Option<ProviderId> {
        self.preferred.clone()
    }

    fn verified_ms(&self, id: &ProviderId) -> Option<u64> {
        self.entry(id).and_then(|e| e.verified_ms)
    }
}
