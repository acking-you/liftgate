//! The window estimate of one meter, and which models draw from a quota group.

use std::collections::BTreeSet;

use liftgate_types::pricing::{HISTORY_BUCKET_MS, Spend};
use liftgate_types::quota::{EstimateConfidence, QuotaMeterEstimate, RemainingFraction};

use crate::{DEFAULT_LOOKBACK_MS, GroupLayout, RETENTION_MS, Sample, Track};

/// A rise in the share left smaller than this (0.5 %) is rounding, not a refill.
pub(crate) const REFILL_TOLERANCE_PPM: u32 = 5_000;
/// A sample read this long after the reset time its predecessor announced still counts as the
/// same window (providers round reset times).
pub(crate) const RESET_TOLERANCE_MS: u64 = 10 * 60 * 1000;
/// Below this share of a window observed, the ratio is mostly rounding: no estimate.
pub(crate) const MIN_OBSERVED_FRACTION: f64 = 0.03;
pub(crate) const HOUR_MS: u64 = 60 * 60 * 1000;

/// Which models draw from one quota group of an instance.
///
/// An instance with one group spends all of its usage there. With several, a group has to say
/// which models it holds, in a model list or a label about models (Antigravity's "Gemini
/// Models" and "Claude and GPT models"): a model then belongs to the group that names its
/// family, the leading word of its id (`gemini`, `claude`, `gpt`), and a model whose family no
/// group names counts toward none.
#[derive(Clone, Debug, Default)]
pub struct GroupModels {
    /// `None`: every model.
    families: Option<BTreeSet<String>>,
}

impl GroupModels {
    /// `None` for a group beside others that does not say which models it holds (Codex's
    /// limits by id): its share of the instance's usage is unknown, so it gets no estimate.
    pub(crate) fn new(layout: &[GroupLayout], group_id: &str) -> Option<Self> {
        if layout.len() <= 1 {
            return Some(Self { families: None });
        }
        let group = layout.iter().find(|g| g.id == group_id)?;
        let says = group.models.is_some() || words(&group.label).any(|w| w.starts_with("model"));
        says.then(|| Self {
            families: Some(
                words(&group.label)
                    .chain(group.models.as_deref().into_iter().flat_map(words))
                    .collect(),
            ),
        })
    }

    /// Whether `model_id`'s usage draws from this group.
    #[must_use]
    pub fn takes(&self, model_id: &str) -> bool {
        let Some(families) = &self.families else {
            return true;
        };
        family(model_id).is_some_and(|family| families.contains(&family))
    }
}

/// The lowercase alphabetic words of `text`.
fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_ascii_alphabetic())
        .filter(|w| w.len() >= 2)
        .map(str::to_ascii_lowercase)
}

/// The leading word of a model id (`claude-opus-5-5` → `claude`).
fn family(model_id: &str) -> Option<String> {
    words(model_id.rsplit('/').next().unwrap_or(model_id)).next()
}

/// Confidence in the spans used for the estimate. Mixed pricing yields a conservative
/// estimate at most, even when the observed drop is large.
#[must_use]
pub fn confidence_of(observed_fraction: f64, observed: Spend) -> EstimateConfidence {
    if observed.cost_usd <= 0.0 && observed.unpriced_calls > 0 {
        EstimateConfidence::Unpriced
    } else if observed.cost_usd <= 0.0 || observed_fraction < MIN_OBSERVED_FRACTION {
        EstimateConfidence::None
    } else if observed.unpriced_calls > 0 || observed_fraction < 0.10 {
        EstimateConfidence::Low
    } else if observed_fraction < 0.30 {
        EstimateConfidence::Medium
    } else {
        EstimateConfidence::High
    }
}

/// Totals over matching spans. Differences are summed in millionths so the 3 %, 10 %
/// and 30 % thresholds do not depend on how a window was sampled.
#[derive(Default)]
struct Observed {
    drop_ppm: u64,
    cost_usd: f64,
    intervals: u32,
    windows: u32,
    mixed_intervals: u32,
}

impl Observed {
    fn fraction(&self) -> f64 {
        self.drop_ppm as f64 / 1_000_000.0
    }

    fn sufficient(&self) -> bool {
        self.fraction() >= MIN_OBSERVED_FRACTION
    }
}

/// Spans that contain spend but no net drop (for example while the provider rounds
/// its readings) only contribute if part of the same priced run as a drop.
#[derive(Default)]
struct Evidence {
    observed: Observed,
    pending: Observed,
    counted_window: bool,
}

impl Evidence {
    fn add(&mut self, drop_ppm: u32, spend: Spend) {
        self.pending.drop_ppm += u64::from(drop_ppm);
        self.pending.cost_usd += spend.cost_usd;
        self.pending.intervals += 1;
        self.pending.mixed_intervals += u32::from(spend.unpriced_calls > 0);
    }

    fn finish_run(&mut self) {
        let run = std::mem::take(&mut self.pending);
        if run.drop_ppm == 0 {
            return;
        }
        self.observed.drop_ppm += run.drop_ppm;
        self.observed.cost_usd += run.cost_usd;
        self.observed.intervals += run.intervals;
        self.observed.mixed_intervals += run.mixed_intervals;
        self.observed.windows += u32::from(!self.counted_window);
        self.counted_window = true;
    }
}

/// Normalize small rebounds before filtering spans by price. Walking backwards, only
/// count a drop that survives all later readings in the same uninterrupted window.
/// Cap the running maximum at the first reading so an initial rise adds nothing.
/// The drops then sum to exactly the net change even across gaps in pricing.
fn spans(track: &Track, from: u64) -> impl Iterator<Item = (Sample, Sample, Option<u32>)> {
    let first = track.samples.partition_point(|s| s.at < from);
    let samples = track.samples.range(first..).copied();
    let mut pairs = samples.clone().zip(samples.skip(1)).rev();
    let window_ms = track.window_ms();
    let counts = move |(start, end): &(Sample, Sample)| {
        start.continues_into(*end, window_ms) && start.state.counts_into(end.state)
    };
    let mut initial = None;
    let mut remaining = 0;
    std::iter::from_fn(move || {
        let (start, end) = pairs.next()?;
        if !counts(&(start, end)) {
            initial = None;
            return Some((start, end, None));
        }
        // One look-ahead per uninterrupted run, linear overall. No sample buffer.
        let ceiling = *initial.get_or_insert_with(|| {
            remaining = end.remaining_ppm;
            pairs
                .clone()
                .take_while(counts)
                .last()
                .map_or(start, |(s, _)| s)
                .remaining_ppm
        });
        let drop = start.remaining_ppm.min(ceiling).saturating_sub(remaining);
        remaining += drop;
        Some((start, end, Some(drop)))
    })
}

/// Match each sampled change with the cost of the same time span. A gap in coverage
/// must not reduce the estimate or count towards its confidence.
fn observations(track: &Track, from: u64, spend: &impl Fn(u64, u64) -> Spend) -> (Observed, u64) {
    let mut unpriced_calls = 0_u64;
    let mut counted_from = u64::MAX;
    let mut complete = Evidence::default();
    let mut combined = Evidence::default();

    for (start, end, drop) in spans(track, from) {
        let Some(drop) = drop else {
            complete.finish_run();
            combined.finish_run();
            if !start.continues_into(end, track.window_ms()) {
                complete.counted_window = false;
                combined.counted_window = false;
            }
            continue;
        };
        let span = spend(start.at, end.at);
        // Calls are whole bucket counts. Only add buckets earlier than those already
        // seen in the reverse pass, including when a bucket straddles a pause or reset.
        if span.unpriced_calls > 0 && start.at < counted_from {
            let calls = if end.at <= counted_from {
                span.unpriced_calls
            } else {
                spend(start.at, counted_from).unpriced_calls
            };
            unpriced_calls = unpriced_calls.saturating_add(calls);
            counted_from = start.at - start.at % HISTORY_BUCKET_MS;
        }
        if span.cost_usd > 0.0 && span.unpriced_calls == 0 {
            complete.add(drop, span);
        } else {
            complete.finish_run();
        }
        if span.cost_usd > 0.0 {
            combined.add(drop, span);
        } else {
            combined.finish_run();
        }
    }
    complete.finish_run();
    combined.finish_run();
    let observed = if complete.observed.sufficient() {
        complete.observed
    } else {
        combined.observed
    };
    (observed, unpriced_calls)
}

/// Respect explicit lookbacks. By default prefer a recent, fully priced estimate.
pub(crate) fn meter(
    track: &Track,
    now_ms: u64,
    requested_ms: Option<u64>,
    spend: &impl Fn(u64, u64) -> Spend,
) -> Option<QuotaMeterEstimate> {
    let latest = *track.samples.back()?;
    let mut lookback_ms = requested_ms.unwrap_or(DEFAULT_LOOKBACK_MS);
    let from = now_ms.saturating_sub(lookback_ms);
    let (mut observed, mut unpriced_calls) = observations(track, from, spend);
    if requested_ms.is_none()
        && (!observed.sufficient() || observed.mixed_intervals > 0)
        && track.samples.front().is_some_and(|s| s.at < from)
    {
        // Only widen the range if doing so restores an estimate or removes its
        // reliance on partial prices. Never trade recent mixed data for older mixed data.
        let (older, calls) = observations(track, now_ms.saturating_sub(RETENTION_MS), spend);
        if older.sufficient() && (!observed.sufficient() || older.mixed_intervals == 0) {
            observed = older;
            unpriced_calls = calls;
            lookback_ms = RETENTION_MS;
        }
    }
    let fraction = observed.fraction();
    // Excluded calls remain visible but cannot lower confidence in fully priced spans.
    let fully_priced = observed.mixed_intervals == 0 && observed.cost_usd > 0.0;
    let confidence = confidence_of(
        fraction,
        Spend {
            cost_usd: observed.cost_usd,
            unpriced_calls: if fully_priced { 0 } else { unpriced_calls },
        },
    );
    let window_usd = match confidence {
        EstimateConfidence::None | EstimateConfidence::Unpriced | EstimateConfidence::Unknown => {
            None
        }
        EstimateConfidence::Low | EstimateConfidence::Medium | EstimateConfidence::High => {
            Some(observed.cost_usd / fraction)
        }
    };
    let remaining = latest.remaining();
    let resets_at = (latest.resets_at > 0).then_some(latest.resets_at);
    // Once the sampled window has reset, nothing here says when the current one began.
    let window_start = resets_at
        .filter(|reset| *reset > now_ms)
        .zip(track.window_ms())
        .and_then(|(reset, window)| reset.checked_sub(window))
        .filter(|start| *start < now_ms);
    let last_hour = spend(now_ms.saturating_sub(HOUR_MS), now_ms);
    Some(QuotaMeterEstimate {
        label: track.label.clone(),
        window_mins: track.window_mins,
        remaining: RemainingFraction::saturating(remaining),
        resets_at_unix_ms: resets_at,
        sampled_at_unix_ms: latest.at,
        lookback_ms,
        window_usd,
        remaining_usd: window_usd.map(|w| w * remaining),
        used_usd: window_usd.map(|w| w * (1.0 - remaining)),
        observed_fraction: fraction,
        observed_usd: observed.cost_usd,
        intervals: observed.intervals,
        windows: observed.windows,
        mixed_intervals: observed.mixed_intervals,
        confidence,
        unpriced_calls,
        window_start_unix_ms: window_start,
        window_spend_usd: window_start.map(|start| spend(start, now_ms).cost_usd),
        last_hour_usd: last_hour.cost_usd,
        last_hour_unpriced_calls: last_hour.unpriced_calls,
        ..QuotaMeterEstimate::default()
    })
}
