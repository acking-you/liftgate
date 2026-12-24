//! Which models draw on which quota group of an instance, and what the meters of that group say
//! of a request for one model.
//!
//! Antigravity meters its Gemini models apart from its Claude and GPT models. A used-up Gemini
//! week says nothing of a Claude request, so routing ranks and cools an instance by the group
//! the requested model draws on, and by the whole instance only when the groups do not tell.

#![forbid(unsafe_code)]

use std::collections::BTreeSet;

use liftgate_types::quota::{MeterStatus, QuotaGroup, QuotaSnapshot};
use serde::{Deserialize, Serialize};

/// How Antigravity groups its models, until a quota read of the instance tells.
const ANTIGRAVITY_GROUPS: [&str; 2] = ["Gemini Models", "Claude and GPT models"];
const DAY_MS: u64 = 24 * 60 * 60 * 1_000;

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

    /// The one group of several in `snapshot` that `model_id` draws on. `None` when a used-up
    /// quota says nothing of a group: the account is blocked, has a single group or one that does
    /// not say which models it holds, or none or more than one names the model.
    #[must_use]
    pub fn of(snapshot: &QuotaSnapshot, model_id: &str) -> Option<Self> {
        let mut drawn = drawn_on(snapshot, model_id)?;
        let group = drawn.next()?;
        if drawn.next().is_some() {
            return None;
        }
        Self::new(&group.label, group.models.as_deref())
    }

    /// The Antigravity group `model_id` draws on, for an instance whose quota was not read yet.
    #[must_use]
    pub fn antigravity(model_id: &str) -> Option<Self> {
        ANTIGRAVITY_GROUPS
            .iter()
            .filter_map(|label| Self::new(label, None))
            .find(|scope| scope.takes(model_id))
    }
}

/// The groups `model_id` draws on, of an account that meters its models in several and says for
/// each group which. `None` when that cannot be told: the whole account counts then.
fn drawn_on<'a>(
    snapshot: &'a QuotaSnapshot,
    model_id: &str,
) -> Option<impl Iterator<Item = &'a QuotaGroup>> {
    if snapshot.blocked || snapshot.groups.len() <= 1 {
        return None;
    }
    let mut drawn = Vec::new();
    for group in &snapshot.groups {
        // One silent group may be the one the model draws on, whatever the others name.
        if GroupModels::beside_others(&group.label, group.models.as_deref())?.takes(model_id) {
            drawn.push(group);
        }
    }
    (!drawn.is_empty()).then(|| drawn.into_iter())
}

/// The share of plan quota left for `model` (0 when the provider says usage is blocked or a
/// meter is used up): the tightest meter of the groups it draws on, or of the whole instance
/// without a model or when the groups do not tell. `None` when no meter tells.
#[must_use]
pub fn remaining_share(snapshot: &QuotaSnapshot, model: Option<&str>) -> Option<f64> {
    if snapshot.blocked {
        return Some(0.0);
    }
    match model.and_then(|model| drawn_on(snapshot, model)) {
        Some(drawn) => tightest(drawn),
        None => tightest(snapshot.groups.iter()),
    }
}

/// The least share left among the meters in `groups` that apply now.
fn tightest<'a>(groups: impl Iterator<Item = &'a QuotaGroup>) -> Option<f64> {
    groups
        .flat_map(|g| &g.meters)
        .filter(|m| m.status != MeterStatus::Paused)
        .filter_map(|m| match m.status {
            MeterStatus::Exhausted => Some(0.0),
            _ => m.remaining.map(f64::from),
        })
        .reduce(f64::min)
}

/// When, after `now_ms`, the used-up plan quota `model` draws on comes back: the latest reset
/// among the used-up meters of its groups, or of the only group.
///
/// When several groups do not tell which one the model draws on, a used-up one may not be its
/// own: a reset more than a day away then counts only when the whole account is blocked and none
/// comes sooner.
#[must_use]
pub fn resets_at(snapshot: &QuotaSnapshot, model: Option<&str>, now_ms: u64) -> Option<u64> {
    if let Some(drawn) = model.and_then(|model| drawn_on(snapshot, model)) {
        return used_up_until(drawn, now_ms).max();
    }
    let resets = || used_up_until(snapshot.groups.iter(), now_ms);
    if snapshot.groups.len() <= 1 {
        return resets().max();
    }
    let within_a_day = resets().filter(|at| at - now_ms <= DAY_MS).max();
    within_a_day.or_else(|| resets().max().filter(|_| snapshot.blocked))
}

/// The resets after `now_ms` of the used-up meters in `groups`.
fn used_up_until<'a>(
    groups: impl Iterator<Item = &'a QuotaGroup>,
    now_ms: u64,
) -> impl Iterator<Item = u64> {
    groups
        .flat_map(|g| &g.meters)
        .filter(|m| {
            m.status == MeterStatus::Exhausted || m.remaining.is_some_and(|r| f64::from(r) <= 0.0)
        })
        .filter_map(|m| m.resets_at_unix_ms)
        .filter(move |&at| at > now_ms)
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
