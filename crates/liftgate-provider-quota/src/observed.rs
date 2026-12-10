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
