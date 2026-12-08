use crate::acp::AvailableModel;
use crate::canonical::ReasoningEffort;
use crate::config::ModelId;

/// Delimiter separating the Claude Desktop safe role prefix (`claude-{opus|sonnet|haiku}-5-5`)
/// from the reversibly encoded Antigravity ACP model identifier.
pub const CLAUDE_DESKTOP_ROUTE_MARKER: &str = "-lg--";

/// Verified upstream `agy acp` uncompacted session ceiling for `gemini-*` models.
///
/// Although `agy acp` reports `usage_update.size = 1,048,576`, it triggers forced internal
/// post-turn context summarization as soon as `used` crosses `524,288` tokens (`50%` of 1 Mi).
/// Declaring `500,000` with a `425,000` auto-compaction threshold lets Codex and Claude Code
/// compact cleanly on warm sessions before upstream summarization ever fires.
pub const GEMINI_DEFAULT_WINDOW: u64 = 500_000;
pub const GEMINI_DEFAULT_COMPACT_LIMIT: u64 = 425_000;
pub const CLAUDE_DEFAULT_WINDOW: u64 = 200_000;
pub const CLAUDE_DEFAULT_COMPACT_LIMIT: u64 = 170_000;
pub const GPT_OSS_DEFAULT_WINDOW: u64 = 128_000;
pub const GPT_OSS_DEFAULT_COMPACT_LIMIT: u64 = 110_000;

const _: () = {
    assert!(
        GEMINI_DEFAULT_WINDOW > GEMINI_DEFAULT_COMPACT_LIMIT,
        "default Gemini window must exceed its auto-compaction threshold"
    );
    assert!(
        CLAUDE_DEFAULT_WINDOW > CLAUDE_DEFAULT_COMPACT_LIMIT,
        "Claude window must exceed its auto-compaction threshold"
    );
    assert!(
        GPT_OSS_DEFAULT_WINDOW > GPT_OSS_DEFAULT_COMPACT_LIMIT
            && GPT_OSS_DEFAULT_COMPACT_LIMIT >= 100_000,
        "GPT-OSS window must exceed its auto-compaction threshold and stay >= 100k"
    );
};

/// Canonical synthetic auto-routed model identifier for `ProviderDriverKind::GrokBot`
/// (coding-harness mode with client tool bridging and `<api_gateway_bridge_rules>`).
pub const GROK_BOT_AUTO_MODEL_ID: &str = "grok-bot-auto";

/// Canonical synthetic native pure-chat model identifier for `ProviderDriverKind::GrokBot`
/// (zero client tool injection, zero bridge rules, Grok Bot's own cloud-native tools intact).
pub const GROK_BOT_CHAT_MODEL_ID: &str = "grok-bot-chat";

/// Returns `true` when `model` names Grok Bot's native pure-chat mode (`"grok-bot-chat"` or its
/// `"grok-bot-native"` alias, ignoring case and any `@<instance>`, context-window tag, or effort
/// suffix).
#[must_use]
pub fn is_grok_bot_chat_model(model: &str) -> bool {
    let trimmed = model.trim();
    if trimmed.is_empty() {
        return false;
    }
    let head = match trimmed.rsplit_once('@') {
        Some((base, suffix)) if !base.is_empty() && !suffix.is_empty() => base,
        _ => trimmed,
    };
    let without_window = strip_context_window_tag(head);
    let base = strip_known_effort_suffix(without_window);
    base.eq_ignore_ascii_case(GROK_BOT_CHAT_MODEL_ID)
        || base.eq_ignore_ascii_case("grok-bot-native")
}

/// Normalizes caller-supplied Grok Bot model aliases (`"grok-bot"` → `"grok-bot-auto"`,
/// `"grok-bot-native"` → `"grok-bot-chat"`, preserving any `@<instance>` qualifier or trailing
/// effort suffix).
///
/// Returns `Cow::Borrowed` untouched for every other model ID.
#[must_use]
pub fn normalize_grok_bot_model_alias(raw: &str) -> std::borrow::Cow<'_, str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return std::borrow::Cow::Borrowed(raw);
    }
    let (head, qualifier) = match trimmed.rsplit_once('@') {
        Some((base, suffix)) if !base.is_empty() && !suffix.is_empty() => (base, Some(suffix)),
        _ => (trimmed, None),
    };
    let (base, effort) = split_known_effort_suffix(head);
    let canonical = if base.eq_ignore_ascii_case("grok-bot") {
        GROK_BOT_AUTO_MODEL_ID
    } else if base.eq_ignore_ascii_case("grok-bot-native") {
        GROK_BOT_CHAT_MODEL_ID
    } else {
        return std::borrow::Cow::Borrowed(raw);
    };
    let mut out = String::with_capacity(
        canonical.len()
            + effort.map_or(0, |e| 1 + e.as_suffix().len())
            + qualifier.map_or(0, |q| 1 + q.len()),
    );
    out.push_str(canonical);
    if let Some(e) = effort {
        out.push('-');
        out.push_str(e.as_suffix());
    }
    if let Some(q) = qualifier {
        out.push('@');
        out.push_str(q);
    }
    std::borrow::Cow::Owned(out)
}

/// Advertised context window and client compaction threshold for the ACP transport.
#[must_use]
pub fn context_limits(model_id: &str) -> (u64, u64) {
    let trimmed = model_id.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("gemini-2.5-") {
        return (1_048_576, 890_000);
    }
    if lower.starts_with("gpt-5") {
        return (400_000, 272_000);
    }
    if lower.starts_with("grok-bot") {
        return (256_000, 217_600);
    }
    if lower.starts_with("grok-") {
        return (256_000, 215_000);
    }
    if trimmed
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("gemini-"))
    {
        (GEMINI_DEFAULT_WINDOW, GEMINI_DEFAULT_COMPACT_LIMIT)
    } else if trimmed
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("gpt-oss"))
    {
        (GPT_OSS_DEFAULT_WINDOW, GPT_OSS_DEFAULT_COMPACT_LIMIT)
    } else {
        (CLAUDE_DEFAULT_WINDOW, CLAUDE_DEFAULT_COMPACT_LIMIT)
    }
}

/// Resolves an arbitrary caller model string (from Codex, Claude Code, or direct ACP model id)
/// and optional reasoning effort into a concrete ACP `ModelId`.
#[must_use]
pub fn resolve_model_id(
    requested: Option<&str>,
    effort_hint: Option<ReasoningEffort>,
    available: &[AvailableModel],
    default_model: &ModelId,
) -> ModelId {
    let Some(raw_input) = requested.map(str::trim).filter(|s| !s.is_empty()) else {
        return resolve_effort_family(default_model.as_str(), effort_hint, available)
            .unwrap_or_else(|| default_model.clone());
    };
    let raw_stripped = strip_context_window_tag(raw_input);
    let decoded_desktop = decode_claude_desktop_route_id(raw_stripped);
    let raw_decoded = decoded_desktop.as_deref().unwrap_or(raw_stripped);
    let alias_normalized = normalize_grok_bot_model_alias(raw_decoded);
    let raw = alias_normalized.as_ref();

    // 1. Exact match in ACP catalog — except when caller kept a `-high` or `-xhigh` model while
    //    explicitly lowering `--effort` (`-high` -> `low`/`medium`; `-xhigh` -> `low`/`medium`/`high`).
    //    Never upgrade `-high` -> `-xhigh` or `-low` -> `-high` when an exact model ID was requested
    //    (Codex defaults unknown third-party models to `reasoning.effort = "xhigh"`).
    let raw_lower = raw.to_ascii_lowercase();
    let caller_lowered_effort = (raw_lower.ends_with("-high")
        && matches!(
            effort_hint,
            Some(ReasoningEffort::Low | ReasoningEffort::Medium)
        ))
        || (raw_lower.ends_with("-xhigh")
            && matches!(
                effort_hint,
                Some(ReasoningEffort::Low | ReasoningEffort::Medium | ReasoningEffort::High)
            ));
    if !caller_lowered_effort
        && let Some(hit) = available
            .iter()
            .find(|m| m.model_id.eq_ignore_ascii_case(raw))
        && let Ok(id) = ModelId::try_new(&hit.model_id)
    {
        return id;
    }

    // 2. Prefix + effort match (e.g. `gemini-4-carbon` or `claude-sonnet-5-5` + effort)
    if let Some(id) = resolve_effort_family(raw, effort_hint, available) {
        return id;
    }

    // 3. Smart family mapping for Claude Code & OpenAI Codex harnesses
    let lower = raw.to_ascii_lowercase();
    if lower.contains("haiku")
        || lower.contains("flash")
        || lower.contains("mini")
        || lower.contains("nano")
    {
        return select_fastest_gemini_model(available, default_model);
    } else if lower.contains("opus") {
        if let Some(id) = select_claude_family_model("opus", effort_hint, available) {
            return id;
        }
    } else if lower.contains("sonnet") || lower.contains("fable") {
        if let Some(id) = select_claude_family_model("sonnet", effort_hint, available)
            .or_else(|| select_claude_family_model("opus", effort_hint, available))
        {
            return id;
        }
    } else if lower.contains("orchestrator") {
        let preferred = if lower.contains("neon") {
            "gemini-pro-orchestrator-neon"
        } else if lower.contains("argon") {
            "gemini-pro-orchestrator-argon"
        } else {
            "gemini-pro-orchestrator"
        };
        if let Some(hit) = available
            .iter()
            .find(|m| m.model_id.eq_ignore_ascii_case(preferred))
            .or_else(|| {
                available.iter().find(|m| {
                    m.model_id
                        .to_ascii_lowercase()
                        .starts_with("gemini-pro-orchestrator")
                })
            })
            && let Ok(id) = ModelId::try_new(&hit.model_id)
        {
            return id;
        }
    }

    // 4. If available catalog is empty (e.g. unit test without catalog) and raw is a valid Antigravity/Claude/Gemini id, pass it through
    if available.is_empty()
        && (lower.starts_with("gemini-")
            || lower.starts_with("claude-")
            || lower.starts_with("gpt-oss"))
        && let Ok(id) = ModelId::try_new(raw)
    {
        return id;
    }

    // 5. Fallback to default model (applying caller's effort hint if possible)
    resolve_effort_family(default_model.as_str(), effort_hint, available)
        .unwrap_or_else(|| default_model.clone())
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct FastGeminiRank {
    family_tier: u8,
    effort_score: u8,
    major: u32,
    minor: u32,
}

/// Dynamically selects the newest, fastest, lowest-cost Gemini model from the live ACP catalog
/// for Auto Mode safety classification and lightweight background utility calls.
#[must_use]
pub fn select_fastest_gemini_model(available: &[AvailableModel], fallback: &ModelId) -> ModelId {
    let mut best: Option<(FastGeminiRank, &str)> = None;

    for candidate in available {
        let id = candidate.model_id.trim();
        let lower = id.to_ascii_lowercase();
        if !lower.starts_with("gemini-") || lower.starts_with("gemini-3.8-flash") {
            continue;
        }

        let family_tier: u8 = if lower.contains("flash-lite") {
            6
        } else if lower.contains("flash") {
            5
        } else if lower.contains("hydrogen") {
            4
        } else if lower.contains("neon") {
            3
        } else if lower.contains("argon") {
            2
        } else if lower.contains("carbon") {
            1
        } else {
            continue;
        };

        let effort_score: u8 = if lower.ends_with("-low") {
            4
        } else if lower.ends_with("-medium") {
            3
        } else if !lower.ends_with("-high") && !lower.ends_with("-xhigh") {
            2
        } else {
            1
        };

        let (major, minor) = parse_gemini_version(&lower);
        // Prefer low-effort Flash/Flash-Lite first, then newest Gemini generation
        let rank = FastGeminiRank {
            family_tier,
            effort_score,
            major,
            minor,
        };
        if best.as_ref().is_none_or(|(prev_rank, _)| rank > *prev_rank) {
            best = Some((rank, id));
        }
    }

    if let Some((_, chosen)) = best
        && let Ok(model_id) = ModelId::try_new(chosen)
    {
        return model_id;
    }

    if available.is_empty()
        || fallback
            .as_str()
            .to_ascii_lowercase()
            .starts_with("gemini-3.8-flash")
    {
        ModelId::fallback_fast()
    } else {
        fallback.clone()
    }
}

fn parse_gemini_version(lower_id: &str) -> (u32, u32) {
    let Some(rest) = lower_id.strip_prefix("gemini-") else {
        return (0, 0);
    };
    let ver_token = rest.split('-').next().unwrap_or_default();
    if let Some((maj_s, min_s)) = ver_token.split_once('.') {
        let maj = maj_s.parse::<u32>().unwrap_or(0);
        let min = min_s.parse::<u32>().unwrap_or(0);
        (maj, min)
    } else {
        (ver_token.parse::<u32>().unwrap_or(0), 0)
    }
}

fn select_claude_family_model(
    family: &str,
    effort_hint: Option<ReasoningEffort>,
    available: &[AvailableModel],
) -> Option<ModelId> {
    let prefix = format!("claude-{family}-");
    let mut best_version: Option<((u32, u32), &str)> = None;

    for candidate in available {
        let id = candidate.model_id.trim();
        let lower = id.to_ascii_lowercase();
        let Some(rest) = lower.strip_prefix(&prefix) else {
            continue;
        };
        let mut parts = rest.split('-');
        let Some(first) = parts.next() else {
            continue;
        };
        let (version, base_len) = if let Some((maj_s, min_s)) = first.split_once('.')
            && let Ok(maj) = maj_s.parse::<u32>()
            && let Ok(min) = min_s.parse::<u32>()
        {
            ((maj, min), prefix.len() + first.len())
        } else if let Ok(maj) = first.parse::<u32>() {
            if let Some(second) = parts.next()
                && let Ok(min) = second.parse::<u32>()
                && min < 1_000
            {
                ((maj, min), prefix.len() + first.len() + 1 + second.len())
            } else {
                ((maj, 0), prefix.len() + first.len())
            }
        } else {
            ((0, 0), id.len())
        };

        let Some(base) = id.get(..base_len) else {
            continue;
        };
        if best_version.is_none_or(|(prev_ver, _)| version > prev_ver) {
            best_version = Some((version, base));
        }
    }

    let (_, best_base) = best_version?;
    if let Some(id) = resolve_effort_family(
        best_base,
        Some(effort_hint.unwrap_or(ReasoningEffort::High)),
        available,
    ) {
        return Some(id);
    }

    let matches_best_base = |m: &&AvailableModel| {
        let trimmed = m.model_id.trim();
        trimmed
            .get(..best_base.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(best_base))
            && trimmed
                .as_bytes()
                .get(best_base.len())
                .is_none_or(|&next| next == b'-')
    };

    let chosen = if effort_hint != Some(ReasoningEffort::Low) {
        available
            .iter()
            .filter(matches_best_base)
            .find(|m| m.model_id.to_ascii_lowercase().ends_with("-thinking"))
            .or_else(|| available.iter().find(matches_best_base))
    } else {
        available.iter().find(matches_best_base)
    }?;

    ModelId::try_new(&chosen.model_id).ok()
}

/// Selects a variant within one model family without applying harness aliases.
#[must_use]
pub fn resolve_effort_family(
    base_or_full: &str,
    effort: Option<ReasoningEffort>,
    available: &[AvailableModel],
) -> Option<ModelId> {
    let base = strip_known_effort_suffix(base_or_full);
    let target_efforts: &[&str] = match effort {
        Some(ReasoningEffort::XHigh) => &["xhigh", "high", "medium", "low"],
        Some(ReasoningEffort::High) => &["high", "medium", "low", "xhigh"],
        Some(ReasoningEffort::Medium) => &["medium", "high", "low", "xhigh"],
        Some(ReasoningEffort::Low) => &["low", "medium", "high", "xhigh"],
        None => &["high", "medium", "low", "xhigh"],
    };

    for suffix in target_efforts {
        let candidate = format!("{base}-{suffix}");
        if let Some(hit) = available
            .iter()
            .find(|m| m.model_id.eq_ignore_ascii_case(&candidate))
            && let Ok(id) = ModelId::try_new(&hit.model_id)
        {
            return Some(id);
        }
    }

    available
        .iter()
        .find(|m| m.model_id.eq_ignore_ascii_case(base))
        .and_then(|hit| ModelId::try_new(&hit.model_id).ok())
}

/// Strips a trailing Antigravity effort suffix (`-xhigh`, `-high`, `-medium`, `-low`).
#[must_use]
pub fn strip_known_effort_suffix(model: &str) -> &str {
    split_known_effort_suffix(model).0
}

/// Splits a trailing Antigravity effort suffix (`-xhigh`, `-high`, `-medium`, `-low`) into
/// `(base_model, Some(effort))`, or `(model, None)` when no known effort suffix is present.
#[must_use]
pub fn split_known_effort_suffix(model: &str) -> (&str, Option<ReasoningEffort>) {
    for (suffix, effort) in [
        ("-xhigh", ReasoningEffort::XHigh),
        ("-high", ReasoningEffort::High),
        ("-medium", ReasoningEffort::Medium),
        ("-low", ReasoningEffort::Low),
    ] {
        if let Some(split_at) = model.len().checked_sub(suffix.len())
            && let Some((head, tail)) = model.split_at_checked(split_at)
            && tail.eq_ignore_ascii_case(suffix)
            && !head.is_empty()
        {
            return (head, Some(effort));
        }
    }
    (model, None)
}

/// Decodes any Claude Desktop reversible route ID (`claude-*-lg--...`), strips trailing
/// context-window tags (`[1m]`, `[200k]`, ...) and Antigravity effort suffixes, returning
/// `(clean_base_model, suffix_effort)`.
#[must_use]
pub fn strip_model_effort_and_window_tags(
    model: &str,
) -> (std::borrow::Cow<'_, str>, Option<ReasoningEffort>) {
    let without_window = strip_context_window_tag(model.trim());
    if let Some(decoded) = decode_claude_desktop_route_id(without_window) {
        let (base, effort) = split_known_effort_suffix(&decoded);
        return (std::borrow::Cow::Owned(base.to_owned()), effort);
    }
    let (base, effort) = split_known_effort_suffix(without_window);
    (std::borrow::Cow::Borrowed(base), effort)
}

pub fn strip_context_window_tag(model: &str) -> &str {
    for suffix in [
        "[1m]", "[1M]", "[500k]", "[500K]", "[280k]", "[280K]", "[200k]", "[200K]", "[128k]",
        "[128K]",
    ] {
        if let Some(stripped) = model.strip_suffix(suffix) {
            return stripped.trim();
        }
    }
    model
}

/// Returns `true` when `model_id` satisfies Claude Desktop's 3P `inferenceModels` validator
/// (`claude-{sonnet|opus|haiku|fable}-<non-empty>` without `[1m]` tags).
#[must_use]
pub fn is_claude_desktop_safe_model_id(model_id: &str) -> bool {
    let normalized = model_id.trim().to_ascii_lowercase();
    if normalized.contains('[') || normalized.contains(']') {
        return false;
    }
    let Some(tail) = normalized
        .strip_prefix("anthropic/claude-")
        .or_else(|| normalized.strip_prefix("claude-"))
    else {
        return false;
    };
    ["sonnet-", "opus-", "haiku-", "fable-"]
        .iter()
        .any(|prefix| {
            tail.strip_prefix(prefix)
                .is_some_and(|rest| !rest.is_empty())
        })
}

/// Encodes an arbitrary ACP `model_id` into a lowercase `[a-z0-9-]` Claude Desktop safe route ID
/// whose prefix selects the matching 5.5 capability tier (`opus`, `sonnet`, or `haiku`).
#[must_use]
pub fn encode_claude_desktop_route_id(model_id: &str) -> String {
    let trimmed = model_id.trim();
    let lower = trimmed.to_ascii_lowercase();
    let role_prefix = if lower.contains("flash-low")
        || lower.contains("hydrogen-low")
        || lower.contains("neon-low")
        || lower.contains("haiku")
    {
        "claude-haiku-5-5"
    } else if lower.contains("sonnet") || lower.ends_with("-medium") {
        "claude-sonnet-5-5"
    } else {
        "claude-opus-5-5"
    };
    let slug = encode_claude_desktop_slug(trimmed);
    format!("{role_prefix}{CLAUDE_DESKTOP_ROUTE_MARKER}{slug}")
}

/// Decodes a Liftgate-synthesized Claude Desktop route ID (with or without a `[1m]` suffix)
/// back into the exact upstream ACP model identifier.
#[must_use]
pub fn decode_claude_desktop_route_id(requested: &str) -> Option<String> {
    let clean = strip_context_window_tag(requested.trim());
    let lower = clean.to_ascii_lowercase();
    if !lower.starts_with("claude-") && !lower.starts_with("anthropic/claude-") {
        return None;
    }
    let marker_pos = lower.find(CLAUDE_DESKTOP_ROUTE_MARKER)?;
    let encoded_tail = clean.get(marker_pos + CLAUDE_DESKTOP_ROUTE_MARKER.len()..)?;
    if encoded_tail.is_empty() {
        return None;
    }
    decode_claude_desktop_slug(encoded_tail)
}

fn encode_claude_desktop_slug(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(bytes.len() + 8);
    let mut idx = 0usize;
    while let Some(&b) = bytes.get(idx) {
        if b == b'-' && bytes.get(idx + 1) == Some(&b'x') {
            out.push_str("-xx");
            idx += 2;
            continue;
        }
        match b {
            b'a'..=b'z' | b'0'..=b'9' | b'-' => out.push(char::from(b)),
            b'.' => out.push_str("-xd"),
            b'_' => out.push_str("-xu"),
            b'/' => out.push_str("-xs"),
            other => {
                use core::fmt::Write as _;
                let _ = write!(out, "-xh{other:02x}");
            }
        }
        idx += 1;
    }
    out
}

fn decode_claude_desktop_slug(encoded: &str) -> Option<String> {
    let bytes = encoded.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut idx = 0usize;
    while let Some(&b) = bytes.get(idx) {
        if b == b'-' && bytes.get(idx + 1) == Some(&b'x') {
            match bytes.get(idx + 2).copied() {
                Some(b'x') => {
                    out.extend_from_slice(b"-x");
                    idx += 3;
                    continue;
                }
                Some(b'd') => {
                    out.push(b'.');
                    idx += 3;
                    continue;
                }
                Some(b'u') => {
                    out.push(b'_');
                    idx += 3;
                    continue;
                }
                Some(b's') => {
                    out.push(b'/');
                    idx += 3;
                    continue;
                }
                Some(b'h') => {
                    let hi = bytes.get(idx + 3).copied().and_then(hex_nibble)?;
                    let lo = bytes.get(idx + 4).copied().and_then(hex_nibble)?;
                    out.push((hi << 4) | lo);
                    idx += 5;
                    continue;
                }
                _ => {}
            }
        }
        out.push(b);
        idx += 1;
    }
    String::from_utf8(out).ok().filter(|s| !s.is_empty())
}

const fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_catalog() -> Vec<AvailableModel> {
        vec![
            AvailableModel {
                model_id: "gemini-4-hydrogen-low".to_owned(),
                name: "Gemini 4 Hydrogen (Low)".to_owned(),
            },
            AvailableModel {
                model_id: "gemini-4-carbon-medium".to_owned(),
                name: "Gemini 4 Carbon (Medium)".to_owned(),
            },
            AvailableModel {
                model_id: "gemini-4-carbon-high".to_owned(),
                name: "Gemini 4 Carbon (High)".to_owned(),
            },
            AvailableModel {
                model_id: "gemini-3.8-flash-high".to_owned(),
                name: "Gemini 3.8 Flash (High)".to_owned(),
            },
            AvailableModel {
                model_id: "gemini-3.8-flash-low".to_owned(),
                name: "Gemini 3.8 Flash (Low)".to_owned(),
            },
            AvailableModel {
                model_id: "claude-sonnet-5-5-high".to_owned(),
                name: "Claude Sonnet 5.5 (High)".to_owned(),
            },
            AvailableModel {
                model_id: "claude-opus-5-5-high".to_owned(),
                name: "Claude Opus 5.5 (High)".to_owned(),
            },
        ]
    }

    #[test]
    fn maps_claude_code_and_codex_models_accurately() {
        let catalog = sample_catalog();
        let default = ModelId::try_new("gemini-4-carbon-medium").expect("non-empty model");

        assert_eq!(
            resolve_model_id(Some("claude-sonnet-4-5-20250929"), None, &catalog, &default).as_str(),
            "claude-sonnet-5-5-high"
        );
        assert_eq!(
            resolve_model_id(Some("claude-3-5-haiku-20241022"), None, &catalog, &default).as_str(),
            "gemini-4-hydrogen-low"
        );
        assert_eq!(
            resolve_model_id(
                Some("gpt-5-codex"),
                Some(ReasoningEffort::High),
                &catalog,
                &default
            )
            .as_str(),
            "gemini-4-carbon-high"
        );
    }

    #[test]
    fn maps_claude_and_orchestrator_aliases_against_live_4_6_catalog() {
        let live_catalog = vec![
            AvailableModel {
                model_id: "gemini-4-argon-high".to_owned(),
                name: "Gemini 4 Argon (High)".to_owned(),
            },
            AvailableModel {
                model_id: "gemini-pro-orchestrator".to_owned(),
                name: "Orchestrator (Carbon)".to_owned(),
            },
            AvailableModel {
                model_id: "gemini-pro-orchestrator-argon".to_owned(),
                name: "Orchestrator (Argon)".to_owned(),
            },
            AvailableModel {
                model_id: "claude-sonnet-4-6".to_owned(),
                name: "Claude Sonnet 4.6 (Thinking)".to_owned(),
            },
            AvailableModel {
                model_id: "claude-opus-4-6-thinking".to_owned(),
                name: "Claude Opus 4.6 (Thinking)".to_owned(),
            },
        ];
        let default = ModelId::try_new("gemini-4-argon-high").expect("non-empty model");

        assert_eq!(
            resolve_model_id(
                Some("claude-sonnet-4-5-20250929"),
                None,
                &live_catalog,
                &default
            )
            .as_str(),
            "claude-sonnet-4-6"
        );
        assert_eq!(
            resolve_model_id(Some("claude-opus-4-6"), None, &live_catalog, &default).as_str(),
            "claude-opus-4-6-thinking"
        );
        assert_eq!(
            resolve_model_id(Some("claude-opus-5-5"), None, &live_catalog, &default).as_str(),
            "claude-opus-4-6-thinking"
        );
        assert_eq!(
            resolve_model_id(Some("orchestrator-argon"), None, &live_catalog, &default).as_str(),
            "gemini-pro-orchestrator-argon"
        );
    }

    #[test]
    fn skips_gemini_3_8_flash_when_selecting_a_fast_model() {
        let mut catalog = sample_catalog();
        let default = ModelId::try_new("gemini-4-carbon-high").expect("non-empty model");
        assert_eq!(
            select_fastest_gemini_model(&catalog, &default).as_str(),
            "gemini-4-hydrogen-low"
        );

        catalog.push(AvailableModel {
            model_id: "gemini-4.2-flash-low".to_owned(),
            name: "Gemini 4.2 Flash (Low)".to_owned(),
        });
        assert_eq!(
            select_fastest_gemini_model(&catalog, &default).as_str(),
            "gemini-4.2-flash-low"
        );
    }

    #[test]
    fn claude_desktop_route_ids_are_safe_bijective_and_resolve_with_effort() {
        let catalog = sample_catalog();
        let default = ModelId::try_new("gemini-4-carbon-high").expect("non-empty model");

        for raw in [
            "gemini-4-carbon-high",
            "gemini-4-carbon-medium",
            "gemini-3.8-flash-low",
            "claude-opus-4-6-thinking",
            "gpt-oss-120b_v2/alpha-xtest",
        ] {
            let route_id = encode_claude_desktop_route_id(raw);
            assert!(is_claude_desktop_safe_model_id(&route_id), "{route_id}");
            assert!(!is_claude_desktop_safe_model_id(&format!("{route_id}[1m]")));
            assert_eq!(
                decode_claude_desktop_route_id(&route_id).as_deref(),
                Some(raw)
            );
            assert_eq!(
                decode_claude_desktop_route_id(&format!("{route_id}[1m]")).as_deref(),
                Some(raw)
            );
        }

        let carbon_route = encode_claude_desktop_route_id("gemini-4-carbon-high");
        assert_eq!(
            resolve_model_id(
                Some(&format!("{carbon_route}[1m]")),
                Some(ReasoningEffort::Medium),
                &catalog,
                &default,
            )
            .as_str(),
            "gemini-4-carbon-medium"
        );
        assert!(!is_claude_desktop_safe_model_id("gemini-4-carbon-high"));
        assert!(!is_claude_desktop_safe_model_id("claude-sonnet-"));
        assert!(!is_claude_desktop_safe_model_id(&format!(
            "{carbon_route}[500k]"
        )));
        assert_eq!(
            resolve_model_id(Some("gemini-4-carbon-high[500k]"), None, &catalog, &default).as_str(),
            "gemini-4-carbon-high"
        );
    }

    #[test]
    fn gemini_default_context_window_is_500k_with_425k_auto_compact() {
        assert_eq!(context_limits("gemini-4-carbon-high"), (500_000, 425_000));
        assert_eq!(context_limits("claude-sonnet-5-5-high"), (200_000, 170_000));
        assert_eq!(context_limits("gpt-oss-120b"), (128_000, 110_000));
    }

    #[test]
    fn supports_gemini_4_neon_effort_lowering_orchestrator_and_fast_fallback() {
        let neon_catalog = vec![
            AvailableModel {
                model_id: "gemini-4-neon-xhigh".to_owned(),
                name: "Gemini 4 Neon (XHigh)".to_owned(),
            },
            AvailableModel {
                model_id: "gemini-4-neon-high".to_owned(),
                name: "Gemini 4 Neon (High)".to_owned(),
            },
            AvailableModel {
                model_id: "gemini-4-neon-medium".to_owned(),
                name: "Gemini 4 Neon (Medium)".to_owned(),
            },
            AvailableModel {
                model_id: "gemini-4-neon-low".to_owned(),
                name: "Gemini 4 Neon (Low)".to_owned(),
            },
            AvailableModel {
                model_id: "gemini-4-carbon-high".to_owned(),
                name: "Gemini 4 Carbon (High)".to_owned(),
            },
            AvailableModel {
                model_id: "gemini-pro-orchestrator-neon".to_owned(),
                name: "Orchestrator (Neon)".to_owned(),
            },
            AvailableModel {
                model_id: "gemini-pro-orchestrator".to_owned(),
                name: "Orchestrator (Carbon)".to_owned(),
            },
        ];
        let default = ModelId::try_new("gemini-4-neon-high").expect("valid default");

        assert_eq!(context_limits("gemini-4-neon-xhigh"), (500_000, 425_000));
        assert_eq!(
            context_limits("gemini-pro-orchestrator-neon"),
            (500_000, 425_000)
        );

        assert_eq!(
            resolve_model_id(
                Some("gemini-4-neon"),
                Some(ReasoningEffort::XHigh),
                &neon_catalog,
                &default
            )
            .as_str(),
            "gemini-4-neon-xhigh"
        );
        assert_eq!(
            resolve_model_id(
                Some("gemini-4-neon-high"),
                Some(ReasoningEffort::XHigh),
                &neon_catalog,
                &default
            )
            .as_str(),
            "gemini-4-neon-high"
        );
        assert_eq!(
            resolve_model_id(
                Some("gemini-4-neon-xhigh"),
                Some(ReasoningEffort::High),
                &neon_catalog,
                &default
            )
            .as_str(),
            "gemini-4-neon-high"
        );
        assert_eq!(
            resolve_model_id(
                Some("gemini-4-neon-xhigh"),
                Some(ReasoningEffort::Medium),
                &neon_catalog,
                &default
            )
            .as_str(),
            "gemini-4-neon-medium"
        );
        assert_eq!(
            resolve_model_id(
                Some("gemini-4-neon-xhigh"),
                Some(ReasoningEffort::Low),
                &neon_catalog,
                &default
            )
            .as_str(),
            "gemini-4-neon-low"
        );
        assert_eq!(
            resolve_model_id(Some("gemini-4-neon-xhigh"), None, &neon_catalog, &default).as_str(),
            "gemini-4-neon-xhigh"
        );

        assert_eq!(
            resolve_model_id(Some("orchestrator-neon"), None, &neon_catalog, &default).as_str(),
            "gemini-pro-orchestrator-neon"
        );

        assert_eq!(
            select_fastest_gemini_model(&neon_catalog, &default).as_str(),
            "gemini-4-neon-low"
        );

        let neon_xhigh_route = encode_claude_desktop_route_id("gemini-4-neon-xhigh");
        assert!(neon_xhigh_route.starts_with("claude-opus-5-5-lg--"));
        assert_eq!(
            decode_claude_desktop_route_id(&neon_xhigh_route).as_deref(),
            Some("gemini-4-neon-xhigh")
        );
        let neon_low_route = encode_claude_desktop_route_id("gemini-4-neon-low");
        assert!(neon_low_route.starts_with("claude-haiku-5-5-lg--"));
    }

    #[test]
    fn grok_bot_auto_and_alias_resolve_cleanly_without_gemini_fast_misclassification() {
        assert_eq!(normalize_grok_bot_model_alias("grok-bot"), "grok-bot-auto");
        assert_eq!(normalize_grok_bot_model_alias("GROK-BOT"), "grok-bot-auto");
        assert_eq!(
            normalize_grok_bot_model_alias("grok-bot@grok-bot-2"),
            "grok-bot-auto@grok-bot-2"
        );
        assert_eq!(
            normalize_grok_bot_model_alias("grok-bot-high"),
            "grok-bot-auto-high"
        );
        assert_eq!(
            normalize_grok_bot_model_alias("grok-bot-auto"),
            "grok-bot-auto"
        );
        assert_eq!(
            normalize_grok_bot_model_alias("grok-bot-native"),
            "grok-bot-chat"
        );
        assert_eq!(
            normalize_grok_bot_model_alias("GROK-BOT-NATIVE"),
            "grok-bot-chat"
        );
        assert_eq!(
            normalize_grok_bot_model_alias("grok-bot-native@grok-bot-2"),
            "grok-bot-chat@grok-bot-2"
        );
        assert_eq!(
            normalize_grok_bot_model_alias("grok-bot-native-high"),
            "grok-bot-chat-high"
        );
        assert_eq!(
            normalize_grok_bot_model_alias("grok-bot-native-low@grok-bot-2"),
            "grok-bot-chat-low@grok-bot-2"
        );
        assert_eq!(
            normalize_grok_bot_model_alias("grok-bot-chat"),
            "grok-bot-chat"
        );
        assert_eq!(normalize_grok_bot_model_alias("grok-4.5"), "grok-4.5");

        for chat_model in [
            "grok-bot-chat",
            "GROK-BOT-CHAT",
            "grok-bot-chat-high",
            "grok-bot-chat@grok-bot-2",
            "grok-bot-chat-low@grok-bot-2",
            "grok-bot-native",
            "GROK-BOT-NATIVE-xhigh",
            "grok-bot-native@grok-bot",
        ] {
            assert!(
                is_grok_bot_chat_model(chat_model),
                "`{chat_model}` must be recognized as native chat model"
            );
        }
        for non_chat in [
            "",
            "grok-bot",
            "grok-bot-auto",
            "grok-4.5",
            "claude-opus-5-5",
        ] {
            assert!(
                !is_grok_bot_chat_model(non_chat),
                "`{non_chat}` must not be recognized as native chat model"
            );
        }

        assert_eq!(context_limits("grok-bot-auto"), (256_000, 217_600));
        assert_eq!(context_limits("grok-bot-chat"), (256_000, 217_600));
        assert_eq!(context_limits("grok-bot-native"), (256_000, 217_600));
        assert_eq!(context_limits("grok-bot"), (256_000, 217_600));

        let mut catalog = sample_catalog();
        catalog.push(AvailableModel {
            model_id: "grok-bot-auto".to_owned(),
            name: "Grok Bot Auto".to_owned(),
        });
        catalog.push(AvailableModel {
            model_id: "grok-bot-chat".to_owned(),
            name: "Grok Bot Chat".to_owned(),
        });
        let default = ModelId::fallback_primary();
        assert_eq!(
            resolve_model_id(Some("grok-bot-auto"), None, &catalog, &default).as_str(),
            "grok-bot-auto"
        );
        assert_eq!(
            resolve_model_id(Some("grok-bot"), None, &catalog, &default).as_str(),
            "grok-bot-auto"
        );
        assert_eq!(
            resolve_model_id(Some("grok-bot-chat"), None, &catalog, &default).as_str(),
            "grok-bot-chat"
        );
        assert_eq!(
            resolve_model_id(Some("grok-bot-native"), None, &catalog, &default).as_str(),
            "grok-bot-chat"
        );
        assert_eq!(
            select_fastest_gemini_model(&catalog, &default).as_str(),
            "gemini-4-hydrogen-low"
        );
    }
}
