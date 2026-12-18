use super::*;

/// OpenAI & Anthropic `/v1/models` list envelope with pagination & capability metadata.
#[derive(Clone, Debug, Serialize)]
pub struct ModelListResponse {
    pub object: &'static str,
    pub data: Vec<ModelCard>,
    pub has_more: bool,
    pub first_id: Option<String>,
    pub last_id: Option<String>,
}

/// Chat capability metadata carried on a `/v1/models` card.
///
/// The `chat.modalities` block mirrors the optional chat metadata that
/// OpenAI-compatible gateways in front of Liftgate (for example Floway's
/// `custom` upstream) read from an upstream `/models` response, so they can
/// advertise vision support without a hardcoded model allowlist.
#[derive(Clone, Debug, Serialize)]
pub struct ModelChatMetadata {
    pub modalities: ModelModalities,
}

/// Input and output modalities a model accepts.
#[derive(Clone, Debug, Serialize)]
pub struct ModelModalities {
    pub input: Vec<&'static str>,
    pub output: Vec<&'static str>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ModelCard {
    pub id: String,
    pub object: &'static str,
    #[serde(rename = "type")]
    pub item_type: &'static str,
    pub display_name: String,
    pub description: String,
    pub created: u64,
    pub created_at: &'static str,
    pub owned_by: &'static str,
    pub context_window: u64,
    pub auto_compact_token_limit: u64,
    pub max_input_tokens: u64,
    pub max_output_tokens: u64,
    /// Window launched harnesses (`lg cx` / `cc` / `oc` / `omp` / `cd`) should declare; 1M+
    /// models default to 500K so harness auto-compact fires well before the provider limit.
    pub harness_context_window: u64,
    /// Auto-compact threshold paired with [`Self::harness_context_window`].
    pub harness_auto_compact_token_limit: u64,
    /// Every Antigravity ACP model accepts text and image input and emits
    /// text; the Codex picker catalog below makes the same claim through
    /// `input_modalities`.
    pub chat: ModelChatMetadata,
}

/// OpenAI Codex `model_catalog_json` container (`GET /v1/codex-models`), replacing Codex's
/// built-in model picker catalog with the live Antigravity ACP model catalog and full model
/// metadata so Codex emits zero fallback-metadata warnings.
#[derive(Clone, Debug, Serialize)]
pub struct CodexModelCatalogResponse {
    pub models: Vec<CodexModelCatalogEntry>,
}

#[derive(Clone, Debug, Serialize)]
pub struct CodexModelCatalogEntry {
    pub slug: String,
    pub display_name: String,
    pub description: String,
    pub default_reasoning_level: &'static str,
    pub supported_reasoning_levels: Vec<CodexReasoningPreset>,
    pub shell_type: &'static str,
    pub visibility: &'static str,
    pub supported_in_api: bool,
    pub priority: i32,
    pub base_instructions: &'static str,
    pub supports_reasoning_summaries: bool,
    pub default_reasoning_summary: &'static str,
    pub support_verbosity: bool,
    pub truncation_policy: CodexTruncationPolicy,
    pub supports_parallel_tool_calls: bool,
    pub context_window: i64,
    pub max_context_window: i64,
    pub auto_compact_token_limit: i64,
    pub effective_context_window_percent: i64,
    pub experimental_supported_tools: Vec<String>,
    pub input_modalities: Vec<&'static str>,
    pub supports_image_detail_original: bool,
    pub supports_search_tool: bool,
    pub supports_reasoning_effort_updates: bool,
    pub node_repl_disabled: bool,
    /// Enable path-addressed collaboration (messages, follow-ups and agent status)
    /// in Codex runtimes that understand this catalog field.
    pub multi_agent_version: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_mode: Option<&'static str>,
    pub web_search_tool_type: &'static str,
    pub apply_patch_tool_type: &'static str,
}

#[derive(Clone, Debug, Serialize)]
pub struct CodexReasoningPreset {
    pub effort: &'static str,
    pub description: &'static str,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct CodexTruncationPolicy {
    pub mode: &'static str,
    pub limit: i64,
}

/// Per-tool output byte cap advertised in Codex `model_catalog_json`, scaled up for 500k+ windows
/// while staying well below the single-turn ACP prompt text ceiling (`176,000` bytes).
#[must_use]
pub const fn codex_truncation_limit_bytes(context_window: u64) -> i64 {
    if context_window >= crate::model::GEMINI_DEFAULT_WINDOW {
        80_000
    } else {
        40_000
    }
}

pub(super) const CODEX_AGY_BASE_INSTRUCTIONS: &str = crate::harness_prompt::CODEX_DISTILLED_PROMPT;

/// Builds a complete Codex `model_catalog_json` document from the live ACP `AvailableModel` list,
/// ordering `default_model` first (`priority = 0`) followed by all remaining Antigravity models.
#[must_use]
pub fn build_codex_model_catalog(
    available: &[AvailableModel],
    default_model: &str,
) -> CodexModelCatalogResponse {
    build_codex_model_catalog_with_tool_mode(available, default_model, None)
}

/// Builds a Codex `model_catalog_json` document with an optional explicit `tool_mode`
/// (`"code_mode"`, `"code_mode_only"`, or `"direct"`). Defaults to `"code_mode"` when `tool_mode`
/// is `None`, enabling Codex's V8 JavaScript programmatic tool orchestration (`exec` + `wait`)
/// alongside direct tools out of the box.
#[must_use]
pub fn build_codex_model_catalog_with_tool_mode(
    available: &[AvailableModel],
    default_model: &str,
    tool_mode: Option<&str>,
) -> CodexModelCatalogResponse {
    build_codex_model_catalog_with_limits(available, default_model, tool_mode, |slug| {
        let (window, compact) = crate::model::context_limits(slug);
        CodexCatalogModel::listed(
            CodexCatalogLimits {
                context_window: window,
                max_context_window: window,
                auto_compact_token_limit: compact,
            },
            "Antigravity ACP".to_owned(),
        )
    })
}

/// Context limits written into one Codex catalog entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodexCatalogLimits {
    /// Window Codex plans against (the harness window, e.g. 500K for 1M models).
    pub context_window: u64,
    /// Provider's public window.
    pub max_context_window: u64,
    pub auto_compact_token_limit: u64,
}

/// What one Codex catalog entry says beyond its id and name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexCatalogModel {
    pub limits: CodexCatalogLimits,
    /// Who serves it, named in its description (`Kiro Gateway`, `Anthropic Platform 50% ·
    /// Kiro Gateway 50%`).
    pub via: String,
    /// Shown in the picker. A hidden entry still describes a model a session may run on.
    pub listed: bool,
    /// The provider takes the effort as a request field, so every level applies; otherwise
    /// the levels are the model's `-low` / `-medium` / `-high` / `-xhigh` variants.
    pub effort_field: bool,
    /// Picker position, before the built-in order (equal keys keep it).
    pub order: u32,
    /// The instance of a `model@instance` entry: its effort, its place in the built-in order
    /// and its effort variants come from the model part, on that instance.
    pub instance: Option<String>,
}

impl CodexCatalogModel {
    /// A listed entry served by `via`, with effort variants and no position of its own.
    #[must_use]
    pub const fn listed(limits: CodexCatalogLimits, via: String) -> Self {
        Self {
            limits,
            via,
            listed: true,
            effort_field: false,
            order: 0,
            instance: None,
        }
    }

    /// The model part of `slug`: without `@instance` on an entry of one instance.
    fn model_of<'a>(&self, slug: &'a str) -> &'a str {
        self.instance
            .as_deref()
            .and_then(|instance| slug.strip_suffix(instance)?.strip_suffix('@'))
            .unwrap_or(slug)
    }
}

/// Builds a Codex `model_catalog_json` document whose per-model limits, description and
/// picker place come from `meta_for`.
#[must_use]
pub fn build_codex_model_catalog_with_limits(
    available: &[AvailableModel],
    default_model: &str,
    tool_mode: Option<&str>,
    meta_for: impl Fn(&str) -> CodexCatalogModel,
) -> CodexModelCatalogResponse {
    let resolved_tool_mode = match tool_mode.map(str::trim) {
        None | Some("") => Some("code_mode"),
        Some(m) if m.eq_ignore_ascii_case("code_mode") => Some("code_mode"),
        Some(m) if m.eq_ignore_ascii_case("code_mode_only") => Some("code_mode_only"),
        Some(m)
            if m.eq_ignore_ascii_case("direct")
                || m.eq_ignore_ascii_case("off")
                || m.eq_ignore_ascii_case("none") =>
        {
            Some("direct")
        }
        Some(_) => Some("code_mode"),
    };
    let mut ordered: Vec<(u32, u8, usize, &str, String, CodexCatalogModel)> = available
        .iter()
        .enumerate()
        .map(|(idx, m)| {
            let id = m.model_id.trim();
            let display = if m.name.trim().is_empty() {
                id.to_owned()
            } else {
                m.name.trim().to_owned()
            };
            let meta = meta_for(id);
            let tier = codex_catalog_sort_tier(meta.model_of(id), default_model);
            // The default model first, hidden entries last.
            let order = match (tier, meta.listed) {
                (_, false) => u32::MAX,
                (0, true) => 0,
                (_, true) => meta.order.saturating_add(1),
            };
            (order, tier, idx, id, display, meta)
        })
        .collect();

    if ordered.is_empty() && !default_model.trim().is_empty() {
        let def = default_model.trim();
        ordered.push((0, 0, 0, def, def.to_owned(), meta_for(def)));
    }

    ordered.sort_by_key(|(order, tier, idx, ..)| (*order, *tier, *idx));
    // Hidden entries are models too: their effort variants count like the listed ones.
    let ids: Vec<&str> = ordered.iter().map(|(_, _, _, id, ..)| *id).collect();

    let models = ordered
        .iter()
        .enumerate()
        .map(|(rank, (_, _, _, slug, display_name, meta))| {
            let slug = *slug;
            let lower = meta.model_of(slug).to_ascii_lowercase();
            let limits = meta.limits;
            let window = limits.context_window;
            let context_window = i64::try_from(window).unwrap_or(i64::MAX);
            let max_context_window =
                i64::try_from(limits.max_context_window.max(window)).unwrap_or(i64::MAX);
            let auto_compact =
                i64::try_from(limits.auto_compact_token_limit.min(window)).unwrap_or(i64::MAX);
            let default_effort = if lower.ends_with("-xhigh") {
                "xhigh"
            } else if lower.ends_with("-medium") {
                "medium"
            } else if lower.ends_with("-low") {
                "low"
            } else {
                "high"
            };
            let supported_reasoning_levels =
                supported_reasoning_levels_for_model(slug, default_effort, &ids, meta);
            let ctx_k = context_window / 1_000;
            let description = format!("{ctx_k}k ctx · {} ({slug})", meta.via);
            let priority = i32::try_from(rank).unwrap_or(i32::MAX);

            CodexModelCatalogEntry {
                slug: slug.to_owned(),
                display_name: display_name.clone(),
                description,
                default_reasoning_level: default_effort,
                supported_reasoning_levels,
                shell_type: "shell_command",
                visibility: if meta.listed { "list" } else { "hide" },
                supported_in_api: true,
                priority,
                base_instructions: CODEX_AGY_BASE_INSTRUCTIONS,
                supports_reasoning_summaries: true,
                default_reasoning_summary: "auto",
                support_verbosity: false,
                truncation_policy: CodexTruncationPolicy {
                    mode: "bytes",
                    limit: codex_truncation_limit_bytes(window),
                },
                supports_parallel_tool_calls: true,
                context_window,
                max_context_window,
                auto_compact_token_limit: auto_compact,
                effective_context_window_percent: 95,
                experimental_supported_tools: vec![
                    "request_user_input_async".to_owned(),
                    "send_user_message_async".to_owned(),
                    "send_message_to_user_async".to_owned(),
                    "clock".to_owned(),
                ],
                input_modalities: vec!["text", "image"],
                supports_image_detail_original: true,
                supports_search_tool: false,
                supports_reasoning_effort_updates: true,
                node_repl_disabled: false,
                multi_agent_version: "v2",
                tool_mode: resolved_tool_mode,
                web_search_tool_type: "text_and_image",
                apply_patch_tool_type: "freeform",
            }
        })
        .collect();

    CodexModelCatalogResponse { models }
}

fn codex_reasoning_preset(effort: &'static str) -> CodexReasoningPreset {
    let description = match effort {
        "low" => "Fast low-latency reasoning",
        "medium" => "Balanced speed and reasoning depth",
        "xhigh" => "Maximum extended reasoning budget",
        _ => "Deep multi-step coding and analysis",
    };
    CodexReasoningPreset {
        effort,
        description,
    }
}

/// The effort levels of the entry `slug`: every level where the provider takes the effort as
/// a field, else the levels its `-low` … `-xhigh` variants among the catalog's `ids` cover.
fn supported_reasoning_levels_for_model(
    slug: &str,
    default_effort: &'static str,
    ids: &[&str],
    meta: &CodexCatalogModel,
) -> Vec<CodexReasoningPreset> {
    const ORDERED_EFFORTS: [&str; 4] = ["low", "medium", "high", "xhigh"];
    if meta.effort_field {
        return ORDERED_EFFORTS
            .into_iter()
            .map(codex_reasoning_preset)
            .collect();
    }
    // `model-high@instance`: the variants are the same instance's.
    let base = crate::model::strip_known_effort_suffix(meta.model_of(slug));

    let mut levels = Vec::with_capacity(4);
    for effort in ORDERED_EFFORTS {
        let candidate = match &meta.instance {
            Some(instance) => format!("{base}-{effort}@{instance}"),
            None => format!("{base}-{effort}"),
        };
        if ids.iter().any(|m| m.eq_ignore_ascii_case(&candidate)) {
            levels.push(codex_reasoning_preset(effort));
        }
    }

    if !levels.iter().any(|p| p.effort == default_effort) {
        levels.push(codex_reasoning_preset(default_effort));
    }
    levels
}

fn codex_catalog_sort_tier(model_id: &str, default_model: &str) -> u8 {
    if model_id.eq_ignore_ascii_case(default_model) {
        return 0;
    }
    let lower = model_id.to_ascii_lowercase();
    if lower.starts_with("gemini-4-neon-")
        && (lower.ends_with("-high") || lower.ends_with("-xhigh"))
    {
        1
    } else if lower.starts_with("gemini-4-")
        && (lower.ends_with("-high") || lower.ends_with("-xhigh"))
    {
        2
    } else if lower.starts_with("claude-") && lower.ends_with("-high") {
        3
    } else if lower.contains("orchestrator") || lower.ends_with("-medium") {
        4
    } else if lower.contains("flash") {
        5
    } else {
        6
    }
}

/// Standard OpenAI error response envelope.
#[derive(Clone, Debug, Serialize)]
pub struct OpenAiErrorEnvelope {
    pub error: OpenAiErrorBody,
}

#[derive(Clone, Debug, Serialize)]
pub struct OpenAiErrorBody {
    pub message: String,
    #[serde(rename = "type")]
    pub error_type: &'static str,
    pub code: &'static str,
    pub param: Option<String>,
}
