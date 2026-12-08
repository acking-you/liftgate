//! What each Claude model accepts on the Messages API: how it thinks, how thinking turns off,
//! which `output_config.effort` levels it takes and whether it allows a forced `tool_choice`.
//!
//! Read from the model id alone, so the names Anthropic-compatible endpoints use
//! (`claude-opus-5.5-high`, `claude-opus-4-5-20251101-thinking`, `anthropic.claude-…-v1:0`,
//! `sonnet-4.5`) resolve like the official ones. A Claude id this table does not know gets the
//! newest models' traits, which only take adaptive thinking. An id that names no Claude at all
//! (another vendor's model behind an Anthropic-compatible endpoint) gets what every such
//! endpoint takes: extended thinking when an effort asks for it, and nothing it did not ask for.

use liftgate_types::canonical::ReasoningEffort;

/// How a model takes the `thinking` field when thinking is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ClaudeThinkingMode {
    /// `{type: "enabled", budget_tokens}` only (Claude 4.5 and older). `adaptive` is a 400.
    Extended,
    /// `{type: "adaptive"}`, depth set by `output_config.effort` (Claude 4.6 and newer).
    /// From Claude 4.7, `enabled` is a 400.
    Adaptive,
}

/// How a model's thinking turns off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ClaudeThinkingOff {
    /// `{type: "disabled"}` at any effort.
    Disabled,
    /// `{type: "disabled"}` at effort `high` or below (Opus 5, Haiku 5.5).
    DisabledUpToHigh,
    /// `{type: "between_tools"}` at effort `high` or below (Sonnet 5.5).
    BetweenToolsUpToHigh,
    /// Never: both `disabled` and `between_tools` are a 400 (Opus 5.5, Fable, Mythos).
    Never,
}

/// The `output_config.effort` levels a model takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ClaudeEfforts {
    /// None: the field is a 400.
    None,
    /// `low` to `high`.
    UpToHigh,
    /// `low` to `high`, and `max`.
    WithMax,
    /// `low` to `xhigh`, and `max`.
    All,
}

/// One `output_config.effort` value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ClaudeEffort {
    Low,
    Medium,
    High,
    XHigh,
    Max,
}

impl ClaudeEffort {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
            Self::Max => "max",
        }
    }

    /// Above `high`: where some models no longer let thinking turn off.
    pub(super) const fn above_high(self) -> bool {
        match self {
            Self::Low | Self::Medium | Self::High => false,
            Self::XHigh | Self::Max => true,
        }
    }
}

/// The Messages API traits of one Claude model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ClaudeModelTraits {
    pub(super) thinking: ClaudeThinkingMode,
    pub(super) thinking_off: ClaudeThinkingOff,
    /// Thinks without a `thinking` field (Claude 5 and newer, Mythos Preview).
    pub(super) thinks_by_default: bool,
    pub(super) efforts: ClaudeEfforts,
    /// Takes `tool_choice` `any` / `tool`; otherwise only `auto` and `none`.
    pub(super) forced_tool_choice: bool,
}

impl ClaudeModelTraits {
    /// The `output_config.effort` for `effort`: `xhigh` falls back to `max` and then to `high`
    /// on models without it. `None` on models that take no effort.
    pub(super) const fn effort_for(self, effort: ReasoningEffort) -> Option<ClaudeEffort> {
        let highest = match self.efforts {
            ClaudeEfforts::None => return None,
            ClaudeEfforts::UpToHigh => ClaudeEffort::High,
            ClaudeEfforts::WithMax => ClaudeEffort::Max,
            ClaudeEfforts::All => ClaudeEffort::XHigh,
        };
        Some(match effort {
            ReasoningEffort::Low => ClaudeEffort::Low,
            ReasoningEffort::Medium => ClaudeEffort::Medium,
            ReasoningEffort::High => ClaudeEffort::High,
            ReasoningEffort::XHigh => highest,
        })
    }
}

const fn traits(
    thinking: ClaudeThinkingMode,
    thinking_off: ClaudeThinkingOff,
    thinks_by_default: bool,
    efforts: ClaudeEfforts,
    forced_tool_choice: bool,
) -> ClaudeModelTraits {
    ClaudeModelTraits {
        thinking,
        thinking_off,
        thinks_by_default,
        efforts,
        forced_tool_choice,
    }
}

use ClaudeEfforts::{All, UpToHigh, WithMax};
use ClaudeThinkingMode::{Adaptive, Extended};
use ClaudeThinkingOff::{BetweenToolsUpToHigh, Disabled, DisabledUpToHigh, Never};

/// Claude 4.5 and older except Opus 4.5, and every model that is not a Claude.
const LEGACY: ClaudeModelTraits = traits(Extended, Disabled, false, ClaudeEfforts::None, true);
const OPUS_4_5: ClaudeModelTraits = traits(Extended, Disabled, false, UpToHigh, true);
/// Opus 4.6 and Sonnet 4.6 (extended thinking still works there but is deprecated).
const CLAUDE_4_6: ClaudeModelTraits = traits(Adaptive, Disabled, false, WithMax, true);
/// Opus 4.7 and 4.8.
const OPUS_4_7: ClaudeModelTraits = traits(Adaptive, Disabled, false, All, true);
const OPUS_5: ClaudeModelTraits = traits(Adaptive, DisabledUpToHigh, true, All, true);
const SONNET_5: ClaudeModelTraits = traits(Adaptive, Disabled, true, All, true);
const HAIKU_5_5: ClaudeModelTraits = traits(Adaptive, DisabledUpToHigh, true, All, true);
const SONNET_5_5: ClaudeModelTraits = traits(Adaptive, BetweenToolsUpToHigh, true, All, false);
const OPUS_5_5: ClaudeModelTraits = traits(Adaptive, Never, true, All, false);
/// Fable 5 and Mythos 5.
const FABLE_5: ClaudeModelTraits = traits(Adaptive, Never, true, All, true);
/// Fable and Mythos 5.1 and newer.
const FABLE_5_1: ClaudeModelTraits = traits(Adaptive, Never, true, All, false);
const MYTHOS_PREVIEW: ClaudeModelTraits = traits(Adaptive, Never, true, WithMax, true);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Family {
    Opus,
    Sonnet,
    Haiku,
    Fable,
    Mythos,
}

impl Family {
    fn of(token: &str) -> Option<Self> {
        match token {
            "opus" => Some(Self::Opus),
            "sonnet" => Some(Self::Sonnet),
            "haiku" => Some(Self::Haiku),
            "fable" => Some(Self::Fable),
            "mythos" => Some(Self::Mythos),
            _ => None,
        }
    }
}

/// The traits of the model `model` names.
#[must_use]
pub(super) fn claude_model_traits(model: &str) -> ClaudeModelTraits {
    let Some((family, version)) = parse_claude_model(model) else {
        // A Claude of a family not known yet behaves like the newest; anything else is another
        // vendor's model.
        return if model.to_ascii_lowercase().contains("claude") {
            OPUS_5_5
        } else {
            LEGACY
        };
    };
    match (family, version) {
        (Family::Opus, Some(v)) if v >= (5, 5) => OPUS_5_5,
        (Family::Opus, Some(v)) if v >= (5, 0) => OPUS_5,
        (Family::Opus, Some(v)) if v >= (4, 7) => OPUS_4_7,
        (Family::Opus, Some((4, 6))) | (Family::Sonnet, Some((4, 6..=9))) => CLAUDE_4_6,
        (Family::Opus, Some((4, 5))) => OPUS_4_5,
        (Family::Opus | Family::Sonnet | Family::Haiku, Some(v)) if v < (4, 6) => LEGACY,
        (Family::Sonnet, Some(v)) if v < (5, 5) => SONNET_5,
        (Family::Sonnet, _) => SONNET_5_5,
        (Family::Haiku, _) => HAIKU_5_5,
        (Family::Mythos, None) => MYTHOS_PREVIEW,
        (Family::Fable | Family::Mythos, Some((5, 0))) => FABLE_5,
        (Family::Fable | Family::Mythos, _) => FABLE_5_1,
        (Family::Opus, _) => OPUS_5_5,
    }
}

/// The family and `(major, minor)` version of a Claude model id, with or without `claude` in
/// it (`sonnet-4.5`); the version is `None` when the id carries none (`claude-mythos-preview`).
/// Dates, effort and `thinking` suffixes, and vendor prefixes and suffixes are ignored.
fn parse_claude_model(model: &str) -> Option<(Family, Option<(u8, u8)>)> {
    let lower = model.trim().to_ascii_lowercase();
    // Past a vendor prefix (`anthropic.claude-…`) when the id has one.
    let name = lower
        .find("claude")
        .and_then(|at| lower.get(at..))
        .unwrap_or(&lower);
    let tokens: Vec<&str> = name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    let (at, family) = tokens
        .iter()
        .enumerate()
        .find_map(|(i, t)| Family::of(t).map(|f| (i, f)))?;
    let version_part = |t: &&str| (t.len() <= 2).then(|| t.parse::<u8>().ok()).flatten();
    // `claude-opus-4-5-…` names the version after the family, `claude-3-5-sonnet-…` before it.
    let after = tokens.get(at.saturating_add(1)..).unwrap_or_default();
    let mut numbers: Vec<u8> = after.iter().map_while(version_part).collect();
    if numbers.is_empty() {
        let before = tokens.get(..at).unwrap_or_default();
        numbers = before.iter().rev().map_while(version_part).collect();
        numbers.reverse();
    }
    let version = numbers
        .first()
        .map(|major| (*major, numbers.get(1).copied().unwrap_or(0)));
    Some((family, version))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_official_and_compatible_ids() {
        for (id, family, version) in [
            ("claude-opus-5-5", Family::Opus, Some((5, 5))),
            ("claude-opus-5.5-thinking-high", Family::Opus, Some((5, 5))),
            ("claude-opus-4-5-20251101", Family::Opus, Some((4, 5))),
            ("claude-opus-4-20250514", Family::Opus, Some((4, 0))),
            (
                "claude-haiku-4-5-20251001-thinking",
                Family::Haiku,
                Some((4, 5)),
            ),
            ("claude-3-7-sonnet-20250219", Family::Sonnet, Some((3, 7))),
            (
                "anthropic.claude-sonnet-4-6-v1:0",
                Family::Sonnet,
                Some((4, 6)),
            ),
            ("claude-fable-5", Family::Fable, Some((5, 0))),
            ("claude-mythos-preview", Family::Mythos, None),
        ] {
            assert_eq!(parse_claude_model(id), Some((family, version)), "{id}");
        }
        // Compatible endpoints drop the `claude` prefix.
        assert_eq!(
            parse_claude_model("haiku-4-5"),
            Some((Family::Haiku, Some((4, 5))))
        );
        assert_eq!(
            parse_claude_model("kiro/sonnet-4.5"),
            Some((Family::Sonnet, Some((4, 5))))
        );
        assert_eq!(parse_claude_model("gpt-6.2-astra"), None);
        assert_eq!(parse_claude_model("auto"), None);
    }

    #[test]
    fn traits_follow_the_per_model_tables() {
        let opus = claude_model_traits("claude-opus-5-5");
        assert_eq!(opus.thinking, Adaptive);
        assert_eq!(opus.thinking_off, Never);
        assert!(!opus.forced_tool_choice);
        assert_eq!(
            opus.effort_for(ReasoningEffort::XHigh),
            Some(ClaudeEffort::XHigh)
        );

        assert_eq!(claude_model_traits("claude-fable-5-2"), FABLE_5_1);
        assert_eq!(claude_model_traits("claude-fable-5"), FABLE_5);
        assert_eq!(
            claude_model_traits("claude-sonnet-5-5").thinking_off,
            BetweenToolsUpToHigh
        );
        assert_eq!(
            claude_model_traits("claude-haiku-5-5").thinking_off,
            DisabledUpToHigh
        );
        assert_eq!(claude_model_traits("claude-opus-4-8"), OPUS_4_7);

        let opus_4_6 = claude_model_traits("claude-opus-4-6");
        assert_eq!(opus_4_6.thinking, Adaptive);
        assert!(!opus_4_6.thinks_by_default);
        assert_eq!(
            opus_4_6.effort_for(ReasoningEffort::XHigh),
            Some(ClaudeEffort::Max)
        );

        let opus_4_5 = claude_model_traits("claude-opus-4-5-20251101");
        assert_eq!(opus_4_5.thinking, Extended);
        assert_eq!(
            opus_4_5.effort_for(ReasoningEffort::XHigh),
            Some(ClaudeEffort::High)
        );

        let haiku_4_5 = claude_model_traits("claude-haiku-4-5");
        assert_eq!(haiku_4_5.thinking, Extended);
        assert_eq!(haiku_4_5.effort_for(ReasoningEffort::High), None);
        assert_eq!(claude_model_traits("claude-sonnet-4-5-20250929"), LEGACY);

        assert_eq!(claude_model_traits("claude-mythos-preview"), MYTHOS_PREVIEW);
        // A Claude family this table does not know yet behaves like the newest models; an id
        // that names no Claude keeps to what every compatible endpoint takes.
        assert_eq!(claude_model_traits("claude-next-6"), OPUS_5_5);
        for other in ["auto", "glm-4.6", "deepseek-chat"] {
            assert_eq!(claude_model_traits(other), LEGACY, "{other}");
        }
        assert_eq!(claude_model_traits("sonnet-4.5"), LEGACY);
        assert_eq!(claude_model_traits("opus-5-5"), OPUS_5_5);
    }
}
