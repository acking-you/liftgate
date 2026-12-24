//! What routing needs to know about instances, supplied by whoever owns them.

use std::sync::Arc;

use liftgate_quota_groups::QuotaScope;
use liftgate_types::provider::ProviderId;
#[cfg(any(test, feature = "test-support"))]
use liftgate_types::quota::QuotaSnapshot;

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
        });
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
