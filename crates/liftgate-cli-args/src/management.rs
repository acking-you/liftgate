use super::*;

#[derive(Clone, Debug, Default, Args)]
pub struct ProxyArgs {
    /// Proxy URL (`http://127.0.0.1:7890`, `socks5://127.0.0.1:1080`), port shorthand (`7890`),
    /// `status` (show without saving), `system` (import OS/env proxy), or `off` / `clear` / `none` (disable proxy).
    pub target: Option<String>,

    /// Clear the configured proxy so `agy` connects directly (default behavior).
    #[arg(long, visible_aliases = ["clear", "unset", "disable"])]
    pub off: bool,

    /// Detect and save the current system or shell proxy for `agy`.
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

    /// Store an API key in the owner-only vault (hidden prompt, or stdin when piped) and test it.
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

    /// Wire driver for custom ids: `openai` (Responses), `anthropic` (Messages), `gemini`, `codex-app-server`, `grok-acp`, or `agy-acp`.
    #[arg(long)]
    pub driver: Option<String>,

    /// Start from another instance's settings; the new instance still signs in on its own (its own
    /// login directory or key). `lg provider fork` shares a sign-in instead.
    #[arg(long, value_name = "PROVIDER_ID")]
    pub from: Option<String>,

    /// Friendly display name.
    #[arg(long)]
    pub name: Option<String>,

    /// Base URL of an HTTP provider (e.g. `https://api.openai.com/v1` or an OpenAI-compatible server).
    #[arg(long)]
    pub endpoint: Option<String>,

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

    /// Outbound proxy for this provider (`http://…`, `socks5://…`, a port such as `7890`, `direct`, or `inherit`).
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

    /// Run the CLI's own interactive sign-in (`agy acp --login`, `codex login` or `grok login`) instead of storing an API key.
    #[arg(long)]
    pub cli: bool,

    /// Skip the test after signing in (a failing test disables the instance).
    #[arg(long)]
    pub no_test: bool,

    /// Dashboard sign-in session to report each step to (set by the gateway).
    #[arg(long, hide = true, value_name = "ID")]
    pub session: Option<String>,

    /// The `agy` binary the gateway runs (set by the gateway).
    #[arg(long, hide = true, value_name = "PATH")]
    pub agy_bin: Option<std::path::PathBuf>,

    /// The proxy the gateway runs instances with, `off` for none (set by the gateway, through
    /// the environment so that it never shows in a process listing).
    #[arg(long, hide = true, env = "LIFTGATE_GATEWAY_PROXY", value_name = "URL")]
    pub gateway_proxy: Option<String>,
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
    /// Spill oversized tool output to disk (`true`/`false`; omit to follow the provider's limits).
    #[arg(long, value_name = "BOOL")]
    pub spill: Option<bool>,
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

#[derive(Clone, Debug, Default, Args)]
#[command(
    after_help = "Route graphs arrange instances: a pool offers several side by side, a chain falls back from one stage to the next. Edits are staged in a changeset (a draft) and take effect when it is committed, by default at each session's next user turn; --commit does both at once.\n\nExamples:\n  lg route\n  lg route show default\n  lg route add coding --member agy=70 --member codex-app-server=30 --fallback anthropic\n  lg route bind codex coding\n  lg route diff\n  lg route commit -m \"codex sessions try agy first\"\n  lg route default coding --commit\n  lg cx -P route:coding"
)]
pub struct RouteArgs {
    #[command(subcommand)]
    pub action: Option<RouteCommand>,

    /// Emit structured JSON output.
    #[arg(long, global = true)]
    pub json: bool,
}

/// How a routing edit is staged and committed. An edit goes into a draft (the open changeset)
/// and changes nothing until `lg route commit`; `--commit` does both at once.
#[derive(Clone, Debug, Default, Args)]
pub struct StageArgs {
    /// Commit the edit at once instead of staging it in the open changeset.
    #[arg(long)]
    pub commit: bool,

    /// Stage the edit in this open changeset.
    #[arg(long = "changeset", value_name = "ID")]
    pub changeset: Option<String>,

    /// Commit message (with `--commit`).
    #[arg(long, requires = "commit")]
    pub message: Option<String>,

    /// Running sessions take the change at their next request instead of their next user turn
    /// (with `--commit`).
    #[arg(long, requires = "commit")]
    pub now: bool,
}

#[derive(Clone, Debug, Subcommand)]
pub enum RouteCommand {
    /// List route graphs, the default graph, harness bindings and open changesets.
    #[command(visible_alias = "ls")]
    List,

    /// Show one graph as a tree, with the models it serves and the harnesses bound to it.
    #[command(visible_alias = "info")]
    Show(RouteShowArgs),

    /// Create a graph: an empty pool, a copy of `--from`, or a JSON document (`--file`).
    #[command(visible_alias = "create")]
    New(RouteNewArgs),

    /// Shortcut: a graph that pools the `--member`s and falls back to the pooled `--fallback`s.
    #[command(visible_alias = "set")]
    Add(Box<RouteAddArgs>),

    /// Edit a graph's JSON document in `$EDITOR`; it is validated before it is staged.
    Edit(RouteEditArgs),

    /// Delete a graph (no harness may still be bound to it).
    #[command(visible_aliases = ["rm", "delete"])]
    Remove(RouteIdStageArgs),

    /// Make a graph the default for every harness without a binding of its own.
    Default(RouteIdStageArgs),

    /// Bind a harness to a graph; `default` makes it follow the default graph again.
    Bind(RouteBindArgs),

    /// List open changesets.
    Changesets,

    /// Show what an open changeset changes (the newest when no id is given).
    Diff(ChangesetIdArg),

    /// Commit an open changeset (the newest when no id is given).
    Commit(RouteCommitArgs),

    /// Drop an open changeset without applying it.
    Discard(ChangesetIdArg),

    /// Recent routing commits.
    #[command(visible_alias = "log")]
    History,

    /// A graph's saved revisions.
    Revisions(RouteIdArg),

    /// Make an earlier revision of a graph current again (as a new commit).
    Rollback(RouteRollbackArgs),

    /// Show how a graph changed between two saved revisions.
    Compare(RouteCompareArgs),

    /// The fragment library: saved pieces of graphs to paste by name.
    #[command(visible_alias = "fragments")]
    Fragment(FragmentArgs),

    /// How routing changes are made: whether an agent's commit waits for a person.
    Settings(RouteSettingsArgs),
}

#[derive(Clone, Debug, Args)]
pub struct RouteCompareArgs {
    /// Route id (e.g. `coding` or `route:coding`).
    pub id: String,

    /// The earlier revision.
    pub from: u64,

    /// The later revision (the one in effect when omitted).
    pub to: Option<u64>,
}

#[derive(Clone, Debug, Args)]
pub struct FragmentArgs {
    #[command(subcommand)]
    pub action: Option<FragmentCommand>,
}

#[derive(Clone, Debug, Subcommand)]
pub enum FragmentCommand {
    /// List saved fragments.
    #[command(visible_alias = "ls")]
    List,

    /// Print a saved fragment's nodes as JSON.
    Show(FragmentNameArg),

    /// Save nodes of a graph (`--from coding --node n2`) or a JSON file as a fragment.
    Save(FragmentSaveArgs),

    /// Delete a saved fragment (graphs it was pasted into keep their copies).
    #[command(visible_aliases = ["rm", "delete"])]
    Remove(FragmentNameArg),

    /// Paste a saved fragment into a graph (staged in a draft like any edit).
    Paste(FragmentPasteArgs),
}

#[derive(Clone, Debug, Args)]
pub struct FragmentNameArg {
    /// Fragment name.
    pub name: String,
}

#[derive(Clone, Debug, Args)]
pub struct FragmentSaveArgs {
    /// Fragment name: a letter or digit, then letters, digits, `_`, `-` or `.`.
    pub name: String,

    /// Graph to copy nodes from.
    #[arg(long, requires = "node", conflicts_with = "file")]
    pub from: Option<String>,

    /// A node of `--from` to copy, with everything below it (repeat for several).
    #[arg(long = "node", value_name = "NODE")]
    pub node: Vec<String>,

    /// A fragment JSON file, as `route fragment show` prints it.
    #[arg(long)]
    pub file: Option<PathBuf>,

    /// What the fragment is for.
    #[arg(long)]
    pub description: Option<String>,
}

#[derive(Clone, Debug, Args)]
pub struct FragmentPasteArgs {
    /// Fragment name.
    pub name: String,

    /// Graph to paste into.
    pub route: String,

    /// Node to paste beside, below or into (the first stage when omitted).
    #[arg(long)]
    pub at: Option<String>,

    /// `horizontal` (beside `--at`, the default), `vertical` (a new stage below it) or `inside`.
    #[arg(long, default_value = "horizontal")]
    pub axis: String,

    #[command(flatten)]
    pub stage: StageArgs,
}

#[derive(Clone, Debug, Args)]
pub struct RouteSettingsArgs {
    /// `review`: an agent's commit waits until a person commits it; `direct`: it takes effect
    /// like anyone's. Shows the settings when omitted.
    #[arg(long, value_name = "direct|review")]
    pub agent_commits: Option<String>,
}

#[derive(Clone, Debug, Args)]
pub struct RouteIdArg {
    /// Route id (e.g. `coding` or `route:coding`).
    pub id: String,
}

#[derive(Clone, Debug, Args)]
pub struct RouteIdStageArgs {
    /// Route id (e.g. `coding` or `route:coding`).
    pub id: String,

    #[command(flatten)]
    pub stage: StageArgs,
}

#[derive(Clone, Debug, Args)]
pub struct RouteShowArgs {
    /// Route id (e.g. `coding` or `route:coding`); the default graph when omitted.
    pub id: Option<String>,

    /// Show this saved revision instead of the live graph.
    #[arg(long)]
    pub revision: Option<u64>,
}

#[derive(Clone, Debug, Args)]
pub struct RouteNewArgs {
    /// Route id (e.g. `coding` or `route:coding`).
    pub id: String,

    /// Display name.
    #[arg(long)]
    pub name: Option<String>,

    /// Start from a copy of this graph.
    #[arg(long, conflicts_with = "file")]
    pub from: Option<String>,

    /// Start from this JSON graph document (`-` reads standard input).
    #[arg(long)]
    pub file: Option<PathBuf>,

    #[command(flatten)]
    pub stage: StageArgs,
}

#[derive(Clone, Debug, Args)]
pub struct RouteAddArgs {
    /// Route id (e.g. `coding` or `route:coding`).
    pub id: String,

    /// First-stage instance: `<instance>[:<model>][=<weight>]` (repeatable, default weight 1).
    /// With `:<model>` the instance serves every request with that model.
    #[arg(short = 'm', long = "member", required = true)]
    pub members: Vec<String>,

    /// Fallback instance, `<instance>[:<model>][=<weight>]` (repeatable): a second stage.
    #[arg(short = 'f', long = "fallback")]
    pub fallbacks: Vec<String>,

    /// How the first stage picks an instance: `weighted`, `priority`, `least_busy` or `quota`.
    #[arg(long, default_value = "weighted")]
    pub select: String,

    /// Errors that move a request to the fallback stage (comma separated): `quota_exhausted`
    /// (the default), `rate_limited`, `auth_failed`, `model_unavailable`, `upstream_unavailable`,
    /// `timeout`, `connection`, `any`, ...
    #[arg(long = "fallback-on", value_delimiter = ',')]
    pub fallback_on: Vec<String>,

    /// How long a failed instance is passed over: `auto` (by error), `none` or seconds.
    #[arg(long, default_value = "auto")]
    pub cooldown: String,

    /// `session` keeps each session on the instance it started on (the default); `request`
    /// picks again for every request.
    #[arg(long, default_value = "session")]
    pub stick: String,

    /// Display name.
    #[arg(long)]
    pub name: Option<String>,

    #[command(flatten)]
    pub stage: StageArgs,
}

#[derive(Clone, Debug, Args)]
pub struct RouteEditArgs {
    /// Route id (e.g. `coding` or `route:coding`).
    pub id: String,

    /// Use this JSON graph document (`-` reads standard input) instead of opening an editor.
    #[arg(long)]
    pub file: Option<PathBuf>,

    #[command(flatten)]
    pub stage: StageArgs,
}

#[derive(Clone, Debug, Args)]
pub struct RouteBindArgs {
    /// Harness: `codex`, `claude-code`, `claude-desktop`, `opencode`, `omp`, `pi`, `dsh` or `other`.
    pub harness: String,

    /// Route id, or `default` to follow the default graph.
    pub id: String,

    #[command(flatten)]
    pub stage: StageArgs,
}

#[derive(Clone, Debug, Default, Args)]
pub struct ChangesetIdArg {
    /// Changeset id; the newest open one when omitted.
    pub id: Option<String>,
}

#[derive(Clone, Debug, Default, Args)]
pub struct RouteCommitArgs {
    /// Changeset id; the newest open one when omitted.
    pub id: Option<String>,

    /// Commit message.
    #[arg(short = 'm', long)]
    pub message: Option<String>,

    /// Running sessions take the change at their next request instead of their next user turn.
    #[arg(long)]
    pub now: bool,

    /// When the configuration changed since the changeset was opened, replay its edits on top.
    #[arg(long)]
    pub rebase: bool,
}

#[derive(Clone, Debug, Args)]
pub struct RouteRollbackArgs {
    /// Route id (e.g. `coding` or `route:coding`).
    pub id: String,

    /// The revision to restore.
    pub revision: u64,

    #[command(flatten)]
    pub stage: StageArgs,
}

#[derive(Clone, Debug, Default, Args)]
#[command(
    after_help = "Sessions live in the running gateway. A session's own changes (rebind, use, tune) are staged in its changeset until committed (--commit, or lg route commit), and kept in memory for the session's lifetime unless saved as a graph.\n\nExamples:\n  lg session\n  lg session show self\n  lg session rebind ses_1a2b3c4d5e6f anthropic --commit\n  lg session tune ses_1a2b3c4d5e6f\n  lg session save ses_1a2b3c4d5e6f coding-tuned --bind codex"
)]
pub struct SessionArgs {
    #[command(subcommand)]
    pub action: Option<SessionCommand>,

    /// Emit structured JSON output.
    #[arg(long, global = true)]
    pub json: bool,
}

#[derive(Clone, Debug, Subcommand)]
pub enum SessionCommand {
    /// List sessions, the most recently active first.
    #[command(visible_alias = "ls")]
    List(SessionListArgs),

    /// Show a session's graph, bindings and pending changes (`self`: this launch's session).
    #[command(visible_alias = "info")]
    Show(SessionIdArg),

    /// Move a session to another instance from its next user turn (`auto` lets the graph choose).
    Rebind(SessionRebindArgs),

    /// Run a session on another graph (`default` lets the harness binding choose again).
    Use(SessionUseArgs),

    /// Tune a session's own copy of its graph in `$EDITOR` (kept in memory with the session).
    Tune(SessionTuneArgs),

    /// Drop a session's tuned graph.
    Reset(SessionStageArgs),

    /// Make a session's tuned graph again on the current version of the graph it was copied
    /// from, replaying the edits that made it.
    Rebase(SessionStageArgs),

    /// Save a session's tuned graph as a route graph of its own.
    Save(SessionSaveArgs),

    /// A session's latest route traces.
    Traces(SessionTracesArgs),

    /// End a session: its next request starts a new one.
    End(SessionIdArg),
}

#[derive(Clone, Debug, Default, Args)]
pub struct SessionListArgs {
    /// Only sessions of this harness.
    #[arg(long)]
    pub harness: Option<String>,

    /// Only sessions on this graph.
    #[arg(long)]
    pub route: Option<String>,

    /// Only sessions bound to this instance.
    #[arg(long)]
    pub instance: Option<String>,

    /// Only sessions active in the last minute.
    #[arg(long)]
    pub active: bool,

    /// At most this many sessions.
    #[arg(long)]
    pub limit: Option<usize>,
}

#[derive(Clone, Debug, Args)]
pub struct SessionIdArg {
    /// Session id (`ses_...`), or `self` for the session of this launch (`$LIFTGATE_LAUNCH_ID`).
    pub id: String,
}

#[derive(Clone, Debug, Args)]
pub struct SessionRebindArgs {
    /// Session id (`ses_...`) or `self`.
    pub id: String,

    /// Instance id, or `auto` to let the graph choose again.
    pub instance: String,

    #[command(flatten)]
    pub stage: StageArgs,
}

#[derive(Clone, Debug, Args)]
pub struct SessionUseArgs {
    /// Session id (`ses_...`) or `self`.
    pub id: String,

    /// Route id, or `default` to let the harness binding choose again.
    pub route: String,

    #[command(flatten)]
    pub stage: StageArgs,
}

#[derive(Clone, Debug, Args)]
pub struct SessionTuneArgs {
    /// Session id (`ses_...`) or `self`.
    pub id: String,

    /// Use this JSON graph document (`-` reads standard input) instead of opening an editor.
    #[arg(long)]
    pub file: Option<PathBuf>,

    #[command(flatten)]
    pub stage: StageArgs,
}

#[derive(Clone, Debug, Args)]
pub struct SessionStageArgs {
    /// Session id (`ses_...`) or `self`.
    pub id: String,

    #[command(flatten)]
    pub stage: StageArgs,
}

#[derive(Clone, Debug, Args)]
pub struct SessionSaveArgs {
    /// Session id (`ses_...`) or `self`.
    pub id: String,

    /// Id of the new route graph.
    pub route: String,

    /// Display name.
    #[arg(long)]
    pub name: Option<String>,

    /// Also bind this harness to the new graph.
    #[arg(long)]
    pub bind: Option<String>,

    /// Keep the session on its tuned copy instead of moving it to the saved graph.
    #[arg(long)]
    pub keep: bool,

    /// Commit message.
    #[arg(short = 'm', long)]
    pub message: Option<String>,
}

#[derive(Clone, Debug, Args)]
pub struct SessionTracesArgs {
    /// Session id (`ses_...`) or `self`.
    pub id: String,

    /// At most this many traces.
    #[arg(long, default_value_t = 20)]
    pub limit: usize,
}

#[derive(Clone, Debug, Default, Args)]
#[command(
    after_help = "Examples:\n  lg trace\n  lg trace --status failed --limit 50\n  lg trace --follow\n  lg trace trc_0123456789ab"
)]
pub struct TraceArgs {
    /// Show this trace in full.
    pub id: Option<String>,

    /// Only traces of this session.
    #[arg(long)]
    pub session: Option<String>,

    /// Only traces on this graph.
    #[arg(long)]
    pub route: Option<String>,

    /// Only traces that tried this instance.
    #[arg(long)]
    pub instance: Option<String>,

    /// Only traces with this outcome: `ok`, `failed`, `rejected` or `running`.
    #[arg(long)]
    pub status: Option<String>,

    /// At most this many traces.
    #[arg(long, default_value_t = 20)]
    pub limit: usize,

    /// Keep printing traces as requests are routed.
    #[arg(short = 'f', long)]
    pub follow: bool,

    /// Emit structured JSON output.
    #[arg(long)]
    pub json: bool,
}

#[derive(Clone, Debug, Default, Args)]
pub struct CooldownArgs {
    #[command(subcommand)]
    pub action: Option<CooldownCommand>,

    /// Emit structured JSON output.
    #[arg(long, global = true)]
    pub json: bool,
}

#[derive(Clone, Debug, Subcommand)]
pub enum CooldownCommand {
    /// List instances passed over after an error, and until when.
    #[command(visible_alias = "ls")]
    List,

    /// End an instance's cooldowns (all of them, or one model's).
    #[command(visible_aliases = ["unblock", "reset"])]
    Clear(CooldownClearArgs),
}

#[derive(Clone, Debug, Args)]
pub struct CooldownClearArgs {
    /// Instance id.
    pub instance: String,

    /// Only this model's cooldown.
    #[arg(long)]
    pub model: Option<String>,
}

#[derive(Clone, Debug, Default, Args)]
pub struct GuideArgs {
    /// Topic to print; the index when omitted.
    pub topic: Option<String>,

    /// Print the OpenAPI document instead.
    #[arg(long, conflicts_with = "topic")]
    pub openapi: bool,
}

#[derive(Clone, Debug, Default, Args)]
pub struct McpArgs {
    /// Scope the tools to this launch (defaults to `$LIFTGATE_LAUNCH_ID`).
    #[arg(long)]
    pub launch: Option<String>,
}
