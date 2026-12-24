//! Instance cooldowns: instances (or one of their models) passed over after a failure.

use std::sync::{Mutex, MutexGuard, PoisonError};

use liftgate_quota_groups::QuotaScope;
use liftgate_route_graph::{AutoCooldown, CooldownSpec, ErrorClass};
use liftgate_types::provider::ProviderId;
use serde::{Deserialize, Serialize};

/// Most cooldowns kept; the soonest to end goes first.
pub const MAX_COOLDOWNS: usize = 1_024;
/// How long a cooldown that lasts "until cleared" or until a quota resets lasts at most (a day).
/// After a day one request tries again, in case the plan or the account changed.
pub const UNTIL_CLEARED_MS: u64 = 24 * 60 * 60 * 1_000;
const MAX_RETRY_AFTER_MS: u64 = 60 * 60 * 1_000;

/// One instance, or some models of it, passed over until `until_ms`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cooldown {
    pub instance: ProviderId,
    /// Only this model; every model when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Only the models that draw on this quota group; every model when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_group: Option<QuotaScope>,
    pub error: ErrorClass,
    pub until_ms: u64,
    /// The trace of the request that failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace: Option<String>,
}

impl Cooldown {
    fn holds(&self, instance: &ProviderId, model: Option<&str>) -> bool {
        &self.instance == instance
            && (self.model.is_none() || self.model.as_deref() == model)
            && self
                .quota_group
                .as_ref()
                .is_none_or(|group| model.is_some_and(|model| group.takes(model)))
    }

    /// Whether it holds back the same thing as `other`, which then replaces it.
    fn same_target(&self, other: &Self) -> bool {
        let label = |c: &Self| c.quota_group.as_ref().map(|group| group.label.clone());
        self.instance == other.instance && self.model == other.model && label(self) == label(other)
    }
}

/// When a cooldown `spec` for a failure of `class` ends, or `None` for no cooldown.
#[must_use]
pub fn cooldown_until(
    spec: CooldownSpec,
    class: ErrorClass,
    now_ms: u64,
    retry_after_ms: Option<u64>,
    quota_resets_at_ms: Option<u64>,
) -> Option<u64> {
    let secs = |s: u64| now_ms.saturating_add(s.saturating_mul(1_000));
    match spec {
        CooldownSpec::Off | CooldownSpec::Secs(0) => None,
        CooldownSpec::Secs(s) => Some(secs(s)),
        CooldownSpec::Auto => match class.auto_cooldown() {
            AutoCooldown::None => None,
            AutoCooldown::Secs(s) => Some(secs(s)),
            AutoCooldown::UntilQuotaReset { fallback_secs } => {
                Some(quota_resets_at_ms.filter(|&at| at > now_ms).map_or_else(
                    || secs(fallback_secs),
                    |at| at.min(now_ms.saturating_add(UNTIL_CLEARED_MS)),
                ))
            }
            AutoCooldown::RetryAfter { fallback_secs } => Some(retry_after_ms.map_or_else(
                || secs(fallback_secs),
                |ms| now_ms.saturating_add(ms.min(MAX_RETRY_AFTER_MS)),
            )),
            AutoCooldown::UntilCleared => Some(now_ms.saturating_add(UNTIL_CLEARED_MS)),
        },
    }
}

/// Every instance's cooldowns; thread-safe.
#[derive(Debug, Default)]
pub struct Health {
    cooldowns: Mutex<Vec<Cooldown>>,
}

impl Health {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Cooldown>> {
        self.cooldowns
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Records `cooldown`, replacing the one of the same instance and models.
    pub fn cool_down(&self, cooldown: Cooldown, now_ms: u64) {
        let mut all = self.lock();
        all.retain(|c| c.until_ms > now_ms && !c.same_target(&cooldown));
        if all.len() >= MAX_COOLDOWNS
            && let Some((soonest, _)) = all.iter().enumerate().min_by_key(|(_, c)| c.until_ms)
        {
            all.swap_remove(soonest);
        }
        all.push(cooldown);
    }

    /// The cooldown holding `instance` back for `model` the longest: when it ends, and the
    /// failure that started it.
    #[must_use]
    pub fn reason(
        &self,
        instance: &ProviderId,
        model: Option<&str>,
        now_ms: u64,
    ) -> Option<(u64, ErrorClass)> {
        self.lock()
            .iter()
            .filter(|c| c.until_ms > now_ms && c.holds(instance, model))
            .max_by_key(|c| c.until_ms)
            .map(|c| (c.until_ms, c.error))
    }

    /// Active cooldowns, soonest to end first.
    #[must_use]
    pub fn list(&self, now_ms: u64) -> Vec<Cooldown> {
        let mut all = self.lock();
        all.retain(|c| c.until_ms > now_ms);
        let mut out = all.clone();
        out.sort_by_key(|c| c.until_ms);
        out
    }

    /// Ends the cooldowns of `instance`: every one, or only those of `model`, a
    /// model or a quota group's label, and of the group it draws on. Whether any was active.
    pub fn clear(&self, instance: &ProviderId, model: Option<&str>, now_ms: u64) -> bool {
        let mut all = self.lock();
        all.retain(|c| c.until_ms > now_ms);
        let before = all.len();
        all.retain(|c| {
            let named = match (&c.quota_group, model) {
                (_, None) => true,
                (Some(group), Some(model)) => group.label == model || group.takes(model),
                (None, Some(model)) => c.model.as_deref() == Some(model),
            };
            !(&c.instance == instance && named)
        });
        all.len() != before
    }

    /// A copy to try things on without touching these cooldowns (simulations).
    #[must_use]
    pub fn fork(&self, now_ms: u64) -> Self {
        Self {
            cooldowns: Mutex::new(self.list(now_ms)),
        }
    }

    /// The active cooldowns that wait for a plan quota, in a stable order: they hold after a
    /// restart too.
    #[must_use]
    pub fn waiting_for_quota(&self, now_ms: u64) -> Vec<Cooldown> {
        let mut out = self.list(now_ms);
        out.retain(|c| c.error == ErrorClass::QuotaExhausted);
        out
    }

    /// Takes back the cooldowns [`Self::waiting_for_quota`] listed before a restart.
    pub fn restore(&self, saved: Vec<Cooldown>, now_ms: u64) {
        for mut cooldown in saved {
            if cooldown.error == ErrorClass::QuotaExhausted && cooldown.until_ms > now_ms {
                // A clock set back since must not stretch it.
                cooldown.until_ms = cooldown
                    .until_ms
                    .min(now_ms.saturating_add(UNTIL_CLEARED_MS));
                self.cool_down(cooldown, now_ms);
            }
        }
    }

    /// Ends the cooldowns of `instance` for failures of `class` (its credentials changed).
    pub fn clear_class(&self, instance: &ProviderId, class: ErrorClass) -> bool {
        let mut all = self.lock();
        let before = all.len();
        all.retain(|c| !(&c.instance == instance && c.error == class));
        all.len() != before
    }
}
