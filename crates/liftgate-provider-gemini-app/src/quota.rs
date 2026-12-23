//! The plan quota: the limits the `/usage` page shows, as every provider reports them.

use liftgate_types::quota::{
    MeterStatus, QuotaGroup, QuotaMeter, QuotaSnapshot, RemainingFraction,
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use crate::usage::{Pool, Usage};

/// The windows the page shows, shorter first: Google's name, ours and its minutes.
const WINDOWS: [(&str, &str, u32); 2] = [
    ("GXU_FIVE_HOURLY", "5h", 5 * 60),
    ("GXU_WEEKLY", "weekly", 7 * 24 * 60),
];

/// `None` when neither window is there.
pub(crate) fn snapshot(usage: &Usage) -> Option<QuotaSnapshot> {
    let meters: Vec<_> = WINDOWS
        .iter()
        .filter_map(|&(kind, id, minutes)| {
            let pool = usage.pools.iter().find(|pool| pool.pool_type == kind)?;
            Some(meter(pool, id, minutes))
        })
        .collect();
    (!meters.is_empty()).then(|| QuotaSnapshot {
        groups: vec![QuotaGroup {
            id: "gemini-app".to_owned(),
            label: "Gemini App".to_owned(),
            models: None,
            meters,
        }],
        ..QuotaSnapshot::default()
    })
}

fn meter(pool: &Pool, id: &str, minutes: u32) -> QuotaMeter {
    let remaining = RemainingFraction::saturating(1.0 - pool.percentage_used);
    QuotaMeter {
        id: id.to_owned(),
        label: None,
        window_mins: Some(minutes),
        remaining,
        resets_at_unix_ms: pool
            .refreshes_at()
            .and_then(|at| OffsetDateTime::parse(at, &Rfc3339).ok())
            .and_then(|at| u64::try_from(at.unix_timestamp_nanos() / 1_000_000).ok()),
        status: if remaining == Some(RemainingFraction::EMPTY) {
            MeterStatus::Exhausted
        } else {
            MeterStatus::Active
        },
        note: None,
    }
}
