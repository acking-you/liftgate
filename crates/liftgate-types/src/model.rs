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
        return apply_effort_to_base(default_model.as_str(), effort_hint, available)
            .unwrap_or_else(|| default_model.clone());
    };
    let raw_stripped = strip_context_window_tag(raw_input);
    let decoded_desktop = decode_claude_desktop_route_id(raw_stripped);
    let raw = decoded_desktop.as_deref().unwrap_or(raw_stripped);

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
    if let Some(id) = apply_effort_to_base(raw, effort_hint, available) {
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
    apply_effort_to_base(default_model.as_str(), effort_hint, available)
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
    if let Some(id) = apply_effort_to_base(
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

fn apply_effort_to_base(
    base_or_full: &str,
    effort: Option<ReasoningEffort>,
    available: &[AvailableModel],
) -> Option<ModelId> {
    let base = strip_known_effort_suffix(base_or_full);
    let target_efforts: &[&str] = match effort {
        Some(ReasoningEffort::XHigh) => &["xhigh", "high", "medium", "low"],
        Some(ReasoningEffort::High) => &["high", "medium", "low"],
        Some(ReasoningEffort::Medium) => &["medium", "high", "low"],
        Some(ReasoningEffort::Low) => &["low", "medium", "high"],
        None => &["high", "medium", "low"],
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

/// Splits a trailing Antigravity/effort suffix (`-xhigh`, `-high`, `-medium`, `-low`)
/// from a model identifier, returning `(base_id, detected_effort)`.
#[must_use]
pub fn split_known_effort_suffix(model: &str) -> (&str, Option<ReasoningEffort>) {
    for (suffix, effort) in [
        ("-xhigh", ReasoningEffort::XHigh),
        ("-high", ReasoningEffort::High),
        ("-medium", ReasoningEffort::Medium),
        ("-low", ReasoningEffort::Low),
    ] {
        if let Some(split_at) = model.len().checked_sub(suffix.len())
            && split_at > 0
            && let Some((head, tail)) = model.split_at_checked(split_at)
            && tail.eq_ignore_ascii_case(suffix)
        {
            return (head, Some(effort));
        }
    }
    (model, None)
}

/// Strips a trailing Antigravity effort suffix (`-xhigh`, `-high`, `-medium`, `-low`).
#[must_use]
pub fn strip_known_effort_suffix(model: &str) -> &str {
    split_known_effort_suffix(model).0
}

/// Strips a trailing effort parenthetical (e.g. ` (High)`, ` (XHigh)`, ` (Low)`)
/// from a model display name so grouped families show a clean base title.
#[must_use]
pub fn strip_known_effort_display_suffix(display_name: &str) -> &str {
    let trimmed = display_name.trim();
    for suffix in [
        " (Extra High)",
        " (XHigh)",
        " (Extra)",
        " (High)",
        " (Medium)",
        " (Low)",
        " (Minimal)",
    ] {
        if let Some(split_at) = trimmed.len().checked_sub(suffix.len())
            && split_at > 0
            && let Some((head, tail)) = trimmed.split_at_checked(split_at)
            && tail.eq_ignore_ascii_case(suffix)
        {
            return head.trim_end();
        }
    }
    trimmed
}

/// Canonical Claude Desktop 6.x catalog model IDs that pass the 3P `inferenceModels` validator
/// and expose native Effort/Thinking controls across Chat, Code, and Cowork surfaces.
pub const CLAUDE_DESKTOP_EFFORT_SLOTS: &[&str] = &[
    "claude-fable-5-2",
    "claude-opus-5-5",
    "claude-sonnet-5-5",
    "claude-haiku-5-5",
    "claude-opus-5",
    "claude-sonnet-5",
    "claude-fable-5-1",
    "claude-fable-5",
    "claude-opus-4-8",
    "claude-opus-4-7",
    "claude-opus-4-6",
    "claude-sonnet-4-6",
];

const _: () = {
    assert!(
        !CLAUDE_DESKTOP_EFFORT_SLOTS.is_empty(),
        "Claude Desktop canonical slot pool must not be empty"
    );
};

/// Input descriptor for planning grouped Claude Desktop 3P model entries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaudeDesktopModelInput {
    pub id: String,
    pub display_name: String,
    pub context_window: u64,
}

/// A grouped model family ready for Claude Desktop 3P `inferenceModels` and `/claude-desktop/v1/models`.
///
/// Effort-suffixed variants (e.g. `gemini-4-neon-low`, `-medium`, `-high`, `-xhigh`) are collapsed
/// into one picker item whose native Claude Desktop Effort slider dynamically drives
/// `output_config.effort` on the gateway.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaudeDesktopModelFamily {
    /// Canonical Claude Desktop 3P `inferenceModels[].name` slot ID (or legacy fallback route).
    pub slot_id: String,
    /// Upstream base model ID with trailing effort suffix removed (e.g. `gemini-4-neon`).
    pub upstream_base_id: String,
    /// Clean human-readable label for `labelOverride` / `display_name` (e.g. `Gemini 4 Neon`).
    pub display_name: String,
    /// Highest reasoning effort supported across discovered variants (`None` if single-tier).
    pub max_effort: Option<ReasoningEffort>,
    /// Claude family tier inferred from `slot_id` (`"opus"`, `"sonnet"`, or `"haiku"`).
    pub anthropic_family_tier: Option<&'static str>,
    /// Effective harness context window (for advertising `supports1m` / `prefer1m`).
    pub context_window: u64,
}

/// Returns `true` when `model_id` is a native Anthropic model identifier (no Liftgate route
/// marker and no non-Anthropic vendor tokens) accepted verbatim by Claude Desktop 6.x.
#[must_use]
pub fn is_native_anthropic_claude_model_id(model_id: &str) -> bool {
    if !is_claude_desktop_safe_model_id(model_id) {
        return false;
    }
    let lower = model_id.trim().to_ascii_lowercase();
    if lower.contains(CLAUDE_DESKTOP_ROUTE_MARKER) {
        return false;
    }
    ![
        "gemini", "gpt", "grok", "qwen", "deepseek", "llama", "mistral", "glm",
    ]
    .iter()
    .any(|vendor| lower.contains(vendor))
}

/// Infers Claude Desktop's `anthropicFamilyTier` (`"opus"`, `"sonnet"`, `"haiku"`) from a slot ID.
#[must_use]
pub fn claude_desktop_family_tier(slot_id: &str) -> Option<&'static str> {
    let lower = slot_id.trim().to_ascii_lowercase();
    let tail = lower
        .strip_prefix("anthropic/claude-")
        .or_else(|| lower.strip_prefix("claude-"))?;
    if tail.starts_with("opus-") {
        Some("opus")
    } else if tail.starts_with("sonnet-") {
        Some("sonnet")
    } else if tail.starts_with("haiku-") {
        Some("haiku")
    } else {
        None
    }
}

/// Groups discovered provider models by effort family and deterministically assigns canonical
/// Claude Desktop 6.x catalog slot IDs.
///
/// Slot assignment is independent of input order and caller `primary_model`, so the launcher
/// (`lg cd`), `/claude-desktop/v1/models`, and `/claude-desktop/v1/messages` always agree on
/// the exact slot-to-upstream mapping (including over `--remote`). The returned vector preserves
/// the catalog's natural first-seen family order for UI display.
#[must_use]
pub fn plan_claude_desktop_models(
    models: &[ClaudeDesktopModelInput],
) -> Vec<ClaudeDesktopModelFamily> {
    struct DraftFamily {
        upstream_base_id: String,
        display_name: String,
        display_from_stripped_effort: bool,
        max_effort: Option<ReasoningEffort>,
        context_window: u64,
        slot_id: Option<String>,
    }

    let mut drafts: Vec<DraftFamily> = Vec::new();
    for model in models {
        let trimmed_id = model.id.trim();
        if trimmed_id.is_empty() {
            continue;
        }
        let (base_id, detected_effort) = split_known_effort_suffix(trimmed_id);
        let raw_display = model.display_name.trim();
        let cleaned_display = if raw_display.is_empty() {
            base_id
        } else {
            strip_known_effort_display_suffix(raw_display)
        };
        let display_stripped = !raw_display.is_empty() && cleaned_display.len() < raw_display.len();

        if let Some(existing) = drafts
            .iter_mut()
            .find(|d| d.upstream_base_id.eq_ignore_ascii_case(base_id))
        {
            if let Some(eff) = detected_effort {
                existing.max_effort = Some(match existing.max_effort {
                    Some(prev) if prev >= eff => prev,
                    _ => eff,
                });
            }
            existing.context_window = existing.context_window.max(model.context_window);
            if !existing.display_from_stripped_effort && display_stripped {
                existing.display_name = cleaned_display.to_owned();
                existing.display_from_stripped_effort = true;
            }
        } else {
            drafts.push(DraftFamily {
                upstream_base_id: base_id.to_owned(),
                display_name: cleaned_display.to_owned(),
                display_from_stripped_effort: display_stripped,
                max_effort: detected_effort,
                context_window: model.context_window,
                slot_id: None,
            });
        }
    }

    let mut claimed_slots: Vec<String> = Vec::with_capacity(drafts.len());

    // Pass 1: native Anthropic families keep their own exact canonical ID.
    for draft in &mut drafts {
        if is_native_anthropic_claude_model_id(&draft.upstream_base_id) {
            let canonical = CLAUDE_DESKTOP_EFFORT_SLOTS
                .iter()
                .find(|s| s.eq_ignore_ascii_case(&draft.upstream_base_id))
                .map_or_else(
                    || draft.upstream_base_id.to_ascii_lowercase(),
                    |s| (*s).to_owned(),
                );
            if !claimed_slots
                .iter()
                .any(|c| c.eq_ignore_ascii_case(&canonical))
            {
                claimed_slots.push(canonical.clone());
                draft.slot_id = Some(canonical);
            }
        }
    }

    // Pass 2: assign remaining families deterministically (effort-bearing families first,
    // then lexicographically by base ID) so slot mapping is invariant to input ordering.
    let mut unassigned_indices: Vec<usize> = drafts
        .iter()
        .enumerate()
        .filter_map(|(i, d)| d.slot_id.is_none().then_some(i))
        .collect();
    unassigned_indices.sort_by(|&a, &b| {
        let da = drafts.get(a);
        let db = drafts.get(b);
        match (da, db) {
            (Some(da), Some(db)) => da
                .max_effort
                .is_none()
                .cmp(&db.max_effort.is_none())
                .then_with(|| {
                    da.upstream_base_id
                        .to_ascii_lowercase()
                        .cmp(&db.upstream_base_id.to_ascii_lowercase())
                }),
            _ => std::cmp::Ordering::Equal,
        }
    });

    for idx in unassigned_indices {
        let Some(draft) = drafts.get_mut(idx) else {
            continue;
        };
        let next_slot = CLAUDE_DESKTOP_EFFORT_SLOTS
            .iter()
            .find(|slot| !claimed_slots.iter().any(|c| c.eq_ignore_ascii_case(slot)))
            .map(|s| (*s).to_owned());
        let chosen = if let Some(slot) = next_slot {
            claimed_slots.push(slot.clone());
            slot
        } else {
            encode_claude_desktop_route_id(&draft.upstream_base_id)
        };
        draft.slot_id = Some(chosen);
    }

    drafts
        .into_iter()
        .map(|draft| {
            let slot_id = draft
                .slot_id
                .unwrap_or_else(|| encode_claude_desktop_route_id(&draft.upstream_base_id));
            let anthropic_family_tier = claude_desktop_family_tier(&slot_id);
            ClaudeDesktopModelFamily {
                slot_id,
                upstream_base_id: draft.upstream_base_id,
                display_name: draft.display_name,
                max_effort: draft.max_effort,
                anthropic_family_tier,
                context_window: draft.context_window,
            }
        })
        .collect()
}

/// Resolves a Claude Desktop 3P canonical slot ID (with or without a `[1m]`/`[500k]` tag)
/// back to its upstream base model ID using the deterministic slot plan for `available`.
///
/// Legacy `-lg--` route IDs return `None` here so they continue through
/// [`decode_claude_desktop_route_id`].
#[must_use]
pub fn resolve_claude_desktop_slot_model(
    requested: &str,
    available: &[AvailableModel],
) -> Option<String> {
    let clean = strip_context_window_tag(requested.trim());
    if clean.is_empty() || decode_claude_desktop_route_id(clean).is_some() {
        return None;
    }
    let inputs: Vec<ClaudeDesktopModelInput> = available
        .iter()
        .map(|m| ClaudeDesktopModelInput {
            id: m.model_id.clone(),
            display_name: m.name.clone(),
            context_window: context_limits(&m.model_id).0,
        })
        .collect();
    plan_claude_desktop_models(&inputs)
        .into_iter()
        .find(|f| f.slot_id.eq_ignore_ascii_case(clean))
        .map(|f| f.upstream_base_id)
}

fn strip_context_window_tag(model: &str) -> &str {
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
    fn plans_grouped_effort_families_and_deterministic_claude_desktop_slots() {
        let full_catalog = vec![
            ClaudeDesktopModelInput {
                id: "gemini-4-neon-high".to_owned(),
                display_name: "Gemini 4 Neon (High)".to_owned(),
                context_window: 500_000,
            },
            ClaudeDesktopModelInput {
                id: "gemini-4-neon-xhigh".to_owned(),
                display_name: "Gemini 4 Neon (XHigh)".to_owned(),
                context_window: 500_000,
            },
            ClaudeDesktopModelInput {
                id: "gemini-4-neon-medium".to_owned(),
                display_name: "Gemini 4 Neon (Medium)".to_owned(),
                context_window: 500_000,
            },
            ClaudeDesktopModelInput {
                id: "gemini-4-neon-low".to_owned(),
                display_name: "Gemini 4 Neon (Low)".to_owned(),
                context_window: 500_000,
            },
            ClaudeDesktopModelInput {
                id: "gemini-4-carbon-high".to_owned(),
                display_name: "Gemini 4 Carbon (High)".to_owned(),
                context_window: 500_000,
            },
            ClaudeDesktopModelInput {
                id: "gemini-4-carbon-low".to_owned(),
                display_name: "Gemini 4 Carbon (Low)".to_owned(),
                context_window: 500_000,
            },
            ClaudeDesktopModelInput {
                id: "gemini-4-hydrogen-low".to_owned(),
                display_name: "Gemini 4 Hydrogen (Low)".to_owned(),
                context_window: 500_000,
            },
            ClaudeDesktopModelInput {
                id: "gemini-4-hydrogen-xhigh".to_owned(),
                display_name: "Gemini 4 Hydrogen (XHigh)".to_owned(),
                context_window: 500_000,
            },
            ClaudeDesktopModelInput {
                id: "gemini-pro-orchestrator-neon".to_owned(),
                display_name: "Orchestrator (Neon)".to_owned(),
                context_window: 500_000,
            },
            ClaudeDesktopModelInput {
                id: "claude-opus-5-5-low".to_owned(),
                display_name: "Claude Opus 5.5 (Low)".to_owned(),
                context_window: 200_000,
            },
            ClaudeDesktopModelInput {
                id: "claude-opus-5-5-high".to_owned(),
                display_name: "Claude Opus 5.5 (High)".to_owned(),
                context_window: 200_000,
            },
            ClaudeDesktopModelInput {
                id: "claude-sonnet-5-5-high".to_owned(),
                display_name: "Claude Sonnet 5.5 (High)".to_owned(),
                context_window: 200_000,
            },
        ];

        let planned = plan_claude_desktop_models(&full_catalog);
        assert_eq!(planned.len(), 6, "20 variants collapse into 6 families");

        // All slot IDs satisfy Claude Desktop 6.x validation (no non-Anthropic vendor strings).
        let mut unique_slots = std::collections::BTreeSet::new();
        for family in &planned {
            assert!(is_claude_desktop_safe_model_id(&family.slot_id));
            assert!(is_native_anthropic_claude_model_id(&family.slot_id));
            assert!(
                unique_slots.insert(family.slot_id.clone()),
                "duplicate slot {}",
                family.slot_id
            );
        }

        let neon = planned
            .iter()
            .find(|f| f.upstream_base_id == "gemini-4-neon")
            .expect("neon family");
        assert_eq!(neon.display_name, "Gemini 4 Neon");
        assert_eq!(neon.max_effort, Some(ReasoningEffort::XHigh));
        assert_eq!(neon.context_window, 500_000);

        let carbon = planned
            .iter()
            .find(|f| f.upstream_base_id == "gemini-4-carbon")
            .expect("carbon family");
        assert_eq!(carbon.display_name, "Gemini 4 Carbon");
        assert_eq!(carbon.max_effort, Some(ReasoningEffort::High));

        let orch = planned
            .iter()
            .find(|f| f.upstream_base_id == "gemini-pro-orchestrator-neon")
            .expect("orchestrator family");
        assert_eq!(orch.display_name, "Orchestrator (Neon)");
        assert_eq!(orch.max_effort, None);

        let opus = planned
            .iter()
            .find(|f| f.upstream_base_id == "claude-opus-5-5")
            .expect("opus family");
        assert_eq!(opus.slot_id, "claude-opus-5-5");
        assert_eq!(opus.display_name, "Claude Opus 5.5");
        assert_eq!(opus.max_effort, Some(ReasoningEffort::High));
        assert_eq!(opus.anthropic_family_tier, Some("opus"));

        // Slot mapping must be invariant to input catalog shuffling.
        let mut reversed = full_catalog.clone();
        reversed.reverse();
        let planned_rev = plan_claude_desktop_models(&reversed);
        for orig in &planned {
            let other = planned_rev
                .iter()
                .find(|f| f.upstream_base_id == orig.upstream_base_id)
                .expect("same family in reversed plan");
            assert_eq!(
                orig.slot_id, other.slot_id,
                "slot for {} must not depend on input order",
                orig.upstream_base_id
            );
        }

        // Slot resolution unwraps both bare and [1m]-tagged slot IDs, while ignoring legacy
        // `-lg--` route IDs and unassigned Anthropic auxiliary IDs.
        let available: Vec<AvailableModel> = full_catalog
            .iter()
            .map(|m| AvailableModel {
                model_id: m.id.clone(),
                name: m.display_name.clone(),
            })
            .collect();
        assert_eq!(
            resolve_claude_desktop_slot_model(&neon.slot_id, &available).as_deref(),
            Some("gemini-4-neon")
        );
        assert_eq!(
            resolve_claude_desktop_slot_model(&format!("{}[1m]", neon.slot_id), &available)
                .as_deref(),
            Some("gemini-4-neon")
        );
        assert_eq!(
            resolve_claude_desktop_slot_model("claude-haiku-4-5-20251001", &available),
            None
        );
        assert_eq!(
            resolve_claude_desktop_slot_model(
                &encode_claude_desktop_route_id("gemini-4-neon-xhigh"),
                &available
            ),
            None
        );

        // Overflow beyond the 12 canonical slots falls back cleanly to `-lg--` route encoding.
        let large_catalog: Vec<ClaudeDesktopModelInput> = (0..15)
            .map(|i| ClaudeDesktopModelInput {
                id: format!("custom-model-{i:02}-high"),
                display_name: format!("Custom Model {i:02} (High)"),
                context_window: 200_000,
            })
            .collect();
        let overflow_plan = plan_claude_desktop_models(&large_catalog);
        assert_eq!(overflow_plan.len(), 15);
        for item in &overflow_plan {
            assert!(is_claude_desktop_safe_model_id(&item.slot_id));
        }
        assert!(
            overflow_plan
                .iter()
                .filter(|f| f.slot_id.contains(CLAUDE_DESKTOP_ROUTE_MARKER))
                .count()
                == 3
        );
    }
}
