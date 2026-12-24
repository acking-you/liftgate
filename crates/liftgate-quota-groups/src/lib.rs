//! Which models draw on which quota group of an instance, and what the meters of that group say
//! of a request for one model.
//!
//! Antigravity meters its Gemini models apart from its Claude and GPT models. A used-up Gemini
//! week says nothing of a Claude request, so routing ranks and cools an instance by the group
//! the requested model draws on, and by the whole instance only when no group names the model.

#![forbid(unsafe_code)]

use std::collections::BTreeSet;

use liftgate_types::quota::{MeterStatus, QuotaGroup, QuotaMeter, QuotaSnapshot};
use serde::{Deserialize, Serialize};

/// How Antigravity groups its models, until a quota read of the instance tells.
const ANTIGRAVITY_GROUPS: [&str; 2] = ["Gemini Models", "Claude and GPT models"];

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
    /// The only group of an instance: it takes every model.
    #[must_use]
    pub const fn every() -> Self {
        Self { families: None }
    }

    /// A group beside others. `None` when it does not say which models it holds (Codex's
    /// limits by id): its share of the instance's usage is unknown.
    #[must_use]
    pub fn beside_others(label: &str, models: Option<&str>) -> Option<Self> {
        families(label, models).map(|families| Self {
            families: Some(families),
        })
    }

    /// Whether `model_id`'s usage draws from this group.
    #[must_use]
    pub fn takes(&self, model_id: &str) -> bool {
        self.families
            .as_ref()
            .is_none_or(|families| names(families, model_id))
    }
}

/// A quota group a cooldown is limited to: the models that draw on it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotaScope {
    /// The group as its provider words it ("Gemini Models").
    pub label: String,
    /// The model families it holds, among the other words of its label and model list.
    families: BTreeSet<String>,
}

impl QuotaScope {
    fn new(label: &str, models: Option<&str>) -> Option<Self> {
        families(label, models).map(|families| Self {
            label: label.to_owned(),
            families,
        })
    }

    /// Whether `model_id` draws on the group.
    #[must_use]
    pub fn takes(&self, model_id: &str) -> bool {
        names(&self.families, model_id)
    }

    /// The one group of several in `snapshot` that `model_id` draws on. `None` when the instance
    /// has a single group, or when none or more than one names the model.
    #[must_use]
    pub fn of(snapshot: &QuotaSnapshot, model_id: &str) -> Option<Self> {
        if snapshot.groups.len() <= 1 {
            return None;
        }
        only(
            snapshot
                .groups
                .iter()
                .filter_map(|g| Self::new(&g.label, g.models.as_deref())),
            model_id,
        )
    }

    /// The Antigravity group `model_id` draws on, for an instance whose quota was not read yet.
    #[must_use]
    pub fn antigravity(model_id: &str) -> Option<Self> {
        only(
            ANTIGRAVITY_GROUPS
                .iter()
                .filter_map(|label| Self::new(label, None)),
            model_id,
        )
    }
}

fn only(scopes: impl Iterator<Item = QuotaScope>, model_id: &str) -> Option<QuotaScope> {
    let mut taking = scopes.filter(|scope| scope.takes(model_id));
    let first = taking.next()?;
    taking.next().is_none().then_some(first)
}

/// The share of plan quota left for `model` (0 when the provider says usage is blocked or a
/// meter is used up): the tightest meter of the groups it draws on, or of the whole instance
/// without a model or when no group names it. `None` when no meter tells.
#[must_use]
pub fn remaining_share(snapshot: &QuotaSnapshot, model: Option<&str>) -> Option<f64> {
    if snapshot.blocked {
        return Some(0.0);
    }
    meters(snapshot, model)
        .filter(|m| m.status != MeterStatus::Paused)
        .filter_map(|m| match m.status {
            MeterStatus::Exhausted => Some(0.0),
            _ => m.remaining.map(f64::from),
        })
        .reduce(f64::min)
}

/// When the used-up plan quota `model` draws on comes back: the latest reset among the meters
/// that are used up, of the same groups as [`remaining_share`].
#[must_use]
pub fn resets_at(snapshot: &QuotaSnapshot, model: Option<&str>) -> Option<u64> {
    meters(snapshot, model)
        .filter(|m| {
            m.status == MeterStatus::Exhausted || m.remaining.is_some_and(|r| f64::from(r) <= 0.0)
        })
        .filter_map(|m| m.resets_at_unix_ms)
        .max()
}

/// The meters that count for `model`: its groups', or every group's when none names it.
fn meters<'a>(
    snapshot: &'a QuotaSnapshot,
    model: Option<&'a str>,
) -> impl Iterator<Item = &'a QuotaMeter> {
    let draws = move |group: &QuotaGroup| {
        model.is_some_and(|model| {
            GroupModels::beside_others(&group.label, group.models.as_deref())
                .is_some_and(|models| models.takes(model))
        })
    };
    let named = snapshot.groups.iter().any(draws);
    snapshot
        .groups
        .iter()
        .filter(move |group| !named || draws(group))
        .flat_map(|group| &group.meters)
}

/// The words a group beside others names its models with; `None` when it does not name any.
fn families(label: &str, models: Option<&str>) -> Option<BTreeSet<String>> {
    let says = models.is_some() || words(label).any(|w| w.starts_with("model"));
    says.then(|| {
        words(label)
            .chain(models.into_iter().flat_map(words))
            .collect()
    })
}

fn names(families: &BTreeSet<String>, model_id: &str) -> bool {
    family(model_id).is_some_and(|family| families.contains(&family))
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
