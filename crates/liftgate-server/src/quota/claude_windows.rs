//! Keep just the two reset times of an *exhausted* CLI subscription.
//! The opaque owner already covers the instance, directory, login epoch
//! and account. A restart never authorizes using a previous login's limit.
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

use liftgate_recovery::Failure;
use liftgate_types::quota::{MeterStatus, QuotaMeter, RemainingFraction};
use serde::{Deserialize, Serialize};

const MAX: usize = 64;
const WINDOWS: [(&str, u32, Failure); 2] = [
    ("five_hour", 300, Failure::FiveHourLimit),
    ("seven_day", 10080, Failure::SevenDayLimit),
];

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
struct Entry {
    owner: [u8; 32],
    reset: [u64; 2],
}

impl Entry {
    fn prune(&mut self, now: u64) -> bool {
        for (reset, (_, minutes, _)) in self.reset.iter_mut().zip(WINDOWS) {
            if *reset <= now || *reset - now > u64::from(minutes + 1) * 60_000 {
                *reset = 0;
            }
        }
        self.reset != [0; 2]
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
                liftgate_state_file::read_json_bounded(p, 32 * 1024)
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

    pub(super) fn blocked(&self, owner: [u8; 32], now: u64) -> Option<(u64, Failure)> {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let mut row = *state.rows.iter().find(|row| row.owner == owner)?;
        if !row.prune(now) {
            return None;
        }
        row.reset
            .into_iter()
            .zip(WINDOWS)
            .map(|(reset, (_, _, reason))| (reset, reason))
            .max_by_key(|(t, _)| *t)
    }

    // A delayed sample from another CLI cannot reopen a known closed window.
    // Snapshot writes happen only on a transition, never in the request path.
    pub(super) fn merge(&self, owner: [u8; 32], meters: &mut Vec<QuotaMeter>, now: u64) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let old = state.rows.iter().copied().find(|row| row.owner == owner);
        let mut row = old.unwrap_or(Entry {
            owner,
            reset: [0; 2],
        });
        row.prune(now);
        for (reset, (id, minutes, _)) in row.reset.iter_mut().zip(WINDOWS) {
            if let Some(m) = meters
                .iter()
                .find(|m| m.id == id && m.status == MeterStatus::Exhausted)
                && let Some(t) = m.resets_at_unix_ms
                && t > now
                && t - now <= u64::from(minutes + 1) * 60_000
            {
                *reset = (*reset).max(t);
            }
            if *reset > now {
                meters.retain(|m| m.id != id);
                meters.push(QuotaMeter {
                    id: id.into(),
                    label: None,
                    window_mins: Some(minutes),
                    remaining: RemainingFraction::from_used_percent(100.),
                    resets_at_unix_ms: Some(*reset),
                    status: MeterStatus::Exhausted,
                    note: None,
                });
            }
        }
        if old == Some(row) || (old.is_none() && row.reset == [0; 2]) {
            return;
        }
        state.rows.retain_mut(|v| v.owner != owner && v.prune(now));
        if row.reset != [0; 2] {
            if state.rows.len() >= MAX {
                state.rows.remove(0);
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
        let limits = ClaudeWindows::open(Some(root.path()));
        let now = crate::telemetry::unix_timestamp_ms();
        let meter = |id: &str, delay: u64| QuotaMeter {
            id: id.into(),
            label: None,
            window_mins: None,
            remaining: RemainingFraction::from_used_percent(100.),
            resets_at_unix_ms: Some(now + delay),
            status: MeterStatus::Exhausted,
            note: None,
        };
        limits.merge([1; 32], &mut vec![meter("five_hour", 30_000)], now);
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
    }
}
