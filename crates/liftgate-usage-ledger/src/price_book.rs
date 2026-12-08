use std::{fs, io};

use super::*;

/// How one pricing key is priced over time.
#[derive(Clone, Copy, Debug)]
pub(super) enum PriceRule {
    Custom(ModelPrice),
    Default(&'static PricingFamily),
    Unpriced,
}

impl PriceRule {
    pub(super) fn at(self, unix_ms: u64) -> Option<ModelPrice> {
        match self {
            Self::Custom(price) => Some(price),
            Self::Default(family) => family.price_at(unix_ms),
            Self::Unpriced => None,
        }
    }
}

#[derive(Debug, Default, Deserialize, Serialize)]
struct PersistedPriceBook {
    #[serde(default)]
    pub(super) version: u32,
    #[serde(default)]
    pub(super) custom_prices: BTreeMap<String, ModelPrice>,
}

/// Result of [`PriceBook::set`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PriceUpdate {
    Changed,
    Unchanged,
    /// A new custom price was refused because [`MAX_CUSTOM_PRICES`] are already set.
    Full,
}

/// Custom per-model prices layered over the shipped defaults.
#[derive(Debug, Default)]
pub struct PriceBook {
    pub(super) path: Option<PathBuf>,
    pub(super) custom: BTreeMap<String, ModelPrice>,
    pub(super) revision: u64,
    pub(super) persist_seq: u64,
}

impl PriceBook {
    /// Loads custom prices from `path`, skipping invalid entries.
    #[must_use]
    pub fn load(path: Option<PathBuf>) -> Self {
        let mut custom = BTreeMap::new();
        if let Some(file) = path.as_deref() {
            match fs::read(file) {
                Ok(bytes) => match serde_json::from_slice::<PersistedPriceBook>(&bytes) {
                    Ok(persisted) => {
                        custom = persisted
                            .custom_prices
                            .into_iter()
                            .filter(|(key, price)| {
                                !key.trim().is_empty()
                                    && key.len() <= MAX_PRICING_KEY_BYTES
                                    && price.validate().is_ok()
                            })
                            .take(MAX_CUSTOM_PRICES)
                            .collect();
                    }
                    Err(err) => tracing::warn!(
                        path = %file.display(),
                        error = ?err,
                        "corrupt model pricing file; using default prices"
                    ),
                },
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => tracing::warn!(
                    path = %file.display(),
                    error = ?err,
                    "failed to read model pricing file; using default prices"
                ),
            }
        }
        Self {
            path,
            custom,
            revision: 1,
            persist_seq: 0,
        }
    }

    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    pub(super) fn rule_for(&self, key: &str) -> PriceRule {
        match self.custom.get(key) {
            Some(price) => PriceRule::Custom(*price),
            None => default_family(key).map_or(PriceRule::Unpriced, PriceRule::Default),
        }
    }

    /// Price for `key` at `unix_ms`: the custom price, else the default then in force.
    #[must_use]
    pub fn price_for(&self, key: &str, unix_ms: u64) -> Option<ModelPrice> {
        self.rule_for(key).at(unix_ms)
    }

    /// Cost of `tokens` used by `model_id` at `unix_ms`, if the model is priced.
    #[must_use]
    pub fn cost_of(&self, model_id: &str, tokens: &UsageTokens, unix_ms: u64) -> Option<f64> {
        self.price_for(pricing_key(model_id), unix_ms)
            .map(|price| price.cost_usd(tokens))
    }

    /// Sets (`Some`) or removes (`None`) the custom price of `key`.
    pub fn set(&mut self, key: &str, price: Option<ModelPrice>) -> PriceUpdate {
        let changed = match price {
            Some(price) => {
                if !self.custom.contains_key(key) && self.custom.len() >= MAX_CUSTOM_PRICES {
                    return PriceUpdate::Full;
                }
                self.custom.insert(key.to_owned(), price) != Some(price)
            }
            None => self.custom.remove(key).is_some(),
        };
        if !changed {
            return PriceUpdate::Unchanged;
        }
        self.revision = self.revision.saturating_add(1);
        PriceUpdate::Changed
    }

    /// Serializes the book for an atomic write; the sequence orders concurrent writers.
    pub fn prepare_persist(&mut self) -> Option<(PathBuf, u64, Vec<u8>)> {
        let path = self.path.clone()?;
        self.persist_seq = self.persist_seq.saturating_add(1);
        let persisted = PersistedPriceBook {
            version: PRICE_BOOK_SCHEMA_VERSION,
            custom_prices: self.custom.clone(),
        };
        match serde_json::to_vec_pretty(&persisted) {
            Ok(mut bytes) => {
                bytes.push(b'\n');
                Some((path, self.persist_seq, bytes))
            }
            Err(err) => {
                tracing::warn!(error = ?err, "failed to serialize model pricing");
                None
            }
        }
    }

    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Every shipped family, then every other custom-priced key or key of a catalog or recorded
    /// model, each with the model ids it prices.
    #[must_use]
    pub fn report(
        &self,
        catalog: &[AvailableModel],
        ledger: &UsageLedger,
        now_ms: u64,
    ) -> PricingResponse {
        fn entry_for<'a>(
            defaults: &'a mut [ModelPricingEntry],
            extra: &'a mut BTreeMap<String, ModelPricingEntry>,
            key: &str,
        ) -> &'a mut ModelPricingEntry {
            if let Some(entry) = defaults.iter_mut().find(|entry| entry.key == key) {
                return entry;
            }
            extra
                .entry(key.to_owned())
                .or_insert_with(|| ModelPricingEntry {
                    key: key.to_owned(),
                    ..ModelPricingEntry::default()
                })
        }

        let mut entries: Vec<ModelPricingEntry> = DEFAULT_PRICING
            .iter()
            .map(|family| ModelPricingEntry {
                key: family.key.to_owned(),
                label: Some(family.label.to_owned()),
                default_price: family.price_at(now_ms),
                upcoming_defaults: family.upcoming(now_ms).collect(),
                source_url: Some(family.source_url.to_owned()),
                ..ModelPricingEntry::default()
            })
            .collect();
        let mut extra: BTreeMap<String, ModelPricingEntry> = BTreeMap::new();
        for (key, price) in &self.custom {
            entry_for(&mut entries, &mut extra, key).custom_price = Some(*price);
        }
        let seen = catalog
            .iter()
            .map(|model| model.model_id.as_str())
            .chain(ledger.model_ids());
        for id in seen {
            let id = bounded_id(id);
            if id.is_empty() {
                continue;
            }
            let entry = entry_for(&mut entries, &mut extra, pricing_key(id));
            if !entry.model_ids.iter().any(|known| known == id) {
                entry.model_ids.push(id.to_owned());
            }
        }
        entries.extend(extra.into_values());
        for entry in &mut entries {
            entry.model_ids.sort();
        }
        PricingResponse {
            revision: self.revision,
            currency: "USD".to_owned(),
            defaults_as_of: DEFAULT_PRICING_AS_OF.to_owned(),
            entries,
        }
    }
}
