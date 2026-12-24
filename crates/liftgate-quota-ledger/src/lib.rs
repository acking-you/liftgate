//! Plan-quota samples per instance meter, and the USD size of each meter's window estimated
//! from them.
//!
//! Every quota answer the gateway reads (the scheduler's background reads and the dashboard's)
//! adds one sample per meter: when it was read, the share left, when the window resets and
//! whether the meter applies. Between two samples of the same window, the share used is the
//! drop in the share left, and the usage ledger knows what the instance's usage cost over the
//! same span at API prices. Prefer spans with full pricing. If only mixed spans provide
//! enough evidence, the priced share still gives a low-confidence estimate.
//!
//! The estimate holds only while all of the account's usage passes through the gateway: usage
//! from elsewhere lowers the share left without adding cost, so the window reads smaller.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};

pub use liftgate_quota_groups::GroupModels;
pub use liftgate_types::pricing::Spend;
use liftgate_types::quota::{InstanceQuotaEstimate, MeterStatus, QuotaGroup, QuotaSnapshot};
use serde::{Deserialize, Serialize};

mod estimate;
pub use estimate::confidence_of;

/// Most meters kept across all instances; the one sampled least recently goes first.
pub const MAX_METERS: usize = 64;
/// Most samples kept per meter: about 11 days at one sample per [`MIN_SAMPLE_SPACING_MS`].
pub const MAX_SAMPLES_PER_METER: usize = 4096;
/// A sample this soon after the previous one of the same window adds nothing: the estimate
/// sums whole spans, so the samples in between do not change it.
pub const MIN_SAMPLE_SPACING_MS: u64 = 4 * 60 * 1000;
/// Samples older than this are dropped.
pub const RETENTION_MS: u64 = 14 * 24 * 60 * 60 * 1000;
/// How far back an estimate looks before trying older retained samples.
pub const DEFAULT_LOOKBACK_MS: u64 = 7 * 24 * 60 * 60 * 1000;
/// Most groups kept per instance, and meters per group.
const MAX_GROUPS: usize = 16;
const MAX_GROUP_METERS: usize = 8;
/// Longest id, label or model list kept, in bytes.
const MAX_TEXT_BYTES: usize = 512;
/// Largest samples file read back; a bigger one is ignored as corrupt.
const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
/// A stored sample dated further than this past the present was read by a wrong clock.
const CLOCK_SLACK_MS: u64 = 60 * 60 * 1000;
const SCHEMA_VERSION: u32 = 1;

const _: () = assert!(
    MIN_SAMPLE_SPACING_MS * (MAX_SAMPLES_PER_METER as u64) > DEFAULT_LOOKBACK_MS,
    "a meter sampled at the minimum spacing must keep the whole default lookback"
);
const _: () = assert!(
    DEFAULT_LOOKBACK_MS <= RETENTION_MS,
    "the default lookback must not reach past what is kept"
);

/// Whether a meter counted usage when it was sampled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SampleState {
    Active,
    /// Used up: it cannot fall further, whatever is spent.
    Exhausted,
    /// Not counting: paused by the provider, or usage went elsewhere (plan usage blocked, or
    /// another meter of its group used up, so the account ran on credits).
    Held,
}

impl SampleState {
    const fn code(self) -> u64 {
        match self {
            Self::Active => 0,
            Self::Exhausted => 1,
            Self::Held => 2,
        }
    }

    const fn from_code(code: u64) -> Option<Self> {
        match code {
            0 => Some(Self::Active),
            1 => Some(Self::Exhausted),
            2 => Some(Self::Held),
            _ => None,
        }
    }

    /// Whether usage between a sample in this state and the next one in state `end` moved the
    /// meter.
    const fn counts_into(self, end: Self) -> bool {
        match self {
            Self::Active => match end {
                Self::Active | Self::Exhausted => true,
                Self::Held => false,
            },
            Self::Exhausted | Self::Held => false,
        }
    }
}

/// One reading of one meter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Sample {
    at: u64,
    /// Share left in millionths.
    remaining_ppm: u32,
    /// When the provider said the window resets; 0 when it did not say.
    resets_at: u64,
    state: SampleState,
}

impl Sample {
    fn remaining(self) -> f64 {
        f64::from(self.remaining_ppm) / 1_000_000.0
    }

    /// Whether `next` reads the same window: its share left did not come back, and it was read
    /// before this sample said the window resets. Without a reset time, a gap as long as the
    /// window (`window_ms`) may hide a reset.
    fn continues_into(self, next: Self, window_ms: Option<u64>) -> bool {
        let refilled = next.remaining_ppm
            > self
                .remaining_ppm
                .saturating_add(estimate::REFILL_TOLERANCE_PPM);
        let past_reset = if self.resets_at > 0 {
            next.at >= self.resets_at.saturating_add(estimate::RESET_TOLERANCE_MS)
        } else {
            window_ms.is_some_and(|window| next.at.saturating_sub(self.at) >= window)
        };
        !refilled && !past_reset
    }
}

/// `remaining` (0..=1) in millionths.
fn to_ppm(remaining: f64) -> u32 {
    // A whole number in 0..=10^6 after the clamp, which `u32` holds exactly (NaN casts to 0).
    (remaining.clamp(0.0, 1.0) * 1_000_000.0).round() as u32
}

/// A sample on disk: `[at, remaining_ppm, resets_at, state]`, compact; a malformed one is
/// dropped on load.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(from = "Vec<u64>", into = "[u64; 4]")]
struct WireSample(Option<Sample>);

impl From<Vec<u64>> for WireSample {
    fn from(raw: Vec<u64>) -> Self {
        let sample = match raw.as_slice() {
            [at, ppm, resets_at, state, ..] => u32::try_from(*ppm)
                .ok()
                .filter(|ppm| *ppm <= 1_000_000)
                .zip(SampleState::from_code(*state))
                .map(|(remaining_ppm, state)| Sample {
                    at: *at,
                    remaining_ppm,
                    resets_at: *resets_at,
                    state,
                }),
            _ => None,
        };
        Self(sample)
    }
}

impl From<WireSample> for [u64; 4] {
    fn from(sample: WireSample) -> Self {
        sample.0.map_or([0; 4], |s| {
            [
                s.at,
                u64::from(s.remaining_ppm),
                s.resets_at,
                s.state.code(),
            ]
        })
    }
}

/// Which meter a track samples.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct MeterKey {
    instance: String,
    group: String,
    meter: String,
}

/// The samples of one meter, oldest first.
#[derive(Clone, Debug, Default)]
struct Track {
    label: Option<String>,
    window_mins: Option<u32>,
    samples: VecDeque<Sample>,
}

impl Track {
    /// Adds `sample` unless it is no newer than the last one, or it reads the same window in
    /// the same state within [`MIN_SAMPLE_SPACING_MS`] of it.
    fn push(&mut self, sample: Sample) -> bool {
        if let Some(last) = self.samples.back().copied() {
            if sample.at <= last.at {
                return false;
            }
            if sample.at - last.at < MIN_SAMPLE_SPACING_MS
                && last.state == sample.state
                && last.resets_at == sample.resets_at
                && last.continues_into(sample, self.window_ms())
            {
                return false;
            }
        }
        self.samples.push_back(sample);
        while self.samples.len() > MAX_SAMPLES_PER_METER {
            self.samples.pop_front();
        }
        true
    }

    fn last_at(&self) -> u64 {
        self.samples.back().map_or(0, |s| s.at)
    }

    fn window_ms(&self) -> Option<u64> {
        self.window_mins
            .map(|mins| u64::from(mins).saturating_mul(60_000))
    }
}

/// How an instance's provider groups its meters, as its latest answer listed them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct GroupLayout {
    id: String,
    #[serde(default)]
    label: String,
    /// The models drawing from the group, as the provider words them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    models: Option<String>,
    #[serde(default)]
    meters: Vec<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct PersistedTrack {
    instance: String,
    group: String,
    meter: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    window_mins: Option<u32>,
    #[serde(default)]
    samples: Vec<WireSample>,
}

/// On-disk form of [`QuotaLedger`] (`quota-samples.json`).
#[derive(Debug, Default, Serialize, Deserialize)]
struct PersistedLedger {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    layouts: BTreeMap<String, Vec<GroupLayout>>,
    #[serde(default)]
    tracks: Vec<PersistedTrack>,
}

/// A samples snapshot taken under the caller's lock and serialized by the writer outside it.
#[derive(Debug)]
pub struct PreparedQuotaLedger {
    pub path: PathBuf,
    /// Orders concurrent writers: only a newer snapshot may replace the file.
    pub seq: u64,
    payload: PersistedLedger,
}

impl PreparedQuotaLedger {
    /// Compact JSON of the snapshot.
    ///
    /// # Errors
    ///
    /// Returns the serializer error, which only a broken writer can produce.
    pub fn to_bytes(&self) -> serde_json::Result<Vec<u8>> {
        serde_json::to_vec(&self.payload)
    }
}

/// Plan-quota samples per (instance, group, meter).
#[derive(Debug, Default)]
pub struct QuotaLedger {
    path: Option<PathBuf>,
    /// Per instance, its groups and their meters in the order the provider lists them.
    layouts: BTreeMap<String, Vec<GroupLayout>>,
    tracks: BTreeMap<MeterKey, Track>,
    persist_seq: u64,
}

/// `text` trimmed and cut to [`MAX_TEXT_BYTES`].
fn bounded(text: &str) -> String {
    let text = text.trim();
    text.get(..text.floor_char_boundary(MAX_TEXT_BYTES))
        .unwrap_or(text)
        .to_owned()
}

fn read_persisted(path: &Path) -> Option<PersistedLedger> {
    liftgate_state_file::read_json_bounded(path, MAX_FILE_BYTES).unwrap_or_else(|err| {
        tracing::warn!(error = ?err, "quota samples unreadable; starting over");
        None
    })
}

impl QuotaLedger {
    /// Restores the samples persisted at `path` (kept in memory only without one), dropping
    /// those older than [`RETENTION_MS`] before `now_ms` and those dated after it (a sample
    /// from a clock that ran ahead would keep every later one out).
    #[must_use]
    pub fn load(path: Option<PathBuf>, now_ms: u64) -> Self {
        let mut ledger = Self {
            path,
            ..Self::default()
        };
        let Some(persisted) = ledger.path.as_deref().and_then(read_persisted) else {
            return ledger;
        };
        for (instance, layout) in persisted.layouts.into_iter().take(MAX_METERS) {
            ledger.layouts.insert(
                bounded(&instance),
                layout.into_iter().take(MAX_GROUPS).collect(),
            );
        }
        for track in persisted.tracks {
            let key = MeterKey {
                instance: bounded(&track.instance),
                group: bounded(&track.group),
                meter: bounded(&track.meter),
            };
            let latest = now_ms.saturating_add(CLOCK_SLACK_MS);
            let mut samples: Vec<Sample> = track
                .samples
                .into_iter()
                .filter_map(|s| s.0)
                .filter(|s| s.at <= latest)
                .collect();
            samples.sort_by_key(|s| s.at);
            samples.dedup_by_key(|s| s.at);
            let skip = samples.len().saturating_sub(MAX_SAMPLES_PER_METER);
            ledger.tracks.insert(
                key,
                Track {
                    label: track.label.as_deref().map(bounded),
                    window_mins: track.window_mins,
                    samples: samples.into_iter().skip(skip).collect(),
                },
            );
        }
        ledger.prune(now_ms);
        ledger.evict_beyond_cap();
        ledger
    }

    /// Adds one sample per meter of `snapshot`, read from `instance` at `fetched_at_ms`.
    /// Returns whether anything changed (and the file should be written).
    pub fn record(&mut self, instance: &str, snapshot: &QuotaSnapshot, fetched_at_ms: u64) -> bool {
        let instance = bounded(instance);
        if instance.is_empty() {
            return false;
        }
        let groups: Vec<&QuotaGroup> = snapshot
            .groups
            .iter()
            .filter(|g| !g.meters.is_empty())
            .take(MAX_GROUPS)
            .collect();
        let mut changed = false;
        for group in &groups {
            // While plan usage is blocked or one meter of the group is used up, the account
            // runs on credits: the other meters stand still whatever is spent.
            let held = snapshot.blocked
                || group
                    .meters
                    .iter()
                    .any(|m| m.status == MeterStatus::Exhausted);
            for meter in group.meters.iter().take(MAX_GROUP_METERS) {
                let Some(remaining) = meter.remaining else {
                    continue;
                };
                let state = match meter.status {
                    MeterStatus::Active if held => SampleState::Held,
                    MeterStatus::Active => SampleState::Active,
                    MeterStatus::Exhausted => SampleState::Exhausted,
                    MeterStatus::Paused => SampleState::Held,
                    MeterStatus::Unknown => continue,
                };
                let sample = Sample {
                    at: fetched_at_ms,
                    remaining_ppm: to_ppm(remaining.get()),
                    resets_at: meter.resets_at_unix_ms.unwrap_or(0),
                    state,
                };
                let key = MeterKey {
                    instance: instance.clone(),
                    group: bounded(&group.id),
                    meter: bounded(&meter.id),
                };
                let track = self.tracks.entry(key).or_default();
                let label = meter.label.as_deref().map(bounded);
                if track.label != label || track.window_mins != meter.window_mins {
                    track.label = label;
                    track.window_mins = meter.window_mins;
                    changed = true;
                }
                changed |= track.push(sample);
            }
        }
        // An instance without a sample keeps no layout: nothing could be estimated for it.
        if self.tracks.keys().any(|key| key.instance == instance) {
            let layout: Vec<GroupLayout> = groups
                .iter()
                .map(|g| GroupLayout {
                    id: bounded(&g.id),
                    label: bounded(&g.label),
                    models: g.models.as_deref().map(bounded),
                    meters: g
                        .meters
                        .iter()
                        .take(MAX_GROUP_METERS)
                        .map(|m| bounded(&m.id))
                        .collect(),
                })
                .collect();
            if self.layouts.get(&instance) != Some(&layout) {
                self.layouts.insert(instance, layout);
                changed = true;
            }
        }
        self.prune(fetched_at_ms);
        self.evict_beyond_cap();
        changed
    }

    /// Forgets every instance `keep` rejects; returns whether any was forgotten.
    pub fn retain_instances(&mut self, keep: impl Fn(&str) -> bool) -> bool {
        let before = (self.layouts.len(), self.tracks.len());
        self.layouts.retain(|instance, _| keep(instance));
        self.tracks.retain(|key, _| keep(&key.instance));
        before != (self.layouts.len(), self.tracks.len())
    }

    /// The estimates of `instance`'s meters, in the order its provider last listed them;
    /// `None` when it was never sampled. `spend(from, to, models)` reads the selected
    /// models' usage within `[from, to)`. See [`Self::estimate_with_history`] for callers
    /// that can index a group's usage once for all of its meters.
    #[must_use]
    pub fn estimate(
        &self,
        instance: &str,
        now_ms: u64,
        lookback_ms: u64,
        spend: impl Fn(u64, u64, &GroupModels) -> Spend,
    ) -> Option<InstanceQuotaEstimate> {
        self.estimate_with_history(instance, now_ms, Some(lookback_ms), |_, models| {
            let spend = &spend;
            move |from, to| spend(from, to, &models)
        })
    }

    /// Like [`Self::estimate`], but `history(from, models)` builds one cost lookup per
    /// quota group, starting at the earliest instant needed by any of its meters.
    /// With no explicit lookback, a meter short on fully priced samples may use
    /// older retained readings without changing the basis for the other meters.
    #[must_use]
    pub fn estimate_with_history<F: Fn(u64, u64) -> Spend>(
        &self,
        instance: &str,
        now_ms: u64,
        lookback_ms: Option<u64>,
        history: impl Fn(u64, GroupModels) -> F,
    ) -> Option<InstanceQuotaEstimate> {
        let layout = self.layouts.get(instance)?;
        let mut meters = Vec::new();
        for group in layout {
            let Some(models) = estimate::group_models(layout, &group.id) else {
                continue;
            };
            let tracks = group.meters.iter().filter_map(|meter| {
                let key = MeterKey {
                    instance: instance.to_owned(),
                    group: group.id.clone(),
                    meter: meter.clone(),
                };
                self.tracks.get(&key).map(|track| (meter, track))
            });
            let horizon = tracks
                .clone()
                .filter_map(|(_, track)| track.window_ms())
                .fold(
                    lookback_ms.unwrap_or(RETENTION_MS).max(estimate::HOUR_MS),
                    u64::max,
                );
            let spend = history(now_ms.saturating_sub(horizon), models);
            for (meter, track) in tracks {
                let Some(mut found) = estimate::meter(track, now_ms, lookback_ms, &spend) else {
                    continue;
                };
                found.group_id.clone_from(&group.id);
                found.group_label.clone_from(&group.label);
                found.meter_id.clone_from(meter);
                meters.push(found);
            }
        }
        Some(InstanceQuotaEstimate {
            provider_id: instance.to_owned(),
            meters,
        })
    }

    /// Snapshot for an atomic rewrite of the samples file; `None` when kept in memory only.
    pub fn prepare_persist(&mut self) -> Option<PreparedQuotaLedger> {
        let path = self.path.clone()?;
        self.persist_seq = self.persist_seq.saturating_add(1);
        Some(PreparedQuotaLedger {
            path,
            seq: self.persist_seq,
            payload: PersistedLedger {
                version: SCHEMA_VERSION,
                layouts: self.layouts.clone(),
                tracks: self
                    .tracks
                    .iter()
                    .map(|(key, track)| PersistedTrack {
                        instance: key.instance.clone(),
                        group: key.group.clone(),
                        meter: key.meter.clone(),
                        label: track.label.clone(),
                        window_mins: track.window_mins,
                        samples: track.samples.iter().map(|s| WireSample(Some(*s))).collect(),
                    })
                    .collect(),
            },
        })
    }

    fn prune(&mut self, now_ms: u64) {
        let cutoff = now_ms.saturating_sub(RETENTION_MS);
        for track in self.tracks.values_mut() {
            while track.samples.front().is_some_and(|s| s.at < cutoff) {
                track.samples.pop_front();
            }
        }
        self.tracks.retain(|_, track| !track.samples.is_empty());
        let tracks = &self.tracks;
        self.layouts
            .retain(|instance, _| tracks.keys().any(|key| key.instance == *instance));
    }

    fn evict_beyond_cap(&mut self) {
        while self.tracks.len() > MAX_METERS {
            let Some(oldest) = self
                .tracks
                .iter()
                .min_by_key(|(_, track)| track.last_at())
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            self.tracks.remove(&oldest);
        }
    }
}
