//! The window estimate of one meter, and which models draw from a quota group.

use std::collections::BTreeSet;

use liftgate_types::quota::{EstimateConfidence, QuotaMeterEstimate};

use crate::{GroupLayout, Sample, SampleState, Track};

/// A rise in the share left smaller than this (0.5 %) is rounding, not a refill.
pub(crate) const REFILL_TOLERANCE_PPM: u32 = 5_000;
/// A sample read this long after the reset time its predecessor announced still counts as the
/// same window (providers round reset times).
pub(crate) const RESET_TOLERANCE_MS: u64 = 10 * 60 * 1000;
/// Below this share of a window observed, the ratio is mostly rounding: no estimate.
pub(crate) const MIN_OBSERVED_FRACTION: f64 = 0.03;
const HOUR_MS: u64 = 60 * 60 * 1000;

/// What an instance's usage cost over a span, as the caller's usage ledger prices it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Spend {
    pub usd: f64,
    /// Calls on models without a price, which `usd` leaves out.
    pub unpriced_calls: u64,
}

/// Which models draw from one quota group of an instance.
///
/// An instance with one group spends all of its usage there. With several (Antigravity's
/// "Gemini Models" and "Claude and GPT models"), a model belongs to the group whose label or
/// model list names its family, the leading word of its id (`gemini`, `claude`, `gpt`); a model
/// whose family no group names counts toward none.
#[derive(Clone, Debug, Default)]
pub struct GroupModels {
    /// `None`: every model.
    families: Option<BTreeSet<String>>,
}

impl GroupModels {
    pub(crate) fn new(layout: &[GroupLayout], group_id: &str) -> Self {
        if layout.len() <= 1 {
            return Self { families: None };
        }
        let families = layout
            .iter()
            .find(|g| g.id == group_id)
            .map(|g| {
                words(&g.label)
                    .chain(g.models.as_deref().into_iter().flat_map(words))
                    .collect()
            })
            .unwrap_or_default();
        Self {
            families: Some(families),
        }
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

/// How much an estimate can be trusted, from the share of a window it observed.
#[must_use]
pub fn confidence_of(observed_fraction: f64, observed_usd: f64) -> EstimateConfidence {
    if observed_usd <= 0.0 || observed_fraction < MIN_OBSERVED_FRACTION {
        EstimateConfidence::None
    } else if observed_fraction < 0.10 {
        EstimateConfidence::Low
    } else if observed_fraction < 0.30 {
        EstimateConfidence::Medium
    } else {
        EstimateConfidence::High
    }
}

/// The estimate of one meter from its samples within `lookback_ms` before `now_ms`; `None`
/// without samples.
///
/// A span between consecutive samples counts when both read the same window
/// ([`Sample::continues_into`]), the meter applied at its start (an exhausted meter cannot
/// fall further, whatever is spent) and it was not paused at its end. Spans that follow each
/// other are priced as one, so the ledger is read once per run of them.
pub(crate) fn meter(
    track: &Track,
    now_ms: u64,
    lookback_ms: u64,
    spend: impl Fn(u64, u64) -> Spend,
) -> Option<QuotaMeterEstimate> {
    let latest = *track.samples.back()?;
    let from = now_ms.saturating_sub(lookback_ms);
    let first = track.samples.partition_point(|s| s.at < from);

    let mut fraction = 0.0;
    let mut intervals = 0u32;
    let mut windows = 0u32;
    let mut window_counted = false;
    let mut runs: Vec<(u64, u64)> = Vec::new();
    let mut prev: Option<Sample> = None;
    for &sample in track.samples.range(first..) {
        if let Some(start) = prev {
            let same_window = start.continues_into(sample);
            if !same_window {
                window_counted = false;
            } else if start.state == SampleState::Active && sample.state != SampleState::Paused {
                fraction += f64::from(start.remaining_ppm.saturating_sub(sample.remaining_ppm))
                    / 1_000_000.0;
                intervals = intervals.saturating_add(1);
                match runs.last_mut() {
                    Some(run) if run.1 == start.at => run.1 = sample.at,
                    _ => runs.push((start.at, sample.at)),
                }
                if !window_counted {
                    windows = windows.saturating_add(1);
                    window_counted = true;
                }
            }
        }
        prev = Some(sample);
    }

    let mut observed = Spend::default();
    for (start, end) in runs {
        let span = spend(start, end);
        observed.usd += span.usd;
        observed.unpriced_calls = observed.unpriced_calls.saturating_add(span.unpriced_calls);
    }
    let confidence = confidence_of(fraction, observed.usd);
    let window_usd = (confidence != EstimateConfidence::None).then(|| observed.usd / fraction);
    let remaining = latest.remaining();
    let resets_at = (latest.resets_at > 0).then_some(latest.resets_at);
    let window_start = resets_at
        .zip(track.window_mins)
        .and_then(|(reset, mins)| reset.checked_sub(u64::from(mins).saturating_mul(60_000)))
        .filter(|start| *start < now_ms);
    Some(QuotaMeterEstimate {
        label: track.label.clone(),
        window_mins: track.window_mins,
        remaining: Some(remaining),
        resets_at_unix_ms: resets_at,
        sampled_at_unix_ms: latest.at,
        window_usd,
        remaining_usd: window_usd.map(|w| w * remaining),
        used_usd: window_usd.map(|w| w * (1.0 - remaining)),
        observed_fraction: fraction,
        observed_usd: observed.usd,
        intervals,
        windows,
        confidence,
        unpriced_calls: observed.unpriced_calls,
        window_start_unix_ms: window_start,
        window_spend_usd: window_start.map(|start| spend(start, now_ms).usd),
        last_hour_usd: spend(now_ms.saturating_sub(HOUR_MS), now_ms).usd,
        ..QuotaMeterEstimate::default()
    })
}
