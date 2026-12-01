//! Model selection and session-scoped routing for Claude Desktop.
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use liftgate_types::{
    canonical::ReasoningEffort,
    model::{
        CLAUDE_DESKTOP_ROUTE_MARKER, is_claude_desktop_safe_model_id, split_known_effort_suffix,
        strip_context_window_tag,
    },
};
mod profile;
pub use profile::gateway_profile;

/// Strips a trailing effort parenthetical (e.g. ` (High)`, ` (XHigh)`, ` (Low)`)
/// from a model display name so grouped families show a clean base title.
#[must_use]
fn strip_known_effort_display_suffix(display_name: &str) -> &str {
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

/// The v1 slot token encodes indices into this table. Append new slots at the end.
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
fn is_native_anthropic_claude_model_id(model_id: &str) -> bool {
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
fn claude_desktop_family_tier(slot_id: &str) -> Option<&'static str> {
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

/// Maximum byte length accepted for a URL-encoded [`ClaudeDesktopSlotPlan`] path segment.
pub const MAX_CLAUDE_DESKTOP_SLOT_PLAN_TOKEN_BYTES: usize = 4_096;
const MAX_CLAUDE_DESKTOP_SLOT_MODEL_ID_BYTES: usize = 160;
const CLAUDE_DESKTOP_SLOT_PLAN_VERSION: &str = "v1";
// Each row holds a newline, a decimal slot index, a tab, and the model ID.
const _: () = assert!(
    CLAUDE_DESKTOP_EFFORT_SLOTS.len() < 100
        && (2 + CLAUDE_DESKTOP_EFFORT_SLOTS.len() * (4 + MAX_CLAUDE_DESKTOP_SLOT_MODEL_ID_BYTES))
            * 4
            / 3
            + 2
            <= MAX_CLAUDE_DESKTOP_SLOT_PLAN_TOKEN_BYTES
);

pub fn prepare_picker(families: &mut Vec<ClaudeDesktopModelFamily>, primary_base: &str) {
    if let Some(pos) = families
        .iter()
        .position(|f| f.upstream_base_id.eq_ignore_ascii_case(primary_base))
    {
        let primary = families.remove(pos);
        families.insert(0, primary);
    }
    families.truncate(200);
}

/// Immutable, versioned slot-to-upstream mapping scoped to a launched Claude Desktop 3P session.
///
/// Embedded in `inferenceGatewayBaseUrl` (`/claude-desktop/s/<token>`) by `lg cd` so background
/// catalog refreshes, provider probes, or gateway restarts cannot silently reassign an existing
/// Claude Desktop picker slot to a different upstream model.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClaudeDesktopSlotPlan {
    slots: [Option<String>; CLAUDE_DESKTOP_EFFORT_SLOTS.len()],
}

impl ClaudeDesktopSlotPlan {
    pub fn from_families(families: &[ClaudeDesktopModelFamily]) -> Self {
        let mut plan = Self::default();
        plan.remember(families);
        plan
    }

    pub fn remember(&mut self, families: &[ClaudeDesktopModelFamily]) {
        for family in families {
            if is_valid_slot_plan_model_id(&family.upstream_base_id)
                && let Some(entry) = slot_index(&family.slot_id).and_then(|i| self.slots.get_mut(i))
            {
                entry.get_or_insert_with(|| family.upstream_base_id.clone());
            }
        }
    }

    pub fn resolve(&self, requested: &str) -> Option<&str> {
        self.slots.get(slot_index(requested)?)?.as_deref()
    }

    pub fn encode(&self) -> Option<String> {
        use std::fmt::Write as _;
        let mut payload = String::from(CLAUDE_DESKTOP_SLOT_PLAN_VERSION);
        for (i, upstream) in self.slots.iter().enumerate() {
            if let Some(id) = upstream {
                write!(payload, "\n{i}\t{id}").ok()?;
            }
        }
        (payload.len() > CLAUDE_DESKTOP_SLOT_PLAN_VERSION.len())
            .then(|| URL_SAFE_NO_PAD.encode(payload))
    }

    pub fn decode(token: &str) -> Option<Self> {
        if token.len() > MAX_CLAUDE_DESKTOP_SLOT_PLAN_TOKEN_BYTES {
            return None;
        }
        let raw = URL_SAFE_NO_PAD.decode(token).ok()?;
        let mut lines = std::str::from_utf8(&raw).ok()?.split('\n');
        if lines.next()? != CLAUDE_DESKTOP_SLOT_PLAN_VERSION {
            return None;
        }
        let mut plan = Self::default();
        for line in lines {
            let (idx, id) = line.split_once('\t')?;
            let i: usize = idx.parse().ok()?;
            let slot = plan.slots.get_mut(i)?;
            if slot.is_some() || i.to_string() != idx || !is_valid_slot_plan_model_id(id) {
                return None;
            }
            *slot = Some(id.to_owned());
        }
        plan.slots.iter().any(Option::is_some).then_some(plan)
    }
}
pub fn slot_index(id: &str) -> Option<usize> {
    let clean = strip_context_window_tag(id.trim());
    CLAUDE_DESKTOP_EFFORT_SLOTS
        .iter()
        .position(|slot| slot.eq_ignore_ascii_case(clean))
}

fn is_valid_slot_plan_model_id(model_id: &str) -> bool {
    !model_id.is_empty()
        && model_id.len() <= MAX_CLAUDE_DESKTOP_SLOT_MODEL_ID_BYTES
        && !model_id
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
}

/// Assign slots to grouped model families. Native IDs and existing bindings get first choice.
/// Catalogs larger than the known slot pool use reversible vendor-neutral IDs.
pub fn plan_claude_desktop_models_with_pinned(
    models: &[ClaudeDesktopModelInput],
    pinned: &ClaudeDesktopSlotPlan,
) -> Vec<ClaudeDesktopModelFamily> {
    use std::collections::BTreeMap;
    let mut groups = BTreeMap::<String, ClaudeDesktopModelFamily>::new();
    for model in models {
        let id = model.id.trim();
        if id.is_empty() {
            continue;
        }
        let (base, effort) = split_known_effort_suffix(id);
        let label = strip_known_effort_display_suffix(&model.display_name);
        let label = if label.is_empty() || label.eq_ignore_ascii_case(id) {
            base
        } else {
            label
        };
        let family =
            groups
                .entry(base.to_ascii_lowercase())
                .or_insert_with(|| ClaudeDesktopModelFamily {
                    upstream_base_id: base.to_owned(),
                    display_name: label.to_owned(),
                    max_effort: effort,
                    context_window: model.context_window,
                    slot_id: String::new(),
                    anthropic_family_tier: None,
                });
        family.max_effort = family.max_effort.max(effort);
        family.context_window = family.context_window.min(model.context_window);
        if family.display_name.eq_ignore_ascii_case(base) {
            family.display_name = label.to_owned();
        }
    }
    let mut bindings = pinned.clone();
    for (slot, id) in CLAUDE_DESKTOP_EFFORT_SLOTS.iter().zip(&bindings.slots) {
        if let Some(family) = id
            .as_ref()
            .and_then(|id| groups.get_mut(&id.to_ascii_lowercase()))
        {
            family.slot_id = (*slot).to_owned();
        }
    }
    for family in groups.values_mut().filter(|f| {
        f.slot_id.is_empty() && is_native_anthropic_claude_model_id(&f.upstream_base_id)
    }) {
        if let Some(binding) =
            slot_index(&family.upstream_base_id).and_then(|i| bindings.slots.get_mut(i))
        {
            if binding.is_some() {
                continue;
            }
            *binding = Some(family.upstream_base_id.clone());
        }
        family.slot_id = family.upstream_base_id.clone();
    }
    let mut free = CLAUDE_DESKTOP_EFFORT_SLOTS
        .iter()
        .zip(&bindings.slots)
        .filter_map(|(slot, id)| id.is_none().then_some(*slot));
    let mut families: Vec<_> = groups.into_values().collect();
    families.sort_by_key(|family| family.max_effort.is_none());
    for family in &mut families {
        if family.slot_id.is_empty() {
            family.slot_id = if is_valid_slot_plan_model_id(&family.upstream_base_id)
                && let Some(slot) = free.next()
            {
                slot.to_owned()
            } else {
                // The legacy decoder accepts hex escapes for every byte. Escaping the whole
                // ID also keeps vendor names out of Desktop's picker validation.
                use std::fmt::Write as _;
                let mut id = format!("claude-opus-5-5{CLAUDE_DESKTOP_ROUTE_MARKER}");
                for byte in family.upstream_base_id.bytes() {
                    let _ = write!(id, "-xh{byte:02x}");
                }
                id
            };
        }
        family.anthropic_family_tier = claude_desktop_family_tier(&family.slot_id);
    }
    families
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_plan_fits_the_url_and_overflow_aliases_round_trip() {
        let inputs: Vec<_> = (0..=CLAUDE_DESKTOP_EFFORT_SLOTS.len())
            .map(|i| ClaudeDesktopModelInput {
                id: format!("gemini-{i:03}-{}", "x".repeat(149)),
                display_name: String::new(),
                context_window: 128_000,
            })
            .collect();
        let families = plan_claude_desktop_models_with_pinned(&inputs, &Default::default());
        let token = ClaudeDesktopSlotPlan::from_families(&families)
            .encode()
            .unwrap();
        let plan = ClaudeDesktopSlotPlan::decode(&token).unwrap();
        for family in families {
            assert!(!family.slot_id.contains("gemini"));
            let id = plan
                .resolve(&family.slot_id)
                .map(str::to_owned)
                .or_else(|| liftgate_types::model::decode_claude_desktop_route_id(&family.slot_id));
            assert_eq!(id.as_deref(), Some(family.upstream_base_id.as_str()));
        }
        for payload in ["v2\n0\tgpt", "v1\n0\tgpt\n0\tgrok", "v1\n99\tgpt"] {
            assert!(ClaudeDesktopSlotPlan::decode(&URL_SAFE_NO_PAD.encode(payload)).is_none());
        }
    }
}
