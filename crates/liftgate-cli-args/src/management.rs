use super::*;

/// Native clients share sign-in machinery with providers, not routing state.
#[derive(Debug, Subcommand)]
pub enum AccountCommand {
    /// Show official sign-in status, saved logins and each client’s next launch.
    #[command(visible_alias = "ls")]
    List,
    /// Sign in using the official client, without creating an API provider.
    Add {
        /// codex, codex-app, agy, agy-app, grok, codebuddy, pi or omp.
        client: String,
        /// A short label such as work or personal.
        name: String,
        /// Use a device code when supported.
        #[arg(long)]
        no_browser: bool,
        /// Upstream to authorize for Pi / Oh My Pi, or a CodeBuddy site.
        #[arg(long)]
        upstream: Option<String>,
    },
    /// Select a saved login or @local for the official profile. CLI and App select independently.
    #[command(visible_alias = "switch")]
    Use { client: String, name: String },
    /// Forget a login in all local selectors. Keep its files and any API instances.
    #[command(visible_alias = "remove")]
    Forget { client: String, name: String },
    /// Explicitly create a local API provider sharing this login.
    Link {
        client: String,
        name: String,
        provider_id: String,
    },
}

#[derive(Debug, Args)]
pub struct NativeArgs {
    /// codex, codex-app, agy, agy-app, grok, codebuddy, pi or omp.
    pub client: String,
    /// Use a saved login or @local for one launch without changing the selection.
    #[arg(long)]
    pub account: Option<String>,
    /// Wait for a launched desktop app to exit.
    #[arg(long)]
    pub wait: bool,
    /// Arguments for the native client, after `--`.
    #[arg(last = true)]
    pub args: Vec<String>,
}

#[derive(Clone, Debug, Default, Args)]
pub struct ProxyArgs {
    /// The default proxy: a saved proxy's ID, a URL (`http://127.0.0.1:7890`,
    /// `socks5://127.0.0.1:1080`) or port (`7890`) saved as a new one, `system` (the OS/env proxy),
    /// `off` / `clear` / `none` (no default), or `status` (show without saving).
    pub target: Option<String>,

    /// Leave no default proxy, so instances that follow it connect directly.
    #[arg(long, visible_aliases = ["clear", "unset", "disable"])]
    pub off: bool,

    /// Save the current system or shell proxy and make it the default.
    #[arg(long)]
    pub from_system: bool,

    /// Probe connectivity to the official Antigravity release endpoint using the effective proxy.
    #[arg(long)]
    pub test: bool,

    /// Do not automatically restart a running managed background gateway after updating proxy settings.
    #[arg(long)]
    pub no_restart: bool,

    /// Emit structured JSON output.
    #[arg(long)]
    pub json: bool,
}

#[derive(Clone, Debug, Default, Args)]
pub struct AgyArgs {
    /// Optional explicit path to `agy` executable.
    #[arg(long, global = true, env = "AGY_BIN")]
    pub agy_bin: Option<PathBuf>,

    /// Emit structured JSON output.
    #[arg(long, global = true)]
    pub json: bool,

    #[command(subcommand)]
    pub action: Option<AgyCommand>,
}

#[derive(Clone, Debug, Subcommand)]
pub enum AgyCommand {
    /// Inspect `agy` presence, version, latest release, login status, forced proxy & auto-update policy.
    #[command(visible_aliases = ["st", "info", "check"])]
    Status(AgyStatusArgs),

    /// Download, SHA-512 verify, and install the official Antigravity CLI (`agy`) for this platform.
    #[command(visible_aliases = ["get", "download"])]
    Install(AgyInstallArgs),

    /// Check (`-c`) or update the installed `agy` CLI to the latest official release.
    #[command(visible_aliases = ["upgrade", "up", "upg"])]
    Update(AgyUpdateArgs),

    /// Sign in to Antigravity interactively (`agy acp --login`) with Liftgate's proxy configuration applied.
    #[command(visible_aliases = ["auth", "signin"])]
    Login(AgyLoginArgs),

    /// View or toggle background idle auto-updating of `agy` CLI (`on` by default, `off` to disable).
    #[command(name = "auto-update", visible_aliases = ["autoupdate", "auto"])]
    AutoUpdate(AgyAutoUpdateArgs),

    /// View, set, or clear the forced outbound proxy injected into `agy` (`none` by default).
    #[command(visible_alias = "px")]
    Proxy(ProxyArgs),

    /// List account models directly via `agy models` with Liftgate's proxy configuration applied.
    #[command(visible_aliases = ["m", "ls"])]
    Models,

    /// Forward `mcp` subcommands (`list`, `add`, `remove`, `enable`, `disable`) to `agy` with proxy applied.
    Mcp(AgyForwardArgs),

    /// Forward `plugin` subcommands (`list`, `install`, `uninstall`, `enable`, `disable`) to `agy` with proxy applied.
    #[command(visible_alias = "plugins")]
    Plugin(AgyForwardArgs),

    /// Show Antigravity CLI release notes via `agy changelog` with proxy applied.
    Changelog,

    /// Run `agy` interactively or pass arbitrary flags/prompts with Liftgate's proxy configuration applied.
    #[command(visible_alias = "exec")]
    Run(AgyForwardArgs),

    /// Forward any other subcommand directly to `agy` with Liftgate's proxy configuration applied.
    #[command(external_subcommand)]
    External(Vec<OsString>),
}

#[derive(Clone, Debug, Default, Args)]
pub struct AgyStatusArgs {
    /// Skip querying the remote Antigravity manifest for the latest available version.
    #[arg(long)]
    pub offline: bool,

    /// Skip probing `agy models` when the local gateway is offline.
    #[arg(long)]
    pub no_auth_check: bool,
}

#[derive(Clone, Debug, Default, Args)]
pub struct AgyInstallArgs {
    /// Only check the latest official `agy` release for this platform without installing.
    #[arg(short = 'c', long)]
    pub check: bool,

    /// Reinstall/overwrite even if `agy` is already on the latest version.
    #[arg(short = 'f', long)]
    pub force: bool,

    /// Custom installation directory (defaults to `%LOCALAPPDATA%\agy\bin` on Windows, `~/.local/bin` on Unix).
    #[arg(short = 'd', long)]
    pub dir: Option<PathBuf>,

    /// One-off proxy override for downloading the `agy` manifest and binary.
    #[arg(long)]
    pub proxy: Option<String>,

    /// Skip running `agy install --skip-aliases` shell PATH setup after placing the binary.
    #[arg(long)]
    pub skip_path: bool,

    /// Internal/mirror manifest base URL override for self-hosted mirrors and integration tests.
    #[arg(long, hide = true, env = "LIFTGATE_AGY_MANIFEST_BASE_URL")]
    pub manifest_base_url: Option<String>,
}

#[derive(Clone, Debug, Default, Args)]
pub struct AgyUpdateArgs {
    /// Only check whether a newer official `agy` build is available without updating.
    #[arg(short = 'c', long)]
    pub check: bool,

    /// Re-download and reinstall even if `agy` is already on the latest version.
    #[arg(short = 'f', long)]
    pub force: bool,

    /// One-off proxy override for checking and downloading the update.
    #[arg(long)]
    pub proxy: Option<String>,

    /// Do not automatically restart a running managed background gateway after updating `agy`.
    #[arg(long)]
    pub no_restart: bool,

    /// Internal/mirror manifest base URL override for self-hosted mirrors and integration tests.
    #[arg(long, hide = true, env = "LIFTGATE_AGY_MANIFEST_BASE_URL")]
    pub manifest_base_url: Option<String>,
}

#[derive(Clone, Debug, Default, Args)]
pub struct AgyLoginArgs {
    /// Automatically download and install `agy` first if it is missing on this machine.
    #[arg(long)]
    pub install: bool,

    /// One-off proxy override injected into `agy acp --login`.
    #[arg(long)]
    pub proxy: Option<String>,

    /// Do not restart a running managed background gateway after signing in.
    #[arg(long)]
    pub no_restart: bool,

    /// Target a specific `agy-acp` provider instance on your own sign-in (defaults to `agy`). An
    /// instance with a sign-in of its own signs in with `lg provider login <id>`.
    #[arg(short = 'P', long, value_name = "PROVIDER_ID")]
    pub provider: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum AutoUpdateToggle {
    /// Print current background idle auto-update setting and live daemon status.
    #[default]
    #[value(aliases = ["st", "show"])]
    Status,
    /// Enable background idle auto-updating of `agy` CLI (default).
    #[value(aliases = ["true", "1", "enable", "enabled"])]
    On,
    /// Disable background idle auto-updating of `agy` CLI.
    #[value(aliases = ["false", "0", "disable", "disabled"])]
    Off,
}

#[derive(Clone, Debug, Default, Args)]
pub struct AgyAutoUpdateArgs {
    /// Desired state (`on`, `off`, or `status`). Omit to inspect current status.
    #[arg(value_enum, default_value_t = AutoUpdateToggle::Status)]
    pub mode: AutoUpdateToggle,

    /// Do not automatically restart a running managed background gateway after changing the setting.
    #[arg(long)]
    pub no_restart: bool,
}

#[derive(Clone, Debug, Default, Args)]
pub struct AgyForwardArgs {
    /// Arguments forwarded verbatim to `agy`.
    #[arg(
        trailing_var_arg = true,
        allow_hyphen_values = true,
        value_name = "AGY_ARGS"
    )]
    pub args: Vec<OsString>,
}

#[derive(Clone, Debug, Args)]
pub struct AliasArgs {
    /// Short executable name to install (without `.exe`).
    #[arg(short = 'n', long, default_value = "lg")]
    pub name: String,

    /// Destination directory on PATH (defaults to the directory containing the current binary).
    #[arg(long)]
    pub dir: Option<PathBuf>,

    /// Replace an existing executable at the destination path.
    #[arg(short = 'f', long)]
    pub force: bool,

    /// Remove the installed alias binary.
    #[arg(long, visible_alias = "remove")]
    pub uninstall: bool,
}

#[derive(Clone, Debug, Args)]
pub struct UpgradeArgs {
    /// Only check whether a newer release is available without downloading or modifying binaries.
    #[arg(short = 'c', long)]
    pub check: bool,

    /// Target a specific release version/tag (e.g. `v0.1.0` or `0.1.0`) instead of `latest`.
    #[arg(long, visible_alias = "tag")]
    pub version: Option<String>,

    /// Re-download and reinstall even if already on (or ahead of) the target release.
    #[arg(short = 'f', long)]
    pub force: bool,

    /// Override platform target triple (defaults to this binary's compile-time target).
    #[arg(long)]
    pub target: Option<String>,

    /// GitHub `owner/repo` slug hosting official releases.
    #[arg(
        long,
        env = "LIFTGATE_UPDATE_REPO",
        default_value = "acking-you/liftgate"
    )]
    pub repo: String,

    /// Optional HTTP/HTTPS/SOCKS5 proxy URL for GitHub API and asset downloads.
    #[arg(long)]
    pub proxy: Option<String>,

    /// Do not automatically restart a running managed background gateway daemon after upgrading.
    #[arg(long)]
    pub no_restart: bool,

    /// Output structured JSON for scripting and automation.
    #[arg(long)]
    pub json: bool,

    /// Internal/mirror base URL override (used for self-hosted mirrors and integration tests).
    #[arg(long, hide = true, env = "LIFTGATE_UPDATE_BASE_URL")]
    pub base_url: Option<String>,
}

#[derive(Clone, Debug, Default, Args)]
pub struct AutoUpdateArgs {
    #[command(subcommand)]
    pub action: Option<AutoUpdateCommand>,

    /// Emit structured JSON status when run non-interactively.
    #[arg(long)]
    pub json: bool,
}

#[derive(Clone, Debug, Subcommand)]
pub enum AutoUpdateCommand {
    /// Open the dedicated interactive Auto-Update Manager TUI.
    #[command(visible_aliases = ["ui", "manage"])]
    Tui,

    /// Inspect auto-update toggles, check interval, installed versions, and update history.
    #[command(visible_alias = "st")]
    Status(AutoUpdateStatusArgs),

    /// Enable idle auto-update for one or more targets (`lg`, `agy`, `codex`, `claude`, `opencode`, `omp`, or `--all`).
    #[command(visible_alias = "on")]
    Enable(AutoUpdateTargetsArgs),

    /// Disable idle auto-update for one or more targets (`lg`, `agy`, `codex`, `claude`, `opencode`, `omp`, or `--all`).
    #[command(visible_alias = "off")]
    Disable(AutoUpdateTargetsArgs),

    /// Configure the periodic idle check interval in minutes (`5..=1440`, `30` by default).
    Interval(AutoUpdateIntervalArgs),

    /// Reset all auto-update switches to defaults (`lg` & `agy` enabled; harnesses disabled).
    Reset(AutoUpdateStatusArgs),

    /// Check (or check & install) updates right now for specified or enabled targets.
    #[command(visible_aliases = ["now", "check-now"])]
    Run(AutoUpdateRunArgs),
}

#[derive(Clone, Copy, Debug, Default, Args)]
pub struct AutoUpdateStatusArgs {
    /// Emit structured JSON output.
    #[arg(long)]
    pub json: bool,
}

#[derive(Clone, Debug, Default, Args)]
pub struct AutoUpdateTargetsArgs {
    /// Target names (`lg`, `agy`, `codex`, `claude`, `opencode`, `omp`, or `all`).
    pub targets: Vec<String>,

    /// Apply to all 6 managed targets (`lg`, `agy`, `codex`, `claude`, `opencode`, `omp`).
    #[arg(long)]
    pub all: bool,

    /// Emit structured JSON output.
    #[arg(long)]
    pub json: bool,
}

#[derive(Clone, Copy, Debug, Args)]
pub struct AutoUpdateIntervalArgs {
    /// Periodic idle check interval in minutes (`5..=1440`).
    pub minutes: u64,

    /// Emit structured JSON output.
    #[arg(long)]
    pub json: bool,
}

#[derive(Clone, Debug, Default, Args)]
pub struct AutoUpdateRunArgs {
    /// Optional target names (`lg`, `agy`, `codex`, `claude`, `opencode`, `omp`). Defaults to all enabled targets.
    pub targets: Vec<String>,

    /// Check/update every supported target regardless of its saved toggle.
    #[arg(long)]
    pub all: bool,

    /// Only check versions without installing updates where supported.
    #[arg(short = 'c', long)]
    pub check: bool,

    /// Emit structured JSON output.
    #[arg(long)]
    pub json: bool,
}

impl Default for UpgradeArgs {
    fn default() -> Self {
        let repo = std::env::var("LIFTGATE_UPDATE_REPO")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "acking-you/liftgate".to_owned());
        let base_url = std::env::var("LIFTGATE_UPDATE_BASE_URL")
            .ok()
            .filter(|s| !s.trim().is_empty());
        Self {
            check: false,
            version: None,
            force: false,
            target: None,
            repo,
            proxy: None,
            no_restart: false,
            json: false,
            base_url,
        }
    }
}

#[derive(Clone, Debug, Args)]
#[command(after_help = "Examples:
  lg provider                          List providers, readiness and the active default
  lg provider login openai             Store an API key (hidden prompt) and test it
  lg provider use anthropic            Make it the preferred instance (the default graph's)
  lg provider add my-vllm --driver openai --endpoint http://127.0.0.1:8000/v1 -m qwen3-coder --clear-auth
  lg provider fork agy agy-fast        Same account under another name, e.g. for another default model
  lg cx -P openai                      Run one Codex session on a provider (no global change)
  lg cc -P anthropic@passthrough       ...and forward the harness context verbatim")]
pub struct ProviderArgs {
    #[command(subcommand)]
    pub action: Option<ProviderCommand>,

    /// Emit machine-readable JSON (applies to every subcommand).
    #[arg(long, global = true)]
    pub json: bool,
}

#[derive(Clone, Debug, Subcommand)]
pub enum ProviderCommand {
    /// List providers with readiness, default model, credentials and the active default.
    #[command(visible_alias = "ls")]
    List,

    /// Show one provider in detail: capabilities, models, credentials and how to route to it.
    #[command(visible_alias = "info")]
    Show(ProviderIdArg),

    /// Register a custom provider or reconfigure a built-in one. A new instance signs in on its
    /// own: a new CLI login, or a key of its own.
    #[command(visible_alias = "set")]
    Add(Box<ProviderAddArgs>),

    /// Copy an instance under a new ID that signs in to the same account: the same CLI login,
    /// environment variable or stored key.
    Fork(ProviderForkArgs),

    /// Sign in with the provider's CLI or store an API key and test the instance.
    #[command(visible_alias = "key")]
    Login(ProviderLoginArgs),

    /// Forget the API key stored for a provider.
    Logout(ProviderIdArg),

    /// Make an instance the preferred one: the default graph hands it models no instance serves,
    /// and launchers take their default model from it.
    #[command(visible_alias = "select")]
    Use(ProviderIdArg),

    /// Allow requests to a provider again.
    Enable(ProviderIdArg),

    /// Reject requests to a provider (the active provider cannot be disabled).
    Disable(ProviderIdArg),

    /// Check connectivity: HTTP `/models` reachability, credentials, or stdio binary presence.
    Test(ProviderTestArgs),

    /// List a provider's models and context windows.
    Models(ProviderOptionalIdArg),

    /// View or change how much the gateway rewrites harness context (`optimized` / `passthrough`).
    #[command(visible_alias = "optimization")]
    Opt(ProviderOptArgs),

    /// Remove a custom provider, or reset a built-in one to defaults, and forget its stored key.
    #[command(visible_aliases = ["rm", "delete"])]
    Remove(ProviderRemoveArgs),
}

#[derive(Clone, Debug, Args)]
pub struct ProviderRemoveArgs {
    /// Provider id (`agy`, `openai`, `anthropic`, `gemini`, `codex-app-server`, `grok-acp`, or a custom id).
    pub id: String,

    /// Also delete the instance's own sign-in directory, `~/.liftgate/providers/<id>/`, unless
    /// another instance signs in with it.
    #[arg(long)]
    pub purge: bool,
}

#[derive(Clone, Debug, Args)]
pub struct ProviderIdArg {
    /// Provider id (`agy`, `openai`, `anthropic`, `gemini`, `codex-app-server`, `grok-acp`, or a custom id).
    pub id: String,
}

#[derive(Clone, Debug, Args)]
pub struct ProviderOptionalIdArg {
    /// Provider id (defaults to the active provider).
    pub id: Option<String>,
}

#[derive(Clone, Debug, Args)]
pub struct ProviderAddArgs {
    /// Provider id slug (built-in `openai`, `anthropic`, `gemini`, `codex-app-server`, `grok-acp`, or a custom id; omit with `--driver` or `--from` to auto-generate).
    pub id: Option<String>,

    /// Wire driver for custom ids: `openai` (Responses), `anthropic` (Messages), `gemini`, `codex-app-server`, `grok-acp`, `claude-code`, or `agy-acp`.
    #[arg(long)]
    pub driver: Option<String>,

    /// Start from another instance's settings; the new instance still signs in on its own (its own
    /// login directory or key). `lg provider fork` shares a sign-in instead.
    #[arg(long, value_name = "PROVIDER_ID")]
    pub from: Option<String>,

    /// Friendly display name.
    #[arg(long)]
    pub name: Option<String>,

    /// Base URL of an HTTP provider or of `codex-app-server` (e.g. an OpenAI-compatible server); empty clears it.
    #[arg(long)]
    pub endpoint: Option<String>,

    /// Native Claude Code REPL for this instance (default false). Independent of provider opt.
    #[arg(long, value_name = "BOOL")]
    pub code_mode: Option<bool>,

    /// Default model for sessions on this provider.
    #[arg(short = 'm', long)]
    pub default_model: Option<String>,

    /// Fast model for auxiliary requests (titles, classifiers, web search); empty clears it.
    #[arg(long)]
    pub fast_model: Option<String>,

    /// Session title model; empty clears it.
    #[arg(long)]
    pub title_model: Option<String>,

    /// Read the API key from this environment variable at request time (e.g. `OPENAI_API_KEY`).
    #[arg(long, conflicts_with_all = ["api_key_stdin", "clear_auth"])]
    pub api_key_env: Option<String>,

    /// Read the API key from standard input and store it in the owner-only (`0600`) vault (never argv).
    #[arg(long, conflicts_with_all = ["api_key_env", "clear_auth"])]
    pub api_key_stdin: bool,

    /// Send requests without an API key and forget any stored key.
    #[arg(long, conflicts_with_all = ["api_key_env", "api_key_stdin"])]
    pub clear_auth: bool,

    /// Outbound proxy for this provider: a saved proxy's ID, a URL (`http://…`, `socks5://…`) or
    /// port (`7890`) of its own, `direct`, or `inherit` (the default proxy).
    #[arg(long)]
    pub proxy: Option<String>,

    /// Executable for stdio providers (`agy`, `codex`, `grok`).
    #[arg(long)]
    pub bin: Option<PathBuf>,

    /// Custom isolated state directory override for stateful CLI instances (`agy-acp`, `codex-app-server`, `grok-acp`).
    #[arg(long, value_name = "DIR")]
    pub data_dir: Option<PathBuf>,

    /// Optimization preset for this provider (`optimized`, `passthrough`, or `inherit` the global one).
    #[arg(long)]
    pub opt: Option<String>,

    /// Also make this provider the default for new sessions.
    #[arg(long = "use", visible_alias = "activate")]
    pub make_active: bool,
}

#[derive(Clone, Debug, Args)]
pub struct ProviderForkArgs {
    /// Instance to copy.
    pub source: String,

    /// The fork's ID (default: `<source>-fork`, then `<source>-fork-2`, and so on).
    pub id: Option<String>,

    /// Friendly display name.
    #[arg(long)]
    pub name: Option<String>,

    /// Also make the fork the default for new sessions.
    #[arg(long = "use", visible_alias = "activate")]
    pub make_active: bool,
}

#[derive(Clone, Debug, Args)]
pub struct ProviderLoginArgs {
    /// Provider id to store a key or run CLI sign-in for.
    pub id: String,

    /// Sign in a new instance of this driver (`agy-acp`, `codex-app-server`, `grok-acp`, `openai`, …); it is created only once the sign-in succeeds.
    #[arg(long, value_name = "DRIVER")]
    pub driver: Option<String>,

    /// Bind the key to an environment variable instead of storing it (e.g. `OPENAI_API_KEY`).
    #[arg(long, value_name = "VAR")]
    pub env: Option<String>,

    /// Run the CLI's own sign-in (interactive Claude Code, `agy acp --login`, `codex login`, `grok login`, `codebuddy --acp` `authenticate`, `pi auth login`, or `omp login`) instead of storing an API key.
    #[arg(long)]
    pub cli: bool,

    /// For a Pi or Oh My Pi instance, the provider it signs in to (`pi auth login <provider>`, `omp login <provider>`: `google-ai-ultra`, `openai-codex`, `anthropic`, `github-copilot`, `deepseek`, …; default `google-ai-ultra`).
    #[arg(long, visible_alias = "omp-provider", value_name = "PROVIDER")]
    pub pi_provider: Option<String>,

    /// For a Pi or Oh My Pi instance, save an API key at the CLI's own prompt (`pi auth login <provider> --api-key`).
    #[arg(long)]
    pub pi_api_key: bool,

    /// For a CodeBuddy instance, the site it signs in to: `internal` (`cn`, the default), `external` (`intl`), `iOA` or `selfhosted`.
    #[arg(long, value_name = "SITE")]
    pub codebuddy_site: Option<String>,

    /// Sign in without a browser on this computer: a device code (`codex login --device-auth`, `grok login --device-auth`) or Pi's `--no-browser` flow.
    #[arg(long)]
    pub no_browser: bool,

    /// Skip the test after signing in (a failing test disables the instance).
    #[arg(long)]
    pub no_test: bool,
}

#[derive(Clone, Debug, Args)]
pub struct ProviderTestArgs {
    /// Provider id to test (defaults to the active provider).
    #[arg(conflicts_with = "all")]
    pub id: Option<String>,

    /// Test every enabled provider.
    #[arg(long)]
    pub all: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum SpillTruncationArg {
    /// Follow the provider's per-turn limits (`agy` only; off on stateless HTTP APIs).
    #[value(alias = "default")]
    Auto,
    /// Always spill oversized tool output (`true`).
    #[value(name = "true", aliases = ["on", "always"])]
    Always,
    /// Never spill oversized tool output (`false`).
    #[value(name = "false", aliases = ["off", "never"])]
    Never,
}

impl SpillTruncationArg {
    #[must_use]
    pub const fn into_policy_option(self) -> Option<bool> {
        match self {
            Self::Auto => None,
            Self::Always => Some(true),
            Self::Never => Some(false),
        }
    }
}

#[derive(Clone, Debug, Args)]
pub struct ProviderOptArgs {
    /// Preset to apply (`optimized` or `passthrough`); omit to show the current policy.
    pub mode: Option<String>,

    /// Distill harness system prompts into compact contracts.
    #[arg(long, value_name = "BOOL")]
    pub prompt_distillation: Option<bool>,
    /// Fold large tool catalogs behind 0-RTT search and namespace hubs.
    #[arg(long, value_name = "BOOL")]
    pub tool_virtualization: Option<bool>,
    /// Heal Code Mode scripts and steer orchestration.
    #[arg(long, value_name = "BOOL")]
    pub code_mode: Option<bool>,
    /// Strip billing headers and terminal noise from prompts and tool output.
    #[arg(long, value_name = "BOOL")]
    pub strip_billing: Option<bool>,
    /// Spill oversized tool output (`auto`, `true`, `false`; omit to keep the current setting).
    #[arg(long, value_enum, value_name = "MODE")]
    pub spill: Option<SpillTruncationArg>,
    /// Forward only the 10 most recent images (and other media) of a conversation.
    #[arg(long, value_name = "BOOL")]
    pub media_retention: Option<bool>,
}

#[derive(Clone, Debug, Args)]
pub struct CompletionsArgs {
    /// Target shell (`bash`, `zsh`, `fish`, `powershell`, `elvish`).
    #[arg(value_enum)]
    pub shell: Shell,

    /// Binary name to bind completions to (defaults to invoked command name, e.g. `lg` or `liftgate`).
    #[arg(long)]
    pub bin: Option<String>,
}

/// Preferred dock placement for the Liftgate floating sidebar HUD.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum SidebarDockEdge {
    /// Top-center bar on macOS; bottom-right collapsible bar on Windows and Linux.
    #[default]
    Auto,
    /// Top-center floating bar that expands downward.
    #[value(aliases = ["top-center", "notch"])]
    Top,
    /// Bottom-right collapsible bar that expands upward.
    #[value(name = "bottom-right", aliases = ["bottom", "corner", "right"])]
    BottomRight,
}

impl SidebarDockEdge {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Top => "top",
            Self::BottomRight => "bottom-right",
        }
    }
}

/// Preferred UI language for the Liftgate floating sidebar HUD.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum SidebarLang {
    /// Follow the operating system's preferred language (Chinese on `zh*` locales, English otherwise).
    #[default]
    Auto,
    /// Force Simplified Chinese UI.
    #[value(aliases = ["zh-cn", "zh_cn", "zh-hans", "chinese"])]
    Zh,
    /// Force English UI.
    #[value(aliases = ["en-us", "en_us", "english"])]
    En,
}

impl SidebarLang {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Zh => "zh",
            Self::En => "en",
        }
    }
}

#[derive(Clone, Debug, Default, Args)]
#[command(
    subcommand_precedence_over_arg = true,
    args_conflicts_with_subcommands = true
)]
pub struct SidebarArgs {
    #[command(subcommand)]
    pub command: Option<SidebarCommand>,

    /// Launch options used when running `lg sidebar` directly without a subcommand.
    #[command(flatten)]
    pub launch: SidebarLaunchArgs,

    /// Download and install the sidebar automatically if it is not installed yet.
    #[arg(long)]
    pub install: bool,
}

#[derive(Clone, Debug, Subcommand)]
pub enum SidebarCommand {
    /// Download and install (or upgrade) the Liftgate Sidebar UI bundle from GitHub Releases with SHA-256 verification.
    #[command(visible_aliases = ["update", "upgrade", "add"])]
    Install(SidebarInstallArgs),

    /// Launch the installed Liftgate Sidebar floating HUD.
    #[command(visible_aliases = ["open", "start", "run"])]
    Launch(SidebarLaunchArgs),

    /// Show installation status, version, bundle path, and target platform.
    #[command(visible_alias = "st")]
    Status(SidebarStatusArgs),

    /// Print the live sidebar usage, account instances, and quota snapshot from the Rust core.
    #[command(visible_alias = "snap")]
    Snapshot(SidebarSnapshotArgs),

    /// Remove the installed Liftgate Sidebar bundle (keeps saved preferences unless `--purge`).
    #[command(visible_aliases = ["remove", "rm"])]
    Uninstall(SidebarUninstallArgs),
}

#[derive(Clone, Debug, Default, Args)]
pub struct SidebarLaunchArgs {
    /// Target local gateway socket address override.
    #[arg(long, visible_alias = "port", value_parser = crate::parse_listen)]
    pub listen: Option<SocketAddr>,

    /// Use a remote gateway by saved name, IP, HTTPS URL, or legacy host:port.
    #[arg(long, conflicts_with = "listen")]
    pub remote: Option<String>,

    /// Initial dock placement (`auto`, `top`, `bottom-right`).
    #[arg(long, value_enum, default_value_t = SidebarDockEdge::Auto)]
    pub edge: SidebarDockEdge,

    /// Preferred UI language (`auto`, `zh`, `en`). Defaults to following OS locale.
    #[arg(long, visible_alias = "locale", env = "LIFTGATE_LANG", value_enum, default_value_t = SidebarLang::Auto)]
    pub lang: SidebarLang,

    /// Open expanded immediately instead of starting as the compact floating bar pill.
    #[arg(long)]
    pub expanded: bool,

    /// Stay attached in the foreground instead of detaching the GUI process.
    #[arg(long)]
    pub foreground: bool,
}

#[derive(Clone, Debug, Default, Args)]
pub struct SidebarInstallArgs {
    /// Only check whether a sidebar release is available without downloading or installing.
    #[arg(short = 'c', long)]
    pub check: bool,

    /// Install a specific GitHub release tag (for example `sidebar-v0.1.0` or `v0.3.64-sidebar`).
    #[arg(long, visible_alias = "tag")]
    pub version: Option<String>,

    /// Include prerelease GitHub releases when resolving the latest sidebar build.
    #[arg(long)]
    pub prerelease: bool,

    /// Re-download and reinstall even if the same release is already installed.
    #[arg(short = 'f', long)]
    pub force: bool,

    /// Override platform target triple (defaults to this host's desktop target).
    #[arg(long)]
    pub target: Option<String>,

    /// GitHub `owner/repo` slug hosting official sidebar releases.
    #[arg(
        long,
        env = "LIFTGATE_UPDATE_REPO",
        default_value = "acking-you/liftgate"
    )]
    pub repo: String,

    /// Optional HTTP/HTTPS/SOCKS5 proxy URL for GitHub API and asset downloads.
    #[arg(long)]
    pub proxy: Option<String>,

    /// Launch the sidebar immediately after installation succeeds.
    #[arg(long)]
    pub launch: bool,

    /// Output structured JSON for scripting and automation.
    #[arg(long)]
    pub json: bool,

    /// Internal/mirror base URL override (used for self-hosted mirrors and tests).
    #[arg(long, hide = true, env = "LIFTGATE_SIDEBAR_RELEASE_BASE_URL")]
    pub base_url: Option<String>,
}

#[derive(Clone, Debug, Default, Args)]
pub struct SidebarStatusArgs {
    /// Output structured JSON for scripting and automation.
    #[arg(long)]
    pub json: bool,
}

#[derive(Clone, Debug, Default, Args)]
pub struct SidebarSnapshotArgs {
    /// Target local gateway socket address override.
    #[arg(long, visible_alias = "port", value_parser = crate::parse_listen)]
    pub listen: Option<SocketAddr>,

    /// Use a remote gateway by saved name, IP, HTTPS URL, or legacy host:port.
    #[arg(long, conflicts_with = "listen")]
    pub remote: Option<String>,

    /// Optional API key when inspecting an authenticated gateway.
    #[arg(long)]
    pub api_key: Option<String>,

    /// Force a live quota probe instead of reading cached quota data.
    #[arg(long)]
    pub refresh: bool,

    /// Output the full structured sidebar snapshot as JSON.
    #[arg(long)]
    pub json: bool,
}

#[derive(Clone, Debug, Default, Args)]
pub struct SidebarUninstallArgs {
    /// Also remove saved sidebar UI preferences (`prefs.json`).
    #[arg(long)]
    pub purge: bool,

    /// Output structured JSON for scripting and automation.
    #[arg(long)]
    pub json: bool,
}
