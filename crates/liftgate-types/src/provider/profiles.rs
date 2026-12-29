use std::borrow::Cow;

use super::*;

/// A fixed native login reference. Only the canonical ID can be a path component.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct LocalAccountId(String);

impl TryFrom<String> for LocalAccountId {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.len() != 32
            || value.bytes().all(|b| b == b'0')
            || !value
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err("invalid local account ID");
        }
        Ok(Self(value))
    }
}

impl LocalAccountId {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Persisted configuration for a single upstream provider instance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderProfileConfig {
    pub id: ProviderId,
    pub driver: ProviderDriverKind,
    #[serde(default)]
    pub display_name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_dir: Option<PathBuf>,
    /// Set only by an explicit link or fork. Always relative to this gateway's
    /// state root, independent of the current client selections.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_account: Option<LocalAccountId>,
    /// Signs in with the CLI's own default state, as the driver's built-in instance does,
    /// instead of an isolated per-instance directory. Forks of such an instance set it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cli_default_state: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub command_args: Vec<String>,
    /// Native REPL in the upstream Claude Code session. Independent of client tool rewrites.
    /// Persist both choices for Claude. Only older profiles and other drivers omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_mode: Option<bool>,
    #[serde(default)]
    pub auth: ApiKeySource,
    /// A saved proxy from `proxies.json`. These three fields store one [`ProxyChoice`]: read
    /// and set them through [`Self::proxy_choice`] and [`Self::set_proxy_choice`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_id: Option<ProxyId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<ProxyUrl>,
    #[serde(default)]
    pub force_direct_proxy: bool,
    pub default_model: ModelId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast_model: Option<ModelId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_model: Option<ModelId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub optimization: Option<OptimizationPolicy>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_models: Vec<ProviderModelEntry>,
    /// Native field presets for custom models in the Codex picker. The
    /// first entry is the default. An empty list disables the selector.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub codex_efforts: BTreeMap<String, Vec<crate::canonical::ReasoningEffort>>,
    /// When the instance first passed a sign-in or connection test (Unix ms). Automatic pools
    /// (the default route graph) take in a built-in instance only once it has: a key that merely
    /// sits in the environment, or a CLI nobody signed in to, is not a choice to use it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_ms: Option<u64>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// The outbound proxy an instance uses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProxyChoice {
    /// The gateway's default proxy, or none when no default is set.
    Default,
    /// No proxy, even when a default is set.
    Direct,
    /// A saved proxy from `proxies.json`.
    Saved(ProxyId),
    /// A proxy URL of its own.
    Url(ProxyUrl),
}

impl ProviderProfileConfig {
    /// Constructs the default profile for a built-in driver and provider ID.
    #[must_use]
    pub fn builtin(id: ProviderId, driver: ProviderDriverKind) -> Self {
        let default_model = ModelId::try_new(driver.default_primary_model())
            .unwrap_or_else(|_| ModelId::fallback_primary());
        let fast_model = ModelId::try_new(driver.default_fast_model()).ok();
        let title_model = ModelId::try_new(driver.default_title_model()).ok();
        let auth = match driver.default_api_key_env() {
            Some(var) => ApiKeySource::Env {
                var: var.to_owned(),
            },
            None => ApiKeySource::None,
        };
        Self {
            id,
            driver,
            display_name: driver.display_name().to_owned(),
            enabled: true,
            endpoint: driver.default_endpoint().map(str::to_owned),
            command: None,
            data_dir: None,
            local_account: None,
            cli_default_state: false,
            command_args: Vec::new(),
            code_mode: (driver == ProviderDriverKind::ClaudeCode).then_some(false),
            auth,
            proxy_id: None,
            proxy: None,
            force_direct_proxy: false,
            default_model,
            fast_model,
            title_model,
            optimization: None,
            custom_models: Vec::new(),
            codex_efforts: BTreeMap::new(),
            verified_ms: None,
            extra: BTreeMap::new(),
        }
    }

    /// Only a configured Claude Code instance can opt in to its native REPL.
    #[must_use]
    pub fn native_code_mode(&self) -> bool {
        self.driver == ProviderDriverKind::ClaudeCode && self.code_mode == Some(true)
    }

    /// How the instance reaches its upstream. A direct override wins over a saved proxy, which
    /// wins over a URL of its own.
    #[must_use]
    pub fn proxy_choice(&self) -> ProxyChoice {
        if self.force_direct_proxy {
            ProxyChoice::Direct
        } else if let Some(id) = &self.proxy_id {
            ProxyChoice::Saved(id.clone())
        } else if let Some(url) = &self.proxy {
            ProxyChoice::Url(url.clone())
        } else {
            ProxyChoice::Default
        }
    }

    pub fn set_proxy_choice(&mut self, choice: ProxyChoice) {
        let (proxy_id, proxy, direct) = match choice {
            ProxyChoice::Default => (None, None, false),
            ProxyChoice::Direct => (None, None, true),
            ProxyChoice::Saved(id) => (Some(id), None, false),
            ProxyChoice::Url(url) => (None, Some(url), false),
        };
        self.proxy_id = proxy_id;
        self.proxy = proxy;
        self.force_direct_proxy = direct;
    }

    #[must_use]
    pub fn is_builtin_default(&self) -> bool {
        self.id.as_str() == self.driver.default_instance_id_prefix()
    }

    /// A choice strong enough to send real requests through an automatic pool.
    #[must_use]
    pub fn chosen_for_routing(&self, active: Option<&ProviderId>) -> bool {
        Some(&self.id) == active
            || !self.is_builtin_default()
            || matches!(self.auth, ApiKeySource::Stored)
            || self.verified_ms.is_some()
    }

    /// An edited launch or model catalog also warrants discovery. Legacy files
    /// contain every built-in, often with old labels and model defaults. Neither
    /// those fields nor a key in the default environment variable imply consent.
    #[must_use]
    pub fn has_discovery_settings(&self) -> bool {
        self.command.is_some()
            || !self.command_args.is_empty()
            || self.explicit_data_dir().is_some()
            || self.cli_default_state
            || self.local_account.is_some()
            || self.proxy_id.is_some()
            || self.proxy.is_some()
            || self.force_direct_proxy
            || !self.custom_models.is_empty()
            || !self.codex_efforts.is_empty()
            || self
                .endpoint
                .as_deref()
                .is_some_and(|url| Some(url) != self.driver.default_endpoint())
            || matches!(&self.auth, ApiKeySource::Env { var } if Some(var.as_str()) != self.driver.default_api_key_env())
    }

    #[must_use]
    pub fn uses_default_isolated_dir(&self) -> bool {
        self.driver.uses_isolated_state_dir()
            && (!self.is_builtin_default() || self.driver == ProviderDriverKind::ClaudeCode)
            && !self.cli_default_state
            && self.local_account.is_none()
    }

    #[must_use]
    pub fn explicit_data_dir(&self) -> Option<&Path> {
        self.data_dir
            .as_deref()
            .filter(|p| !p.as_os_str().is_empty())
    }

    #[must_use]
    pub fn capabilities(&self) -> ProviderCapabilities {
        let mut caps = ProviderCapabilities::for_driver(self.driver);
        if let Some(ep) = self.effective_endpoint() {
            let trimmed = ep.trim().trim_end_matches('/');
            match self.driver {
                ProviderDriverKind::OpenAiResponses => {
                    let builtin_loopback_mock =
                        self.id.as_str() == ProviderId::OPENAI && is_loopback_endpoint(trimmed);
                    if !is_official_openai_endpoint(trimmed) && !builtin_loopback_mock {
                        // Custom `/v1/responses` Base URLs rarely support server-side state,
                        // proprietary freeform `type: "custom"` tools, or hosted `web_search_preview`;
                        // default to pure stateless JSON `function` tools unless explicitly enabled.
                        caps.supports_custom_freeform_tools = false;
                        caps.supports_native_web_search = false;
                    }
                }
                ProviderDriverKind::AnthropicMessages => {
                    let builtin_loopback_mock =
                        self.id.as_str() == ProviderId::ANTHROPIC && is_loopback_endpoint(trimmed);
                    if !is_official_anthropic_endpoint(trimmed) && !builtin_loopback_mock {
                        caps.supports_native_web_search = false;
                    }
                }
                ProviderDriverKind::GoogleGemini => {
                    let builtin_loopback_mock =
                        self.id.as_str() == ProviderId::GEMINI && is_loopback_endpoint(trimmed);
                    if !is_official_google_gemini_endpoint(trimmed) && !builtin_loopback_mock {
                        caps.supports_native_web_search = false;
                    }
                }
                ProviderDriverKind::GrokBot => {
                    let builtin_loopback_mock =
                        self.id.as_str() == ProviderId::GROK_BOT && is_loopback_endpoint(trimmed);
                    if !is_official_grok_bot_endpoint(trimmed) && !builtin_loopback_mock {
                        caps.supports_native_web_search = false;
                    }
                }
                ProviderDriverKind::CodexAppServer => {
                    if self.codex_base_url().is_some() {
                        caps.supports_native_web_search = false;
                    }
                }
                ProviderDriverKind::GeminiApp
                | ProviderDriverKind::AgyAcp
                | ProviderDriverKind::GrokAcp
                | ProviderDriverKind::ClaudeCode
                | ProviderDriverKind::CodeBuddyAcp
                | ProviderDriverKind::PiRpc
                | ProviderDriverKind::OmpRpc => {}
            }
        }
        if let Some(v) = self
            .extra
            .get("supports_custom_freeform_tools")
            .and_then(serde_json::Value::as_bool)
        {
            caps.supports_custom_freeform_tools = v;
        }
        if let Some(v) = self
            .extra
            .get("supports_native_web_search")
            .and_then(serde_json::Value::as_bool)
        {
            caps.supports_native_web_search = v;
        }
        caps
    }

    // Claude Code's official login determines which models to advertise.
    // A saved default or custom description must not grant access on another plan.
    fn claude_code_menu(&self, mut menu: Vec<ProviderModelEntry>) -> Vec<ProviderModelEntry> {
        let current = menu.iter().any(|m| m.id == "claude-opus-5-6");
        for entry in &mut menu {
            if let Some(custom) = self
                .custom_models
                .iter()
                .find(|m| m.id.eq_ignore_ascii_case(&entry.id))
            {
                let id = entry.id.clone();
                entry.clone_from(custom);
                entry.id = id;
            }
        }
        let requested = self.default_model.as_str();
        let preferred = claude_model_alias(requested, current).unwrap_or(requested);
        let position = menu
            .iter()
            .position(|m| m.id.eq_ignore_ascii_case(preferred))
            .or_else(|| {
                // Retain the default family when upgrading the CLI or returning to an older one.
                let family = match preferred {
                    "claude-opus-5-6" | "claude-opus-5-5" => "claude-opus-",
                    "claude-sonnet-5-6" | "claude-sonnet-5-5" => "claude-sonnet-",
                    _ => return None,
                };
                menu.iter().position(|m| m.id.starts_with(family))
            });
        if let Some(pos) = position {
            menu[..=pos].rotate_right(1);
        }
        menu
    }

    /// Returns the merged model catalog (custom entries override built-in entries of the same ID).
    #[must_use]
    pub fn effective_models(&self) -> Vec<ProviderModelEntry> {
        if self.driver == ProviderDriverKind::ClaudeCode {
            return self.claude_code_menu(builtin_models_for_driver(self.driver));
        }
        let mut out = self.custom_models.clone();
        for builtin in builtin_models_for_driver(self.driver) {
            if !out.iter().any(|m| m.id.eq_ignore_ascii_case(&builtin.id)) {
                out.push(builtin);
            }
        }
        if let Some(pos) = out
            .iter()
            .position(|m| m.id.eq_ignore_ascii_case(self.default_model.as_str()))
        {
            if pos > 0 {
                let default_entry = out.remove(pos);
                out.insert(0, default_entry);
            }
        } else {
            let (win, compact) =
                context_limits_for_driver(self.default_model.as_str(), self.driver);
            out.insert(
                0,
                ProviderModelEntry {
                    id: self.default_model.as_str().to_owned(),
                    display_name: self.default_model.as_str().to_owned(),
                    context_window_tokens: win,
                    auto_compact_token_limit: compact,
                    max_output_tokens: 65_536,
                    supports_reasoning: true,
                    native_efforts: None,
                    supports_vision: true,
                    harness_context_window_tokens: None,
                    harness_auto_compact_token_limit: None,
                },
            );
        }
        out
    }

    /// Merges a live model list with the profile: custom entries, then the default model, then
    /// discovered models (curated metadata wins for known ids; unknown ids get driver limits).
    /// Curated entries the endpoint does not list are dropped. Without a discovered list this is
    /// [`Self::effective_models`].
    #[must_use]
    pub fn merged_models(
        &self,
        discovered: Option<&[ProviderModelEntry]>,
    ) -> Vec<ProviderModelEntry> {
        // A key-backed App Server cannot reuse a subscription catalog cached
        // before the profile's authentication source changed.
        if self.driver == ProviderDriverKind::CodexAppServer && self.auth != ApiKeySource::None {
            return self.effective_models();
        }
        if matches!(
            self.driver,
            ProviderDriverKind::PiRpc | ProviderDriverKind::OmpRpc
        ) && discovered.is_some_and(<[ProviderModelEntry]>::is_empty)
        {
            // The CLI confirmed that no signed-in upstream can be selected.
            return Vec::new();
        }
        let Some(live) = discovered.filter(|d| !d.is_empty()) else {
            return self.effective_models();
        };
        if self.driver == ProviderDriverKind::ClaudeCode {
            return self.claude_code_menu(live.to_vec());
        }
        // ACP announces the actual context window of the selected plan, not
        // necessarily the largest one the model could theoretically serve.
        let acp = matches!(
            self.driver,
            ProviderDriverKind::GrokAcp | ProviderDriverKind::CodeBuddyAcp
        );
        let curated = builtin_models_for_driver(self.driver);
        let same = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
        let mut out: Vec<ProviderModelEntry> = self.custom_models.clone();
        let push = |entry: ProviderModelEntry, out: &mut Vec<ProviderModelEntry>| {
            if !out.iter().any(|m| same(&m.id, &entry.id)) {
                out.push(entry);
            }
        };
        let default_id = self.default_model.as_str();
        if let Some(entry) = live.iter().find(|m| same(&m.id, default_id)) {
            // CodeBuddy's live `codebuddy-default` carries the selected CLI model's actual window.
            let meta = (!acp)
                .then(|| curated.iter().find(|c| same(&c.id, default_id)).cloned())
                .flatten();
            push(meta.unwrap_or_else(|| entry.clone()), &mut out);
        } else if !matches!(
            self.driver,
            ProviderDriverKind::GrokAcp | ProviderDriverKind::PiRpc | ProviderDriverKind::OmpRpc
        ) && !out.iter().any(|m| same(&m.id, default_id))
        {
            // Some endpoints omit a configured deployment from their list.
            // Grok Build and Pi explicitly select from a closed list instead.
            let (win, compact) = context_limits_for_driver(default_id, self.driver);
            out.insert(
                0,
                ProviderModelEntry {
                    id: default_id.to_owned(),
                    display_name: default_id.to_owned(),
                    context_window_tokens: win,
                    auto_compact_token_limit: compact,
                    max_output_tokens: default_max_output_tokens(),
                    supports_reasoning: true,
                    native_efforts: None,
                    supports_vision: true,
                    harness_context_window_tokens: None,
                    harness_auto_compact_token_limit: None,
                },
            );
        }
        for known in &curated {
            if let Some(entry) = live.iter().find(|m| same(&m.id, &known.id)) {
                push(if acp { entry.clone() } else { known.clone() }, &mut out);
            }
        }
        let mut rest: Vec<&ProviderModelEntry> = live.iter().collect();
        rest.sort_by(|a, b| a.id.cmp(&b.id));
        for entry in rest {
            push(entry.clone(), &mut out);
        }
        // Retain curated context limits and user names, but project live
        // reasoning capabilities even for models known at compile time.
        if live.iter().any(|m| m.native_efforts.is_some()) {
            for model in &mut out {
                if model.native_efforts.is_none()
                    && let Some(listed) = live.iter().find(|m| same(&m.id, &model.id))
                {
                    model.native_efforts.clone_from(&listed.native_efforts);
                    if listed.native_efforts.is_some() {
                        model.supports_reasoning = listed.supports_reasoning;
                    }
                }
            }
        }
        if let Some(pos) = out.iter().position(|m| same(&m.id, default_id))
            && pos > 0
        {
            let entry = out.remove(pos);
            out.insert(0, entry);
        }
        out
    }

    #[must_use]
    pub fn effective_endpoint(&self) -> Option<&str> {
        self.endpoint
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| self.driver.default_endpoint())
    }

    /// Whether the driver can use the address. Codex speaks OpenAI's protocol, which the other
    /// vendors do not offer at theirs.
    #[must_use]
    pub fn endpoint_fits(&self) -> bool {
        let endpoint = self.effective_endpoint();
        if self.driver == ProviderDriverKind::CodexAppServer {
            return !endpoint.is_some_and(|ep| {
                is_official_anthropic_endpoint(ep)
                    || is_official_google_gemini_endpoint(ep)
                    || is_official_grok_bot_endpoint(ep)
            });
        }
        self.driver.takes_endpoint() || endpoint == self.driver.default_endpoint()
    }

    /// Drops an address that has no effect: one that the driver cannot use, or OpenAI's own for
    /// Codex.
    pub fn drop_idle_endpoint(&mut self) {
        let is_codex = self.driver == ProviderDriverKind::CodexAppServer;
        if !self.endpoint_fits() || (is_codex && self.codex_base_url().is_none()) {
            self.endpoint = self.driver.default_endpoint().map(str::to_owned);
        }
    }

    /// Where a Codex instance finds its model, if not at OpenAI. OpenAI has one address for keys
    /// and one for ChatGPT accounts, and Codex knows which to use. Any other server needs a key of
    /// its own, because the sign-in of a ChatGPT account is for OpenAI alone.
    #[must_use]
    pub fn codex_base_url(&self) -> Option<Cow<'_, str>> {
        let endpoint = self.effective_endpoint()?;
        let custom = self.driver == ProviderDriverKind::CodexAppServer
            && !is_official_openai_endpoint(endpoint);
        custom.then(|| openai_base_url(endpoint))
    }

    /// Whether this instance keeps the key that it had as `old`, before an edit. A key is for one
    /// server. It does not follow to another vendor, nor to or from the server of a Codex instance.
    #[must_use]
    pub fn keeps_key_of(&self, old: &Self) -> bool {
        const CODEX: ProviderDriverKind = ProviderDriverKind::CodexAppServer;
        fn server(p: &ProviderProfileConfig) -> &str {
            p.effective_endpoint()
                .filter(|_| p.driver != CODEX || p.codex_base_url().is_some())
                .map_or(p.driver.as_str(), |ep| ep.trim_end_matches('/'))
        }
        (self.driver == old.driver && self.driver != CODEX) || server(self) == server(old)
    }
}

/// `true` when a Grok Bot turn runs as native chat (no caller tools or bridge rules, Grok Bot's
/// own tools only): the model is [`crate::model::GROK_BOT_CHAT_MODEL_ID`] or the instance sets
/// `extra.native_chat`.
#[must_use]
pub fn is_grok_bot_native_chat_mode(profile: &ProviderProfileConfig, resolved_model: &str) -> bool {
    crate::model::is_grok_bot_chat_model(resolved_model)
        || profile
            .extra
            .get("native_chat")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
}

/// Returns built-in provider profiles shipped out-of-the-box.
#[must_use]
pub fn builtin_provider_profiles() -> Vec<ProviderProfileConfig> {
    vec![
        ProviderProfileConfig::builtin(ProviderId::agy(), ProviderDriverKind::AgyAcp),
        ProviderProfileConfig::builtin(ProviderId::openai(), ProviderDriverKind::OpenAiResponses),
        ProviderProfileConfig::builtin(
            ProviderId::anthropic(),
            ProviderDriverKind::AnthropicMessages,
        ),
        ProviderProfileConfig::builtin(ProviderId::gemini(), ProviderDriverKind::GoogleGemini),
        ProviderProfileConfig::builtin(
            ProviderId::codex_app_server(),
            ProviderDriverKind::CodexAppServer,
        ),
        ProviderProfileConfig::builtin(ProviderId::grok_acp(), ProviderDriverKind::GrokAcp),
        ProviderProfileConfig::builtin(ProviderId::claude_code(), ProviderDriverKind::ClaudeCode),
        ProviderProfileConfig::builtin(ProviderId::codebuddy(), ProviderDriverKind::CodeBuddyAcp),
        ProviderProfileConfig::builtin(ProviderId::grok_bot(), ProviderDriverKind::GrokBot),
        ProviderProfileConfig::builtin(ProviderId::gemini_app(), ProviderDriverKind::GeminiApp),
        ProviderProfileConfig::builtin(ProviderId::pi(), ProviderDriverKind::PiRpc),
        ProviderProfileConfig::builtin(ProviderId::omp(), ProviderDriverKind::OmpRpc),
    ]
}

/// Top-level multi-provider configuration persisted in `~/.liftgate/providers.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderRegistryConfig {
    /// Keep an absent selection absent across unrelated saves. Routing has
    /// always fallen back to agy, which alone is no reason to launch it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_provider: Option<ProviderId>,
    #[serde(default)]
    pub optimization: OptimizationPolicy,
    #[serde(default)]
    pub providers: Vec<ProviderProfileConfig>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl Default for ProviderRegistryConfig {
    fn default() -> Self {
        Self {
            active_provider: None,
            optimization: OptimizationPolicy::optimized(),
            providers: builtin_provider_profiles(),
            extra: BTreeMap::new(),
        }
    }
}

impl ProviderRegistryConfig {
    /// Ensures all built-in providers are present while preserving user customizations and order.
    pub fn normalized(mut self) -> Self {
        for builtin in builtin_provider_profiles() {
            if !self.providers.iter().any(|p| p.id == builtin.id) {
                self.providers.push(builtin);
            }
        }
        for profile in &mut self.providers {
            // The preview omitted true. Keep that behavior for already activated
            // instances only. Freeze the value before a later verification can change it.
            if profile.driver == ProviderDriverKind::ClaudeCode {
                profile
                    .code_mode
                    .get_or_insert(profile.verified_ms.is_some());
            }
            // Before 0.3.1 the built-in `grok-acp` profile required `XAI_API_KEY`, which hid the
            // `grok` CLI's own login. The child still inherits an exported `XAI_API_KEY`, so
            // switching that exact old default to CLI login changes nothing but readiness.
            if profile.driver == ProviderDriverKind::GrokAcp
                && matches!(&profile.auth, ApiKeySource::Env { var } if var == "XAI_API_KEY")
            {
                profile.auth = ApiKeySource::None;
            }
            // Before 0.3.61 an instance made from another kept the address of that one's vendor.
            // Its own key must not go there now that addresses count.
            profile.drop_idle_endpoint();
            if profile.driver == ProviderDriverKind::GrokAcp {
                let replace_fast = profile.fast_model.as_ref().is_some_and(|m| {
                    m.as_str().starts_with("grok-4-1-fast") || m.as_str() == "grok-3-mini"
                });
                if replace_fast && let Ok(fast) = ModelId::try_new("grok-4.7-build-fast") {
                    profile.fast_model = Some(fast);
                }
                let replace_title = profile.title_model.as_ref().is_some_and(|m| {
                    m.as_str().starts_with("grok-4-1-fast") || m.as_str() == "grok-3-mini"
                });
                if replace_title && let Ok(tm) = ModelId::try_new("grok-4.7-build-fast") {
                    profile.title_model = Some(tm);
                }
            }
        }
        if self
            .active_provider
            .as_ref()
            .is_some_and(|id| self.get(id).is_none())
        {
            self.active_provider = None;
        }
        self
    }

    #[must_use]
    pub fn get(&self, id: &ProviderId) -> Option<&ProviderProfileConfig> {
        self.providers.iter().find(|p| &p.id == id)
    }

    pub fn get_mut(&mut self, id: &ProviderId) -> Option<&mut ProviderProfileConfig> {
        self.providers.iter_mut().find(|p| &p.id == id)
    }

    #[must_use]
    pub fn effective_active(&self) -> &ProviderId {
        static FALLBACK: std::sync::LazyLock<ProviderId> =
            std::sync::LazyLock::new(ProviderId::agy);
        self.active_provider.as_ref().unwrap_or(&FALLBACK)
    }

    #[must_use]
    pub fn active(&self) -> Option<&ProviderProfileConfig> {
        self.get(self.effective_active())
    }

    pub fn upsert(&mut self, mut profile: ProviderProfileConfig) {
        if profile.driver == ProviderDriverKind::ClaudeCode {
            profile.code_mode.get_or_insert(false);
        }
        if let Some(existing) = self.get_mut(&profile.id) {
            *existing = profile;
        } else {
            self.providers.push(profile);
        }
    }
}
