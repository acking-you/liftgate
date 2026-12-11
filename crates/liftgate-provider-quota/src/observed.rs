//! Quota a provider reported on its own, with no CLI started to read it: the last CodeBuddy
//! quota refusal (error 6004 `quota`, `quotaExceed`) a turn received.
//!
//! CodeBuddy Code has no command that reads the account's balance, so what is known is what
//! the last refusal said, kept with the time it came.

use liftgate_provider_stateful::codebuddy::QuotaRefusal;
use liftgate_provider_stateful::stdio_rpc::UpstreamFailure;
use liftgate_types::quota::{
    MeterStatus, QuotaGroup, QuotaMeter, QuotaSnapshot, RemainingFraction,
};

/// The plan quota a refusal describes: its `quota` and `quotaExceed` as meters, and `blocked`
/// when it says the whole account's quota is used up. A `quota` that names its models is a group
/// with those models, and alone it never blocks the instance.
#[must_use]
pub fn snapshot_from_refusal(refusal: &QuotaRefusal) -> QuotaSnapshot {
    let used_up = refusal.kind() == UpstreamFailure::QuotaExhausted && !model_scoped(refusal);
    let mut groups = Vec::new();
    if let Some(quota) = &refusal.quota {
        let models = if quota.shared_models.is_empty() {
            quota.model.clone()
        } else {
            Some(quota.shared_models.join(", "))
        };
        groups.push(QuotaGroup {
            id: "quota".to_owned(),
            label: quota
                .model
                .clone()
                .unwrap_or_else(|| "CodeBuddy quota".to_owned()),
            models,
            meters: vec![QuotaMeter {
                id: "quota".to_owned(),
                label: quota.status.clone(),
                window_mins: None,
                remaining: quota
                    .used_percent
                    .and_then(RemainingFraction::from_used_percent),
                resets_at_unix_ms: quota.resets_at_unix_ms.or(refusal.resets_at_unix_ms),
                status: if quota.is_used_up() {
                    MeterStatus::Exhausted
                } else {
                    MeterStatus::Active
                },
                note: None,
            }],
        });
    }
    if let Some(exceeded) = &refusal.exceeded {
        let remaining = match (exceeded.consumed, exceeded.limit) {
            (Some(consumed), Some(limit)) if limit > 0.0 => {
                RemainingFraction::saturating(1.0 - consumed / limit)
            }
            _ => Some(RemainingFraction::EMPTY),
        };
        let note = match (exceeded.consumed, exceeded.limit) {
            (Some(consumed), Some(limit)) => Some(format!("{consumed} of {limit} used")),
            _ => None,
        };
        groups.push(QuotaGroup {
            id: "cycle".to_owned(),
            label: "Plan cycle".to_owned(),
            models: None,
            meters: vec![QuotaMeter {
                id: "cycle".to_owned(),
                label: None,
                window_mins: cycle_minutes(
                    exceeded.cycle_start_unix_ms,
                    exceeded.cycle_end_unix_ms,
                ),
                remaining,
                // A cycle with no end named still ends when the refusal says it resets.
                resets_at_unix_ms: exceeded.cycle_end_unix_ms.or(refusal.resets_at_unix_ms),
                status: MeterStatus::Exhausted,
                note,
            }],
        });
    }
    if groups.is_empty() {
        // A bare 6004: only when it ends is known.
        groups.push(QuotaGroup {
            id: "limit".to_owned(),
            label: "Rate limit".to_owned(),
            models: None,
            meters: vec![QuotaMeter {
                id: "limit".to_owned(),
                label: refusal.display_type.clone(),
                window_mins: None,
                remaining: None,
                resets_at_unix_ms: refusal.resets_at_unix_ms,
                status: if used_up {
                    MeterStatus::Exhausted
                } else {
                    MeterStatus::Active
                },
                note: None,
            }],
        });
    }
    QuotaSnapshot {
        plan: None,
        note: Some(
            "The last quota CodeBuddy reported, on a refused request. CodeBuddy Code has no way to read the remaining balance."
                .to_owned(),
        ),
        groups,
        credits: None,
        blocked: used_up,
    }
}

/// Whether a refusal speaks only for some models: its `quota` names a model or shared models,
/// and no plan cycle (`quotaExceed`) is used up. Routing then cools only the refused model.
#[must_use]
pub fn model_scoped(refusal: &QuotaRefusal) -> bool {
    refusal.exceeded.is_none()
        && refusal
            .quota
            .as_ref()
            .is_some_and(|q| q.model.is_some() || !q.shared_models.is_empty())
}

/// What of an observed snapshot speaks for the whole instance, for routing: its groups that name
/// no models. `None` when every group is scoped to models, so one model's refusal neither ranks
/// the instance nor sets a cooldown for its other models.
#[must_use]
pub fn account_wide(snapshot: &QuotaSnapshot) -> Option<QuotaSnapshot> {
    let groups: Vec<QuotaGroup> = snapshot
        .groups
        .iter()
        .filter(|g| g.models.is_none())
        .cloned()
        .collect();
    (!groups.is_empty()).then(|| QuotaSnapshot {
        groups,
        ..snapshot.clone()
    })
}

/// The length of a plan cycle in whole minutes, when both ends are known.
fn cycle_minutes(start: Option<u64>, end: Option<u64>) -> Option<u32> {
    let span = end?.checked_sub(start?)?;
    u32::try_from(span / 60_000).ok().filter(|m| *m > 0)
}

/// When a snapshot says its refusal ends: the latest reset of its meters.
#[must_use]
pub fn refusal_ends_at(snapshot: &QuotaSnapshot) -> Option<u64> {
    snapshot
        .groups
        .iter()
        .flat_map(|g| &g.meters)
        .filter_map(|m| m.resets_at_unix_ms)
        .max()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::QuotaCache;
    use liftgate_provider_stateful::codebuddy::{QuotaExceeded, RefusedQuota};

    /// Routing: one model's used-up quota leaves the instance's other models alone, while a used-up
    /// plan cycle blocks the whole instance.
    #[test]
    fn a_model_scoped_refusal_does_not_rank_or_block_the_instance() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        let reset = now + 3_600_000;
        let cache = QuotaCache::default();

        // `glm-5` is used up; `kimi-k2` on the same instance must not see it.
        let glm = QuotaRefusal {
            resets_at_unix_ms: Some(reset),
            quota: Some(RefusedQuota {
                model: Some("glm-5".to_owned()),
                status: Some("exhausted".to_owned()),
                used_percent: Some(100.0),
                resets_at_unix_ms: Some(reset),
                shared_models: Vec::new(),
            }),
            ..QuotaRefusal::default()
        };
        let shown = snapshot_from_refusal(&glm);
        assert!(!shown.blocked);
        assert_eq!(shown.groups[0].models.as_deref(), Some("glm-5"));
        assert_eq!(shown.groups[0].meters[0].status, MeterStatus::Exhausted);
        cache.observe("codebuddy", shown, now);
        assert!(cache.latest("codebuddy").is_none());
        assert!(cache.observed("codebuddy").is_some());

        // A used-up cycle speaks for every model.
        let cycle = QuotaRefusal {
            exceeded: Some(QuotaExceeded {
                cycle_end_unix_ms: Some(reset),
                ..QuotaExceeded::default()
            }),
            ..glm
        };
        cache.observe("codebuddy", snapshot_from_refusal(&cycle), now);
        let routed = cache.latest("codebuddy").expect("account-wide quota");
        assert!(routed.snapshot.blocked);
        assert!(routed.snapshot.groups.iter().all(|g| g.models.is_none()));

        // Once the cycle has ended, the model's later reset does not keep it blocking.
        let ended = QuotaRefusal {
            exceeded: Some(QuotaExceeded {
                cycle_end_unix_ms: Some(now - 1),
                ..QuotaExceeded::default()
            }),
            ..cycle
        };
        cache.observe("codebuddy", snapshot_from_refusal(&ended), now);
        assert!(cache.latest("codebuddy").is_none());
    }
}
