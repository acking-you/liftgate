//! The window estimate of one meter, and which models draw from a quota group.

use std::collections::BTreeSet;

use liftgate_types::pricing::Spend;
use liftgate_types::quota::{EstimateConfidence, QuotaMeterEstimate, RemainingFraction};

use crate::{GroupLayout, Sample, Track};

/// A rise in the share left smaller than this (0.5 %) is rounding, not a refill.
pub(crate) const REFILL_TOLERANCE_PPM: u32 = 5_000;
/// A sample read this long after the reset time its predecessor announced still counts as the
/// same window (providers round reset times).
pub(crate) const RESET_TOLERANCE_MS: u64 = 10 * 60 * 1000;
/// Below this share of a window observed, the ratio is mostly rounding: no estimate.
pub(crate) const MIN_OBSERVED_FRACTION: f64 = 0.03;
const HOUR_MS: u64 = 60 * 60 * 1000;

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

/// Whether the share of a window observed (`observed_fraction`) and what the usage over the
/// same spans cost (`observed`) make an estimate, and how far it can be trusted.
///
/// Calls on unpriced models make none: the meter fell for them too, but their cost is not in
/// `observed`, so the window would read too small however much of it was seen.
#[must_use]
pub fn confidence_of(observed_fraction: f64, observed: Spend) -> EstimateConfidence {
    if observed.unpriced_calls > 0 {
        EstimateConfidence::Unpriced
    } else if observed.cost_usd <= 0.0 || observed_fraction < MIN_OBSERVED_FRACTION {
        EstimateConfidence::None
    } else if observed_fraction < 0.10 {
        EstimateConfidence::Low
    } else if observed_fraction < 0.30 {
        EstimateConfidence::Medium
    } else {
        EstimateConfidence::High
    }
}

/// Consecutive samples of one window between which the meter counted usage.
struct Run {
    from: u64,
    to: u64,
    start_ppm: u32,
    end_ppm: u32,
}

/// The estimate of one meter from its samples within `lookback_ms` before `now_ms`; `None`
/// without samples.
///
/// A span between consecutive samples counts when both read the same window
/// ([`Sample::continues_into`]) and the meter counted usage over it
/// ([`crate::SampleState::counts_into`]). Spans that follow each other form a run: the share
/// used is how far the meter fell from the run's start to its end (so rounding up and down in
/// between adds nothing), and the ledger is read once per run.
pub(crate) fn meter(
    track: &Track,
    now_ms: u64,
    lookback_ms: u64,
    spend: impl Fn(u64, u64) -> Spend,
) -> Option<QuotaMeterEstimate> {
    let latest = *track.samples.back()?;
    let from = now_ms.saturating_sub(lookback_ms);
    let first = track.samples.partition_point(|s| s.at < from);
    let window_ms = track.window_ms();

    let mut runs: Vec<Run> = Vec::new();
    let mut intervals = 0u32;
    let mut windows = 0u32;
    let mut window_counted = false;
    let mut prev: Option<Sample> = None;
    for &sample in track.samples.range(first..) {
        if let Some(start) = prev {
            if !start.continues_into(sample, window_ms) {
                window_counted = false;
            } else if start.state.counts_into(sample.state) {
                intervals = intervals.saturating_add(1);
                match runs.last_mut() {
                    Some(run) if run.to == start.at => {
                        run.to = sample.at;
                        run.end_ppm = sample.remaining_ppm;
                    }
                    _ => runs.push(Run {
                        from: start.at,
                        to: sample.at,
                        start_ppm: start.remaining_ppm,
                        end_ppm: sample.remaining_ppm,
                    }),
                }
                if !window_counted {
                    windows = windows.saturating_add(1);
                    window_counted = true;
                }
            }
        }
        prev = Some(sample);
    }

    let mut fraction = 0.0;
    let mut observed = Spend::default();
    for run in runs {
        fraction += f64::from(run.start_ppm.saturating_sub(run.end_ppm)) / 1_000_000.0;
        let span = spend(run.from, run.to);
        observed.cost_usd += span.cost_usd;
        observed.unpriced_calls = observed.unpriced_calls.saturating_add(span.unpriced_calls);
    }
    let confidence = confidence_of(fraction, observed);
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
        .zip(window_ms)
        .and_then(|(reset, window)| reset.checked_sub(window))
        .filter(|start| *start < now_ms);
    Some(QuotaMeterEstimate {
        label: track.label.clone(),
        window_mins: track.window_mins,
        remaining: RemainingFraction::saturating(remaining),
        resets_at_unix_ms: resets_at,
        sampled_at_unix_ms: latest.at,
        window_usd,
        remaining_usd: window_usd.map(|w| w * remaining),
        used_usd: window_usd.map(|w| w * (1.0 - remaining)),
        observed_fraction: fraction,
        observed_usd: observed.cost_usd,
        intervals,
        windows,
        confidence,
        unpriced_calls: observed.unpriced_calls,
        window_start_unix_ms: window_start,
        window_spend_usd: window_start.map(|start| spend(start, now_ms).cost_usd),
        last_hour_usd: spend(now_ms.saturating_sub(HOUR_MS), now_ms).cost_usd,
        ..QuotaMeterEstimate::default()
    })
}
