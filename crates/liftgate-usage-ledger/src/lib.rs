//! Per-model token usage ledger and the price book that turns it into USD.
//!
//! Every completed request lands twice: in an all-time row keyed by model and default price
//! period, and in a quarter-hour history bucket of its model. The rows keep all-time totals exact
//! and cheap to price. The buckets let the dashboard total any day or range in the viewer's own
//! time zone: every UTC offset in use is a whole number of quarter hours, so each local midnight
//! starts a bucket. History is capped at [`MAX_HISTORY_BUCKETS`]; the oldest buckets go first and
//! only the all-time rows remember them.
//!
//! Costs are derived on read from the price book. A default price applies to the usage of its own
//! period, so an announced price change never re-prices earlier usage, while custom prices
//! (persisted in `model-pricing.json`) replace the defaults for everything recorded.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

use liftgate_types::acp::AvailableModel;
use liftgate_types::pricing::{
    DEFAULT_PRICING, DEFAULT_PRICING_AS_OF, MAX_PRICING_KEY_BYTES, ModelPrice, ModelPricingEntry,
    ModelUsage, PricingFamily, PricingResponse, ProviderUsage, Spend, UsageInterval, UsageResponse,
    UsageSeriesResponse, UsageSummary, UsageTokens, default_family, family_for_model, pricing_key,
};
use serde::{Deserialize, Serialize};

pub use liftgate_types::pricing::HISTORY_BUCKET_MS;

/// Most history buckets kept across all models: 520 days of one model used around the clock.
pub const MAX_HISTORY_BUCKETS: usize = 50_000;
/// Buckets dropped at once beyond the cap, so pruning stays rare.
const HISTORY_PRUNE_BATCH: usize = MAX_HISTORY_BUCKETS / 32;
/// Most bounds one series request may carry: a little over a year of days.
pub const MAX_SERIES_BOUNDS: usize = 400;
/// Most (model, price period) rows kept; the least recently used row is dropped beyond it.
pub const MAX_LEDGER_ROWS: usize = 512;
/// Most custom prices kept.
pub const MAX_CUSTOM_PRICES: usize = 256;
/// Largest usage ledger file read back; a bigger one is ignored as corrupt.
const MAX_LEDGER_FILE_BYTES: u64 = 64 * 1024 * 1024;
const LEDGER_SCHEMA_VERSION: u32 = 1;
const PRICE_BOOK_SCHEMA_VERSION: u32 = 1;

type TokenField = fn(&mut UsageTokens) -> &mut u64;

/// Every billed token class, for corrections applied class by class.
const TOKEN_FIELDS: [TokenField; 7] = [
    |t| &mut t.input,
    |t| &mut t.cached_input,
    |t| &mut t.cache_write,
    |t| &mut t.cache_write_5m,
    |t| &mut t.cache_write_1h,
    |t| &mut t.output,
    |t| &mut t.thought,
];

fn default_agy_provider() -> String {
    "agy".to_owned()
}

fn encode_history_key(provider_id: &str, model_id: &str) -> String {
    let p = provider_id.trim();
    if p.is_empty() || p == "agy" {
        model_id.to_owned()
    } else {
        format!("{p}\t{model_id}")
    }
}

fn split_history_key(raw_key: &str) -> (&str, &str) {
    match raw_key.split_once('\t') {
        Some((prov, model)) if !prov.is_empty() => (prov, model),
        _ => ("agy", raw_key),
    }
}

/// All-time usage of one model within one default price period.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct LedgerRow {
    #[serde(default = "default_agy_provider")]
    pub provider_id: String,
    pub model_id: String,
    /// Start of the default price period the usage falls in (`0` for the opening period).
    #[serde(default)]
    pub period_start_unix_ms: u64,
    #[serde(default)]
    pub calls: u64,
    #[serde(default)]
    pub auxiliary_calls: u64,
    #[serde(default)]
    pub tokens: UsageTokens,
    #[serde(default)]
    pub first_used_at_unix_ms: u64,
    #[serde(default)]
    pub last_used_at_unix_ms: u64,
}

/// One quarter hour of one model's usage, persisted as `[slot, calls, auxiliary_calls, input,
/// cached_input, cache_write, output, thought, credits_milli, cache_write_5m, cache_write_1h]` to keep the ledger file compact.
/// Missing trailing fields read as zero and extra ones are ignored, so the layout can grow.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(from = "Vec<u64>", into = "[u64; 11]")]
struct Bucket {
    /// `start_unix_ms / HISTORY_BUCKET_MS`.
    slot: u64,
    calls: u64,
    auxiliary_calls: u64,
    tokens: UsageTokens,
}

impl From<Vec<u64>> for Bucket {
    fn from(raw: Vec<u64>) -> Self {
        let mut fields = raw.into_iter();
        let mut next = || fields.next().unwrap_or(0);
        // Struct expressions evaluate their fields in source order.
        Self {
            slot: next(),
            calls: next(),
            auxiliary_calls: next(),
            tokens: UsageTokens {
                input: next(),
                cached_input: next(),
                cache_write: next(),
                output: next(),
                thought: next(),
                credits_milli: next(),
                cache_write_5m: next(),
                cache_write_1h: next(),
            },
        }
    }
}

impl From<Bucket> for [u64; 11] {
    fn from(b: Bucket) -> Self {
        [
            b.slot,
            b.calls,
            b.auxiliary_calls,
            b.tokens.input,
            b.tokens.cached_input,
            b.tokens.cache_write,
            b.tokens.output,
            b.tokens.thought,
            b.tokens.credits_milli,
            b.tokens.cache_write_5m,
            b.tokens.cache_write_1h,
        ]
    }
}

impl Bucket {
    const fn start_unix_ms(&self) -> u64 {
        self.slot.saturating_mul(HISTORY_BUCKET_MS)
    }

    const fn absorb(&mut self, other: &Self) {
        self.calls = self.calls.saturating_add(other.calls);
        self.auxiliary_calls = self.auxiliary_calls.saturating_add(other.auxiliary_calls);
        self.tokens = self.tokens.saturating_add(other.tokens);
    }
}

/// On-disk form of [`UsageLedger`] (`usage-ledger.json`).
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
struct PersistedLedger {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    since_unix_ms: u64,
    #[serde(default)]
    pruned_before_unix_ms: u64,
    #[serde(default)]
    totals: Vec<LedgerRow>,
    #[serde(default)]
    history: BTreeMap<String, VecDeque<Bucket>>,
}

/// A ledger snapshot taken under the hub lock and serialized by the writer outside it.
#[derive(Debug)]
pub struct PreparedLedger {
    pub path: PathBuf,
    /// Orders concurrent writers: only a newer snapshot may replace the file.
    pub seq: u64,
    payload: PersistedLedger,
}

impl PreparedLedger {
    /// Compact JSON of the snapshot.
    ///
    /// # Errors
    ///
    /// Returns the serializer error, which only a broken writer can produce.
    pub fn to_bytes(&self) -> serde_json::Result<Vec<u8>> {
        serde_json::to_vec(&self.payload)
    }
}

/// Cumulative token usage per model since `since_unix_ms`.
#[derive(Clone, Debug)]
pub struct UsageLedger {
    path: Option<PathBuf>,
    /// All-time usage per (model, default price period).
    rows: Vec<LedgerRow>,
    /// Recent usage per model, ascending by slot.
    history: BTreeMap<String, VecDeque<Bucket>>,
    bucket_count: usize,
    since_unix_ms: u64,
    /// History before this instant was dropped to stay within [`MAX_HISTORY_BUCKETS`].
    pruned_before_unix_ms: u64,
    revision: u64,
    /// Bumped by [`Self::reset`]; corrections from cascades that began before a reset are dropped.
    epoch: u64,
    persist_seq: u64,
}

/// Model id cut to [`MAX_PRICING_KEY_BYTES`] on a char boundary.
fn bounded_id(model_id: &str) -> &str {
    let id = model_id.trim();
    id.get(..id.floor_char_boundary(MAX_PRICING_KEY_BYTES))
        .unwrap_or(id)
}

/// Start of the default price period `model_id` is in at `unix_ms`.
fn period_start(model_id: &str, unix_ms: u64) -> u64 {
    family_for_model(model_id).map_or(0, |family| family.period_start(unix_ms))
}

fn read_persisted_ledger(path: &Path) -> Option<PersistedLedger> {
    liftgate_state_file::read_json_bounded(path, MAX_LEDGER_FILE_BYTES).unwrap_or_else(|err| {
        tracing::warn!(error = ?err, "usage ledger unreadable; starting empty");
        None
    })
}

/// Buckets of one model starting within `[from, to)`.
fn buckets_within(
    buckets: &VecDeque<Bucket>,
    from: u64,
    to: u64,
) -> std::collections::vec_deque::Iter<'_, Bucket> {
    let lo = buckets.partition_point(|bucket| bucket.start_unix_ms() < from);
    let hi = buckets
        .partition_point(|bucket| bucket.start_unix_ms() < to)
        .max(lo);
    buckets.range(lo..hi)
}

/// Growth and shrinkage per token class taking `accounted` to `authoritative`.
fn corrections(
    accounted: UsageTokens,
    authoritative: UsageTokens,
) -> [(u64, u64); TOKEN_FIELDS.len()] {
    let mut deltas = [(0, 0); TOKEN_FIELDS.len()];
    for (delta, field) in deltas.iter_mut().zip(TOKEN_FIELDS) {
        let (mut acc, mut auth) = (accounted, authoritative);
        let (acc, auth) = (*field(&mut acc), *field(&mut auth));
        *delta = (auth.saturating_sub(acc), acc.saturating_sub(auth));
    }
    deltas
}

/// Applies `deltas` to `slots`, newest first: growth lands on the newest slot and shrinkage
/// drains the newest first, carrying into older ones, so no part of a correction is lost to
/// saturation.
fn apply_correction<'a>(
    slots: impl Iterator<Item = &'a mut UsageTokens>,
    mut deltas: [(u64, u64); TOKEN_FIELDS.len()],
) {
    for (index, tokens) in slots.enumerate() {
        for ((growth, shrink), field) in deltas.iter_mut().zip(TOKEN_FIELDS) {
            let value = field(tokens);
            if index == 0 {
                *value = value.saturating_add(*growth);
            }
            let take = (*shrink).min(*value);
            *value -= take;
            *shrink -= take;
        }
        if deltas.iter().all(|(_, shrink)| *shrink == 0) {
            break;
        }
    }
}

/// Adds `(calls, auxiliary_calls)` and `tokens` priced at `price` (unpriced when `None`) to a
/// model's totals.
fn add_usage(
    entry: &mut ModelUsage,
    cache_savings_usd: &mut f64,
    price: Option<ModelPrice>,
    calls: (u64, u64),
    tokens: &UsageTokens,
) {
    let (calls, auxiliary_calls) = calls;
    entry.calls = entry.calls.saturating_add(calls);
    entry.auxiliary_calls = entry.auxiliary_calls.saturating_add(auxiliary_calls);
    entry.tokens = entry.tokens.saturating_add(*tokens);
    entry.cost_usd = match (entry.cost_usd, price) {
        (Some(total), Some(price)) => Some(total + price.cost_usd(tokens)),
        _ => None,
    };
    if let Some(price) = price {
        *cache_savings_usd += price.cache_savings_usd(tokens);
    }
}

fn add_provider_usage(
    entry: &mut ProviderUsage,
    price: Option<ModelPrice>,
    calls: (u64, u64),
    tokens: &UsageTokens,
) {
    let (calls, auxiliary_calls) = calls;
    entry.calls = entry.calls.saturating_add(calls);
    entry.auxiliary_calls = entry.auxiliary_calls.saturating_add(auxiliary_calls);
    entry.tokens = entry.tokens.saturating_add(*tokens);
    match price {
        Some(price) => {
            entry.cost_usd += price.cost_usd(tokens);
            entry.cache_savings_usd += price.cache_savings_usd(tokens);
        }
        None => {
            entry.unpriced_calls = entry.unpriced_calls.saturating_add(calls);
        }
    }
}

/// The per-model entry of `model_id`, widened to cover `[first_used, last_used]`.
fn model_entry<'a>(
    by_model: &'a mut BTreeMap<String, ModelUsage>,
    model_id: &str,
    first_used: u64,
    last_used: u64,
) -> &'a mut ModelUsage {
    let entry = by_model
        .entry(model_id.to_owned())
        .or_insert_with(|| ModelUsage {
            model_id: model_id.to_owned(),
            pricing_key: pricing_key(model_id).to_owned(),
            cost_usd: Some(0.0),
            first_used_at_unix_ms: first_used,
            last_used_at_unix_ms: last_used,
            ..ModelUsage::default()
        });
    entry.first_used_at_unix_ms = entry.first_used_at_unix_ms.min(first_used);
    entry.last_used_at_unix_ms = entry.last_used_at_unix_ms.max(last_used);
    entry
}

/// Costliest first, unpriced last, then by tokens.
fn costliest_model_first(a: &ModelUsage, b: &ModelUsage) -> std::cmp::Ordering {
    b.cost_usd
        .unwrap_or(-1.0)
        .total_cmp(&a.cost_usd.unwrap_or(-1.0))
        .then_with(|| b.tokens.total().cmp(&a.tokens.total()))
}

/// Share of the bucket starting at `bucket_start` inside `[from, to)`. The bucket still filling
/// at `now` holds usage up to `now` only, so it ends there.
fn overlap_share(bucket_start: u64, from: u64, to: u64, now: u64) -> f64 {
    let end = bucket_start
        .saturating_add(HISTORY_BUCKET_MS)
        .min(now.max(bucket_start.saturating_add(1)));
    let overlap = end.min(to).saturating_sub(bucket_start.max(from));
    // Exact: both are at most one bucket width, far below 2^53 ms.
    overlap as f64 / end.saturating_sub(bucket_start) as f64
}

/// Add the cost of partially overlapping buckets in proportion to the time covered.
/// The bucket still filling at `now` contributes only over its elapsed part.
fn prorated_spend(
    buckets: impl Iterator<Item = (u64, Spend)>,
    from: u64,
    to: u64,
    now: u64,
) -> Spend {
    let mut total = Spend::default();
    for (start, bucket) in buckets {
        let share = overlap_share(start, from, to, now);
        if share > 0.0 {
            total.cost_usd += bucket.cost_usd * share;
            total.unpriced_calls = total.unpriced_calls.saturating_add(bucket.unpriced_calls);
        }
    }
    total
}

impl UsageLedger {
    /// Restores the ledger persisted at `path` (kept in memory only without one); a ledger
    /// without a start time starts at `now_ms`.
    #[must_use]
    pub fn load(path: Option<PathBuf>, now_ms: u64) -> Self {
        let persisted = path
            .as_deref()
            .and_then(read_persisted_ledger)
            .unwrap_or_default();
        let mut rows: Vec<LedgerRow> = persisted
            .totals
            .into_iter()
            .filter_map(|mut row| {
                let id = bounded_id(&row.model_id).to_owned();
                if id.is_empty() {
                    return None;
                }
                row.model_id = id;
                Some(row)
            })
            .collect();
        if rows.len() > MAX_LEDGER_ROWS {
            rows.sort_by_key(|row| std::cmp::Reverse(row.last_used_at_unix_ms));
            rows.truncate(MAX_LEDGER_ROWS);
        }
        let mut merged: BTreeMap<String, Vec<Bucket>> = BTreeMap::new();
        for (model_id, buckets) in persisted.history {
            let id = bounded_id(&model_id);
            if !id.is_empty() {
                merged.entry(id.to_owned()).or_default().extend(buckets);
            }
        }
        let mut history = BTreeMap::new();
        for (model_id, mut buckets) in merged {
            buckets.sort_by_key(|bucket| bucket.slot);
            buckets.dedup_by(|later, earlier| {
                let same = later.slot == earlier.slot;
                if same {
                    earlier.absorb(later);
                }
                same
            });
            if !buckets.is_empty() {
                history.insert(model_id, VecDeque::from(buckets));
            }
        }
        let mut ledger = Self {
            path,
            rows,
            bucket_count: history.values().map(VecDeque::len).sum(),
            history,
            since_unix_ms: if persisted.since_unix_ms > 0 {
                persisted.since_unix_ms
            } else {
                now_ms
            },
            pruned_before_unix_ms: persisted.pruned_before_unix_ms,
            revision: 1,
            epoch: 0,
            persist_seq: 0,
        };
        ledger.prune(MAX_HISTORY_BUCKETS);
        ledger
    }

    #[must_use]
    pub const fn since_unix_ms(&self) -> u64 {
        self.since_unix_ms
    }

    /// Where bucketed history starts; earlier usage survives only in the all-time totals.
    #[must_use]
    pub const fn history_from_unix_ms(&self) -> u64 {
        if self.pruned_before_unix_ms > self.since_unix_ms {
            self.pruned_before_unix_ms
        } else {
            self.since_unix_ms
        }
    }

    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// Current reset epoch; capture it when an MCP cascade starts and hand it back to
    /// [`Self::reconcile`].
    #[must_use]
    pub const fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Every model with recorded usage.
    #[must_use]
    pub fn model_ids(&self) -> BTreeSet<&str> {
        self.rows
            .iter()
            .map(|row| row.model_id.as_str())
            .chain(self.history.keys().map(|k| split_history_key(k).1))
            .collect()
    }

    fn row_mut(
        &mut self,
        provider_id: &str,
        model_id: &str,
        period: u64,
        now_ms: u64,
    ) -> Option<&mut LedgerRow> {
        let pos = match self.rows.iter().position(|row| {
            row.provider_id == provider_id
                && row.model_id == model_id
                && row.period_start_unix_ms == period
        }) {
            Some(pos) => pos,
            None => {
                if self.rows.len() >= MAX_LEDGER_ROWS
                    && let Some(oldest) = self
                        .rows
                        .iter()
                        .enumerate()
                        .min_by_key(|(_, row)| row.last_used_at_unix_ms)
                        .map(|(pos, _)| pos)
                {
                    let dropped = self.rows.swap_remove(oldest);
                    tracing::warn!(
                        model = %dropped.model_id,
                        "usage ledger full; dropped its least recently used row"
                    );
                }
                self.rows.push(LedgerRow {
                    provider_id: provider_id.to_owned(),
                    model_id: model_id.to_owned(),
                    period_start_unix_ms: period,
                    first_used_at_unix_ms: now_ms,
                    ..LedgerRow::default()
                });
                self.rows.len().checked_sub(1)?
            }
        };
        self.rows.get_mut(pos)
    }

    fn add_bucket(&mut self, model_id: &str, incoming: Bucket) {
        if !self.history.contains_key(model_id) {
            self.history.insert(model_id.to_owned(), VecDeque::new());
        }
        let Some(buckets) = self.history.get_mut(model_id) else {
            return;
        };
        match buckets.binary_search_by_key(&incoming.slot, |bucket| bucket.slot) {
            Ok(pos) => {
                if let Some(bucket) = buckets.get_mut(pos) {
                    bucket.absorb(&incoming);
                }
            }
            Err(pos) => {
                buckets.insert(pos, incoming);
                self.bucket_count = self.bucket_count.saturating_add(1);
            }
        }
        if self.bucket_count > MAX_HISTORY_BUCKETS {
            self.prune(MAX_HISTORY_BUCKETS.saturating_sub(HISTORY_PRUNE_BATCH));
        }
    }

    /// Drops the oldest buckets (ties included) until at most `keep` remain.
    fn prune(&mut self, keep: usize) {
        let mut slots: Vec<u64> = self
            .history
            .values()
            .flatten()
            .map(|bucket| bucket.slot)
            .collect();
        self.bucket_count = slots.len();
        let Some(nth) = slots.len().saturating_sub(keep).checked_sub(1) else {
            return;
        };
        if nth >= slots.len() {
            return;
        }
        let (_, threshold, _) = slots.select_nth_unstable(nth);
        let threshold = *threshold;
        for buckets in self.history.values_mut() {
            while buckets
                .front()
                .is_some_and(|bucket| bucket.slot <= threshold)
            {
                buckets.pop_front();
            }
        }
        self.history.retain(|_, buckets| !buckets.is_empty());
        self.bucket_count = self.history.values().map(VecDeque::len).sum();
        self.pruned_before_unix_ms = self.pruned_before_unix_ms.max(
            threshold
                .saturating_add(1)
                .saturating_mul(HISTORY_BUCKET_MS),
        );
    }

    /// Adds one completed request.
    pub fn record(&mut self, model_id: &str, auxiliary: bool, tokens: UsageTokens, now_ms: u64) {
        self.record_with_provider("agy", model_id, auxiliary, tokens, now_ms);
    }

    /// Adds one completed request attributed to `provider_id`.
    pub fn record_with_provider(
        &mut self,
        provider_id: &str,
        model_id: &str,
        auxiliary: bool,
        tokens: UsageTokens,
        now_ms: u64,
    ) {
        let id = bounded_id(model_id);
        if id.is_empty() {
            return;
        }
        let prov = {
            let p = bounded_id(provider_id);
            if p.is_empty() { "agy" } else { p }
        };
        let period = period_start(id, now_ms);
        if let Some(row) = self.row_mut(prov, id, period, now_ms) {
            row.calls = row.calls.saturating_add(1);
            if auxiliary {
                row.auxiliary_calls = row.auxiliary_calls.saturating_add(1);
            }
            row.tokens = row.tokens.saturating_add(tokens);
            row.last_used_at_unix_ms = now_ms;
        }
        let hist_key = encode_history_key(prov, id);
        self.add_bucket(
            &hist_key,
            Bucket {
                slot: now_ms / HISTORY_BUCKET_MS,
                calls: 1,
                auxiliary_calls: u64::from(auxiliary),
                tokens,
            },
        );
        self.revision = self.revision.saturating_add(1);
    }

    /// Replaces step estimates already recorded for `model_id` with the authoritative usage
    /// reported once its MCP cascade finished.
    ///
    /// The all-time rows and the history are corrected alike: growth lands on the newest price
    /// period and bucket, and shrinkage drains the newest first, carrying into earlier ones, so a
    /// cascade that straddled a price change or a bucket boundary keeps the model's totals exact.
    /// A cascade that began before the latest reset (an older `epoch`) is ignored: its estimates
    /// were cleared with the rest.
    pub fn reconcile(
        &mut self,
        model_id: &str,
        epoch: u64,
        accounted: UsageTokens,
        authoritative: UsageTokens,
        now_ms: u64,
    ) {
        self.reconcile_with_provider("agy", model_id, epoch, accounted, authoritative, now_ms);
    }

    /// Like [`Self::reconcile`], scoped exclusively to `provider_id`'s rows and history buckets
    /// so Antigravity cascade drift corrections never mutate another provider sharing `model_id`.
    pub fn reconcile_with_provider(
        &mut self,
        provider_id: &str,
        model_id: &str,
        epoch: u64,
        accounted: UsageTokens,
        authoritative: UsageTokens,
        now_ms: u64,
    ) {
        if epoch != self.epoch {
            return;
        }
        let id = bounded_id(model_id);
        if id.is_empty() {
            return;
        }
        let prov = {
            let p = bounded_id(provider_id);
            if p.is_empty() { "agy" } else { p }
        };
        let period = period_start(id, now_ms);
        let deltas = corrections(accounted, authoritative);
        let mut rows: Vec<&mut LedgerRow> = self
            .rows
            .iter_mut()
            .filter(|row| {
                row.provider_id == prov && row.model_id == id && row.period_start_unix_ms <= period
            })
            .collect();
        if rows.is_empty() {
            return;
        }
        rows.sort_by_key(|row| std::cmp::Reverse(row.period_start_unix_ms));
        apply_correction(rows.into_iter().map(|row| &mut row.tokens), deltas);
        let hist_key = encode_history_key(prov, id);
        if let Some(buckets) = self.history.get_mut(&hist_key) {
            apply_correction(
                buckets.iter_mut().rev().map(|bucket| &mut bucket.tokens),
                deltas,
            );
        }
        self.revision = self.revision.saturating_add(1);
    }

    /// Drops all recorded usage and starts counting again from `now_ms`.
    pub fn reset(&mut self, now_ms: u64) {
        self.rows.clear();
        self.history.clear();
        self.bucket_count = 0;
        self.since_unix_ms = now_ms;
        self.pruned_before_unix_ms = 0;
        self.revision = self.revision.saturating_add(1);
        self.epoch = self.epoch.saturating_add(1);
    }

    /// Per-model usage, costliest first, plus totals: everything recorded when `range` is
    /// `None`, else the usage of buckets starting within `[from, to)`.
    #[must_use]
    pub fn report(&self, prices: &PriceBook, range: Option<(u64, u64)>) -> UsageResponse {
        self.report_with(prices, range, true)
    }

    /// The totals of everything recorded, as every snapshot carries them.
    #[must_use]
    pub fn summary(&self, prices: &PriceBook) -> UsageSummary {
        self.report_with(prices, None, false).summary
    }

    /// [`Self::report`]; each provider lists its own models only with `provider_models`.
    fn report_with(
        &self,
        prices: &PriceBook,
        range: Option<(u64, u64)>,
        provider_models: bool,
    ) -> UsageResponse {
        let mut by_model: BTreeMap<String, ModelUsage> = BTreeMap::new();
        let mut by_provider: BTreeMap<String, ProviderUsage> = BTreeMap::new();
        let mut models_of: BTreeMap<String, BTreeMap<String, ModelUsage>> = BTreeMap::new();
        let mut cache_savings_usd = 0.0;
        // A provider's own models repeat savings `cache_savings_usd` already holds.
        let mut counted_savings = 0.0;
        let mut add = |provider: &str,
                       model: &str,
                       (first, last): (u64, u64),
                       price: Option<ModelPrice>,
                       calls: (u64, u64),
                       tokens: &UsageTokens| {
            add_usage(
                model_entry(&mut by_model, model, first, last),
                &mut cache_savings_usd,
                price,
                calls,
                tokens,
            );
            if provider_models {
                add_usage(
                    model_entry(
                        models_of.entry(provider.to_owned()).or_default(),
                        model,
                        first,
                        last,
                    ),
                    &mut counted_savings,
                    price,
                    calls,
                    tokens,
                );
            }
            add_provider_usage(
                by_provider
                    .entry(provider.to_owned())
                    .or_insert_with(|| ProviderUsage {
                        provider_id: provider.to_owned(),
                        ..ProviderUsage::default()
                    }),
                price,
                calls,
                tokens,
            );
        };
        match range {
            None => {
                for row in &self.rows {
                    let provider = if row.provider_id.is_empty() {
                        "agy"
                    } else {
                        row.provider_id.as_str()
                    };
                    add(
                        provider,
                        &row.model_id,
                        (row.first_used_at_unix_ms, row.last_used_at_unix_ms),
                        prices.price_for(pricing_key(&row.model_id), row.period_start_unix_ms),
                        (row.calls, row.auxiliary_calls),
                        &row.tokens,
                    );
                }
            }
            Some((from, to)) => {
                for (raw_key, buckets) in &self.history {
                    let (provider, model_id) = split_history_key(raw_key);
                    let rule = prices.rule_for(pricing_key(model_id));
                    for bucket in buckets_within(buckets, from, to) {
                        let start = bucket.start_unix_ms();
                        add(
                            provider,
                            model_id,
                            (start, start),
                            rule.at(start),
                            (bucket.calls, bucket.auxiliary_calls),
                            &bucket.tokens,
                        );
                    }
                }
            }
        }
        let mut models: Vec<ModelUsage> = by_model.into_values().collect();
        models.sort_by(costliest_model_first);
        let mut providers: Vec<ProviderUsage> = by_provider.into_values().collect();
        providers.sort_by(|a, b| {
            b.cost_usd
                .total_cmp(&a.cost_usd)
                .then_with(|| b.tokens.total().cmp(&a.tokens.total()))
        });
        // The summary rides every snapshot, so only the response carries the per-model lists.
        let summary_providers = providers.clone();
        for provider in &mut providers {
            if let Some(own) = models_of.remove(&provider.provider_id) {
                provider.models = own.into_values().collect();
                provider.models.sort_by(costliest_model_first);
            }
        }
        let mut summary = UsageSummary {
            revision: self.revision.saturating_add(prices.revision()),
            since_unix_ms: range.map_or(self.since_unix_ms, |(from, _)| from),
            until_unix_ms: range.map(|(_, to)| to),
            history_from_unix_ms: self.history_from_unix_ms(),
            cache_savings_usd,
            by_provider: summary_providers,
            ..UsageSummary::default()
        };
        for model in &models {
            summary.calls = summary.calls.saturating_add(model.calls);
            summary.tokens = summary.tokens.saturating_add(model.tokens);
            match model.cost_usd {
                Some(cost) => summary.cost_usd += cost,
                None => summary.unpriced_calls = summary.unpriced_calls.saturating_add(model.calls),
            }
        }
        UsageResponse {
            summary,
            models,
            providers,
        }
    }

    /// Usage per interval between consecutive `bounds` (ascending instants, typically the
    /// caller's local midnights); each bucket counts toward the interval its start falls in.
    #[must_use]
    pub fn series(&self, prices: &PriceBook, bounds: &[u64]) -> UsageSeriesResponse {
        let mut intervals: Vec<UsageInterval> = bounds
            .windows(2)
            .filter_map(|pair| match *pair {
                [start, end] => Some(UsageInterval {
                    start_unix_ms: start,
                    end_unix_ms: end,
                    ..UsageInterval::default()
                }),
                _ => None,
            })
            .collect();
        if let (Some(&first), Some(&last)) = (bounds.first(), bounds.last()) {
            for (raw_key, buckets) in &self.history {
                let (prov_id, model_id) = split_history_key(raw_key);
                let rule = prices.rule_for(pricing_key(model_id));
                let mut cursor = 0;
                for bucket in buckets_within(buckets, first, last) {
                    let start = bucket.start_unix_ms();
                    while intervals
                        .get(cursor)
                        .is_some_and(|interval| interval.end_unix_ms <= start)
                    {
                        cursor += 1;
                    }
                    let Some(interval) = intervals.get_mut(cursor) else {
                        break;
                    };
                    if start < interval.start_unix_ms {
                        continue;
                    }
                    interval.calls = interval.calls.saturating_add(bucket.calls);
                    interval.auxiliary_calls = interval
                        .auxiliary_calls
                        .saturating_add(bucket.auxiliary_calls);
                    interval.tokens = interval.tokens.saturating_add(bucket.tokens);
                    let p = rule.at(start);
                    match p {
                        Some(price) => {
                            interval.cost_usd += price.cost_usd(&bucket.tokens);
                            interval.cache_savings_usd += price.cache_savings_usd(&bucket.tokens);
                        }
                        None => {
                            interval.unpriced_calls =
                                interval.unpriced_calls.saturating_add(bucket.calls);
                        }
                    }
                    let prov_entry = match interval
                        .by_provider
                        .iter_mut()
                        .find(|pu| pu.provider_id == prov_id)
                    {
                        Some(existing) => existing,
                        None => {
                            interval.by_provider.push(ProviderUsage {
                                provider_id: prov_id.to_owned(),
                                ..ProviderUsage::default()
                            });
                            let idx = interval.by_provider.len() - 1;
                            let Some(slot) = interval.by_provider.get_mut(idx) else {
                                continue;
                            };
                            slot
                        }
                    };
                    add_provider_usage(
                        prov_entry,
                        p,
                        (bucket.calls, bucket.auxiliary_calls),
                        &bucket.tokens,
                    );
                }
            }
        }
        UsageSeriesResponse {
            revision: self.revision.saturating_add(prices.revision()),
            bucket_ms: HISTORY_BUCKET_MS,
            history_from_unix_ms: self.history_from_unix_ms(),
            intervals,
        }
    }

    /// All model buckets touching the span, at the price in effect when they started.
    fn priced_buckets(
        &self,
        prices: &PriceBook,
        provider_id: &str,
        (from, to): (u64, u64),
        takes: impl Fn(&str) -> bool,
    ) -> impl Iterator<Item = (u64, Spend)> {
        let first = from - from % HISTORY_BUCKET_MS;
        self.history
            .iter()
            .filter_map(move |(raw_key, buckets)| {
                let (prov_id, model_id) = split_history_key(raw_key);
                if prov_id != provider_id || !takes(model_id) {
                    return None;
                }
                Some((prices.rule_for(pricing_key(model_id)), buckets))
            })
            .flat_map(move |(rule, buckets)| {
                buckets_within(buckets, first, to).map(move |bucket| {
                    let start = bucket.start_unix_ms();
                    let spend = match rule.at(start) {
                        Some(price) => Spend {
                            cost_usd: price.cost_usd(&bucket.tokens),
                            unpriced_calls: 0,
                        },
                        None => Spend {
                            cost_usd: 0.0,
                            unpriced_calls: bucket.calls,
                        },
                    };
                    (start, spend)
                })
            })
    }

    /// Cost and unpriced calls within `[from, to)`. For many queries over the same
    /// models, use [`Self::spend_history`] to price the buckets just once.
    #[must_use]
    pub fn spend_between(
        &self,
        prices: &PriceBook,
        provider_id: &str,
        (from, to): (u64, u64),
        now: u64,
        takes: impl Fn(&str) -> bool,
    ) -> Spend {
        if from >= to {
            return Spend::default();
        }
        let buckets = self.priced_buckets(prices, provider_id, (from, to), takes);
        prorated_spend(buckets, from, to, now)
    }

    /// Price and combine the group's buckets once. Thousands of sampled spans can
    /// query the same history under the hub lock without rescanning the model ledger.
    pub fn spend_history(
        &self,
        prices: &PriceBook,
        provider_id: &str,
        from: u64,
        now: u64,
        takes: impl Fn(&str) -> bool,
    ) -> impl Fn(u64, u64) -> Spend {
        // A fortnight needs at most 1,345 slots. Index by quarter hour so a short
        // sample reads just its one or two slots. Bound the allocation even when a
        // provider announces an exceptionally long billing period.
        let last = now / HISTORY_BUCKET_MS;
        let first = (from.min(now) / HISTORY_BUCKET_MS)
            .max(last.saturating_sub(MAX_HISTORY_BUCKETS as u64 - 1));
        let origin = first * HISTORY_BUCKET_MS;
        let slot = move |at: u64| (at / HISTORY_BUCKET_MS - first) as usize;
        let mut history = vec![Spend::default(); slot(now) + 1];
        for (start, bucket) in self.priced_buckets(prices, provider_id, (origin, now), &takes) {
            if let Some(spend) = history.get_mut(slot(start)) {
                spend.cost_usd += bucket.cost_usd;
                spend.unpriced_calls = spend.unpriced_calls.saturating_add(bucket.unpriced_calls);
            }
        }
        move |from, to| {
            if from >= to {
                return Spend::default();
            }
            if from < origin || to > now {
                return self.spend_between(prices, provider_id, (from, to), now, &takes);
            }
            let start = from - from % HISTORY_BUCKET_MS;
            let buckets = history
                .get(slot(from)..=slot(to - 1))
                .unwrap_or_default()
                .iter()
                .enumerate()
                .map(|(i, &spend)| (start + i as u64 * HISTORY_BUCKET_MS, spend));
            prorated_spend(buckets, from, to, now)
        }
    }

    /// Snapshot for an atomic rewrite of the ledger file; `None` when kept in memory only.
    pub fn prepare_persist(&mut self) -> Option<PreparedLedger> {
        let path = self.path.clone()?;
        self.persist_seq = self.persist_seq.saturating_add(1);
        Some(PreparedLedger {
            path,
            seq: self.persist_seq,
            payload: PersistedLedger {
                version: LEDGER_SCHEMA_VERSION,
                since_unix_ms: self.since_unix_ms,
                pruned_before_unix_ms: self.pruned_before_unix_ms,
                totals: self.rows.clone(),
                history: self.history.clone(),
            },
        })
    }
}

mod price_book;
pub use price_book::*;
