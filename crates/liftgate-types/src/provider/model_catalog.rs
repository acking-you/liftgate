use super::*;

/// Model descriptor carried by a provider profile with authentic context window limits.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderModelEntry {
    pub id: String,
    pub display_name: String,
    pub context_window_tokens: u64,
    pub auto_compact_token_limit: u64,
    #[serde(default = "default_max_output_tokens")]
    pub max_output_tokens: u64,
    #[serde(default = "default_true")]
    pub supports_reasoning: bool,
    /// Runtime-only native capability from the provider CLI, default first.
    /// Never persist a particular account's discovery in user overrides.
    #[serde(skip)]
    pub native_efforts: Option<Vec<crate::canonical::ReasoningEffort>>,
    #[serde(default = "default_true")]
    pub supports_vision: bool,
    /// Context window advertised to launched harnesses (`lg cx` / `cc` / `oc` / `omp` / `cd`);
    /// `None` derives it from the public window (see [`harness_context_limits`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness_context_window_tokens: Option<u64>,
    /// Harness auto-compact threshold; `None` derives it from the harness window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness_auto_compact_token_limit: Option<u64>,
}

impl ProviderModelEntry {
    /// `(context_window, auto_compact_token_limit)` advertised to launched harnesses.
    #[must_use]
    pub fn harness_limits(&self) -> (u64, u64) {
        harness_context_limits(
            self.context_window_tokens,
            self.auto_compact_token_limit,
            self.harness_context_window_tokens,
            self.harness_auto_compact_token_limit,
        )
    }
}

/// Public windows at or above this size are capped for harnesses by default.
pub const HARNESS_LONG_CONTEXT_THRESHOLD: u64 = 1_000_000;

/// Default harness window for long-context (1M+) models, leaving room for auto-compact.
pub const HARNESS_LONG_CONTEXT_WINDOW: u64 = 500_000;

/// Default harness auto-compact threshold for long-context (1M+) models.
pub const HARNESS_LONG_CONTEXT_COMPACT_LIMIT: u64 = 425_000;

/// Derives the harness-facing `(window, auto_compact)` from a model's public limits and
/// optional user overrides. Without overrides, 1M+ windows default to 500K / 425K so harness
/// auto-compact triggers long before the provider's hard limit; smaller windows pass through.
/// Overrides never exceed the public window, and the compact limit never exceeds the window.
#[must_use]
pub fn harness_context_limits(
    public_window: u64,
    public_compact: u64,
    window_override: Option<u64>,
    compact_override: Option<u64>,
) -> (u64, u64) {
    let window_override = window_override.filter(|w| *w > 0);
    let long_context = public_window >= HARNESS_LONG_CONTEXT_THRESHOLD;
    let window = match window_override {
        Some(w) if public_window > 0 => w.min(public_window),
        Some(w) => w,
        None if long_context => HARNESS_LONG_CONTEXT_WINDOW,
        None => public_window,
    };
    let default_compact = if window_override.is_some() {
        window.saturating_mul(85) / 100
    } else if long_context {
        HARNESS_LONG_CONTEXT_COMPACT_LIMIT
    } else if public_compact > 0 {
        public_compact
    } else {
        window.saturating_mul(85) / 100
    };
    let compact = compact_override
        .filter(|c| *c > 0)
        .unwrap_or(default_compact)
        .min(window);
    (window, compact)
}

/// The output limit of a model whose own is not known.
#[must_use]
pub const fn default_max_output_tokens() -> u64 {
    32_768
}

fn claude_model(id: &str, name: &str) -> ProviderModelEntry {
    ProviderModelEntry {
        id: id.to_owned(),
        display_name: name.to_owned(),
        context_window_tokens: 1_000_000,
        auto_compact_token_limit: 850_000,
        max_output_tokens: 128_000,
        supports_reasoning: true,
        native_efforts: None,
        supports_vision: true,
        harness_context_window_tokens: None,
        harness_auto_compact_token_limit: None,
    }
}

/// Subscription menu for the installed CLI generation. Extra-usage models
/// are opt-in by entitlement, never inferred from the API catalog.
#[must_use]
pub fn claude_code_models(current_pair: bool, included_fable: bool) -> Vec<ProviderModelEntry> {
    let (opus, sonnet) = if current_pair {
        (
            claude_model("claude-opus-5-6", "Claude Opus 5.6"),
            claude_model("claude-sonnet-5-6", "Claude Sonnet 5.6"),
        )
    } else {
        (
            claude_model("claude-opus-5-5", "Claude Opus 5.5"),
            claude_model("claude-sonnet-5-5", "Claude Sonnet 5.5"),
        )
    };
    let mut models = vec![
        opus,
        sonnet,
        claude_model("claude-haiku-5-5", "Claude Haiku 5.5"),
    ];
    if included_fable {
        models.push(claude_model("claude-fable-5-2", "Claude Fable 5.2"));
    }
    models
}

/// Resolve short names and public 5.x spellings only. A caller's
/// explicit older version is never silently promoted to a newer one.
#[must_use]
pub fn claude_model_alias(name: &str, current_pair: bool) -> Option<&'static str> {
    if name.len() > 128 || !name.is_ascii() {
        return None;
    }
    let lower = name.trim().to_ascii_lowercase();
    let short = lower
        .strip_prefix("anthropic/")
        .or_else(|| lower.strip_prefix("anthropic:"))
        .unwrap_or(&lower);
    let short = short
        .strip_prefix("claude")
        .unwrap_or(short)
        .trim_start_matches(['-', '_', ' ']);
    let normalized = short.replace([' ', '_', '.'], "-");
    match normalized.as_str() {
        "opus" | "opus-latest" if !current_pair => Some("claude-opus-5-5"),
        "sonnet" | "sonnet-latest" if !current_pair => Some("claude-sonnet-5-5"),
        "opus" | "opus-latest" | "opus-5-6" | "opus5-6" | "5-6-opus" | "opus56" | "opus-56"
        | "56-opus" => Some("claude-opus-5-6"),
        "sonnet" | "sonnet-latest" | "sonnet-5-6" | "sonnet5-6" | "5-6-sonnet" | "sonnet56"
        | "sonnet-56" | "56-sonnet" => Some("claude-sonnet-5-6"),
        "opus-5-5" | "opus5-5" | "5-5-opus" => Some("claude-opus-5-5"),
        "sonnet-5-5" | "sonnet5-5" | "5-5-sonnet" => Some("claude-sonnet-5-5"),
        "haiku" | "haiku-latest" | "haiku-5-5" | "haiku5-5" | "5-5-haiku" => {
            Some("claude-haiku-5-5")
        }
        "fable" | "fable-latest" | "fable-5-2" | "fable5-2" | "5-2-fable" => {
            Some("claude-fable-5-2")
        }
        _ => None,
    }
}

/// An explicit CLI Fable request can also name a pinned older version.
#[must_use]
pub fn is_claude_fable(name: &str) -> bool {
    let name = name.trim().to_ascii_lowercase();
    name.split(['-', ' ', '_', '.', ':', '/', '['])
        .any(|part| part.starts_with("fable") || part.starts_with("claudefable"))
}

/// Returns the built-in curated model catalog for `driver`.
#[must_use]
pub fn builtin_models_for_driver(driver: ProviderDriverKind) -> Vec<ProviderModelEntry> {
    match driver {
        ProviderDriverKind::AgyAcp => vec![
            ProviderModelEntry {
                id: "gemini-4-carbon-high".to_owned(),
                display_name: "Gemini 4 Carbon (High)".to_owned(),
                context_window_tokens: 500_000,
                auto_compact_token_limit: 425_000,
                max_output_tokens: 65_536,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gemini-4-neon-high".to_owned(),
                display_name: "Gemini 4 Neon (High)".to_owned(),
                context_window_tokens: 500_000,
                auto_compact_token_limit: 425_000,
                max_output_tokens: 65_536,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gemini-4-hydrogen-low".to_owned(),
                display_name: "Gemini 4 Hydrogen (Low)".to_owned(),
                context_window_tokens: 500_000,
                auto_compact_token_limit: 425_000,
                max_output_tokens: 32_768,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "claude-opus-5-5-high".to_owned(),
                display_name: "Claude Opus 5.5 (High)".to_owned(),
                context_window_tokens: 200_000,
                auto_compact_token_limit: 170_000,
                max_output_tokens: 32_768,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "claude-sonnet-5-5-high".to_owned(),
                display_name: "Claude Sonnet 5.5 (High)".to_owned(),
                context_window_tokens: 200_000,
                auto_compact_token_limit: 170_000,
                max_output_tokens: 32_768,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
        ],
        ProviderDriverKind::OpenAiResponses => vec![
            ProviderModelEntry {
                id: "gpt-6.2-astra".to_owned(),
                display_name: "GPT-6.2 Astra".to_owned(),
                context_window_tokens: 1_050_000,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 128_000,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gpt-6.2-sol".to_owned(),
                display_name: "GPT-6.2 Sol".to_owned(),
                context_window_tokens: 1_050_000,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 128_000,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gpt-6.1-terra".to_owned(),
                display_name: "GPT-6.1 Terra".to_owned(),
                context_window_tokens: 1_050_000,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 128_000,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gpt-6-luna".to_owned(),
                display_name: "GPT-6 Luna".to_owned(),
                context_window_tokens: 1_050_000,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 128_000,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gpt-5.5".to_owned(),
                display_name: "GPT-5.5".to_owned(),
                context_window_tokens: 1_050_000,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 128_000,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gpt-5.4".to_owned(),
                display_name: "GPT-5.4".to_owned(),
                context_window_tokens: 1_050_000,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 128_000,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gpt-5.4-mini".to_owned(),
                display_name: "GPT-5.4 Mini".to_owned(),
                context_window_tokens: 400_000,
                auto_compact_token_limit: 272_000,
                max_output_tokens: 128_000,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gpt-5.3-codex".to_owned(),
                display_name: "GPT-5.3 Codex".to_owned(),
                context_window_tokens: 400_000,
                auto_compact_token_limit: 272_000,
                max_output_tokens: 128_000,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gpt-5-mini".to_owned(),
                display_name: "GPT-5 Mini".to_owned(),
                context_window_tokens: 400_000,
                auto_compact_token_limit: 272_000,
                max_output_tokens: 128_000,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "o4-mini".to_owned(),
                display_name: "o4-mini".to_owned(),
                context_window_tokens: 200_000,
                auto_compact_token_limit: 170_000,
                max_output_tokens: 100_000,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
        ],
        ProviderDriverKind::ClaudeCode => claude_code_models(true, false),
        ProviderDriverKind::AnthropicMessages => {
            let mut models = claude_code_models(true, true);
            models.extend([
                claude_model("claude-opus-5-5", "Claude Opus 5.5"),
                claude_model("claude-sonnet-5-5", "Claude Sonnet 5.5"),
                claude_model("claude-opus-4-6", "Claude Opus 4.6"),
                claude_model("claude-sonnet-4-6", "Claude Sonnet 4.6"),
                ProviderModelEntry {
                    context_window_tokens: 200_000,
                    auto_compact_token_limit: 170_000,
                    max_output_tokens: 64_000,
                    ..claude_model("claude-haiku-4-5", "Claude Haiku 4.5")
                },
            ]);
            models
        }
        ProviderDriverKind::GoogleGemini => vec![
            ProviderModelEntry {
                id: "gemini-4-carbon".to_owned(),
                display_name: "Gemini 4 Carbon".to_owned(),
                context_window_tokens: 1_048_576,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 32_768,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gemini-4-argon".to_owned(),
                display_name: "Gemini 4 Argon".to_owned(),
                context_window_tokens: 1_048_576,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 32_768,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gemini-4-neon".to_owned(),
                display_name: "Gemini 4 Neon".to_owned(),
                context_window_tokens: 1_048_576,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 65_536,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gemini-4-hydrogen".to_owned(),
                display_name: "Gemini 4 Hydrogen".to_owned(),
                context_window_tokens: 1_048_576,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 65_536,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gemini-3.8-flash".to_owned(),
                display_name: "Gemini 3.8 Flash".to_owned(),
                context_window_tokens: 1_048_576,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 65_536,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gemini-3.5-flash-lite".to_owned(),
                display_name: "Gemini 3.5 Flash-Lite".to_owned(),
                context_window_tokens: 1_048_576,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 65_536,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gemini-3.1-pro-preview".to_owned(),
                display_name: "Gemini 3.1 Pro Preview".to_owned(),
                context_window_tokens: 1_048_576,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 65_536,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gemini-3-flash-preview".to_owned(),
                display_name: "Gemini 3 Flash Preview".to_owned(),
                context_window_tokens: 1_048_576,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 65_536,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gemini-2.5-pro".to_owned(),
                display_name: "Gemini 2.5 Pro".to_owned(),
                context_window_tokens: 1_048_576,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 65_536,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gemini-2.5-flash".to_owned(),
                display_name: "Gemini 2.5 Flash".to_owned(),
                context_window_tokens: 1_048_576,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 65_536,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gemini-2.5-flash-lite".to_owned(),
                display_name: "Gemini 2.5 Flash-Lite".to_owned(),
                context_window_tokens: 1_048_576,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 65_536,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
        ],
        ProviderDriverKind::CodexAppServer => vec![
            ProviderModelEntry {
                id: "gpt-6.2-astra".to_owned(),
                display_name: "GPT-6.2 Astra (App-Server)".to_owned(),
                context_window_tokens: 1_050_000,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 128_000,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gpt-6.2-sol".to_owned(),
                display_name: "GPT-6.2 Sol (App-Server)".to_owned(),
                context_window_tokens: 1_050_000,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 128_000,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gpt-6-luna".to_owned(),
                display_name: "GPT-6 Luna (App-Server)".to_owned(),
                context_window_tokens: 1_050_000,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 128_000,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gpt-5.3-codex".to_owned(),
                display_name: "GPT-5.3 Codex (App-Server)".to_owned(),
                context_window_tokens: 400_000,
                auto_compact_token_limit: 272_000,
                max_output_tokens: 128_000,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gpt-5.4".to_owned(),
                display_name: "GPT-5.4 (App-Server)".to_owned(),
                context_window_tokens: 1_050_000,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 128_000,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
        ],
        ProviderDriverKind::GrokAcp => vec![
            ProviderModelEntry {
                id: "grok-4.7".to_owned(),
                display_name: "Grok 4.7 (ACP)".to_owned(),
                context_window_tokens: 500_000,
                auto_compact_token_limit: 425_000,
                max_output_tokens: 65_536,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "grok-4.7-build-fast".to_owned(),
                display_name: "Grok 4.7 Fast (ACP)".to_owned(),
                context_window_tokens: 500_000,
                auto_compact_token_limit: 425_000,
                max_output_tokens: 65_536,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "grok-4.6".to_owned(),
                display_name: "Grok 4.6 (ACP)".to_owned(),
                context_window_tokens: 500_000,
                auto_compact_token_limit: 425_000,
                max_output_tokens: 65_536,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "grok-4.5".to_owned(),
                display_name: "Grok 4.5 (ACP)".to_owned(),
                context_window_tokens: 500_000,
                auto_compact_token_limit: 425_000,
                max_output_tokens: 65_536,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "grok-4.3".to_owned(),
                display_name: "Grok 4.3 (ACP)".to_owned(),
                context_window_tokens: 1_000_000,
                auto_compact_token_limit: 850_000,
                max_output_tokens: 65_536,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
        ],
        ProviderDriverKind::CodeBuddyAcp => vec![ProviderModelEntry {
            id: CODEBUDDY_DEFAULT_MODEL.to_owned(),
            display_name: "CodeBuddy default model (ACP)".to_owned(),
            context_window_tokens: 200_000,
            auto_compact_token_limit: 170_000,
            max_output_tokens: 32_768,
            supports_reasoning: true,
            native_efforts: None,
            supports_vision: true,
            harness_context_window_tokens: None,
            harness_auto_compact_token_limit: None,
        }],
        ProviderDriverKind::GrokBot => vec![
            ProviderModelEntry {
                id: crate::model::GROK_BOT_AUTO_MODEL_ID.to_owned(),
                display_name: "Grok Bot Auto".to_owned(),
                context_window_tokens: 256_000,
                auto_compact_token_limit: 217_600,
                max_output_tokens: 65_536,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: crate::model::GROK_BOT_CHAT_MODEL_ID.to_owned(),
                display_name: "Grok Bot Chat".to_owned(),
                context_window_tokens: 256_000,
                auto_compact_token_limit: 217_600,
                max_output_tokens: 65_536,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
        ],
        ProviderDriverKind::GeminiApp => ["Carbon", "Neon", "Helium"]
            .map(|name| ProviderModelEntry {
                id: format!(
                    "{}{}",
                    crate::model::GEMINI_APP_MODEL_PREFIX,
                    name.to_ascii_lowercase()
                ),
                display_name: format!("Gemini App {name}"),
                context_window_tokens: 128_000,
                auto_compact_token_limit: 108_800,
                max_output_tokens: 65_536,
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: false,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            })
            .into(),
        ProviderDriverKind::PiRpc => pi_subscription_models("Pi"),
        ProviderDriverKind::OmpRpc => pi_subscription_models("OMP"),
    }
}

/// The models of the subscriptions Pi and Oh My Pi (`cli`) feature, listed until an instance's
/// own sign-ins say what it serves.
fn pi_subscription_models(cli: &str) -> Vec<ProviderModelEntry> {
    let model = |id: &str, name: &str, plan: &str, window: u64, compact: u64, output: u64| {
        ProviderModelEntry {
            id: id.to_owned(),
            display_name: format!("{name} ({cli} · {plan})"),
            context_window_tokens: window,
            auto_compact_token_limit: compact,
            max_output_tokens: output,
            supports_reasoning: true,
            native_efforts: None,
            supports_vision: true,
            harness_context_window_tokens: None,
            harness_auto_compact_token_limit: None,
        }
    };
    let gemini = |id, name| model(id, name, "Google AI Ultra", 1_048_576, 890_000, 65_536);
    vec![
        gemini("gemini-4-carbon", "Gemini 4 Carbon"),
        gemini("gemini-4-neon", "Gemini 4 Neon"),
        gemini("gemini-4-hydrogen", "Gemini 4 Hydrogen"),
        gemini("gemini-3.5-flash-lite", "Gemini 3.5 Flash-Lite"),
        model(
            "gpt-6.2-astra",
            "GPT-6.2 Astra",
            "Codex",
            272_000,
            230_000,
            128_000,
        ),
        model(
            "claude-opus-5-5",
            "Claude Opus 5.5",
            "Claude",
            200_000,
            170_000,
            64_000,
        ),
    ]
}
