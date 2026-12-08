use std::fs;

use liftgate_types::quota::{
    EstimateConfidence, MeterStatus, QuotaGroup, QuotaMeter, QuotaSnapshot, RemainingFraction,
};

use super::*;

const MIN: u64 = 60 * 1000;
const HOUR: u64 = 60 * MIN;
const T0: u64 = 1_800_000_000_000;

fn meter(id: &str, window_mins: u32, remaining: f64, resets_at: u64) -> QuotaMeter {
    QuotaMeter {
        id: id.to_owned(),
        label: None,
        window_mins: Some(window_mins),
        remaining: RemainingFraction::new(remaining).ok(),
        resets_at_unix_ms: Some(resets_at),
        status: if remaining > 0.0 {
            MeterStatus::Active
        } else {
            MeterStatus::Exhausted
        },
        note: None,
    }
}

fn snapshot(groups: Vec<(&str, Option<&str>, Vec<QuotaMeter>)>) -> QuotaSnapshot {
    QuotaSnapshot {
        groups: groups
            .into_iter()
            .map(|(id, models, meters)| QuotaGroup {
                id: id.to_owned(),
                label: id.to_owned(),
                models: models.map(str::to_owned),
                meters,
            })
            .collect(),
        ..QuotaSnapshot::default()
    }
}

fn five_hour(remaining: f64, resets_at: u64) -> QuotaSnapshot {
    snapshot(vec![(
        "codex",
        None,
        vec![meter("primary", 300, remaining, resets_at)],
    )])
}

/// $1 per minute of usage, spread evenly.
fn per_minute(from: u64, to: u64, _: &GroupModels) -> Spend {
    Spend {
        cost_usd: (to.saturating_sub(from) / MIN) as f64,
        unpriced_calls: 0,
    }
}

/// The estimate of `instance`'s first meter at `now`, at $1 per minute.
fn first_meter(
    ledger: &QuotaLedger,
    instance: &str,
    now: u64,
) -> liftgate_types::quota::QuotaMeterEstimate {
    let Some(estimate) = ledger
        .estimate(instance, now, DEFAULT_LOOKBACK_MS, per_minute)
        .and_then(|e| e.meters.into_iter().next())
    else {
        panic!("the meter was sampled");
    };
    estimate
}

#[test]
fn samples_skip_repeats_and_answers_read_too_soon() {
    let mut ledger = QuotaLedger::default();
    let reset = T0 + 5 * HOUR;
    assert!(ledger.record("codex", &five_hour(1.0, reset), T0));
    // The same answer seen again, or an older one, adds nothing.
    assert!(!ledger.record("codex", &five_hour(1.0, reset), T0));
    assert!(!ledger.record("codex", &five_hour(1.0, reset), T0 - MIN));
    // Within the minimum spacing of the same window: nothing new to learn.
    assert!(!ledger.record("codex", &five_hour(0.99, reset), T0 + MIN));
    assert!(ledger.record("codex", &five_hour(0.98, reset), T0 + 5 * MIN));
    // A new window is always kept, however soon.
    assert!(ledger.record("codex", &five_hour(1.0, reset + 5 * HOUR), T0 + 6 * MIN));
}

#[test]
fn the_window_is_what_was_spent_divided_by_the_share_used() {
    let mut ledger = QuotaLedger::default();
    let reset = T0 + 5 * HOUR;
    // 60 minutes ($60) used a fifth of the window: a window is worth $300.
    for (minutes, remaining) in [(0, 1.0), (20, 0.94), (40, 0.87), (60, 0.8)] {
        ledger.record("codex", &five_hour(remaining, reset), T0 + minutes * MIN);
    }
    let estimate = first_meter(&ledger, "codex", T0 + 60 * MIN);
    assert_eq!(estimate.intervals, 3);
    assert_eq!(estimate.windows, 1);
    assert!((estimate.observed_fraction - 0.2).abs() < 1e-9);
    assert!((estimate.observed_usd - 60.0).abs() < 1e-9);
    assert_eq!(estimate.confidence, EstimateConfidence::Medium);
    let window = estimate.window_usd.unwrap_or_default();
    assert!((window - 300.0).abs() < 1e-6, "{window}");
    assert!((estimate.remaining_usd.unwrap_or_default() - 240.0).abs() < 1e-6);
    assert!((estimate.used_usd.unwrap_or_default() - 60.0).abs() < 1e-6);
    // The window began 5 h before its reset, so everything since T0 counts in it.
    assert_eq!(estimate.window_start_unix_ms, Some(T0));
    assert!((estimate.window_spend_usd.unwrap_or_default() - 60.0).abs() < 1e-9);
    assert!((estimate.last_hour_usd - 60.0).abs() < 1e-9);
    // Once that window has reset, nothing says when the current one began.
    let later = first_meter(&ledger, "codex", reset + MIN);
    assert_eq!(later.window_start_unix_ms, None);
    assert_eq!(later.window_spend_usd, None);
}

#[test]
fn usage_on_unpriced_models_withholds_the_estimate() {
    let mut ledger = QuotaLedger::default();
    let reset = T0 + 5 * HOUR;
    // The window fell from 80 % to 45 % while $7 of priced usage went through.
    ledger.record("codex", &five_hour(0.8, reset), T0);
    ledger.record("codex", &five_hour(0.45, reset), T0 + HOUR);
    let estimate = |unpriced_calls: u64| {
        let spend = |_: u64, _: u64, _: &GroupModels| Spend {
            cost_usd: 7.0,
            unpriced_calls,
        };
        let Some(meter) = ledger
            .estimate("codex", T0 + HOUR, DEFAULT_LOOKBACK_MS, spend)
            .and_then(|e| e.meters.into_iter().next())
        else {
            panic!("the meter was sampled");
        };
        meter
    };

    // Every call priced: $7 for 35 % of a window makes a window worth $20.
    let priced = estimate(0);
    assert_eq!(priced.confidence, EstimateConfidence::High);
    assert_eq!(priced.unpriced_calls, 0);
    assert!((priced.window_usd.unwrap_or_default() - 20.0).abs() < 1e-6);
    assert!((priced.remaining_usd.unwrap_or_default() - 9.0).abs() < 1e-6);

    // One call on a model without a price: the meter fell for it too, but its cost is not in
    // the $7, so $20 would be too small. Pricing is incomplete, and there is no estimate.
    let partly = estimate(1);
    assert_eq!(partly.confidence, EstimateConfidence::Unpriced);
    assert_eq!(partly.unpriced_calls, 1);
    assert_eq!(partly.window_usd, None);
    assert_eq!(partly.remaining_usd, None);
    assert_eq!(partly.used_usd, None);
    // What was observed is still reported.
    assert!((partly.observed_fraction - 0.35).abs() < 1e-9);
    assert!((partly.observed_usd - 7.0).abs() < 1e-9);
}

#[test]
fn rounding_up_and_down_between_samples_adds_no_share() {
    let mut ledger = QuotaLedger::default();
    let reset = T0 + 5 * HOUR;
    // The meter wobbles by 0.4 % around a fall from 1.0 to 0.8.
    for (minutes, remaining) in [(0, 1.0), (15, 0.9), (30, 0.904), (45, 0.9), (60, 0.8)] {
        ledger.record("codex", &five_hour(remaining, reset), T0 + minutes * MIN);
    }
    let estimate = first_meter(&ledger, "codex", T0 + 60 * MIN);
    assert_eq!(estimate.intervals, 4);
    assert!((estimate.observed_fraction - 0.2).abs() < 1e-9);
    assert!((estimate.window_usd.unwrap_or_default() - 300.0).abs() < 1e-6);
}

#[test]
fn a_meter_that_stands_still_while_usage_goes_elsewhere_does_not_count() {
    let reset = T0 + 5 * HOUR;
    let week = T0 + 100 * HOUR;
    let answer = |five: f64, weekly: f64, blocked: bool| QuotaSnapshot {
        blocked,
        ..snapshot(vec![(
            "codex",
            None,
            vec![
                meter("primary", 300, five, reset),
                meter("secondary", 10_080, weekly, week),
            ],
        )])
    };
    // The week is used up after half an hour: the next hour runs on credits, and the 5-hour
    // meter stands still at 0.9 while $60 more is spent.
    let mut ledger = QuotaLedger::default();
    ledger.record("codex", &answer(1.0, 0.1, false), T0);
    ledger.record("codex", &answer(0.9, 0.0, false), T0 + 30 * MIN);
    ledger.record("codex", &answer(0.9, 0.0, false), T0 + 90 * MIN);
    let estimate = first_meter(&ledger, "codex", T0 + 90 * MIN);
    assert_eq!(estimate.intervals, 0);
    assert_eq!(estimate.window_usd, None);

    // The same while the provider says plan usage is blocked.
    let mut ledger = QuotaLedger::default();
    ledger.record("codex", &answer(1.0, 1.0, false), T0);
    ledger.record("codex", &answer(0.9, 0.98, false), T0 + 30 * MIN);
    ledger.record("codex", &answer(0.9, 0.98, true), T0 + 60 * MIN);
    ledger.record("codex", &answer(0.9, 0.98, true), T0 + 120 * MIN);
    let estimate = first_meter(&ledger, "codex", T0 + 120 * MIN);
    assert_eq!(estimate.intervals, 1);
    assert!((estimate.observed_usd - 30.0).abs() < 1e-9);
    assert!((estimate.window_usd.unwrap_or_default() - 300.0).abs() < 1e-6);
}

#[test]
fn without_a_reset_time_a_gap_as_long_as_the_window_is_not_one_window() {
    let no_reset = |remaining: f64| {
        let mut meter = meter("primary", 300, remaining, 0);
        meter.resets_at_unix_ms = None;
        snapshot(vec![("codex", None, vec![meter])])
    };
    let mut ledger = QuotaLedger::default();
    ledger.record("codex", &no_reset(1.0), T0);
    ledger.record("codex", &no_reset(0.9), T0 + 30 * MIN);
    // Six hours later the share is lower still, but a reset may lie in between.
    ledger.record("codex", &no_reset(0.5), T0 + 6 * HOUR + 30 * MIN);
    let estimate = first_meter(&ledger, "codex", T0 + 7 * HOUR);
    assert_eq!(estimate.intervals, 1);
    assert!((estimate.observed_fraction - 0.1).abs() < 1e-9);
}

#[test]
fn resets_exhausted_starts_and_short_observations_do_not_count() {
    let mut ledger = QuotaLedger::default();
    let first = T0 + 5 * HOUR;
    let second = first + 5 * HOUR;
    // First window: 0.10 used over 30 min, then exhausted, then spending on (blocked) time.
    ledger.record("codex", &five_hour(0.1, first), T0);
    ledger.record("codex", &five_hour(0.0, first), T0 + 30 * MIN);
    ledger.record("codex", &five_hour(0.0, first), T0 + 90 * MIN);
    // After the reset the share comes back: the span across it is not a window's usage.
    ledger.record("codex", &five_hour(1.0, second), first + MIN);
    ledger.record("codex", &five_hour(0.9, second), first + 31 * MIN);
    let estimate = first_meter(&ledger, "codex", first + 31 * MIN);
    // Two spans of 30 minutes each used 0.1: $60 over 0.2.
    assert_eq!(estimate.intervals, 2);
    assert_eq!(estimate.windows, 2);
    assert!((estimate.observed_usd - 60.0).abs() < 1e-9);
    assert!((estimate.window_usd.unwrap_or_default() - 300.0).abs() < 1e-6);

    // A sliver of a window says nothing yet.
    let mut ledger = QuotaLedger::default();
    ledger.record("codex", &five_hour(1.0, first), T0);
    ledger.record("codex", &five_hour(0.99, first), T0 + 10 * MIN);
    let estimate = first_meter(&ledger, "codex", T0 + 10 * MIN);
    assert_eq!(estimate.confidence, EstimateConfidence::None);
    assert_eq!(estimate.window_usd, None);
    assert!((estimate.observed_usd - 10.0).abs() < 1e-9);
}

#[test]
fn several_groups_split_usage_by_model_family() {
    let mut ledger = QuotaLedger::default();
    let reset = T0 + 5 * HOUR;
    let answer = |gemini: f64, others: f64| {
        snapshot(vec![
            (
                "Gemini Models",
                Some("Gemini 4 Neon, Orchestrator (Carbon)"),
                vec![meter("gemini-5h", 300, gemini, reset)],
            ),
            (
                "Claude and GPT models",
                None,
                vec![meter("3p-5h", 300, others, reset)],
            ),
        ])
    };
    ledger.record("agy", &answer(1.0, 1.0), T0);
    ledger.record("agy", &answer(0.5, 0.9), T0 + HOUR);
    // $10 of Gemini and $5 of Claude (and $7 of a family no group names) over the hour.
    let usage = [
        ("gemini-4-carbon-high", 10.0),
        ("claude-opus-5-5-high", 5.0),
        ("o4-mini", 7.0),
    ];
    let spend = |from: u64, to: u64, models: &GroupModels| Spend {
        cost_usd: if to > from && from <= T0 {
            usage
                .iter()
                .filter(|(model, _)| models.takes(model))
                .map(|(_, usd)| usd)
                .sum()
        } else {
            0.0
        },
        unpriced_calls: 0,
    };
    let Some(instance) = ledger.estimate("agy", T0 + HOUR, DEFAULT_LOOKBACK_MS, spend) else {
        panic!("the instance was sampled");
    };
    let windows: Vec<(String, Option<f64>)> = instance
        .meters
        .iter()
        .map(|m| (m.meter_id.clone(), m.window_usd))
        .collect();
    assert_eq!(windows.len(), 2);
    assert_eq!(windows[0].0, "gemini-5h");
    assert!((windows[0].1.unwrap_or_default() - 20.0).abs() < 1e-6);
    assert_eq!(windows[1].0, "3p-5h");
    assert!((windows[1].1.unwrap_or_default() - 50.0).abs() < 1e-6);

    // Codex's limits by id do not say which models draw from them: with several, the share of
    // the instance's usage each one took is unknown, so none gets an estimate.
    let limits = |main: f64, spark: f64| {
        snapshot(vec![
            ("codex", None, vec![meter("primary", 300, main, reset)]),
            (
                "GPT-5.3-Codex-Spark",
                None,
                vec![meter("primary", 300, spark, reset)],
            ),
        ])
    };
    let mut ledger = QuotaLedger::default();
    ledger.record("codex", &limits(1.0, 1.0), T0);
    ledger.record("codex", &limits(0.5, 0.9), T0 + HOUR);
    let estimates = ledger.estimate("codex", T0 + HOUR, DEFAULT_LOOKBACK_MS, per_minute);
    assert!(estimates.is_some_and(|e| e.meters.is_empty()));
}

#[test]
fn an_answer_without_a_share_left_keeps_nothing() {
    let mut unread = meter("primary", 300, 1.0, T0 + 5 * HOUR);
    unread.remaining = None;
    let answer = snapshot(vec![("grok", None, vec![unread])]);
    let mut ledger = QuotaLedger::default();
    // Nothing to sample: no layout either, so the next identical answer changes nothing too.
    assert!(!ledger.record("grok", &answer, T0));
    assert!(!ledger.record("grok", &answer, T0 + 10 * MIN));
    assert!(
        ledger
            .estimate("grok", T0 + 10 * MIN, DEFAULT_LOOKBACK_MS, per_minute)
            .is_none()
    );
}

#[test]
fn samples_survive_a_restart_and_removed_instances_are_forgotten() {
    let dir = std::env::temp_dir().join(format!(
        "liftgate-quota-ledger-{}-{}",
        std::process::id(),
        T0
    ));
    let _ = fs::create_dir_all(&dir);
    let path = dir.join("quota-samples.json");
    let reset = T0 + 5 * HOUR;
    let mut ledger = QuotaLedger::load(Some(path.clone()), T0);
    ledger.record("codex", &five_hour(1.0, reset), T0);
    ledger.record("codex", &five_hour(0.8, reset), T0 + HOUR);
    ledger.record("grok", &five_hour(0.5, reset), T0);
    let Some(prepared) = ledger.prepare_persist() else {
        panic!("a ledger with a path persists");
    };
    let Ok(bytes) = prepared.to_bytes() else {
        panic!("samples serialize");
    };
    assert!(fs::write(&prepared.path, bytes).is_ok());

    let mut restored = QuotaLedger::load(Some(path.clone()), T0 + HOUR);
    let estimate = first_meter(&restored, "codex", T0 + HOUR);
    assert!((estimate.window_usd.unwrap_or_default() - 300.0).abs() < 1e-6);
    // Read back by a clock two hours behind, the later sample is from the future: dropped, so
    // it cannot keep new samples out.
    let mut behind = QuotaLedger::load(Some(path.clone()), T0 - HOUR);
    assert_eq!(first_meter(&behind, "codex", T0).intervals, 0);
    assert!(behind.record("codex", &five_hour(0.9, reset), T0 + 10 * MIN));
    assert!(restored.retain_instances(|id| id == "codex"));
    assert!(
        restored
            .estimate("grok", T0 + HOUR, DEFAULT_LOOKBACK_MS, per_minute)
            .is_none()
    );

    // Past the retention, nothing is left.
    let expired = QuotaLedger::load(Some(path), T0 + HOUR + RETENTION_MS + MIN);
    assert!(
        expired
            .estimate("codex", T0, DEFAULT_LOOKBACK_MS, per_minute)
            .is_none()
    );
    let _ = fs::remove_file(dir.join("quota-samples.json"));
    let _ = fs::remove_dir(&dir);
}

#[test]
fn malformed_samples_are_dropped_on_load() {
    let raw = r#"{"version":1,"layouts":{"codex":[{"id":"codex","label":"Codex","meters":["primary"]}]},
        "tracks":[{"instance":"codex","group":"codex","meter":"primary","window_mins":300,
        "samples":[[1,2000000,0,0],[2,500000],[3,500000,0,9],[4,400000,0,0]]}]}"#;
    let Ok(persisted) = serde_json::from_str::<PersistedLedger>(raw) else {
        panic!("the file shape parses");
    };
    let kept: Vec<u64> = persisted.tracks[0]
        .samples
        .iter()
        .filter_map(|s| s.0.map(|s| s.at))
        .collect();
    assert_eq!(kept, vec![4]);
}
