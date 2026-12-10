use std::fs;

use super::*;

const DEC_1_2026: u64 = 1_796_112_000_000;

fn tokens(input: u64, cached: u64, output: u64) -> UsageTokens {
    UsageTokens {
        input,
        cached_input: cached,
        cache_write: 0,
        output,
        thought: 0,
        credits_milli: 0,
    }
}

fn catalog(ids: &[&str]) -> Vec<AvailableModel> {
    ids.iter()
        .map(|id| AvailableModel {
            model_id: (*id).to_owned(),
            name: (*id).to_owned(),
        })
        .collect()
}

#[test]
fn usage_is_priced_per_period_and_custom_prices_replace_defaults() {
    let mut ledger = UsageLedger::load(None, 1_000);
    assert_eq!(ledger.since_unix_ms(), 1_000);
    // 1M uncached input + 1M output on Carbon, once before and once after the Dec 1 change.
    ledger.record(
        "gemini-4-carbon-high",
        false,
        tokens(1_000_000, 0, 1_000_000),
        DEC_1_2026 - 10,
    );
    ledger.record(
        "gemini-4-carbon-low",
        true,
        tokens(1_000_000, 0, 1_000_000),
        DEC_1_2026 + 10,
    );
    ledger.record(
        "gemini-4-carbon-high",
        false,
        tokens(1_000_000, 0, 1_000_000),
        DEC_1_2026 + 20,
    );
    ledger.record(
        "mystery-model-high",
        false,
        tokens(10, 0, 10),
        DEC_1_2026 + 30,
    );
    assert_eq!(ledger.rows().len(), 4, "model x period rows");

    let mut prices = PriceBook::load(None);
    let report = ledger.report(&prices, None);
    let high = report
        .models
        .iter()
        .find(|m| m.model_id == "gemini-4-carbon-high")
        .expect("high");
    assert_eq!(high.calls, 2);
    assert_eq!(high.pricing_key, "gemini-4-carbon");
    // $2 + $10 before the change, $4 + $20 after.
    assert!((high.cost_usd.unwrap_or_default() - 36.0).abs() < 1e-9);
    let low = report
        .models
        .iter()
        .find(|m| m.model_id == "gemini-4-carbon-low")
        .expect("low");
    assert_eq!(low.auxiliary_calls, 1);
    assert_eq!(report.summary.calls, 4);
    assert_eq!(report.summary.unpriced_calls, 1);
    assert_eq!(
        report.summary.cache_savings_usd, 0.0,
        "nothing was cached yet"
    );
    assert!((report.summary.cost_usd - 60.0).abs() < 1e-9);
    assert_eq!(
        report.models.first().map(|m| m.model_id.as_str()),
        Some("gemini-4-carbon-high")
    );
    assert_eq!(report.models.last().and_then(|m| m.cost_usd), None);

    // A custom price replaces both default periods and prices the unknown model.
    let flat = ModelPrice {
        input: 1.0,
        cached_input: 0.1,
        cache_write: 1.0,
        output: 1.0,
    };
    assert_eq!(
        prices.set("gemini-4-carbon", Some(flat)),
        PriceUpdate::Changed
    );
    assert_eq!(
        prices.set("gemini-4-carbon", Some(flat)),
        PriceUpdate::Unchanged
    );
    assert_eq!(
        prices.set("mystery-model", Some(ModelPrice::default())),
        PriceUpdate::Changed
    );
    let repriced = ledger.report(&prices, None);
    assert!((repriced.summary.cost_usd - 6.0).abs() < 1e-9);
    assert_eq!(repriced.summary.unpriced_calls, 0);
    assert!(repriced.summary.revision > report.summary.revision);
    assert_eq!(prices.set("mystery-model", None), PriceUpdate::Changed);
    assert_eq!(prices.set("mystery-model", None), PriceUpdate::Unchanged);
    assert_eq!(ledger.report(&prices, None).summary.unpriced_calls, 1);

    ledger.reset(5_000);
    assert!(ledger.rows().is_empty());
    assert_eq!(ledger.since_unix_ms(), 5_000);
}

#[test]
fn cache_savings_follow_the_price_of_each_period() {
    // 1M cached Carbon tokens on each side of the Dec 1 change: $1.90 then $3.80 saved.
    let mut ledger = UsageLedger::load(None, 1);
    ledger.record(
        "gemini-4-carbon-high",
        false,
        tokens(0, 1_000_000, 0),
        DEC_1_2026 - 10,
    );
    ledger.record(
        "gemini-4-carbon-high",
        false,
        tokens(0, 1_000_000, 0),
        DEC_1_2026 + 10,
    );
    let mut prices = PriceBook::load(None);
    let saved = ledger.report(&prices, None).summary.cache_savings_usd;
    assert!((saved - (1.90 + 3.80)).abs() < 1e-9, "{saved}");
    // A custom price applies to all history, savings included.
    let _ = prices.set(
        "gemini-4-carbon",
        Some(ModelPrice {
            input: 1.0,
            cached_input: 0.5,
            cache_write: 1.0,
            output: 1.0,
        }),
    );
    let saved = ledger.report(&prices, None).summary.cache_savings_usd;
    assert!((saved - 1.0).abs() < 1e-9, "{saved}");
}

#[test]
fn reconcile_corrects_the_models_latest_period() {
    let mut ledger = UsageLedger::load(None, 1);
    ledger.record("gemini-4-neon-high", false, tokens(500, 0, 50), 10);
    ledger.reconcile(
        "gemini-4-neon-high",
        ledger.epoch(),
        tokens(500, 0, 50),
        tokens(100, 400, 60),
        20,
    );
    let row = ledger.rows().first().expect("row");
    assert_eq!(row.tokens, tokens(100, 400, 60));
    ledger.reconcile(
        "unknown",
        ledger.epoch(),
        tokens(1, 1, 1),
        tokens(2, 2, 2),
        30,
    );
    assert_eq!(ledger.rows().len(), 1);
}

#[test]
fn corrections_from_before_a_reset_are_dropped() {
    let mut ledger = UsageLedger::load(None, 1);
    let cascade_epoch = ledger.epoch();
    ledger.record("gemini-4-neon-high", false, tokens(100, 0, 0), 10);
    ledger.reset(20);
    ledger.record("gemini-4-neon-high", false, tokens(50, 0, 0), 30);
    // The cascade that started before the reset unwinds with its authoritative total.
    ledger.reconcile(
        "gemini-4-neon-high",
        cascade_epoch,
        tokens(100, 0, 0),
        tokens(110, 0, 0),
        40,
    );
    let row = ledger.rows().first().expect("row");
    assert_eq!(row.tokens.input, 50, "post-reset usage untouched");
    assert_ne!(ledger.epoch(), cascade_epoch);
}

#[test]
fn reconcile_spanning_a_price_change_keeps_the_models_total_exact() {
    // A cascade recorded 100 input tokens before Carbon's price change and 10 after it,
    // but upstream billed 90 in total.
    let mut ledger = UsageLedger::load(None, 1);
    ledger.record(
        "gemini-4-carbon-high",
        false,
        tokens(100, 0, 5),
        DEC_1_2026 - 1,
    );
    ledger.record(
        "gemini-4-carbon-high",
        false,
        tokens(10, 0, 5),
        DEC_1_2026 + 1,
    );
    ledger.reconcile(
        "gemini-4-carbon-high",
        ledger.epoch(),
        tokens(110, 0, 10),
        tokens(90, 0, 12),
        DEC_1_2026 + 2,
    );
    let total = ledger
        .rows()
        .iter()
        .fold(UsageTokens::default(), |acc, row| {
            acc.saturating_add(row.tokens)
        });
    assert_eq!((total.input, total.output), (90, 12));
    let newer = ledger
        .rows()
        .iter()
        .find(|row| row.period_start_unix_ms == DEC_1_2026)
        .expect("post-change row");
    assert_eq!(newer.tokens.input, 0, "drained first");
    assert_eq!(newer.tokens.output, 7, "growth lands on the newest period");
}

#[test]
fn ledger_rows_are_bounded_and_ids_capped() {
    let mut ledger = UsageLedger::load(None, 1);
    for i in 0..(MAX_LEDGER_ROWS + 5) {
        let id = format!("model-{i}");
        ledger.record(
            &id,
            false,
            tokens(1, 0, 1),
            u64::try_from(i).unwrap_or(0) + 10,
        );
    }
    assert_eq!(ledger.rows().len(), MAX_LEDGER_ROWS);
    assert!(ledger.rows().iter().all(|row| row.model_id != "model-0"));
    let long = "é".repeat(400);
    ledger.record(&long, false, tokens(1, 0, 1), 99_999);
    assert!(
        ledger
            .rows()
            .iter()
            .all(|row| row.model_id.len() <= MAX_PRICING_KEY_BYTES)
    );
}

#[test]
fn pricing_report_lists_defaults_custom_and_seen_models() {
    let mut ledger = UsageLedger::load(None, 1);
    ledger.record("brand-new-model-low", false, tokens(1, 0, 1), 5);
    let mut prices = PriceBook::load(None);
    let _ = prices.set(
        "zeta-model",
        Some(ModelPrice {
            input: 1.0,
            cached_input: 0.5,
            cache_write: 1.0,
            output: 2.0,
        }),
    );
    let report = prices.report(
        &catalog(&[
            "gemini-4-carbon-high",
            "gemini-pro-orchestrator",
            "gemini-4-carbon-low",
        ]),
        &ledger,
        DEC_1_2026 - 1,
    );
    assert_eq!(report.currency, "USD");
    assert_eq!(report.defaults_as_of, DEFAULT_PRICING_AS_OF);
    let keys: Vec<&str> = report.entries.iter().map(|e| e.key.as_str()).collect();
    assert_eq!(keys.len(), DEFAULT_PRICING.len() + 2);
    assert_eq!(
        &keys[DEFAULT_PRICING.len()..],
        ["brand-new-model", "zeta-model"]
    );
    let carbon = report
        .entries
        .iter()
        .find(|e| e.key == "gemini-4-carbon")
        .expect("carbon");
    assert_eq!(
        carbon.model_ids,
        [
            "gemini-4-carbon-high",
            "gemini-4-carbon-low",
            "gemini-pro-orchestrator"
        ]
    );
    assert_eq!(carbon.default_price.map(|p| p.input), Some(2.0));
    assert_eq!(carbon.upcoming_defaults.len(), 1);
    let unknown = report
        .entries
        .iter()
        .find(|e| e.key == "brand-new-model")
        .expect("unknown");
    assert_eq!(unknown.model_ids, ["brand-new-model-low"]);
    assert!(unknown.default_price.is_none() && unknown.custom_price.is_none());
    let zeta = report
        .entries
        .iter()
        .find(|e| e.key == "zeta-model")
        .expect("zeta");
    assert_eq!(zeta.custom_price.map(|p| p.output), Some(2.0));
}

#[test]
fn price_book_round_trips_and_skips_invalid_entries() {
    let dir = std::env::temp_dir().join(format!("liftgate-pricing-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&dir).unwrap_or_else(|err| panic!("mkdir: {err}"));
    let path = dir.join("model-pricing.json");
    let mut prices = PriceBook::load(Some(path.clone()));
    let _ = prices.set(
        "gpt-oss-120b",
        Some(ModelPrice {
            input: 0.1,
            cached_input: 0.1,
            cache_write: 0.1,
            output: 0.4,
        }),
    );
    let (target, _, bytes) = prices
        .prepare_persist()
        .unwrap_or_else(|| panic!("persist"));
    fs::write(&target, bytes).unwrap_or_else(|err| panic!("write: {err}"));
    assert_eq!(
        PriceBook::load(Some(path.clone()))
            .price_for("gpt-oss-120b", 0)
            .map(|p| p.output),
        Some(0.4)
    );
    fs::write(
        &path,
        br#"{"version":1,"custom_prices":{"bad":{"input":-1,"cached_input":0,"cache_write":0,"output":0},"ok":{"input":1,"cached_input":1,"cache_write":1,"output":1}}}"#,
    )
    .unwrap_or_else(|err| panic!("write: {err}"));
    let reloaded = PriceBook::load(Some(path));
    assert!(reloaded.price_for("bad", 0).is_none());
    assert!(reloaded.price_for("ok", 0).is_some());
    let _ = fs::remove_dir_all(&dir);
}

const HOUR: u64 = 3_600_000;
const DAY: u64 = 24 * HOUR;
/// Local midnight starting day `d` (days since the epoch) at UTC offset `offset_ms`.
const fn local_midnight(d: u64, offset_ms: u64) -> u64 {
    d * DAY - offset_ms
}

#[test]
fn ranges_and_series_follow_the_callers_local_midnights() {
    let shanghai = 8 * HOUR;
    let (d10, d11, d12) = (
        local_midnight(10, shanghai),
        local_midnight(11, shanghai),
        local_midnight(12, shanghai),
    );
    let mut ledger = UsageLedger::load(None, 1);
    // Neon is $3 in / $0.15 cached / $15 out, with no scheduled change.
    ledger.record(
        "gemini-4-neon-high",
        false,
        tokens(1_000_000, 0, 0),
        d10 + HOUR,
    );
    ledger.record(
        "gemini-4-neon-high",
        true,
        tokens(0, 0, 1_000_000),
        d11 - 60_000,
    );
    ledger.record("gemini-4-neon-low", false, tokens(0, 1_000_000, 0), d11);
    ledger.record("mystery-model", false, tokens(5, 0, 5), d11 + 2 * HOUR);
    let prices = PriceBook::load(None);

    let series = ledger.series(&prices, &[d10, d11, d12]);
    assert_eq!(series.bucket_ms, HISTORY_BUCKET_MS);
    assert_eq!(series.history_from_unix_ms, 1);
    let [first, second] = series.intervals.as_slice() else {
        panic!("two days: {:?}", series.intervals);
    };
    assert_eq!((first.start_unix_ms, first.end_unix_ms), (d10, d11));
    assert_eq!(
        (first.calls, first.auxiliary_calls),
        (2, 1),
        "23:59 stays on day 10"
    );
    assert!((first.cost_usd - 18.0).abs() < 1e-9, "{}", first.cost_usd);
    assert_eq!((second.calls, second.unpriced_calls), (2, 1));
    assert!((second.cost_usd - 0.15).abs() < 1e-9, "{}", second.cost_usd);
    assert!((second.cache_savings_usd - 2.85).abs() < 1e-9);

    let day11 = ledger.report(&prices, Some((d11, d12)));
    assert_eq!(day11.summary.since_unix_ms, d11);
    assert_eq!(day11.summary.until_unix_ms, Some(d12));
    assert_eq!(day11.summary.calls, 2);
    assert_eq!(day11.summary.unpriced_calls, 1);
    let ids: Vec<&str> = day11.models.iter().map(|m| m.model_id.as_str()).collect();
    assert_eq!(ids, ["gemini-4-neon-low", "mystery-model"]);
    let all = ledger.report(&prices, None);
    assert_eq!(all.summary.until_unix_ms, None);
    assert_eq!(all.summary.calls, 4);
    let ranged = ledger.report(&prices, Some((0, u64::MAX)));
    assert!((ranged.summary.cost_usd - all.summary.cost_usd).abs() < 1e-9);

    // Nepal is UTC+5:45: its midnight still starts a bucket.
    let nepal = 5 * HOUR + 45 * 60_000;
    let midnight = local_midnight(20, nepal);
    let mut ledger = UsageLedger::load(None, 1);
    ledger.record(
        "gemini-4-neon-high",
        false,
        tokens(1, 0, 0),
        midnight - 60_000,
    );
    ledger.record(
        "gemini-4-neon-high",
        false,
        tokens(2, 0, 0),
        midnight + 60_000,
    );
    let days = ledger.series(&prices, &[midnight - DAY, midnight, midnight + DAY]);
    let inputs: Vec<u64> = days.intervals.iter().map(|d| d.tokens.input).collect();
    assert_eq!(inputs, [1, 2]);
}

#[test]
fn history_is_capped_and_drops_its_oldest_buckets_first() {
    let mut ledger = UsageLedger::load(None, 1);
    let start = 1_000 * HISTORY_BUCKET_MS;
    let mut at = start;
    for _ in 0..=MAX_HISTORY_BUCKETS {
        ledger.record("gemini-4-neon-high", false, tokens(1, 0, 0), at);
        at += HISTORY_BUCKET_MS;
    }
    let kept = MAX_HISTORY_BUCKETS - HISTORY_PRUNE_BATCH;
    assert_eq!(ledger.bucket_count(), kept);
    let dropped = u64::try_from(MAX_HISTORY_BUCKETS + 1 - kept).unwrap_or(0);
    assert_eq!(
        ledger.history_from_unix_ms(),
        start + dropped * HISTORY_BUCKET_MS
    );
    let prices = PriceBook::load(None);
    let all = ledger.report(&prices, None).summary;
    assert_eq!(
        all.calls,
        u64::try_from(MAX_HISTORY_BUCKETS + 1).unwrap_or(0),
        "all-time totals keep pruned usage"
    );
    assert_eq!(all.history_from_unix_ms, ledger.history_from_unix_ms());
    let recent = ledger.report(&prices, Some((0, u64::MAX))).summary;
    assert_eq!(recent.calls, u64::try_from(kept).unwrap_or(0));
}

#[test]
fn reconcile_corrects_totals_and_history_alike() {
    let mut ledger = UsageLedger::load(None, 1);
    let t = 40 * HISTORY_BUCKET_MS;
    ledger.record("gemini-4-neon-high", false, tokens(100, 0, 0), t);
    ledger.record(
        "gemini-4-neon-high",
        false,
        tokens(100, 0, 0),
        t + HISTORY_BUCKET_MS,
    );
    ledger.reconcile(
        "gemini-4-neon-high",
        ledger.epoch(),
        tokens(200, 0, 0),
        tokens(50, 0, 10),
        t + HISTORY_BUCKET_MS,
    );
    let row = ledger.rows().first().expect("row");
    assert_eq!((row.tokens.input, row.tokens.output), (50, 10));
    let prices = PriceBook::load(None);
    let buckets = ledger.series(
        &prices,
        &[t, t + HISTORY_BUCKET_MS, t + 2 * HISTORY_BUCKET_MS],
    );
    let per_bucket: Vec<(u64, u64)> = buckets
        .intervals
        .iter()
        .map(|b| (b.tokens.input, b.tokens.output))
        .collect();
    assert_eq!(per_bucket, [(50, 0), (0, 10)], "newest drained first");
}

#[test]
fn ledger_file_round_trips_and_tolerates_layout_changes() {
    let dir = std::env::temp_dir().join(format!("liftgate-usage-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&dir).unwrap_or_else(|err| panic!("mkdir: {err}"));
    let path = dir.join("usage-ledger.json");
    let prices = PriceBook::load(None);
    let mut ledger = UsageLedger::load(Some(path.clone()), 7);
    ledger.record("gemini-4-neon-high", true, tokens(10, 20, 30), 5 * DAY);
    ledger.record("gpt-oss-120b", false, tokens(1, 2, 3), 6 * DAY);
    // CodeBuddy's credits ride in the ninth field.
    ledger.record(
        "glm-5",
        true,
        UsageTokens {
            credits_milli: 1_250,
            ..tokens(4, 0, 2)
        },
        6 * DAY,
    );
    let prepared = ledger.prepare_persist().unwrap_or_else(|| panic!("path"));
    let bytes = prepared
        .to_bytes()
        .unwrap_or_else(|err| panic!("serialize: {err}"));
    fs::write(&prepared.path, bytes).unwrap_or_else(|err| panic!("write: {err}"));
    let restored = UsageLedger::load(Some(path.clone()), 99);
    assert_eq!(restored.since_unix_ms(), 7);
    // Revisions restart with the process; everything else is restored.
    let (mut before, mut after) = (ledger.report(&prices, None), restored.report(&prices, None));
    before.summary.revision = 0;
    after.summary.revision = 0;
    assert_eq!(after, before);
    assert_eq!(after.summary.tokens.credits_milli, 1_250);
    let bounds = [4 * DAY, 5 * DAY, 6 * DAY, 7 * DAY];
    assert_eq!(
        restored.series(&prices, &bounds).intervals,
        ledger.series(&prices, &bounds).intervals
    );

    // Short buckets read missing fields as zero (an eight-field bucket from before credits has
    // none), extra fields are ignored, and duplicate slots merge.
    fs::write(
        &path,
        br#"{"version":1,"since_unix_ms":3,"history":{"gemini-4-neon-high":[[10,1,0,5],[10,2,1,1,2,3,4,5,99,98],[9,1]]}}"#,
    )
    .unwrap_or_else(|err| panic!("write: {err}"));
    let tolerant = UsageLedger::load(Some(path.clone()), 99);
    let days = tolerant.series(&prices, &[0, 10 * HISTORY_BUCKET_MS, DAY]);
    let calls: Vec<u64> = days.intervals.iter().map(|d| d.calls).collect();
    assert_eq!(calls, [1, 3]);
    assert_eq!(
        days.intervals.last().map(|d| (
            d.auxiliary_calls,
            d.tokens.input,
            d.tokens.thought,
            d.tokens.credits_milli
        )),
        Some((1, 6, 5, 99))
    );

    fs::write(&path, b"{not json").unwrap_or_else(|err| panic!("write: {err}"));
    let fresh = UsageLedger::load(Some(path), 42);
    assert_eq!(fresh.since_unix_ms(), 42);
    assert_eq!(fresh.report(&prices, None).summary.calls, 0);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn reconcile_scopes_adjustments_to_target_provider_rows_and_history() {
    let prices = PriceBook::default();
    let mut ledger = UsageLedger::load(None, 1_000);
    let epoch = ledger.epoch();
    let now = 5 * HISTORY_BUCKET_MS + 100;

    // Insert native provider row FIRST for the same model and price period.
    let native_tok = UsageTokens {
        input: 500,
        cached_input: 100,
        cache_write: 0,
        output: 50,
        thought: 0,
        credits_milli: 0,
    };
    let agy_est = UsageTokens {
        input: 300,
        cached_input: 0,
        cache_write: 0,
        output: 20,
        thought: 0,
        credits_milli: 0,
    };
    ledger.record_with_provider("gemini", "gemini-3-pro", false, native_tok, now);
    ledger.record_with_provider("agy", "gemini-3-pro", false, agy_est, now + 10);

    // Reconcile Antigravity upward (+200 input) and downward (-10 output).
    let agy_auth = UsageTokens {
        input: 500,
        cached_input: 50,
        cache_write: 0,
        output: 10,
        thought: 0,
        credits_milli: 0,
    };
    ledger.reconcile("gemini-3-pro", epoch, agy_est, agy_auth, now + 20);

    let all_time = ledger.report(&prices, None);
    let gem_prov = all_time
        .providers
        .iter()
        .find(|p| p.provider_id == "gemini")
        .expect("gemini provider summary");
    let agy_prov = all_time
        .providers
        .iter()
        .find(|p| p.provider_id == "agy")
        .expect("agy provider summary");
    assert_eq!(
        gem_prov.tokens, native_tok,
        "native provider row must stay untouched"
    );
    assert_eq!(
        agy_prov.tokens, agy_auth,
        "agy provider row must absorb full delta"
    );

    let ranged = ledger.report(&prices, Some((0, 10 * HISTORY_BUCKET_MS)));
    let gem_ranged = ranged
        .providers
        .iter()
        .find(|p| p.provider_id == "gemini")
        .expect("gemini ranged summary");
    let agy_ranged = ranged
        .providers
        .iter()
        .find(|p| p.provider_id == "agy")
        .expect("agy ranged summary");
    assert_eq!(gem_ranged.tokens, native_tok);
    assert_eq!(agy_ranged.tokens, agy_auth);
}

#[test]
fn providers_list_their_own_models_and_spend_prorates_edge_buckets() {
    let mut ledger = UsageLedger::load(None, 1_000);
    let prices = PriceBook::load(None);
    let bucket_start = (DEC_1_2026 / HISTORY_BUCKET_MS + 4) * HISTORY_BUCKET_MS;
    let usage = tokens(1_000_000, 0, 1_000_000);
    ledger.record_with_provider("kiro", "claude-opus-5-5", false, usage, bucket_start + 10);
    ledger.record_with_provider(
        "kiro",
        "gemini-4-carbon-high",
        false,
        usage,
        bucket_start + 20,
    );
    ledger.record_with_provider(
        "anthropic",
        "claude-opus-5-5",
        false,
        usage,
        bucket_start + 30,
    );

    for report in [
        ledger.report(&prices, None),
        ledger.report(
            &prices,
            Some((bucket_start, bucket_start + HISTORY_BUCKET_MS)),
        ),
    ] {
        let Some(kiro) = report.providers.iter().find(|p| p.provider_id == "kiro") else {
            panic!("kiro has usage");
        };
        let models: Vec<&str> = kiro.models.iter().map(|m| m.model_id.as_str()).collect();
        assert_eq!(models.len(), 2);
        assert!(models.contains(&"claude-opus-5-5") && models.contains(&"gemini-4-carbon-high"));
        let priced: f64 = kiro.models.iter().filter_map(|m| m.cost_usd).sum();
        assert!((priced - kiro.cost_usd).abs() < 1e-9);
        // The snapshot's summary stays small.
        assert!(
            report
                .summary
                .by_provider
                .iter()
                .all(|p| p.models.is_empty())
        );
    }

    let opus = prices
        .price_for(pricing_key("claude-opus-5-5"), bucket_start)
        .map(|p| p.cost_usd(&usage))
        .unwrap_or_default();
    assert!(opus > 0.0);
    let later = bucket_start + 4 * HISTORY_BUCKET_MS;
    let claude = |m: &str| m.starts_with("claude");
    let whole = ledger.spend_between(
        &prices,
        "kiro",
        (bucket_start, bucket_start + HISTORY_BUCKET_MS),
        later,
        claude,
    );
    assert!((whole.cost_usd - opus).abs() < 1e-9);
    // A third of the bucket counts a third of its cost; other instances never count.
    let last_third = (
        bucket_start + 2 * HISTORY_BUCKET_MS / 3,
        bucket_start + 2 * HISTORY_BUCKET_MS,
    );
    let third = ledger.spend_between(&prices, "kiro", last_third, later, claude);
    assert!((third.cost_usd - opus / 3.0).abs() < 1e-9);
    let none = ledger.spend_between(&prices, "openai", (0, u64::MAX), later, |_| true);
    assert_eq!(none, Spend::default());
    // The bucket still filling holds usage up to now only: a span reaching now counts all of
    // it, and one over its first half counts half.
    let now = bucket_start + HISTORY_BUCKET_MS / 3;
    let so_far = ledger.spend_between(&prices, "kiro", (bucket_start, now), now, claude);
    assert!((so_far.cost_usd - opus).abs() < 1e-9);
    let half = (bucket_start, bucket_start + HISTORY_BUCKET_MS / 6);
    let half = ledger.spend_between(&prices, "kiro", half, now, claude);
    assert!((half.cost_usd - opus / 2.0).abs() < 1e-9);
}
