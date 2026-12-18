//! Field-based models can support more settings than an ID-based catalog.
//! Responses and the signed Codex CLI can expose different presets even for
//! the same model. Keep these separate from the four legacy suffixes.
use std::borrow::Cow;

use super::LEVELS;

const NATIVE: [&str; 9] = [
    "none",
    "minimal",
    "low",
    "medium",
    "high",
    "xhigh",
    "max",
    "ultra",
    "persistent",
];
const THROUGH_HIGH: &[&str] = &["low", "medium", "high"];
const THROUGH_MAX: &[&str] = &["low", "medium", "high", "xhigh", "max"];
const THROUGH_ULTRA: &[&str] = &["low", "medium", "high", "xhigh", "max", "ultra"];

/// A field model is never rewritten merely because its name ends in "-high".
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effort {
    Variants,
    Field {
        levels: Cow<'static, [&'static str]>,
        default: Option<&'static str>,
    },
    Fixed,
}

impl Effort {
    #[must_use]
    pub const fn field(levels: &'static [&'static str]) -> Self {
        Self::Field {
            levels: Cow::Borrowed(levels),
            default: None,
        }
    }

    const fn native(levels: &'static [&'static str], default: &'static str) -> Self {
        Self::Field {
            levels: Cow::Borrowed(levels),
            default: Some(default),
        }
    }

    /// Provider overrides put the preferred effort first. Keep the picker
    /// ordered from least to most effort, with no duplicated entries.
    #[must_use]
    pub fn custom(levels: impl Iterator<Item = &'static str>) -> Self {
        let mut values = Vec::new();
        for level in levels {
            if !values.contains(&level) {
                values.push(level);
            }
        }
        let default = values.first().copied();
        values.sort_unstable_by_key(|level| rank(level));
        Self::Field {
            levels: Cow::Owned(values),
            default,
        }
    }

    /// An existing thread can retain a level from its previous model. Fall
    /// back to the highest supported setting at or below it, then the minimum.
    #[must_use]
    pub fn supported(&self, requested: &str) -> Option<&'static str> {
        let Self::Field { levels, .. } = self else {
            return None;
        };
        let wanted = rank(requested);
        levels
            .iter()
            .rev()
            .find(|level| rank(level) <= wanted)
            .or_else(|| levels.first())
            .copied()
    }
}

fn rank(level: &str) -> Option<usize> {
    NATIVE.iter().position(|&s| s == level)
}

/// The official model/list result from Codex CLI. Only the App Server
/// accepts CLI-specific levels such as persistent and ultra.
#[must_use]
pub fn app_server(model: &str) -> Effort {
    match model {
        "gpt-6.3-astra" => Effort::native(
            &[
                "low",
                "medium",
                "high",
                "xhigh",
                "max",
                "ultra",
                "persistent",
            ],
            "low",
        ),
        "gpt-6.2-sol" | "gpt-6.2-astra" | "gpt-6.1-terra" | "gpt-6.1-sol" | "gpt-6-astra"
        | "gpt-5.6-sol" => Effort::native(THROUGH_ULTRA, "low"),
        "gpt-6-sol" | "gpt-5.6-terra" => Effort::native(THROUGH_ULTRA, "medium"),
        "gpt-6-luna" | "gpt-5.6-luna" => Effort::native(THROUGH_MAX, "medium"),
        "gpt-5-mini" | "o4-mini" => Effort::native(THROUGH_HIGH, "medium"),
        _ => Effort::native(&LEVELS, "medium"),
    }
}

/// [Responses API reasoning settings](https://developers.openai.com/api/docs/guides/reasoning)
/// are independent of the desktop subscription.
#[must_use]
pub fn responses(model: &str) -> Effort {
    match model {
        "gpt-6.3-astra" | "gpt-6.2-astra" | "gpt-6.2-sol" | "gpt-6.1-sol" | "gpt-6-astra" => {
            Effort::native(THROUGH_MAX, "medium")
        }
        "gpt-6.1-terra" | "gpt-6-sol" | "gpt-6-luna" | "gpt-5.6-terra" | "gpt-5.6-luna"
        | "gpt-5.6-sol" => {
            Effort::native(&["none", "low", "medium", "high", "xhigh", "max"], "medium")
        }
        "gpt-5.5" => Effort::native(&["none", "low", "medium", "high", "xhigh"], "medium"),
        "gpt-5.4" | "gpt-5.4-mini" | "gpt-5.4-nano" | "gpt-5.2" => {
            Effort::native(&["none", "low", "medium", "high", "xhigh"], "none")
        }
        "gpt-5" | "gpt-5-mini" | "gpt-5-nano" => {
            Effort::native(&["minimal", "low", "medium", "high"], "medium")
        }
        "o1" | "o3" | "o3-mini" | "o4-mini" => Effort::native(THROUGH_HIGH, "medium"),
        "o3-pro" => Effort::native(&["high"], "high"),
        "gpt-4o" | "gpt-4o-mini" | "gpt-4.1" | "gpt-4.1-mini" | "gpt-4.1-nano" => Effort::Fixed,
        _ => Effort::native(&LEVELS, "medium"),
    }
}

/// The subset of model/list that a gateway can forward to the provider.
/// Ignore other fields, including provider-specific onboarding copy.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelPage {
    pub data: Vec<ListedModel>,
    pub next_cursor: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListedModel {
    pub id: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub hidden: bool,
    default_reasoning_effort: Option<String>,
    supported_reasoning_efforts: Option<Vec<ReasoningOption>>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReasoningOption {
    reasoning_effort: String,
}

impl ListedModel {
    /// None means no capability data, while an explicit empty array means
    /// the model has no selector. Never introduce an unlisted default.
    pub fn levels(&self) -> Option<impl Iterator<Item = &str>> {
        let options = self.supported_reasoning_efforts.as_ref()?;
        let default = self
            .default_reasoning_effort
            .as_deref()
            .filter(|id| options.iter().any(|o| o.reasoning_effort == *id));
        Some(
            default.into_iter().chain(
                options
                    .iter()
                    .map(|o| o.reasoning_effort.as_str())
                    .filter(move |&id| Some(id) != default),
            ),
        )
    }
}
