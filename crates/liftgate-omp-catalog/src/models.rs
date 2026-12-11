//! The models `omp models --json` and `omp --mode rpc` (`get_available_models`) list, and which of
//! them serves a requested model id.

use serde::{Deserialize, Deserializer, Serialize};

use crate::{LIFTGATE_PROVIDER_ID, subscription_rank};

fn deserialize_u64_or_null<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<u64>::deserialize(deserializer)?.unwrap_or(0))
}

/// One model `omp models --json` or `get_available_models` lists: a model of a provider the
/// instance signed in to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OmpRpcModelDescriptor {
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub provider: String,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub reasoning: bool,
    #[serde(default)]
    pub input: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_u64_or_null")]
    pub context_window: u64,
    #[serde(default, deserialize_with = "deserialize_u64_or_null")]
    pub max_tokens: u64,
}

impl OmpRpcModelDescriptor {
    /// Whether the model is this gateway's own (the provider `lg config omp` registers): an OMP
    /// instance never routes to it, or a request would loop back here.
    #[must_use]
    pub fn is_liftgate_loopback(&self) -> bool {
        self.provider
            .trim()
            .eq_ignore_ascii_case(LIFTGATE_PROVIDER_ID)
    }

    /// Whether the model is a chat/completion model (`kind` is absent or `"chat"`).
    #[must_use]
    pub fn is_chat_model(&self) -> bool {
        self.kind
            .as_deref()
            .is_none_or(|k| k.eq_ignore_ascii_case("chat"))
    }

    #[must_use]
    pub fn supports_images(&self) -> bool {
        self.input.iter().any(|k| k.eq_ignore_ascii_case("image"))
    }

    /// `<provider>/<id>`, the form Oh My Pi uses to name a model of one provider.
    #[must_use]
    pub fn qualified_id(&self) -> String {
        format!("{}/{}", self.provider, self.id)
    }
}

/// The chat models of `listed` an OMP instance may route to: Liftgate's own and non-chat entries
/// are left out, and featured subscriptions (led by `google-ai-ultra`) rank first.
#[must_use]
pub fn routable_models(listed: Vec<OmpRpcModelDescriptor>) -> Vec<OmpRpcModelDescriptor> {
    let mut models: Vec<_> = listed
        .into_iter()
        .filter(|m| !m.is_liftgate_loopback() && m.is_chat_model())
        .collect();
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
pub fn select_omp_rpc_model<'a>(
    requested: &str,
    available: &'a [OmpRpcModelDescriptor],
) -> Option<&'a OmpRpcModelDescriptor> {
    let requested = requested.trim();
    let find = |provider: Option<&str>, id: &str| {
        available.iter().find(|m| {
            !m.is_liftgate_loopback()
                && m.is_chat_model()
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
    available: &[OmpRpcModelDescriptor],
) -> Option<(&OmpRpcModelDescriptor, &OmpRpcModelDescriptor)> {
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
            available.iter().find(|m| {
                !m.is_liftgate_loopback() && m.is_chat_model() && m.id.eq_ignore_ascii_case(id)
            })
        })
    };
    let primary = pick(PRIMARY).or_else(|| {
        available
            .iter()
            .find(|m| !m.is_liftgate_loopback() && m.is_chat_model())
    })?;
    Some((primary, pick(FAST).unwrap_or(primary)))
}

fn strip_effort_suffix(raw: &str) -> &str {
    const SUFFIXES: &[&str] = &["-minimal", "-xhigh", "-high", "-medium", "-low", "-max"];
    SUFFIXES
        .iter()
        .find_map(|suffix| raw.strip_suffix(suffix).filter(|stem| !stem.is_empty()))
        .unwrap_or(raw)
}
