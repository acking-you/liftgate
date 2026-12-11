//! The models `pi --mode rpc` lists, and which of them serves a requested model id.

use serde::{Deserialize, Serialize};

use crate::{LIFTGATE_PROVIDER_ID, subscription_rank};

/// One model `get_available_models` lists: a model of a provider the instance signed in to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PiRpcModelDescriptor {
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub provider: String,
    #[serde(default)]
    pub reasoning: bool,
    #[serde(default)]
    pub input: Vec<String>,
    #[serde(default)]
    pub context_window: u64,
    #[serde(default)]
    pub max_tokens: u64,
}

impl PiRpcModelDescriptor {
    /// Whether the model is this gateway's own (the provider `lg config pi` registers): a Pi
    /// instance never routes to it, or a request would come back here.
    #[must_use]
    pub fn is_liftgate_loopback(&self) -> bool {
        self.provider
            .trim()
            .eq_ignore_ascii_case(LIFTGATE_PROVIDER_ID)
    }

    #[must_use]
    pub fn supports_images(&self) -> bool {
        self.input.iter().any(|k| k.eq_ignore_ascii_case("image"))
    }

    /// `<provider>/<id>`, the form Pi itself uses to name a model of one provider.
    #[must_use]
    pub fn qualified_id(&self) -> String {
        format!("{}/{}", self.provider, self.id)
    }
}

/// The models of `listed` a Pi instance may route to: Liftgate's own are left out.
#[must_use]
pub fn routable_models(listed: Vec<PiRpcModelDescriptor>) -> Vec<PiRpcModelDescriptor> {
    let mut models: Vec<_> = listed
        .into_iter()
        .filter(|m| !m.is_liftgate_loopback())
        .collect();
    // The featured subscriptions first, so a bare id names the subscription's model.
    models.sort_by(|a, b| {
        subscription_rank(&a.provider)
            .cmp(&subscription_rank(&b.provider))
            .then_with(|| a.provider.cmp(&b.provider))
            .then_with(|| a.id.cmp(&b.id))
    });
    models
}

/// The model of `available` (ranked by [`routable_models`]) that `requested` names: a
/// `<provider>/<id>`, or a bare id (the highest-ranked provider's), either with an effort suffix
/// (`gemini-4-carbon-high`) or without. `None` when no listed model has that id.
#[must_use]
pub fn select_pi_rpc_model<'a>(
    requested: &str,
    available: &'a [PiRpcModelDescriptor],
) -> Option<&'a PiRpcModelDescriptor> {
    let requested = requested.trim();
    let find = |provider: Option<&str>, id: &str| {
        available.iter().find(|m| {
            !m.is_liftgate_loopback()
                && m.id.eq_ignore_ascii_case(id)
                && provider.is_none_or(|p| m.provider.eq_ignore_ascii_case(p))
        })
    };
    let lookup = |provider: Option<&str>, id: &str| {
        find(provider, id).or_else(|| {
            let stem = strip_effort_suffix(id);
            (stem != id).then(|| find(provider, stem)).flatten()
        })
    };
    if let Some((provider, id)) = requested.split_once('/')
        && let Some(found) = lookup(Some(provider), id)
    {
        return Some(found);
    }
    lookup(None, requested)
}

/// The models a newly signed-in instance defaults to, `(primary, fast)`, when its catalog lacks
/// the built-in default: the strongest listed model a featured subscription serves, and its
/// fastest sibling (the primary itself when none is listed).
#[must_use]
pub fn recommend_default_and_fast_models(
    available: &[PiRpcModelDescriptor],
) -> Option<(&PiRpcModelDescriptor, &PiRpcModelDescriptor)> {
    const PRIMARY: &[&str] = &[
        "gemini-4-carbon",
        "gpt-6.2-astra",
        "claude-opus-5-5",
        "claude-sonnet-5-5",
        "kimi-for-coding",
    ];
    const FAST: &[&str] = &[
        "gemini-3.5-flash-lite",
        "gemini-4-hydrogen",
        "gpt-6-luna",
        "claude-haiku-5-5",
    ];
    let pick = |wanted: &[&str]| {
        wanted.iter().find_map(|id| {
            available
                .iter()
                .find(|m| !m.is_liftgate_loopback() && m.id.eq_ignore_ascii_case(id))
        })
    };
    let primary = pick(PRIMARY).or_else(|| available.iter().find(|m| !m.is_liftgate_loopback()))?;
    Some((primary, pick(FAST).unwrap_or(primary)))
}

/// `raw` without a trailing reasoning-effort suffix (`-high`, `-xhigh`, …).
fn strip_effort_suffix(raw: &str) -> &str {
    const SUFFIXES: &[&str] = &["-minimal", "-xhigh", "-high", "-medium", "-low", "-max"];
    SUFFIXES
        .iter()
        .find_map(|suffix| raw.strip_suffix(suffix).filter(|stem| !stem.is_empty()))
        .unwrap_or(raw)
}
