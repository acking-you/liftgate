//! Keep live refusals separate from the last two CLI readings for display.
//! The opaque owner already covers the instance, directory, login epoch
//! and account. A restart never authorizes using a previous login's limit.
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

use liftgate_recovery::Failure;
use liftgate_types::quota::{MeterStatus, QuotaMeter, QuotaWindowObservation, RemainingFraction};
use serde::{Deserialize, Serialize};

const MAX: usize = 64;
const WINDOWS: [(&str, u32, Failure); 2] = [
    ("five_hour", 300, Failure::FiveHourLimit),
    ("seven_day", 10080, Failure::SevenDayLimit),
];

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq)]
struct Sample {
    at: u64,
    remaining: RemainingFraction,
    reset: u64,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq)]
struct Entry {
    owner: [u8; 32],
    // Only this field can stop a request, including when upgrading v1.
    reset: [u64; 2],
    #[serde(default)]
    last: [Option<Sample>; 2],
}

fn valid(at: u64, reset: u64, minutes: u32) -> bool {
    reset > at && reset - at <= u64::from(minutes + 1) * 60_000
}

fn meter(id: &str, minutes: u32, reset: u64, remaining: Option<RemainingFraction>) -> QuotaMeter {
    let exhausted = remaining.is_none_or(|r| r.get() <= 0.0);
    QuotaMeter {
        id: id.into(),
        label: None,
        window_mins: Some(minutes),
        remaining: remaining.or_else(|| RemainingFraction::from_used_percent(100.)),
        resets_at_unix_ms: Some(reset),
        status: if exhausted {
            MeterStatus::Exhausted
        } else {
            MeterStatus::Active
        },
        note: None,
    }
}

impl Entry {
    fn prune(&mut self, now: u64) -> bool {
        for ((reset, last), (_, minutes, _)) in
            self.reset.iter_mut().zip(&mut self.last).zip(WINDOWS)
        {
            if !valid(now, *reset, minutes) {
                *reset = 0;
            }
            // Keep a completed window as *history*, never as evidence of
            // today's allowance. Discard malformed or future measurements.
            if last.is_some_and(|s| s.at == 0 || s.at > now || !valid(s.at, s.reset, minutes)) {
                *last = None;
            }
        }
        self.reset != [0; 2] || self.last.iter().any(Option::is_some)
    }

    fn observations(mut self, now: u64) -> Vec<QuotaWindowObservation> {
        self.prune(now);
        self.reset
            .into_iter()
            .zip(self.last)
            .zip(WINDOWS)
            .filter_map(|((reset, sample), (id, minutes, _))| {
                if reset > now {
                    return Some(QuotaWindowObservation {
                        meter: meter(id, minutes, reset, None),
                        sampled_at_unix_ms: sample
                            .filter(|s| s.reset == reset && s.remaining.get() <= 0.)
                            .map(|s| s.at),
                    });
                }
                let s = sample?;
                Some(QuotaWindowObservation {
                    meter: meter(id, minutes, s.reset, Some(s.remaining)),
                    sampled_at_unix_ms: Some(s.at),
                })
            })
            .collect()
    }
}

#[derive(Default)]
struct State {
    rows: Vec<Entry>,
    writing: bool,
    dirty: bool,
}

pub(crate) struct ClaudeWindows {
    path: Option<PathBuf>,
    state: Arc<Mutex<State>>,
}

impl ClaudeWindows {
    pub(crate) fn open(root: Option<&Path>) -> Self {
        let path = root.map(|p| p.join("claude-limits-v1.json"));
        let mut rows: Vec<Entry> = path
            .as_deref()
            .and_then(|p| {
                let info = p.symlink_metadata().ok()?;
                if !info.is_file() {
                    return None;
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    if info.permissions().mode() & 0o077 != 0 {
                        return None;
                    }
                }
                liftgate_state_file::read_json_bounded(p, 64 * 1024)
                    .ok()
                    .flatten()
            })
            .unwrap_or_default();
        rows.truncate(MAX);
        let now = crate::telemetry::unix_timestamp_ms();
        rows.retain_mut(|row| row.prune(now));
        Self {
            path,
            state: Arc::new(Mutex::new(State {
                rows,
                ..State::default()
            })),
        }
    }

    pub(super) fn has_rows(&self) -> bool {
        !self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .rows
            .is_empty()
    }

    pub(super) fn observations(&self, owner: [u8; 32], now: u64) -> Vec<QuotaWindowObservation> {
        let row = self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .rows
            .iter()
            .copied()
            .find(|row| row.owner == owner);
        row.map(|row| row.observations(now)).unwrap_or_default()
    }

    pub(super) fn blocked(&self, owner: [u8; 32], now: u64) -> Option<(u64, Failure)> {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let mut row = *state.rows.iter().find(|row| row.owner == owner)?;
        if !row.prune(now) {
            return None;
        }
        row.reset
            .into_iter()
            .zip(WINDOWS)
            .filter(|(reset, _)| *reset > now)
            .map(|(reset, (_, _, reason))| (reset, reason))
            .max_by_key(|(t, _)| *t)
    }

    // A delayed sample from another CLI cannot reopen a known closed window.
    // Persist readings off the request path. Do not date an absent window
    // with the arrival time of the other window.
    pub(super) fn merge(&self, owner: [u8; 32], meters: &mut Vec<QuotaMeter>, sampled: u64) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let now = crate::telemetry::unix_timestamp_ms().max(sampled);
        let old = state.rows.iter().copied().find(|row| row.owner == owner);
        let mut row = old.unwrap_or(Entry {
            owner,
            reset: [0; 2],
            last: [None; 2],
        });
        row.prune(now);
        for ((reset, last), (id, minutes, _)) in
            row.reset.iter_mut().zip(&mut row.last).zip(WINDOWS)
        {
            if let Some(m) = meters.iter().find(|m| m.id == id)
                && let Some(t) = m.resets_at_unix_ms
                && valid(sampled, t, minutes)
                && t > now
            {
                if m.status == MeterStatus::Exhausted {
                    *reset = (*reset).max(t);
                }
                if let Some(remaining) = m.remaining
                    && last.is_none_or(|s| s.at <= sampled)
                    && (*reset == 0 || (m.status == MeterStatus::Exhausted && t == *reset))
                {
                    *last = Some(Sample {
                        at: sampled,
                        remaining,
                        reset: t,
                    });
                }
            }
            if *reset > now {
                meters.retain(|m| m.id != id);
                meters.push(meter(id, minutes, *reset, None));
            }
        }
        let keep = row.prune(now);
        if old == Some(row) || (old.is_none() && !keep) {
            return;
        }
        state.rows.retain_mut(|v| v.owner != owner && v.prune(now));
        if keep {
            if state.rows.len() >= MAX {
                if let Some(i) = state.rows.iter().position(|v| v.reset == [0; 2]) {
                    state.rows.remove(i);
                } else if row.reset == [0; 2] {
                    return;
                } else {
                    state.rows.remove(0);
                }
            }
            state.rows.push(row);
        }
        let Some(path) = self.path.clone() else {
            return;
        };
        state.dirty = true;
        if state.writing {
            return;
        }
        state.writing = true;
        drop(state);
        let inner = Arc::clone(&self.state);
        tokio::task::spawn_blocking(move || {
            loop {
                let rows = {
                    let mut state = inner.lock().unwrap_or_else(PoisonError::into_inner);
                    if !state.dirty {
                        state.writing = false;
                        return;
                    }
                    state.dirty = false;
                    state.rows.clone()
                };
                if liftgate_state_file::write_compact_json_private(&path, &rows).is_err() {
                    tracing::warn!("Claude subscription limit is only available in memory");
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn restart_honors_only_verified_live_windows_for_the_original_login() {
        let root = tempfile::tempdir().unwrap();
        let now = crate::telemetry::unix_timestamp_ms();
        // Older files only contain the two possible refusal deadlines.
        let legacy = serde_json::json!([{"owner": vec![9_u8; 32], "reset": [now + 600_000, 0]}]);
        liftgate_state_file::write_compact_json_private(
            &root.path().join("claude-limits-v1.json"),
            &legacy,
        )
        .unwrap();
        let limits = ClaudeWindows::open(Some(root.path()));
        let old = limits.observations([9; 32], now);
        assert_eq!(old.len(), 1);
        assert_eq!(old[0].sampled_at_unix_ms, None);
        assert_eq!(old[0].meter.status, MeterStatus::Exhausted);
        let meter = |id: &str, delay: u64| QuotaMeter {
            id: id.into(),
            label: None,
            window_mins: None,
            remaining: RemainingFraction::from_used_percent(100.),
            resets_at_unix_ms: Some(now + delay),
            status: MeterStatus::Exhausted,
            note: None,
        };
        // A later status line reporting only the refusal must not re-date
        // the weekly reading. Both precede the old ten-minute dashboard TTL.
        let earlier = now - 3_600_000;
        let mut weekly = meter("seven_day", 48 * 3_600_000);
        weekly.status = MeterStatus::Active;
        weekly.remaining = RemainingFraction::from_used_percent(44.);
        limits.merge([1; 32], &mut vec![weekly.clone()], earlier + 2_000);
        let mut older = weekly.clone();
        older.remaining = RemainingFraction::from_used_percent(1.);
        limits.merge([1; 32], &mut vec![older], earlier);
        limits.merge(
            [1; 32],
            &mut vec![meter("five_hour", 30_000)],
            earlier + 1_000,
        );
        limits.merge([2; 32], &mut vec![meter("seven_day", 60_000)], now);
        limits.merge([3; 32], &mut vec![meter("five_hour", 86_400_000)], now);
        let mut stale = meter("five_hour", 30_000);
        stale.status = MeterStatus::Active;
        let mut delayed = vec![stale];
        limits.merge([1; 32], &mut delayed, now + 1);
        assert_eq!(delayed[0].status, MeterStatus::Exhausted);
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while limits.state.lock().unwrap().writing {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let next = ClaudeWindows::open(Some(root.path()));
        assert_eq!(
            next.blocked([1; 32], now),
            Some((now + 30_000, Failure::FiveHourLimit))
        );
        assert_eq!(
            next.blocked([2; 32], now + 31_000),
            Some((now + 60_000, Failure::SevenDayLimit))
        );
        assert!(next.blocked([1; 32], now + 30_000).is_none());
        assert!(next.blocked([3; 32], now).is_none());
        assert!(next.blocked([4; 32], now).is_none());
        assert!(next.observations([4; 32], now).is_empty());
        let saved = next.observations([1; 32], now);
        assert_eq!(saved.len(), 2);
        assert_eq!(saved[0].sampled_at_unix_ms, Some(earlier + 1_000));
        assert_eq!(saved[1].sampled_at_unix_ms, Some(earlier + 2_000));
        assert_eq!(saved[1].meter.remaining, weekly.remaining);
        use liftgate_types::provider::{ProviderDriverKind, ProviderId, ProviderProfileConfig};
        let profile = ProviderProfileConfig::builtin(
            ProviderId::claude_code(),
            ProviderDriverKind::ClaudeCode,
        );
        let quota = |data| super::super::observed_quota(&profile, String::new(), None, data);
        let dashboard = quota(saved.clone());
        assert_eq!(dashboard.fetched_at_unix_ms, earlier + 2_000);
        let live = dashboard.snapshot.unwrap();
        assert!(live.blocked);
        assert_eq!(live.groups[0].meters.len(), 2);
        // Rendering a past reading cannot keep the expired refusal alive,
        // nor can a page load create a new USD sample.
        let mut ended = saved;
        ended[0].meter.resets_at_unix_ms = Some(now - 1);
        let dashboard = quota(ended.clone());
        assert_eq!(dashboard.last_windows.len(), 2);
        let live = dashboard.snapshot.as_ref().unwrap();
        assert!(!live.blocked);
        assert_eq!(live.groups[0].meters.len(), 1);
        assert_eq!(live.groups[0].meters[0].id, "seven_day");
        let report = liftgate_types::quota::QuotaReport {
            providers: vec![dashboard],
        };
        assert_eq!(super::super::current_answers(&report).count(), 0);
        ended[1].meter.resets_at_unix_ms = Some(now - 1);
        let history = quota(ended);
        assert!(history.snapshot.is_none() && history.error.is_none());
        assert_eq!(history.last_windows.len(), 2);
        let later = now + 30_001;
        let mut fresh = meter("five_hour", 90_000);
        fresh.remaining = RemainingFraction::from_used_percent(7.);
        fresh.status = MeterStatus::Active;
        let resumed = ClaudeWindows::open(None);
        resumed.merge([1; 32], &mut vec![meter("five_hour", 30_000), weekly], now);
        resumed.merge([1; 32], &mut vec![fresh.clone()], later);
        let saved = resumed.observations([1; 32], later);
        assert_eq!(saved[0].meter.remaining, fresh.remaining);
        assert_eq!(saved[1].sampled_at_unix_ms, Some(now));
        assert!(resumed.blocked([1; 32], later).is_none());
    }
}
