//! The providers `omp login` signs in to, as the dashboard and `lg provider login` offer them.

use liftgate_pi_catalog::PiAuthCategory::{Cloud, PlatformApi, Subscription, TokenPlan};
use liftgate_pi_catalog::{
    GOOGLE_AI_ULTRA_PROVIDER_ID, PiAuthCategory, PiAuthProviderEntry as Entry,
    PiRpcModelDescriptor, routable_models_ranked,
};

/// The subscription Oh My Pi signs in to when none is named: Google AI Ultra.
pub const DEFAULT_OMP_AUTH_PROVIDER: &str = GOOGLE_AI_ULTRA_PROVIDER_ID;

/// A provider `omp login` takes an API key for, at its own prompt.
const fn key(
    category: PiAuthCategory,
    id: &'static str,
    name: &'static str,
    env_var: &'static str,
) -> Entry {
    Entry {
        id,
        name,
        category,
        featured: false,
        supports_oauth: false,
        supports_headless_code: false,
        supports_api_key: true,
        login_label: None,
        env_var: Some(env_var),
        hint: None,
        sample_models: &[],
    }
}

/// A provider `omp login` signs in to through the provider's own account flow.
const fn oauth(
    category: PiAuthCategory,
    id: &'static str,
    name: &'static str,
    login_label: &'static str,
) -> Entry {
    Entry {
        id,
        name,
        category,
        featured: false,
        supports_oauth: true,
        supports_headless_code: false,
        supports_api_key: false,
        login_label: Some(login_label),
        env_var: None,
        hint: None,
        sample_models: &[],
    }
}

/// The providers `omp login <provider>` signs in to (Oh My Pi 19), the featured subscriptions
/// first. A provider a newer `omp` adds is not listed, and still signs in when named.
pub static OMP_AUTH_PROVIDERS: &[Entry] = &[
    // Subscriptions and account sign-ins.
    Entry {
        featured: true,
        hint: Some(
            "Google OAuth PKCE subscription access to Gemini 4 Carbon, Neon, Hydrogen and Gemini 3.5 Flash-Lite.",
        ),
        sample_models: &[
            "gemini-4-carbon",
            "gemini-4-neon",
            "gemini-4-hydrogen",
            "gemini-3.5-flash-lite",
        ],
        ..oauth(
            Subscription,
            GOOGLE_AI_ULTRA_PROVIDER_ID,
            "Google AI Ultra plan",
            "Sign in with Google (AI Ultra)",
        )
    },
    Entry {
        featured: true,
        supports_headless_code: true,
        env_var: Some("OPENAI_API_KEY"),
        hint: Some(
            "OpenAI ChatGPT Plus/Pro/Team Codex subscription (browser OAuth or headless device code via `openai-codex-device`).",
        ),
        sample_models: &["gpt-6.2-astra", "gpt-6-luna", "gpt-5.4"],
        ..oauth(
            Subscription,
            "openai-codex",
            "ChatGPT Plus/Pro (Codex Subscription)",
            "Sign in with ChatGPT (Codex)",
        )
    },
    Entry {
        featured: true,
        supports_api_key: true,
        env_var: Some("ANTHROPIC_API_KEY"),
        hint: Some("Claude Pro/Max OAuth subscription or Console API key."),
        sample_models: &["claude-opus-5-5", "claude-sonnet-5-5", "claude-haiku-5-5"],
        ..oauth(
            Subscription,
            "anthropic",
            "Anthropic (Claude Pro / Max)",
            "Sign in with Claude Pro/Max",
        )
    },
    Entry {
        featured: true,
        supports_headless_code: true,
        env_var: Some("COPILOT_GITHUB_TOKEN"),
        hint: Some("GitHub.com or GitHub Enterprise Copilot subscription via OAuth device flow."),
        sample_models: &["claude-sonnet-5-5", "gpt-6.2-astra", "gemini-4-carbon"],
        ..oauth(
            Subscription,
            "github-copilot",
            "GitHub Copilot",
            "Sign in with GitHub Copilot",
        )
    },
    Entry {
        featured: true,
        env_var: Some("CURSOR_ACCESS_TOKEN"),
        hint: Some("Cursor Pro/Business subscription via browser OAuth."),
        sample_models: &["claude-sonnet-5-5", "gpt-6.2-astra", "gemini-4-carbon"],
        ..oauth(
            Subscription,
            "cursor",
            "Cursor (Claude, GPT, Gemini)",
            "Sign in with Cursor",
        )
    },
    Entry {
        featured: true,
        supports_headless_code: true,
        supports_api_key: true,
        env_var: Some("KIMI_API_KEY"),
        hint: Some("Moonshot Kimi Code subscription (China endpoint)."),
        sample_models: &["kimi-for-coding", "kimi-k2.5"],
        ..oauth(
            Subscription,
            "kimi-code",
            "Kimi Code (China)",
            "Sign in with Kimi Code",
        )
    },
    Entry {
        supports_headless_code: true,
        supports_api_key: true,
        env_var: Some("KIMI_API_KEY"),
        hint: Some("Moonshot Kimi Code subscription (global endpoint)."),
        sample_models: &["kimi-for-coding", "kimi-k2.5"],
        ..oauth(
            Subscription,
            "kimi-code-global",
            "Kimi Code (Global)",
            "Sign in with Kimi Code Global",
        )
    },
    Entry {
        featured: true,
        supports_headless_code: true,
        env_var: Some("QWEN_OAUTH_TOKEN"),
        hint: Some("Alibaba Qwen Portal OAuth device sign-in."),
        sample_models: &["qwen3-coder-plus", "qwen3-max"],
        ..oauth(
            Subscription,
            "qwen-portal",
            "Qwen Portal (OAuth)",
            "Sign in with Qwen OAuth",
        )
    },
    Entry {
        hint: Some("Long-lived 1-year Claude Pro/Max OAuth grant."),
        sample_models: &["claude-opus-5-5", "claude-sonnet-5-5"],
        ..oauth(
            Subscription,
            "anthropic-long-lived",
            "Anthropic (Claude Pro/Max, 1-year token)",
            "Sign in with Claude (1-year token)",
        )
    },
    Entry {
        supports_api_key: true,
        env_var: Some("DEVIN_API_KEY"),
        ..oauth(Subscription, "devin", "Devin", "Sign in with Devin")
    },
    Entry {
        supports_api_key: true,
        env_var: Some("FACTORY_API_KEY"),
        ..oauth(
            Subscription,
            "factory-droid",
            "Factory Droid",
            "Sign in with Factory Droid",
        )
    },
    Entry {
        supports_api_key: true,
        env_var: Some("COMMANDCODE_API_KEY"),
        ..oauth(
            Subscription,
            "commandcode",
            "Command Code",
            "Sign in with Command Code",
        )
    },
    Entry {
        supports_api_key: true,
        env_var: Some("CLINE_API_KEY"),
        ..oauth(
            Subscription,
            "cline-pass",
            "ClinePass",
            "Sign in with ClinePass",
        )
    },
    Entry {
        supports_api_key: true,
        env_var: Some("CHARM_HYPER_API_KEY"),
        ..oauth(
            Subscription,
            "charm-hyper",
            "Charm Hyper",
            "Sign in with Charm Hyper",
        )
    },
    // Token and coding plans.
    Entry {
        featured: true,
        supports_api_key: true,
        env_var: Some("ZAI_API_KEY"),
        hint: Some("Z.AI GLM Coding Plan OAuth or API key."),
        sample_models: &["glm-5", "glm-4.7"],
        ..oauth(
            TokenPlan,
            "zai-coding-plan",
            "Z.AI (GLM Coding Plan Sign in)",
            "Sign in to Z.AI Coding Plan",
        )
    },
    Entry {
        featured: true,
        hint: Some("Zhipu BigModel GLM Coding Plan API key."),
        sample_models: &["glm-5", "glm-4.7"],
        ..key(
            TokenPlan,
            "zhipu-coding-plan",
            "Zhipu Coding Plan (智谱编码套餐)",
            "ZHIPU_API_KEY",
        )
    },
    Entry {
        hint: Some("MiniMax Coding Plan subscription key (international)."),
        sample_models: &["MiniMax-M2.5"],
        ..key(
            TokenPlan,
            "minimax-code",
            "MiniMax Coding Plan (International)",
            "MINIMAX_CODE_API_KEY",
        )
    },
    Entry {
        hint: Some("MiniMax Coding Plan subscription key (China)."),
        sample_models: &["MiniMax-M2.5"],
        ..key(
            TokenPlan,
            "minimax-code-cn",
            "MiniMax Coding Plan (China)",
            "MINIMAX_CODE_CN_API_KEY",
        )
    },
    Entry {
        hint: Some("Xiaomi MiMo Token Plan (China region)."),
        sample_models: &["mimo-v2-pro"],
        ..key(
            TokenPlan,
            "xiaomi-token-plan-cn",
            "Xiaomi Token Plan (China)",
            "XIAOMI_API_KEY",
        )
    },
    Entry {
        hint: Some("Xiaomi MiMo Token Plan (Europe region)."),
        sample_models: &["mimo-v2-pro"],
        ..key(
            TokenPlan,
            "xiaomi-token-plan-ams",
            "Xiaomi Token Plan (Europe / AMS)",
            "XIAOMI_API_KEY",
        )
    },
    Entry {
        hint: Some("Xiaomi MiMo Token Plan (Singapore region)."),
        sample_models: &["mimo-v2-pro"],
        ..key(
            TokenPlan,
            "xiaomi-token-plan-sgp",
            "Xiaomi Token Plan (Singapore / SGP)",
            "XIAOMI_API_KEY",
        )
    },
    Entry {
        hint: Some("OpenCode Go monthly coding plan."),
        sample_models: &["glm-5", "kimi-k2.5"],
        ..key(TokenPlan, "opencode-go", "OpenCode Go", "OPENCODE_API_KEY")
    },
    Entry {
        hint: Some("OpenCode Zen curated coding models."),
        sample_models: &["claude-sonnet-5-5", "gpt-6.2-astra"],
        ..key(
            TokenPlan,
            "opencode-zen",
            "OpenCode Zen",
            "OPENCODE_API_KEY",
        )
    },
    key(
        TokenPlan,
        "firepass",
        "Fire Pass (Fireworks Subscription)",
        "FIREWORKS_API_KEY",
    ),
    key(TokenPlan, "nanogpt", "NanoGPT", "NANOGPT_API_KEY"),
    key(TokenPlan, "synthetic", "Synthetic", "SYNTHETIC_API_KEY"),
    // Platform APIs.
    Entry {
        featured: true,
        supports_api_key: true,
        env_var: Some("OPENROUTER_API_KEY"),
        hint: Some("OpenRouter OAuth PKCE or API key across 300+ models."),
        sample_models: &[
            "anthropic/claude-sonnet-4.6",
            "google/gemini-2.5-pro",
            "deepseek/deepseek-r1",
        ],
        ..oauth(
            PlatformApi,
            "openrouter",
            "OpenRouter",
            "Sign in with OpenRouter",
        )
    },
    Entry {
        hint: Some("Google AI Studio Gemini API key."),
        sample_models: &["gemini-2.5-pro", "gemini-2.5-flash"],
        ..key(
            PlatformApi,
            "google",
            "Google Gemini API Key",
            "GEMINI_API_KEY",
        )
    },
    Entry {
        featured: true,
        hint: Some("DeepSeek Platform API key."),
        sample_models: &["deepseek-chat", "deepseek-reasoner"],
        ..key(PlatformApi, "deepseek", "DeepSeek", "DEEPSEEK_API_KEY")
    },
    Entry {
        sample_models: &["grok-4"],
        ..key(PlatformApi, "xai", "xAI (Grok API)", "XAI_API_KEY")
    },
    key(PlatformApi, "cerebras", "Cerebras", "CEREBRAS_API_KEY"),
    key(PlatformApi, "mistral", "Mistral", "MISTRAL_API_KEY"),
    Entry {
        sample_models: &["glm-5"],
        ..key(PlatformApi, "zai", "Z.AI (GLM API Key)", "ZAI_API_KEY")
    },
    Entry {
        sample_models: &["kimi-k2.5"],
        ..key(
            PlatformApi,
            "moonshot",
            "Moonshot AI (Kimi API)",
            "MOONSHOT_API_KEY",
        )
    },
    key(
        PlatformApi,
        "siliconflow",
        "SiliconFlow (Global)",
        "SILICONFLOW_API_KEY",
    ),
    key(
        PlatformApi,
        "siliconflow-cn",
        "SiliconFlow (China)",
        "SILICONFLOW_CN_API_KEY",
    ),
    key(PlatformApi, "qianfan", "Baidu Qianfan", "QIANFAN_API_KEY"),
    key(PlatformApi, "xiaomi", "Xiaomi MiMo API", "XIAOMI_API_KEY"),
    key(PlatformApi, "together", "Together AI", "TOGETHER_API_KEY"),
    key(
        PlatformApi,
        "fireworks",
        "Fireworks AI",
        "FIREWORKS_API_KEY",
    ),
    key(PlatformApi, "deepinfra", "DeepInfra", "DEEPINFRA_API_KEY"),
    key(
        PlatformApi,
        "perplexity",
        "Perplexity",
        "PERPLEXITY_API_KEY",
    ),
    key(PlatformApi, "huggingface", "Hugging Face", "HF_TOKEN"),
    key(PlatformApi, "nvidia", "NVIDIA NIM", "NVIDIA_API_KEY"),
    key(PlatformApi, "venice", "Venice AI", "VENICE_API_KEY"),
    key(PlatformApi, "sambanova", "SambaNova", "SAMBANOVA_API_KEY"),
    key(PlatformApi, "novita", "Novita AI", "NOVITA_API_KEY"),
    key(PlatformApi, "baseten", "Baseten", "BASETEN_API_KEY"),
    key(PlatformApi, "chutes", "Chutes", "CHUTES_API_KEY"),
    // Cloud and enterprise.
    key(
        Cloud,
        "cloudflare-ai-gateway",
        "Cloudflare AI Gateway",
        "CLOUDFLARE_AI_GATEWAY_API_KEY",
    ),
    key(
        Cloud,
        "cloudflare-workers-ai",
        "Cloudflare Workers AI",
        "CLOUDFLARE_API_TOKEN",
    ),
    key(
        Cloud,
        "vercel-ai-gateway",
        "Vercel AI Gateway",
        "AI_GATEWAY_API_KEY",
    ),
    Entry {
        supports_api_key: true,
        env_var: Some("GITLAB_TOKEN"),
        ..oauth(Cloud, "gitlab-duo", "GitLab Duo", "Sign in with GitLab Duo")
    },
    key(Cloud, "ollama-cloud", "Ollama Cloud", "OLLAMA_API_KEY"),
];

/// The provider `omp login` is run with: Codex's device-code sign-in is a provider of its own.
#[must_use]
pub fn omp_login_slug(provider: &str, device_code: bool) -> &str {
    if device_code && provider == "openai-codex" {
        "openai-codex-device"
    } else {
        provider
    }
}

/// The catalog entry of an Oh My Pi sign-in provider (case-insensitive).
#[must_use]
pub fn find_omp_auth_provider(id: &str) -> Option<&'static Entry> {
    let id = id.trim();
    OMP_AUTH_PROVIDERS
        .iter()
        .find(|entry| entry.id.eq_ignore_ascii_case(id))
}

/// Where a provider stands when several of an instance's sign-ins serve the same model: the
/// featured ones first, in the catalog's order, then every other provider.
#[must_use]
pub fn subscription_rank(provider: &str) -> usize {
    OMP_AUTH_PROVIDERS
        .iter()
        .position(|entry| entry.featured && entry.id == provider)
        .unwrap_or(OMP_AUTH_PROVIDERS.len())
}

/// The chat models of `listed` an Oh My Pi instance may route to (Liftgate's own left out), its
/// featured providers leading.
#[must_use]
pub fn routable_models(listed: Vec<PiRpcModelDescriptor>) -> Vec<PiRpcModelDescriptor> {
    routable_models_ranked(listed, subscription_rank)
}
