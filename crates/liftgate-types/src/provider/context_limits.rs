use super::*;

/// Resolves `(context_window_tokens, auto_compact_token_limit)` tailored to `driver` and `model_id`.
#[must_use]
pub fn context_limits_for_driver(model_id: &str, driver: ProviderDriverKind) -> (u64, u64) {
    let lower = model_id.trim().to_ascii_lowercase();
    if lower.contains("[1m]") || lower.ends_with("-1m") {
        return (1_000_000, 850_000);
    }
    match driver {
        ProviderDriverKind::AgyAcp => crate::model::context_limits(model_id),
        ProviderDriverKind::OpenAiResponses | ProviderDriverKind::CodexAppServer => {
            openai_public_limits(&lower)
        }
        ProviderDriverKind::ClaudeCode | ProviderDriverKind::AnthropicMessages => {
            if lower.starts_with("claude") {
                let long = lower.contains("mythos")
                    || claude_version(&lower)
                        .is_some_and(|(major, minor)| major >= 5 || (major == 4 && minor >= 6));
                if long {
                    (1_000_000, 850_000)
                } else {
                    (200_000, 170_000)
                }
            } else if lower.starts_with("gpt-")
                || (lower.starts_with('o')
                    && lower.chars().nth(1).is_some_and(|c| c.is_ascii_digit()))
            {
                // Anthropic-compatible relays may also serve OpenAI models.
                openai_public_limits(&lower)
            } else {
                (200_000, 170_000)
            }
        }
        ProviderDriverKind::GoogleGemini => (1_048_576, 890_000),
        // CodeBuddy serves several vendors' models under its own ids; a window the CLI does not
        // report stays at the common 200k.
        ProviderDriverKind::CodeBuddyAcp => {
            if lower.starts_with("gpt-") {
                openai_public_limits(&lower)
            } else if lower.starts_with("gemini") {
                (1_048_576, 890_000)
            } else {
                (200_000, 170_000)
            }
        }
        ProviderDriverKind::GrokAcp => {
            if lower.starts_with("grok-4-1-fast") || lower.starts_with("grok-4-fast") {
                (2_000_000, 1_700_000)
            } else if lower.starts_with("grok-4.3") || lower.starts_with("grok-4.20") {
                (1_000_000, 850_000)
            } else if lower.starts_with("grok-4.7")
                || lower.starts_with("grok-4.6")
                || lower.starts_with("grok-4.5")
            {
                (500_000, 425_000)
            } else if lower.starts_with("grok-3-mini") {
                (131_072, 110_000)
            } else {
                (256_000, 215_000)
            }
        }
        ProviderDriverKind::GrokBot => (256_000, 217_600),
        // 32k without a plan, 128k on AI Plus and 1M above it. Gemini drops what no longer fits
        // without a word, so take the middle; an instance's model limits can say otherwise.
        // https://support.google.com/gemini/answer/16275805
        ProviderDriverKind::GeminiApp => (128_000, 108_800),
        ProviderDriverKind::PiRpc | ProviderDriverKind::OmpRpc => {
            let tail = lower
                .rsplit_once('/')
                .map_or(lower.as_str(), |(_, rest)| rest);
            if tail.starts_with("gemini-") {
                (1_048_576, 890_000)
            } else if tail.starts_with("gpt-")
                || (tail.starts_with('o')
                    && tail.chars().nth(1).is_some_and(|c| c.is_ascii_digit()))
            {
                openai_public_limits(tail)
            } else if tail.starts_with("claude-") {
                context_limits_for_driver(tail, ProviderDriverKind::AnthropicMessages)
            } else if tail.starts_with("grok-") {
                context_limits_for_driver(tail, ProviderDriverKind::GrokAcp)
            } else {
                (200_000, 170_000)
            }
        }
    }
}

/// Public OpenAI windows from `developers.openai.com/api/docs/models/<id>`.
fn openai_public_limits(lower: &str) -> (u64, u64) {
    let small = lower.contains("-mini") || lower.contains("-nano");
    if lower.starts_with("gpt-4o") || lower.starts_with("chatgpt-4o") {
        (128_000, 108_800)
    } else if lower.starts_with("gpt-4.1") {
        (1_047_576, 890_000)
    } else if lower.starts_with("o1") || lower.starts_with("o3") || lower.starts_with("o4") {
        (200_000, 170_000)
    } else if lower.starts_with("gpt-6")
        || lower.starts_with("gpt-5.5")
        || (lower.starts_with("gpt-5.6") && !lower.contains("cyber"))
        || (lower.starts_with("gpt-5.4") && !small)
    {
        (1_050_000, 890_000)
    } else {
        (400_000, 272_000)
    }
}

/// Parses `(major, minor)` from a Claude id: `claude-opus-4-6` → `(4, 6)`,
/// `claude-3-5-sonnet-20241022` → `(3, 5)`, `claude-haiku-4-5-20251001` → `(4, 5)`,
/// `claude-fable-5` → `(5, 0)`. Date suffixes stop the scan because they exceed two digits.
fn claude_version(lower: &str) -> Option<(u32, u32)> {
    let rest = lower.strip_prefix("claude-")?;
    let mut nums = rest
        .split(['-', '.'])
        .skip_while(|t| !t.chars().next().is_some_and(|c| c.is_ascii_digit()))
        .take_while(|t| t.len() <= 2 && !t.is_empty() && t.chars().all(|c| c.is_ascii_digit()));
    let major = nums.next()?.parse().ok()?;
    let minor = nums.next().and_then(|t| t.parse().ok()).unwrap_or(0);
    Some((major, minor))
}

/// Context limits advertised for one model: the provider's public window (what the API accepts)
/// plus the harness-facing window launched harnesses use to trigger auto-compact.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelContextLimits {
    pub context_window: u64,
    pub auto_compact_token_limit: u64,
    pub max_output_tokens: u64,
    pub harness_context_window: u64,
    pub harness_auto_compact_token_limit: u64,
}

impl ModelContextLimits {
    #[must_use]
    pub fn from_entry(entry: &ProviderModelEntry) -> Self {
        let (harness_context_window, harness_auto_compact_token_limit) = entry.harness_limits();
        Self {
            context_window: entry.context_window_tokens,
            auto_compact_token_limit: entry.auto_compact_token_limit,
            max_output_tokens: entry.max_output_tokens,
            harness_context_window,
            harness_auto_compact_token_limit,
        }
    }

    /// Limits for `model_id` from a provider's merged catalog (case-insensitive id match),
    /// falling back to the curated per-driver public limits.
    #[must_use]
    pub fn for_model(
        model_id: &str,
        driver: ProviderDriverKind,
        catalog: &[ProviderModelEntry],
    ) -> Self {
        if let Some(entry) = catalog
            .iter()
            .find(|m| m.id.eq_ignore_ascii_case(model_id.trim()))
        {
            return Self::from_entry(entry);
        }
        let (context_window, auto_compact_token_limit) =
            context_limits_for_driver(model_id, driver);
        let (harness_context_window, harness_auto_compact_token_limit) =
            harness_context_limits(context_window, auto_compact_token_limit, None, None);
        Self {
            context_window,
            auto_compact_token_limit,
            max_output_tokens: default_max_output_tokens(),
            harness_context_window,
            harness_auto_compact_token_limit,
        }
    }
}
