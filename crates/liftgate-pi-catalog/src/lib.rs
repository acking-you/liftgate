//! Pure catalog, model-selection rules, and embedded RPC tool-bridge extension for Pi (`pi`).
//!
//! Contains zero async runtime, HTTP, or filesystem dependencies.

use serde::{Deserialize, Serialize};

/// Provider ID Liftgate registers in `lg config pi` / `lg pi` — always excluded when Liftgate
/// itself drives `pi --mode rpc` as an upstream provider so requests never loop back.
pub const LIFTGATE_SELF_PI_PROVIDER_ID: &str = "agy";

/// Canonical Pi upstream provider ID for the Google AI Ultra subscription plan.
pub const GOOGLE_AI_ULTRA_PROVIDER_ID: &str = "google-ai-ultra";

/// Title sentinel used on `extension_ui_request` (`method: "input"`) to suspend a client tool
/// call inside `pi --mode rpc` and yield execution back to the caller harness over HTTP.
pub const PI_RPC_TOOL_CALL_UI_TITLE: &str = "__liftgate_tool_call__";

/// Self-contained ESM extension passed via `-e` to `pi --mode rpc`.
///
/// - Registers caller harness tools verbatim via `pi.registerTool(...)` (plain JSON Schema).
/// - Suspends each tool invocation over `ctx.ui.input("__liftgate_tool_call__", payload)` until
///   Liftgate replies with `extension_ui_response` carrying `{ output, is_error, images }`.
/// - Exposes `/lg_sync <json>` (`disposition: "handled"`) so warm pooled sessions update their
///   active tool definitions and `systemPrompt` override between HTTP turns without respawning.
pub const LIFTGATE_PI_RPC_BRIDGE_MJS: &str = r#"export default function liftgatePiRpcBridge(pi) {
  let systemOverride = process.env.LIFTGATE_PI_SYSTEM_PROMPT || "";

  const registerSpec = (spec) => {
    if (!spec || typeof spec.name !== "string" || !spec.name) return;
    const schema =
      spec.input_schema && typeof spec.input_schema === "object"
        ? spec.input_schema
        : { type: "object", properties: {} };
    pi.registerTool({
      name: spec.name,
      label: spec.name,
      description: typeof spec.description === "string" ? spec.description : "",
      parameters: schema,
      async execute(toolCallId, params, signal, _onUpdate, ctx) {
        if (signal?.aborted) {
          return {
            content: [{ type: "text", text: "Tool execution aborted" }],
            details: {},
            isError: true,
          };
        }
        const payload = JSON.stringify({
          callId: toolCallId,
          name: spec.name,
          arguments: params ?? {},
        });
        const rawReply = await ctx.ui.input("__liftgate_tool_call__", payload, { signal });
        if (rawReply === undefined) {
          return {
            content: [{ type: "text", text: "Tool execution cancelled" }],
            details: {},
            isError: true,
          };
        }
        let reply;
        try {
          reply = JSON.parse(rawReply);
        } catch {
          reply = { output: String(rawReply), is_error: false, images: [] };
        }
        const content = [];
        const hasImages = Array.isArray(reply.images) && reply.images.length > 0;
        if (typeof reply.output === "string" && (reply.output.length > 0 || !hasImages)) {
          content.push({ type: "text", text: reply.output });
        }
        if (hasImages) {
          for (const img of reply.images) {
            if (img && typeof img.data === "string" && typeof img.media_type === "string") {
              content.push({ type: "image", data: img.data, mimeType: img.media_type });
            }
          }
        }
        if (content.length === 0) {
          content.push({ type: "text", text: "" });
        }
        return {
          content,
          details: {},
          isError: Boolean(reply.is_error),
        };
      },
    });
  };

  const applyTools = (specs) => {
    if (!Array.isArray(specs)) return;
    for (const spec of specs) {
      registerSpec(spec);
    }
    if (typeof pi.setActiveTools === "function") {
      pi.setActiveTools(specs.map((s) => s?.name).filter((n) => typeof n === "string" && n.length > 0));
    }
  };

  if (process.env.LIFTGATE_PI_TOOLS_JSON) {
    try {
      applyTools(JSON.parse(process.env.LIFTGATE_PI_TOOLS_JSON));
    } catch {
      // Malformed initial env payload is replaced by /lg_sync before the first prompt.
    }
  }

  const expectedToken = process.env.LIFTGATE_PI_SYNC_TOKEN || "";

  pi.registerCommand("lg_sync", {
    description: "Synchronize Liftgate session system prompt and dynamic client tools",
    async handler(args) {
      if (!args || !args.trim()) return;
      const payload = JSON.parse(args);
      if (expectedToken && payload.token !== expectedToken) return;
      if (typeof payload.systemPrompt === "string") {
        systemOverride = payload.systemPrompt;
      } else if (payload.systemPrompt === null) {
        systemOverride = "";
      }
      if (Array.isArray(payload.tools)) {
        applyTools(payload.tools);
      }
    },
  });

  pi.on("before_agent_start", async () => {
    if (systemOverride && systemOverride.length > 0) {
      return { systemPrompt: systemOverride };
    }
    return undefined;
  });
}
"#;

/// Grouping of Pi upstream authentication providers in the Web UI and CLI.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PiAuthCategory {
    /// Subscription / account OAuth sign-in (Google AI Ultra, ChatGPT/Codex, Claude Pro/Max, Copilot, etc.).
    Subscription,
    /// Dedicated subscription Token Plans (Qwen Token Plan, Xiaomi MiMo Token Plan, Z.AI Coding Plan, OpenCode Go).
    TokenPlan,
    /// Hosted platform API keys and OAuth gateways (OpenRouter, Radius, DeepSeek, Gemini API, etc.).
    PlatformApi,
    /// Cloud / enterprise multi-field credentials (Vertex AI, Amazon Bedrock, Azure, Cloudflare).
    Cloud,
}

/// Interactive sign-in mode supported by `pi auth login <provider>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PiLoginMode {
    /// Default account OAuth sign-in (`pi auth login <provider> --no-browser` with Web UI link + callback/paste).
    OAuth,
    /// Headless / alternate OAuth method (`--no-browser` device code or copy-code flow when distinct).
    DeviceOrCopyCode,
    /// Stored API key or multi-field key setup (`pi auth login <provider> --api-key`).
    ApiKey,
}

/// Static descriptor for one upstream provider supported by `pi auth login`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PiAuthProviderEntry {
    pub id: &'static str,
    pub name: &'static str,
    pub category: PiAuthCategory,
    pub featured: bool,
    pub supports_oauth: bool,
    pub supports_headless_code: bool,
    pub supports_api_key: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub login_label: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env_var: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<&'static str>,
    pub sample_models: &'static [&'static str],
}

#[expect(
    clippy::too_many_arguments,
    reason = "const catalog table helper initializes all static fields inline"
)]
const fn entry(
    id: &'static str,
    name: &'static str,
    category: PiAuthCategory,
    featured: bool,
    supports_oauth: bool,
    supports_headless_code: bool,
    supports_api_key: bool,
    login_label: Option<&'static str>,
    env_var: Option<&'static str>,
    hint: Option<&'static str>,
    sample_models: &'static [&'static str],
) -> PiAuthProviderEntry {
    PiAuthProviderEntry {
        id,
        name,
        category,
        featured,
        supports_oauth,
        supports_headless_code,
        supports_api_key,
        login_label,
        env_var,
        hint,
        sample_models,
    }
}

/// Full built-in catalog of Pi 1.9+ authentication providers, ordered with featured subscriptions
/// (led by `google-ai-ultra`) first.
pub static PI_AUTH_PROVIDERS: &[PiAuthProviderEntry] = &[
    // 1. Featured Subscriptions & Account OAuth
    entry(
        GOOGLE_AI_ULTRA_PROVIDER_ID,
        "Google AI Ultra plan",
        PiAuthCategory::Subscription,
        true,
        true,
        false,
        false,
        Some("Sign in with Google (AI Ultra)"),
        None,
        Some(
            "Google OAuth PKCE + DPoP subscription access to Gemini 4 Carbon, Neon, Hydrogen and Gemini 3.5 Flash-Lite (renews every 7 days).",
        ),
        &[
            "gemini-4-carbon",
            "gemini-4-neon",
            "gemini-4-hydrogen",
            "gemini-3.5-flash-lite",
        ],
    ),
    entry(
        "openai-codex",
        "OpenAI Codex (ChatGPT Plus / Pro)",
        PiAuthCategory::Subscription,
        true,
        true,
        true,
        false,
        Some("Sign in with ChatGPT (Codex)"),
        None,
        Some(
            "Uses your ChatGPT Plus/Pro/Team/Enterprise plan's Codex allowance via browser OAuth or device code.",
        ),
        &[
            "gpt-6.2-astra",
            "gpt-6.2-sol",
            "gpt-6.1-terra",
            "gpt-6-luna",
        ],
    ),
    entry(
        "anthropic",
        "Anthropic (Claude Pro / Max or API Key)",
        PiAuthCategory::Subscription,
        true,
        true,
        true,
        true,
        Some("Sign in with Claude Pro / Max"),
        Some("ANTHROPIC_API_KEY"),
        Some(
            "Supports Claude Pro/Max browser OAuth, headless copy-code sign-in, or an Anthropic API key.",
        ),
        &["claude-opus-5-5", "claude-sonnet-5-5", "claude-haiku-5-5"],
    ),
    entry(
        "github-copilot",
        "GitHub Copilot",
        PiAuthCategory::Subscription,
        true,
        true,
        true,
        true,
        Some("Sign in with GitHub Device Code"),
        Some("COPILOT_GITHUB_TOKEN"),
        Some("Supports github.com and GitHub Enterprise Server via device code or Copilot token."),
        &["claude-sonnet-4.5", "gpt-5.4", "gemini-2.5-pro"],
    ),
    entry(
        "openai",
        "OpenAI (ChatGPT Subscription or API Key)",
        PiAuthCategory::Subscription,
        true,
        true,
        false,
        true,
        Some("Sign in with ChatGPT"),
        Some("OPENAI_API_KEY"),
        Some(
            "Connects OpenAI API models on ChatGPT Go/Plus/Pro/Business plans or with an OpenAI API key.",
        ),
        &["gpt-6.2-astra", "gpt-5.5", "gpt-5.4"],
    ),
    entry(
        "kimi-coding",
        "Kimi Code",
        PiAuthCategory::Subscription,
        true,
        true,
        true,
        true,
        Some("Sign in with Kimi Code"),
        Some("KIMI_API_KEY"),
        Some("Kimi Code membership device-code sign-in or Kimi For Coding API key."),
        &["kimi-for-coding"],
    ),
    entry(
        "xai",
        "xAI (SuperGrok / X Premium or API Key)",
        PiAuthCategory::Subscription,
        true,
        true,
        true,
        true,
        Some("Sign in with SuperGrok or X Premium"),
        Some("XAI_API_KEY"),
        Some("Device-code sign-in on x.ai for SuperGrok / X Premium plans, or an xAI API key."),
        &["grok-4"],
    ),
    entry(
        "meta",
        "Meta Muse",
        PiAuthCategory::Subscription,
        false,
        true,
        true,
        true,
        Some("Sign in with Meta"),
        Some("META_API_KEY"),
        Some("Meta Muse subscription device-code sign-in on meta.com or Meta Model API key."),
        &["llama-4-maverick"],
    ),
    // 2. Token Plans
    entry(
        "zai",
        "Z.AI GLM Coding Plan (Global)",
        PiAuthCategory::TokenPlan,
        false,
        false,
        false,
        true,
        None,
        Some("ZAI_API_KEY"),
        Some("Z.AI GLM Coding Plan key (global endpoint)."),
        &["glm-5"],
    ),
    entry(
        "zai-coding-cn",
        "Z.AI GLM Coding Plan (China)",
        PiAuthCategory::TokenPlan,
        false,
        false,
        false,
        true,
        None,
        Some("ZAI_CODING_CN_API_KEY"),
        Some("Z.AI GLM Coding Plan key (China endpoint)."),
        &["glm-5"],
    ),
    entry(
        "qwen-token-plan",
        "Qwen Token Plan Team",
        PiAuthCategory::TokenPlan,
        false,
        false,
        false,
        true,
        None,
        Some("QWEN_TOKEN_PLAN_TEAM_API_KEY"),
        Some("QwenCloud Team Token Plan key (sk-sp-...)."),
        &["qwen3-coder-plus"],
    ),
    entry(
        "qwen-token-plan-cn",
        "Qwen Token Plan Team (China)",
        PiAuthCategory::TokenPlan,
        false,
        false,
        false,
        true,
        None,
        Some("QWEN_TOKEN_PLAN_TEAM_CN_API_KEY"),
        Some("Alibaba Cloud Model Studio Team Token Plan key."),
        &["qwen3-coder-plus"],
    ),
    entry(
        "qwen-token-plan-individual",
        "Qwen Token Plan Individual",
        PiAuthCategory::TokenPlan,
        false,
        false,
        false,
        true,
        None,
        Some("QWEN_TOKEN_PLAN_INDIVIDUAL_API_KEY"),
        Some("QwenCloud Personal Token Plan key (sk-sp-...)."),
        &["qwen3-coder-plus"],
    ),
    entry(
        "qwen-token-plan-individual-cn",
        "Qwen Token Plan Individual (China)",
        PiAuthCategory::TokenPlan,
        false,
        false,
        false,
        true,
        None,
        Some("QWEN_TOKEN_PLAN_INDIVIDUAL_CN_API_KEY"),
        Some("Alibaba Cloud Model Studio Personal Token Plan key."),
        &["qwen3-coder-plus"],
    ),
    entry(
        "xiaomi-token-plan-ams",
        "Xiaomi MiMo Token Plan (Europe AMS)",
        PiAuthCategory::TokenPlan,
        false,
        false,
        false,
        true,
        None,
        Some("XIAOMI_TOKEN_PLAN_AMS_API_KEY"),
        Some("Xiaomi MiMo Token Plan key (tp-... / ttp-...) for Europe."),
        &["mimo-7b-rl"],
    ),
    entry(
        "xiaomi-token-plan-sgp",
        "Xiaomi MiMo Token Plan (Singapore SGP)",
        PiAuthCategory::TokenPlan,
        false,
        false,
        false,
        true,
        None,
        Some("XIAOMI_TOKEN_PLAN_SGP_API_KEY"),
        Some("Xiaomi MiMo Token Plan key (tp-... / ttp-...) for Singapore."),
        &["mimo-7b-rl"],
    ),
    entry(
        "xiaomi-token-plan-cn",
        "Xiaomi MiMo Token Plan (China CN)",
        PiAuthCategory::TokenPlan,
        false,
        false,
        false,
        true,
        None,
        Some("XIAOMI_TOKEN_PLAN_CN_API_KEY"),
        Some("Xiaomi MiMo Token Plan key (tp-... / ttp-...) for China."),
        &["mimo-7b-rl"],
    ),
    entry(
        "opencode-go",
        "OpenCode Go",
        PiAuthCategory::TokenPlan,
        false,
        false,
        false,
        true,
        None,
        Some("OPENCODE_API_KEY"),
        Some("OpenCode Go subscription key from opencode.ai."),
        &[],
    ),
    // 3. Platform APIs & OAuth Gateways
    entry(
        "openrouter",
        "OpenRouter",
        PiAuthCategory::PlatformApi,
        true,
        true,
        false,
        true,
        Some("Sign in with OpenRouter OAuth"),
        Some("OPENROUTER_API_KEY"),
        Some("One-click OpenRouter PKCE OAuth key exchange or direct OpenRouter API key."),
        &[],
    ),
    entry(
        "radius",
        "Radius Gateway",
        PiAuthCategory::PlatformApi,
        false,
        true,
        true,
        true,
        Some("Sign in with Radius"),
        Some("RADIUS_API_KEY"),
        Some("Earendil Radius organization gateway via browser OAuth, device code, or API key."),
        &[],
    ),
    entry(
        "google",
        "Google Gemini API",
        PiAuthCategory::PlatformApi,
        false,
        false,
        false,
        true,
        None,
        Some("GEMINI_API_KEY"),
        Some("Pay-per-use Google AI Studio / Gemini API key."),
        &["gemini-4-carbon", "gemini-3.5-flash-lite"],
    ),
    entry(
        "deepseek",
        "DeepSeek",
        PiAuthCategory::PlatformApi,
        false,
        false,
        false,
        true,
        None,
        Some("DEEPSEEK_API_KEY"),
        None,
        &["deepseek-chat", "deepseek-reasoner"],
    ),
    entry(
        "minimax",
        "MiniMax (Global)",
        PiAuthCategory::PlatformApi,
        false,
        false,
        false,
        true,
        None,
        Some("MINIMAX_API_KEY"),
        None,
        &[],
    ),
    entry(
        "minimax-cn",
        "MiniMax (China)",
        PiAuthCategory::PlatformApi,
        false,
        false,
        false,
        true,
        None,
        Some("MINIMAX_CN_API_KEY"),
        None,
        &[],
    ),
    entry(
        "moonshotai",
        "Moonshot AI (Global)",
        PiAuthCategory::PlatformApi,
        false,
        false,
        false,
        true,
        None,
        Some("MOONSHOT_API_KEY"),
        None,
        &[],
    ),
    entry(
        "moonshotai-cn",
        "Moonshot AI (China)",
        PiAuthCategory::PlatformApi,
        false,
        false,
        false,
        true,
        None,
        Some("MOONSHOT_API_KEY"),
        None,
        &[],
    ),
    entry(
        "mistral",
        "Mistral",
        PiAuthCategory::PlatformApi,
        false,
        false,
        false,
        true,
        None,
        Some("MISTRAL_API_KEY"),
        None,
        &[],
    ),
    entry(
        "groq",
        "Groq",
        PiAuthCategory::PlatformApi,
        false,
        false,
        false,
        true,
        None,
        Some("GROQ_API_KEY"),
        None,
        &[],
    ),
    entry(
        "cerebras",
        "Cerebras",
        PiAuthCategory::PlatformApi,
        false,
        false,
        false,
        true,
        None,
        Some("CEREBRAS_API_KEY"),
        None,
        &[],
    ),
    entry(
        "fireworks",
        "Fireworks AI",
        PiAuthCategory::PlatformApi,
        false,
        false,
        false,
        true,
        None,
        Some("FIREWORKS_API_KEY"),
        None,
        &[],
    ),
    entry(
        "together",
        "Together AI",
        PiAuthCategory::PlatformApi,
        false,
        false,
        false,
        true,
        None,
        Some("TOGETHER_API_KEY"),
        None,
        &[],
    ),
    entry(
        "baseten",
        "Baseten",
        PiAuthCategory::PlatformApi,
        false,
        false,
        false,
        true,
        None,
        Some("BASETEN_API_KEY"),
        None,
        &[],
    ),
    entry(
        "nvidia",
        "NVIDIA NIM",
        PiAuthCategory::PlatformApi,
        false,
        false,
        false,
        true,
        None,
        Some("NVIDIA_API_KEY"),
        None,
        &[],
    ),
    entry(
        "huggingface",
        "Hugging Face",
        PiAuthCategory::PlatformApi,
        false,
        false,
        false,
        true,
        None,
        Some("HF_TOKEN"),
        None,
        &[],
    ),
    entry(
        "opencode",
        "OpenCode Zen",
        PiAuthCategory::PlatformApi,
        false,
        false,
        false,
        true,
        None,
        Some("OPENCODE_API_KEY"),
        None,
        &[],
    ),
    entry(
        "vercel-ai-gateway",
        "Vercel AI Gateway",
        PiAuthCategory::PlatformApi,
        false,
        false,
        false,
        true,
        None,
        Some("AI_GATEWAY_API_KEY"),
        None,
        &[],
    ),
    entry(
        "xiaomi",
        "Xiaomi MiMo API",
        PiAuthCategory::PlatformApi,
        false,
        false,
        false,
        true,
        None,
        Some("XIAOMI_API_KEY"),
        None,
        &[],
    ),
    entry(
        "typesafe",
        "TypeSafe",
        PiAuthCategory::PlatformApi,
        false,
        false,
        false,
        true,
        None,
        Some("TYPESAFE_API_KEY"),
        None,
        &[],
    ),
    entry(
        "ant-ling",
        "Ant Ling",
        PiAuthCategory::PlatformApi,
        false,
        false,
        false,
        true,
        None,
        Some("ANT_LING_API_KEY"),
        None,
        &[],
    ),
    // 4. Cloud & Multi-Field Providers
    entry(
        "amazon-bedrock",
        "Amazon Bedrock",
        PiAuthCategory::Cloud,
        false,
        false,
        false,
        true,
        None,
        Some("AWS_BEARER_TOKEN_BEDROCK"),
        Some("Interactive bearer token, AWS profile name, or ambient AWS credential chain."),
        &[],
    ),
    entry(
        "google-vertex",
        "Google Vertex AI",
        PiAuthCategory::Cloud,
        false,
        false,
        false,
        true,
        None,
        Some("GOOGLE_CLOUD_API_KEY"),
        Some("Google Cloud API key or Application Default Credentials (project + location)."),
        &[],
    ),
    entry(
        "azure",
        "Azure OpenAI / Foundry",
        PiAuthCategory::Cloud,
        false,
        false,
        false,
        true,
        None,
        Some("AZURE_OPENAI_API_KEY"),
        Some("Azure OpenAI API key with resource name or Foundry base URL."),
        &[],
    ),
    entry(
        "cloudflare-ai-gateway",
        "Cloudflare AI Gateway",
        PiAuthCategory::Cloud,
        false,
        false,
        false,
        true,
        None,
        Some("CLOUDFLARE_API_KEY"),
        Some("Prompts for Cloudflare API key, Account ID, and AI Gateway ID."),
        &[],
    ),
    entry(
        "cloudflare-workers-ai",
        "Cloudflare Workers AI",
        PiAuthCategory::Cloud,
        false,
        false,
        false,
        true,
        None,
        Some("CLOUDFLARE_API_KEY"),
        Some("Prompts for Cloudflare API key and Account ID."),
        &[],
    ),
];

/// Looks up a known Pi upstream auth provider by ID (case-insensitive).
#[must_use]
pub fn find_pi_auth_provider(id: &str) -> Option<&'static PiAuthProviderEntry> {
    let clean = id.trim();
    PI_AUTH_PROVIDERS
        .iter()
        .find(|entry| entry.id.eq_ignore_ascii_case(clean))
}

/// Validates a Pi upstream provider identifier before passing it as a positional CLI argument to
/// `pi auth login <provider>` (rejects leading `-` flags, whitespace, and path separators).
#[must_use]
pub fn is_valid_pi_provider_slug(raw: &str) -> bool {
    let Some((first, rest)) = raw.as_bytes().split_first() else {
        return false;
    };
    raw.len() <= 64
        && (first.is_ascii_lowercase() || first.is_ascii_digit())
        && rest
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'_')
        && !raw.eq_ignore_ascii_case(LIFTGATE_SELF_PI_PROVIDER_ID)
}

/// One model entry returned by `pi --mode rpc` `get_available_models`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PiRpcModelDescriptor {
    pub id: String,
    pub name: String,
    pub provider: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub reasoning: bool,
    #[serde(default)]
    pub input: Vec<String>,
    #[serde(default)]
    pub context_window: u64,
    #[serde(default)]
    pub max_tokens: u64,
}

impl PiRpcModelDescriptor {
    /// Returns `true` when this entry is Liftgate's own `agy` harness extension and must be skipped
    /// to prevent recursive forwarding loops.
    #[must_use]
    pub fn is_liftgate_loopback(&self) -> bool {
        self.provider
            .trim()
            .eq_ignore_ascii_case(LIFTGATE_SELF_PI_PROVIDER_ID)
    }

    #[must_use]
    pub fn supports_images(&self) -> bool {
        self.input.iter().any(|k| k.eq_ignore_ascii_case("image"))
    }

    /// Canonical qualified `<provider>/<id>` identifier understood unambiguously by Pi.
    #[must_use]
    pub fn qualified_id(&self) -> String {
        format!("{}/{}", self.provider, self.id)
    }
}

fn provider_priority(provider: &str) -> u8 {
    match provider {
        GOOGLE_AI_ULTRA_PROVIDER_ID => 0,
        "openai-codex" => 1,
        "anthropic" => 2,
        "github-copilot" => 3,
        "openai" => 4,
        "kimi-coding" => 5,
        "xai" => 6,
        "meta" => 7,
        _ => 10,
    }
}

fn strip_effort_suffix(raw: &str) -> &str {
    for suffix in [
        "-minimal", "-low", "-medium", "-high", "-xhigh", "-max", ":minimal", ":low", ":medium",
        ":high", ":xhigh", ":max",
    ] {
        if let Some(stem) = raw.strip_suffix(suffix)
            && !stem.is_empty()
        {
            return stem;
        }
    }
    raw
}

/// Resolves a requested model string (`"google-ai-ultra/gemini-4-carbon"`, `"google-ai-ultra:gemini-4-carbon"`,
/// `"gemini-4-carbon"`, or `"gemini-4-carbon-high"`) against `available` Pi RPC models.
///
/// Always excludes `agy` loopback models. When `requested` names no exact model (for example a
/// foreign harness default), falls back to the highest-priority authenticated model.
#[must_use]
pub fn select_pi_rpc_model<'a>(
    requested: &str,
    available: &'a [PiRpcModelDescriptor],
) -> Option<&'a PiRpcModelDescriptor> {
    let candidates: Vec<&PiRpcModelDescriptor> = available
        .iter()
        .filter(|m| !m.is_liftgate_loopback())
        .collect();
    if candidates.is_empty() {
        return None;
    }

    let trimmed = requested.trim();
    // 1. Explicit `<provider>/<id>` or `<provider>:<id>` match (only when `<provider>` matches a known provider in `candidates`).
    for sep in ['/', ':'] {
        if let Some((prov, rest)) = trimmed.split_once(sep)
            && candidates
                .iter()
                .any(|m| m.provider.eq_ignore_ascii_case(prov))
        {
            if let Some(exact) = candidates
                .iter()
                .copied()
                .find(|m| m.provider.eq_ignore_ascii_case(prov) && m.id.eq_ignore_ascii_case(rest))
            {
                return Some(exact);
            }
            let stripped = strip_effort_suffix(rest);
            if let Some(by_stem) = candidates.iter().copied().find(|m| {
                m.provider.eq_ignore_ascii_case(prov) && m.id.eq_ignore_ascii_case(stripped)
            }) {
                return Some(by_stem);
            }
        }
    }

    // 2. Exact bare `id` match across authenticated providers, preferring subscription providers.
    let mut bare_matches: Vec<&PiRpcModelDescriptor> = candidates
        .iter()
        .copied()
        .filter(|m| m.id.eq_ignore_ascii_case(trimmed))
        .collect();
    if !bare_matches.is_empty() {
        bare_matches.sort_by_key(|m| provider_priority(&m.provider));
        return bare_matches.first().copied();
    }

    // 3. Effort-stripped bare `id` match (`gemini-4-carbon-high` -> `gemini-4-carbon`).
    let stripped = strip_effort_suffix(trimmed);
    if stripped != trimmed {
        let mut stem_matches: Vec<&PiRpcModelDescriptor> = candidates
            .iter()
            .copied()
            .filter(|m| m.id.eq_ignore_ascii_case(stripped))
            .collect();
        if !stem_matches.is_empty() {
            stem_matches.sort_by_key(|m| provider_priority(&m.provider));
            return stem_matches.first().copied();
        }
    }

    // 4. Fallback to best primary model among authenticated providers.
    let (primary, _) = recommend_default_and_fast_models(available)?;
    Some(primary)
}

/// Picks `(default_primary_model, default_fast_model)` from a newly authenticated `pi` instance's
/// live catalog so instances signed into non-Google providers (`openai-codex`, `anthropic`,
/// `github-copilot`, `kimi-coding`, etc.) work out of the box without manual model editing.
#[must_use]
pub fn recommend_default_and_fast_models(
    available: &[PiRpcModelDescriptor],
) -> Option<(&PiRpcModelDescriptor, &PiRpcModelDescriptor)> {
    let mut candidates: Vec<&PiRpcModelDescriptor> = available
        .iter()
        .filter(|m| !m.is_liftgate_loopback())
        .collect();
    if candidates.is_empty() {
        return None;
    }
    candidates.sort_by(|a, b| {
        provider_priority(&a.provider)
            .cmp(&provider_priority(&b.provider))
            .then_with(|| a.provider.cmp(&b.provider))
            .then_with(|| a.id.cmp(&b.id))
    });

    let preferred_primary = [
        "gemini-4-carbon",
        "gpt-6.2-astra",
        "claude-opus-5-5",
        "claude-sonnet-5-5",
        "gpt-5.4",
        "claude-sonnet-4.5",
        "kimi-for-coding",
        "grok-4",
    ];
    let primary = preferred_primary
        .iter()
        .find_map(|wanted| {
            candidates
                .iter()
                .copied()
                .find(|m| m.id.eq_ignore_ascii_case(wanted))
        })
        .or_else(|| candidates.first().copied())?;

    let preferred_fast = [
        "gemini-3.5-flash-lite",
        "gemini-4-hydrogen",
        "gpt-6-luna",
        "claude-haiku-5-5",
        "claude-haiku-4-5",
        "gpt-5.4-mini",
    ];
    let fast = preferred_fast
        .iter()
        .find_map(|wanted| {
            candidates
                .iter()
                .copied()
                .find(|m| m.id.eq_ignore_ascii_case(wanted))
        })
        .unwrap_or(primary);

    Some((primary, fast))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(provider: &str, id: &str) -> PiRpcModelDescriptor {
        PiRpcModelDescriptor {
            id: id.to_owned(),
            name: id.to_owned(),
            provider: provider.to_owned(),
            base_url: String::new(),
            reasoning: true,
            input: vec!["text".to_owned(), "image".to_owned()],
            context_window: 200_000,
            max_tokens: 64_000,
        }
    }

    #[test]
    fn google_ai_ultra_leads_the_catalog_and_slugs_reject_flags_and_self_loop() {
        assert_eq!(PI_AUTH_PROVIDERS[0].id, GOOGLE_AI_ULTRA_PROVIDER_ID);
        assert!(PI_AUTH_PROVIDERS[0].featured && PI_AUTH_PROVIDERS[0].supports_oauth);
        assert!(find_pi_auth_provider("google-ai-ultra").is_some());
        assert!(is_valid_pi_provider_slug("google-ai-ultra"));
        assert!(is_valid_pi_provider_slug("openai-codex"));
        assert!(!is_valid_pi_provider_slug("agy"));
        assert!(!is_valid_pi_provider_slug("--no-browser"));
        assert!(!is_valid_pi_provider_slug("../etc"));
        assert!(!is_valid_pi_provider_slug(""));
    }

    #[test]
    fn model_selection_skips_agy_loopback_and_prefers_google_ai_ultra_on_bare_ids() {
        let models = vec![
            model("agy", "gemini-4-carbon"),
            model("google", "gemini-4-carbon"),
            model("google-ai-ultra", "gemini-4-carbon"),
            model("google-ai-ultra", "gemini-3.5-flash-lite"),
            model("openai-codex", "gpt-6.2-astra"),
        ];

        let bare = select_pi_rpc_model("gemini-4-carbon", &models).unwrap();
        assert_eq!(bare.provider, "google-ai-ultra");

        let explicit_google = select_pi_rpc_model("google/gemini-4-carbon", &models).unwrap();
        assert_eq!(explicit_google.provider, "google");

        let with_effort = select_pi_rpc_model("gemini-4-carbon-high", &models).unwrap();
        assert_eq!(with_effort.provider, "google-ai-ultra");
        assert_eq!(with_effort.id, "gemini-4-carbon");

        // Loopback-only catalog yields None so Liftgate never calls itself.
        let only_loopback = vec![model("agy", "gemini-4-carbon")];
        assert!(select_pi_rpc_model("gemini-4-carbon", &only_loopback).is_none());
    }
}
