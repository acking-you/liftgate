//! The models `pi --mode rpc` lists, and which of them serves a requested model id. Oh My Pi, a
//! fork of Pi, lists its models the same way (`liftgate-omp-catalog`).

use serde::{Deserialize, Deserializer, Serialize};

use crate::{LIFTGATE_PROVIDER_ID, subscription_rank};

/// Oh My Pi's list command returns an array. The same models in an RPC
/// session carry an object with the available efforts and the default.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Thinking {
    Listing(Vec<String>),
    Session {
        #[serde(default)]
        efforts: Option<Vec<String>>,
        #[serde(default, rename = "defaultLevel")]
        default_level: Option<String>,
    },
}

/// One model `get_available_models` lists: a model of a provider the instance signed in to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PiRpcModelDescriptor {
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub provider: String,
    /// What the model is for, where the CLI says (`omp models --json`: `chat`, `embedding`, …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default)]
    pub reasoning: bool,
    /// Pi maps each UI level to a provider-specific string, or null to hide it.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub thinking_level_map: std::collections::BTreeMap<String, Option<String>>,
    /// Oh My Pi publishes the selectable levels directly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<Thinking>,
    #[serde(default)]
    pub input: Vec<String>,
    #[serde(default, deserialize_with = "zero_for_null")]
    pub context_window: u64,
    #[serde(default, deserialize_with = "zero_for_null")]
    pub max_tokens: u64,
}

/// A limit the CLI lists as `null` reads as unknown (`0`), like one it leaves out.
fn zero_for_null<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    Ok(Option::<u64>::deserialize(deserializer)?.unwrap_or(0))
}

impl PiRpcModelDescriptor {
    /// Pi uses its defaults through high. Extended levels are opt-in. Send
    /// the key to the CLI, which translates it to the upstream value itself.
    #[must_use]
    pub fn supports_level(&self, level: &str) -> bool {
        if !self.reasoning {
            return false;
        }
        if let Some(
            Thinking::Listing(choices)
            | Thinking::Session {
                efforts: Some(choices),
                ..
            },
        ) = &self.thinking
        {
            return choices.iter().any(|v| v == level);
        }
        self.thinking_level_map.get(level).map_or_else(
            || matches!(level, "off" | "minimal" | "low" | "medium" | "high"),
            Option::is_some,
        )
    }

    #[must_use]
    pub fn default_level(&self) -> Option<&str> {
        match self.thinking.as_ref()? {
            Thinking::Listing(_) => None,
            Thinking::Session { default_level, .. } => default_level.as_deref(),
        }
    }

    /// Whether the model is this gateway's own (the provider `lg config pi` registers): a Pi
    /// instance never routes to it, or a request would come back here.
    #[must_use]
    pub fn is_liftgate_loopback(&self) -> bool {
        self.provider
            .trim()
            .eq_ignore_ascii_case(LIFTGATE_PROVIDER_ID)
    }

    /// Whether the model answers prompts: every model that does not say it is of another kind.
    #[must_use]
    pub fn is_chat_model(&self) -> bool {
        self.kind
            .as_deref()
            .is_none_or(|kind| kind.eq_ignore_ascii_case("chat"))
    }

    /// Whether an instance may route to the model.
    fn is_routable(&self) -> bool {
        !self.is_liftgate_loopback() && self.is_chat_model()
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
    routable_models_ranked(listed, subscription_rank)
}

/// The chat models of `listed` an instance may route to (Liftgate's own left out), the providers
/// `rank` puts first leading, so a bare id names the featured subscription's model.
#[must_use]
pub fn routable_models_ranked(
    listed: Vec<PiRpcModelDescriptor>,
    rank: impl Fn(&str) -> usize,
) -> Vec<PiRpcModelDescriptor> {
    let mut models: Vec<_> = listed
        .into_iter()
        .filter(PiRpcModelDescriptor::is_routable)
        .collect();
    models.sort_by(|a, b| {
        rank(&a.provider)
            .cmp(&rank(&b.provider))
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
            m.is_routable()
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
                .find(|m| m.is_routable() && m.id.eq_ignore_ascii_case(id))
        })
    };
    let primary = pick(PRIMARY).or_else(|| available.iter().find(|m| m.is_routable()))?;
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
