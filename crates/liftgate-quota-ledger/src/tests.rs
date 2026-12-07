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
        usd: (to.saturating_sub(from) / MIN) as f64,
        unpriced_calls: 0,
    }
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
    let now = T0 + 60 * MIN;
    let estimate = ledger
        .estimate("codex", now, DEFAULT_LOOKBACK_MS, per_minute)
        .and_then(|e| e.meters.into_iter().next());
    let Some(estimate) = estimate else {
        panic!("the meter was sampled");
    };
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
    let Some(estimate) = ledger
        .estimate("codex", first + 31 * MIN, DEFAULT_LOOKBACK_MS, per_minute)
        .and_then(|e| e.meters.into_iter().next())
    else {
        panic!("the meter was sampled");
    };
    // Two spans of 30 minutes each used 0.1: $60 over 0.2.
    assert_eq!(estimate.intervals, 2);
    assert_eq!(estimate.windows, 2);
    assert!((estimate.observed_usd - 60.0).abs() < 1e-9);
    assert!((estimate.window_usd.unwrap_or_default() - 300.0).abs() < 1e-6);

    // A sliver of a window says nothing yet.
    let mut ledger = QuotaLedger::default();
    ledger.record("codex", &five_hour(1.0, first), T0);
    ledger.record("codex", &five_hour(0.99, first), T0 + 10 * MIN);
    let Some(estimate) = ledger
        .estimate("codex", T0 + 10 * MIN, DEFAULT_LOOKBACK_MS, per_minute)
        .and_then(|e| e.meters.into_iter().next())
    else {
        panic!("the meter was sampled");
    };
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
        usd: if to > from && from <= T0 {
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
    assert!(fs::write(&prepared.path, prepared.bytes()).is_ok());

    let mut restored = QuotaLedger::load(Some(path.clone()), T0 + HOUR);
    let estimate = restored
        .estimate("codex", T0 + HOUR, DEFAULT_LOOKBACK_MS, per_minute)
        .and_then(|e| e.meters.into_iter().next());
    assert!(
        estimate
            .and_then(|e| e.window_usd)
            .is_some_and(|w| (w - 300.0).abs() < 1e-6)
    );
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
