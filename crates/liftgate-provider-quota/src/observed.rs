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
/// when it says the quota is used up.
#[must_use]
pub fn snapshot_from_refusal(refusal: &QuotaRefusal) -> QuotaSnapshot {
    let used_up = refusal.kind() == UpstreamFailure::QuotaExhausted;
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
    use liftgate_provider_stateful::codebuddy::{
        QuotaExceeded, QuotaRefusal, RefusedQuota, classify_codebuddy_error,
    };
    use liftgate_types::quota::MeterStatus;

    use super::{refusal_ends_at, snapshot_from_refusal};

    #[test]
    fn a_throttled_quota_is_a_meter_with_its_used_share_and_reset() {
        let snapshot = snapshot_from_refusal(&QuotaRefusal {
            resets_at_unix_ms: Some(5_000),
            quota: Some(RefusedQuota {
                model: Some("glm-5".to_owned()),
                status: Some("active".to_owned()),
                used_percent: Some(75.0),
                resets_at_unix_ms: Some(4_000),
                shared_models: vec!["glm-5".to_owned(), "kimi-k3".to_owned()],
            }),
            ..QuotaRefusal::default()
        });
        assert!(!snapshot.blocked);
        let [group] = snapshot.groups.as_slice() else {
            panic!("one group: {snapshot:?}")
        };
        assert_eq!(group.label, "glm-5");
        assert_eq!(group.models.as_deref(), Some("glm-5, kimi-k3"));
        let meter = &group.meters[0];
        assert_eq!(meter.status, MeterStatus::Active);
        assert_eq!(meter.resets_at_unix_ms, Some(4_000));
        assert!(
            meter
                .remaining
                .is_some_and(|r| (r.get() - 0.25).abs() < 1e-9)
        );
        assert_eq!(refusal_ends_at(&snapshot), Some(4_000));
    }

    #[test]
    fn an_exceeded_cycle_blocks_until_it_ends() {
        let snapshot = snapshot_from_refusal(&QuotaRefusal {
            resets_at_unix_ms: Some(9_000_000),
            exceeded: Some(QuotaExceeded {
                consumed: Some(300.0),
                limit: Some(300.0),
                cycle_start_unix_ms: Some(0),
                cycle_end_unix_ms: Some(9_000_000),
            }),
            ..QuotaRefusal::default()
        });
        assert!(snapshot.blocked);
        let [group] = snapshot.groups.as_slice() else {
            panic!("one group: {snapshot:?}")
        };
        assert_eq!(group.id, "cycle");
        let meter = &group.meters[0];
        assert_eq!(meter.status, MeterStatus::Exhausted);
        assert_eq!(meter.window_mins, Some(150));
        assert_eq!(meter.note.as_deref(), Some("300 of 300 used"));
        assert!(meter.remaining.is_some_and(|r| r.get() == 0.0));
        assert_eq!(refusal_ends_at(&snapshot), Some(9_000_000));
    }

    #[test]
    fn an_exceeded_cycle_with_no_end_blocks_until_the_reset() {
        // `quotaExceed` naming no `cycleEnd`, beside a top-level `resetAt` (in seconds).
        let error = serde_json::json!({
            "code": 6004,
            "message": "quota exceeded",
            "data": {"quotaExceed": {"consumed": 300, "limit": 300}, "resetAt": 1_790_000_000u64}
        });
        let Some((_, Some(refusal))) = classify_codebuddy_error(6004, error.get("data"), &error)
        else {
            panic!("a quota refusal: {error}")
        };
        let snapshot = snapshot_from_refusal(&refusal);
        assert!(snapshot.blocked);
        let [group] = snapshot.groups.as_slice() else {
            panic!("one group: {snapshot:?}")
        };
        assert_eq!(group.id, "cycle");
        assert_eq!(group.meters[0].resets_at_unix_ms, Some(1_790_000_000_000));
        assert_eq!(refusal_ends_at(&snapshot), Some(1_790_000_000_000));
    }

    #[test]
    fn a_bare_refusal_keeps_only_when_it_ends() {
        let snapshot = snapshot_from_refusal(&QuotaRefusal::default());
        assert!(!snapshot.blocked);
        assert_eq!(snapshot.groups[0].id, "limit");
        assert_eq!(refusal_ends_at(&snapshot), None);
    }
}
