//! Command-line parsing, native harness argument forwarding, and shell completions for `lg` and `liftgate`.

use std::ffi::OsString;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use clap::builder::{Styles, styling};
use clap::{Args, CommandFactory as _, Parser, Subcommand, ValueEnum};
use clap_complete::Shell;
/// Sentinel placeholder token injected into client harnesses when the local gateway runs
/// without API key authentication.
pub const PLACEHOLDER_API_KEY: &str = "local-agy";

/// Clap v4 color theme used by `--help` and CLI parse errors.
#[must_use]
pub fn clap_styles() -> Styles {
    Styles::styled()
        .header(styling::AnsiColor::Cyan.on_default().bold())
        .usage(styling::AnsiColor::Cyan.on_default().bold())
        .literal(styling::AnsiColor::Green.on_default().bold())
        .placeholder(styling::AnsiColor::Cyan.on_default())
        .valid(styling::AnsiColor::Yellow.on_default())
        .error(styling::AnsiColor::Red.on_default().bold())
        .invalid(styling::AnsiColor::Yellow.on_default().bold())
}

fn completion_script(shell: Shell, bin_name: &str) -> Vec<u8> {
    // Some clap_complete generators panic on a failed write, even via try_generate.
    // Generate into memory, then expose only the caller's fallible write.
    let mut buf = Vec::new();
    clap_complete::generate(shell, &mut Cli::command(), bin_name, &mut buf);
    buf
}

/// Writes a completion script for the executable name the caller invoked.
pub fn write_completions(
    shell: Shell,
    bin_name: &str,
    output: &mut dyn std::io::Write,
) -> std::io::Result<()> {
    output.write_all(&completion_script(shell, bin_name))
}

/// Generates shell completion script text for `shell` and executable `bin_name`.
#[must_use]
pub fn render_completions(shell: Shell, bin_name: &str) -> String {
    String::from_utf8_lossy(&completion_script(shell, bin_name)).into_owned()
}

mod codex_sessions;
pub use codex_sessions::*;
mod harness_args;
mod help;
mod normalize;

pub use harness_args::*;
use help::{
    AFTER_HELP_TEXT, CLAUDE_AFTER_HELP, CODEX_AFTER_HELP, DSH_AFTER_HELP, OMP_AFTER_HELP,
    OPENCODE_AFTER_HELP, PI_AFTER_HELP, WORKBUDDY_AFTER_HELP,
};
pub use normalize::normalize_harness_args;

/// Returns the short command name (`lg`, `liftgate`, or custom alias) used to invoke this process.
#[must_use]
pub fn invoked_bin_name() -> String {
    std::env::args_os()
        .next()
        .as_deref()
        .and_then(|raw| Path::new(raw).file_stem())
        .and_then(|stem| stem.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("lg")
        .to_owned()
}

/// Normalizes an optional API key, treating empty strings and [`PLACEHOLDER_API_KEY`] as
/// unauthenticated (`None`).
#[must_use]
pub fn normalize_optional_api_key(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case(PLACEHOLDER_API_KEY))
        .map(str::to_owned)
}

#[derive(Debug, Parser)]
#[command(
    name = "liftgate",
    version,
    styles = clap_styles(),
    about = "Antigravity ACP local API gateway, live TUI & web dashboard, and Claude / Codex / OpenCode / Oh My Pi / Pi / DSH manager (short alias: `lg`)",
    after_help = AFTER_HELP_TEXT
)]
pub struct Cli {
    /// Directory storing global daemon state, logs, and ephemeral files (`~/.liftgate` by default).
    #[arg(long, global = true, env = "LIFTGATE_HOME")]
    pub state_dir: Option<PathBuf>,

    #[command(subcommand)]
    pub command: Option<Commands>,

    /// Foreground server options when `liftgate` is invoked without a subcommand.
    #[command(flatten)]
    pub serve: ServeArgs,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Launch the interactive real-time terminal observability dashboard (TUI).
    #[command(visible_aliases = ["tui", "dash", "monitor"])]
    Top(TopArgs),

    /// Start the gateway and embedded Web UI in the background (`~/.liftgate`).
    #[command(visible_alias = "up")]
    Start(StartArgs),

    /// Gracefully stop the managed background gateway service.
    #[command(visible_alias = "down")]
    Stop,

    /// Restart the managed background gateway service, preserving or overriding settings.
    #[command(visible_alias = "r")]
    Restart(RestartArgs),

    /// Show live gateway health, PID, session pool, token metrics, and discovered model count.
    #[command(visible_alias = "st", alias = "s")]
    Status(StatusArgs),

    /// Tail or follow (`-f`) the background gateway service log.
    #[command(visible_alias = "l")]
    Logs(LogsArgs),

    /// Open (or print) the live Web observability dashboard URL.
    #[command(visible_aliases = ["web", "dashboard", "open"])]
    Ui(UiArgs),

    /// List or interactively switch (`-i`) live models discovered from `agy acp`.
    #[command(visible_aliases = ["m", "ls"])]
    Models(ModelsArgs),

    /// Launch Claude Code in the current directory via Liftgate with zero project/global file side effects.
    #[command(visible_alias = "cc", after_help = CLAUDE_AFTER_HELP)]
    Claude(ClaudeArgs),

    /// Launch Claude Desktop GUI routed through Liftgate with crash-safe auto-restoring 3P session config.
    #[command(visible_aliases = ["cd", "ccd", "claude-app"])]
    ClaudeDesktop(ClaudeDesktopArgs),

    /// Launch Codex CLI in the current directory via Liftgate with zero project/global file side effects.
    #[command(visible_alias = "cx", alias = "x", after_help = CODEX_AFTER_HELP)]
    Codex(CodexArgs),

    /// Launch Codex App GUI routed through Liftgate with a persistent, isolated `CODEX_HOME`.
    #[command(visible_aliases = ["cxa", "codex-desktop"])]
    CodexApp(CodexAppArgs),

    /// Find, continue or message chats across the signed-in and Liftgate Codex Apps.
    #[command(visible_alias = "cxs")]
    CodexSessions(CodexSessionsArgs),

    /// Launch WorkBuddy GUI routed through Liftgate with a persistent config home of its own.
    #[command(name = "workbuddy", visible_alias = "wb", after_help = WORKBUDDY_AFTER_HELP)]
    WorkBuddy(WorkBuddyArgs),

    /// Launch WorkBuddy AI (the international build) like `lg wb --build ai`.
    #[command(name = "workbuddy-ai", visible_alias = "wba", after_help = WORKBUDDY_AFTER_HELP)]
    WorkBuddyAi(WorkBuddyArgs),

    /// Launch OpenCode in the current directory via Liftgate with zero project/global file side effects.
    #[command(visible_alias = "oc", after_help = OPENCODE_AFTER_HELP)]
    Opencode(OpencodeArgs),

    /// Launch Oh My Pi (`omp`) in the current directory via Liftgate with zero project/global file side effects.
    #[command(visible_alias = "oh-my-pi", after_help = OMP_AFTER_HELP)]
    Omp(OmpArgs),

    /// Launch Pi (`pi`) in the current directory via Liftgate with zero project/global file side effects.
    #[command(visible_alias = "pi-agent", after_help = PI_AFTER_HELP)]
    Pi(PiArgs),

    /// Launch DeepSeek Harness (`dsh`) via Liftgate with zero project/global file side effects.
    #[command(visible_alias = "deepseek-harness", after_help = DSH_AFTER_HELP)]
    Dsh(DshArgs),

    /// Generate, update, or uninstall project-local or global configuration files for Claude Code, Codex CLI, OpenCode, Oh My Pi, Pi, DeepSeek Harness, and/or WorkBuddy (only when named).
    #[command(visible_aliases = ["setup", "cfg"])]
    Config(ConfigArgs),

    /// Diagnose `agy`, `claude`, `codex`, `opencode`, `omp`, `pi`, `dsh`, embedded Web UI, and live gateway readiness.
    #[command(visible_alias = "doc")]
    Doctor(DoctorArgs),

    /// Inspect, install, sign in, update, or run Antigravity CLI (`agy`) with Liftgate's proxy & auto-update policy.
    Agy(AgyArgs),

    /// Manage local client logins. Selections never change a gateway route.
    #[command(subcommand, visible_alias = "accounts")]
    Account(AccountCommand),

    /// Run a client with its selected local login, without a gateway.
    Native(NativeArgs),

    /// Manage upstream providers: list, add, log in, switch the default, test, and tune optimization.
    #[command(visible_aliases = ["pv", "providers"])]
    Provider(ProviderArgs),

    /// Route graphs: pool instances side by side, chain fallbacks, bind graphs to harnesses.
    #[command(visible_aliases = ["routes", "rt"])]
    Route(RouteArgs),

    /// Live sessions' routing: rebind, switch graph, tune, save as a graph, end.
    #[command(visible_aliases = ["sessions", "ses"])]
    Session(SessionArgs),

    /// Route traces: which instance each request went to, and why.
    #[command(visible_alias = "traces")]
    Trace(TraceArgs),

    /// Instances passed over after an error: list, or clear early.
    #[command(visible_alias = "cooldowns")]
    Cooldown(CooldownArgs),

    /// The guide to Liftgate's API for agents (also served at `/api/guide`).
    Guide(GuideArgs),

    /// Liftgate's routing tools over MCP on stdio (bridges to the gateway's `/mcp`).
    Mcp(McpArgs),

    /// View, set (`lg proxy 7890`), or clear (`lg proxy off`) the outbound proxy forced into `agy` (default: none).
    #[command(visible_alias = "px")]
    Proxy(ProxyArgs),

    /// Pair and switch gateways (`lg remote add NAME IP`, `lg remote NAME`, `lg remote local`).
    #[command(visible_alias = "endpoint")]
    Remote(RemoteArgs),

    /// Show detected RAM, CPU and effective limits, or tune the local gateway on its next start.
    Resources(ResourcesArgs),

    /// Grant or revoke access to an interactive shell on this machine.
    #[command(subcommand)]
    Terminal(TerminalCommand),

    /// Show plan allowances from the selected gateway. Use --refresh for a new reading.
    Quota(QuotaArgs),

    /// Install an optional desktop component from a verified release.
    #[command(subcommand)]
    Install(InstallCommand),

    /// Remove an optional desktop component, keeping preferences by default.
    #[command(subcommand)]
    Uninstall(UninstallCommand),

    /// Open the desktop sidebar or manage it with install, status, snapshot and uninstall.
    #[command(visible_aliases = ["hud", "bar", "panel"])]
    Sidebar(SidebarArgs),

    /// Check GitHub Releases and automatically upgrade `lg` and `liftgate` with SHA-256 verification.
    #[command(visible_aliases = ["update", "self-update", "upg"])]
    Upgrade(UpgradeArgs),

    /// Manage periodic idle auto-updates for `lg`, `agy`, `codex`, `claude`, `opencode`, and `omp` (opens TUI by default).
    #[command(visible_aliases = ["autoupdate", "au"])]
    AutoUpdate(AutoUpdateArgs),

    /// Install or remove a short CLI executable alias (`lg` by default) on your PATH.
    Alias(AliasArgs),

    /// Generate shell completion scripts for `lg` or `liftgate`.
    Completions(CompletionsArgs),

    /// Run the HTTP gateway and Web UI in the foreground.
    Serve(ServeArgs),

    /// Serve the launch reserved by the local daemon controller.
    #[command(name = "__daemon-serve", hide = true)]
    InternalDaemonServe,

    /// Internal detached reaper that cleans up or restores desktop session state once the GUI app exits.
    #[command(name = "__desktop-watch", hide = true)]
    InternalDesktopWatch(DesktopWatchArgs),

    /// Stdio connection to the bundled Codex App Server.
    #[cfg(unix)]
    #[command(name = "__codex-app-stdio", hide = true)]
    InternalCodexAppStdio {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<std::ffi::OsString>,
    },

    /// Answers `agy` about a call while it draws a picture.
    #[command(name = "__agy-image-hook", hide = true)]
    InternalAgyImageHook,

    /// Internal Windows MSIX in-container launcher that injects environment variables across the
    /// out-of-process `IDesktopAppXActivator` COM boundary.
    #[command(name = "__desktop-msix-launch", hide = true)]
    InternalDesktopMsixLaunch(DesktopMsixLaunchArgs),

    /// Internal detached helper that restarts the managed background daemon onto a newly installed binary
    /// once the previous daemon process has drained and closed its listeners.
    #[command(name = "__daemon-respawn", hide = true)]
    InternalDaemonRespawn(DaemonRespawnArgs),
}

#[derive(Clone, Copy, Debug, Args)]
pub struct DaemonRespawnArgs {
    /// PID of the retiring daemon process to wait on before rebinding listeners.
    #[arg(long)]
    pub old_pid: u32,
}

#[derive(Clone, Debug, Args)]
pub struct DesktopWatchArgs {
    /// Path to the desktop session journal file.
    #[arg(long)]
    pub journal: PathBuf,

    /// Launch that owns this journal. Omitted by older launchers.
    #[arg(long)]
    pub session_id: Option<String>,

    /// Own the loopback transport for this Codex App session.
    #[arg(long, requires = "session_id")]
    pub codex_bridge: bool,
}

#[derive(Clone, Debug, Args)]
pub struct DesktopMsixLaunchArgs {
    /// Path to the ephemeral owner-only MSIX launch specification JSON file.
    #[arg(long)]
    pub spec: PathBuf,
}

#[derive(Clone, Debug, Args)]
pub struct TopArgs {
    /// Target gateway socket address override.
    #[arg(long, visible_alias = "port", value_parser = crate::parse_listen)]
    pub listen: Option<SocketAddr>,

    /// Use a remote by saved name, IP, HTTPS URL or legacy host:port.
    #[arg(long, conflicts_with = "listen")]
    pub remote: Option<String>,

    /// Optional API key when inspecting an authenticated gateway.
    #[arg(long)]
    pub api_key: Option<String>,

    /// Telemetry polling interval in milliseconds (minimum 250ms).
    #[arg(long, default_value_t = 1000)]
    pub interval_ms: u64,

    /// Auto-start the background gateway if it is currently offline.
    #[arg(long)]
    pub auto_start: bool,
}

/// The built-in agy workspace policy. Keep the original boolean CLI spelling.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum AgyWorkspace {
    #[default]
    Auto,
    #[value(name = "true")]
    Client,
    #[value(name = "false")]
    Builtin,
}

impl AgyWorkspace {
    #[must_use]
    pub const fn as_override(self) -> Option<bool> {
        match self {
            Self::Auto => None,
            Self::Client => Some(true),
            Self::Builtin => Some(false),
        }
    }
}

impl From<Option<bool>> for AgyWorkspace {
    fn from(value: Option<bool>) -> Self {
        match value {
            None => Self::Auto,
            Some(true) => Self::Client,
            Some(false) => Self::Builtin,
        }
    }
}

#[derive(Clone, Debug, Args)]
pub struct ServeArgs {
    /// Local socket address to bind the HTTP gateway and embedded Web UI on.
    #[arg(long, visible_alias = "port", value_parser = crate::parse_listen, env = "AGY_GATEWAY_LISTEN", default_value = "127.0.0.1:8787")]
    pub listen: SocketAddr,

    /// Optional extra socket address dedicated to serving the Web observability UI.
    #[arg(long, env = "AGY_UI_LISTEN")]
    pub ui_listen: Option<SocketAddr>,

    /// Public HTTPS origin behind a local TLS proxy. Protects an extra loopback
    /// Web listener (port 8788 by default) with this machine's key.
    #[arg(long, env = "LIFTGATE_WEB_ORIGIN")]
    pub web_origin: Option<String>,

    /// Path to `agy` (`agy.exe` on Windows). Auto-detected from `PATH` and standard install locations if omitted.
    #[arg(long, env = "AGY_BIN")]
    pub agy_bin: Option<PathBuf>,

    /// Default ACP model identifier when caller requests an unknown/generic model name
    /// (the one saved in the dashboard, else `gemini-4-carbon-high`).
    #[arg(long, env = "AGY_DEFAULT_MODEL")]
    pub default_model: Option<String>,

    /// Default ACP session mode (`auto`, `accept-edits`, `default`, `plan`).
    #[arg(long, env = "AGY_ACP_MODE", default_value = "default")]
    pub acp_mode: String,

    /// Working directory assigned to ACP sessions (defaults to an isolated empty directory under system temp).
    #[arg(long, env = "AGY_ACP_CWD")]
    pub acp_cwd: Option<PathBuf>,

    /// Use the caller's workspace tools when available. A bare flag forces client tools.
    #[arg(long, value_enum, default_value = "auto", num_args = 0..=1, default_missing_value = "true")]
    pub agy_client_workspace: AgyWorkspace,

    /// Optional local API key required via `Authorization: Bearer <key>` or `x-api-key: <key>`.
    #[arg(long, env = "AGY_GATEWAY_API_KEY")]
    pub api_key: Option<String>,

    /// Optional directory overriding the embedded Web UI static bundle.
    #[arg(long, env = "AGY_UI_DIR")]
    pub ui_dir: Option<PathBuf>,

    /// Default outbound proxy for this run in place of the saved one (`http://...`,
    /// `socks5://...`, port `7890`, a saved proxy's ID, or `off`).
    #[arg(long, env = "AGY_PROXY")]
    pub agy_proxy: Option<String>,

    /// Override background idle auto-updating of `agy` CLI (`true` or `false`; enabled by default).
    #[arg(long, env = "AGY_AUTO_UPDATE")]
    pub agy_auto_update: Option<bool>,

    /// Disable background idle auto-updating of `agy` CLI for this server run.
    #[arg(long, conflicts_with = "agy_auto_update")]
    pub no_agy_auto_update: bool,

    /// Override background idle self-updating of `lg` & `liftgate` (`true` or `false`; enabled by default).
    #[arg(long, env = "LG_AUTO_UPDATE")]
    pub lg_auto_update: Option<bool>,

    /// Disable background idle self-updating of `lg` & `liftgate` for this server run.
    #[arg(long, conflicts_with = "lg_auto_update")]
    pub no_lg_auto_update: bool,

    /// Offload incoming images on `>=300k`-token warm sessions to an ephemeral sub-session (`false` by default).
    #[arg(long, env = "AGY_VISION_OFFLOAD")]
    pub vision_offload: Option<bool>,

    /// Disable `>=300k`-token ephemeral vision sub-session offload for this server run.
    #[arg(long, conflicts_with = "vision_offload")]
    pub no_vision_offload: bool,

    /// Expose client tools over a loopback HTTP MCP bridge so multi-step tool cascades stay inside a single `session/prompt` (`true` by default).
    #[arg(long, env = "AGY_MCP_TOOL_BRIDGE")]
    pub mcp_tool_bridge: Option<bool>,

    /// Disable the Hybrid Loopback MCP Tool Bridge and route all client tools exclusively via XML.
    #[arg(long, conflicts_with = "mcp_tool_bridge")]
    pub no_mcp_tool_bridge: bool,

    /// Maximum persisted low-cache-hit diagnostic records (`1000` by default; `0` disables recording).
    #[arg(long, env = "AGY_MAX_LOW_CACHE_RECORDS")]
    pub max_low_cache_records: Option<usize>,

    /// Percentage threshold (`0..=100`, `50` by default) below which a turn's prompt cache hit rate is persisted.
    #[arg(long, env = "AGY_LOW_CACHE_THRESHOLD_PCT")]
    pub low_cache_threshold_pct: Option<u8>,

    /// Persist full request payload details & message breakdown for low-cache turns (`true` by default).
    #[arg(long, env = "AGY_LOW_CACHE_CAPTURE_PAYLOAD")]
    pub low_cache_capture_payload: Option<bool>,

    /// Disable full request payload capture for low-cache turns while keeping lightweight summary counters.
    #[arg(long, conflicts_with = "low_cache_capture_payload")]
    pub no_low_cache_capture_payload: bool,

    /// Capture the complete context (messages, reasoning, ACP prompt, output) of every turn to
    /// `~/.liftgate/context-captures` (`false` by default; toggle live from the dashboard).
    #[arg(long, env = "AGY_CAPTURE_FULL_CONTEXT")]
    pub capture_full_context: Option<bool>,

    /// Disable full-context capture for this server run.
    #[arg(long, conflicts_with = "capture_full_context")]
    pub no_capture_full_context: bool,

    /// Maximum retained full-context captures before the oldest is deleted (`200` by default).
    #[arg(long, env = "AGY_MAX_CONTEXT_CAPTURES")]
    pub max_context_captures: Option<usize>,

    /// Disk quota in MiB for full-context captures (`512` by default, `16..=65536`).
    #[arg(long, env = "AGY_MAX_CONTEXT_CAPTURE_MIB")]
    pub max_context_capture_mib: Option<usize>,

    /// Maximum ACP stdout JSON-RPC line size in bytes.
    #[arg(long)]
    pub max_line_bytes: Option<usize>,

    /// Maximum HTTP request body size in bytes.
    #[arg(long)]
    pub max_body_bytes: Option<usize>,

    /// Internal bounded channel capacity per stream.
    #[arg(long)]
    pub channel_capacity: Option<usize>,

    /// Maximum idle multi-turn ACP sessions retained in LRU cache.
    #[arg(long)]
    pub max_idle_sessions: Option<usize>,

    /// Maximum completed OpenAI `ResponseObject` records retained in memory.
    #[arg(long)]
    pub max_stored_responses: Option<usize>,

    /// Per-turn overall timeout in seconds.
    #[arg(long)]
    pub turn_timeout_secs: Option<u64>,
}

impl Default for ServeArgs {
    fn default() -> Self {
        let listen = std::env::var("AGY_GATEWAY_LISTEN")
            .ok()
            .and_then(|s| s.parse::<SocketAddr>().ok())
            .unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], 8787)));
        let ui_listen = std::env::var("AGY_UI_LISTEN")
            .ok()
            .and_then(|s| s.parse::<SocketAddr>().ok());
        let agy_bin = std::env::var_os("AGY_BIN")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let default_model = std::env::var("AGY_DEFAULT_MODEL")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let acp_mode = std::env::var("AGY_ACP_MODE")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "default".to_owned());
        let acp_cwd = std::env::var_os("AGY_ACP_CWD")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let api_key =
            normalize_optional_api_key(std::env::var("AGY_GATEWAY_API_KEY").ok().as_deref());
        let ui_dir = std::env::var_os("AGY_UI_DIR")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let agy_proxy = std::env::var("AGY_PROXY")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let agy_auto_update = std::env::var("AGY_AUTO_UPDATE").ok().and_then(|s| {
            match s.trim().to_ascii_lowercase().as_str() {
                "1" | "true" | "on" | "yes" => Some(true),
                "0" | "false" | "off" | "no" => Some(false),
                _ => None,
            }
        });
        let lg_auto_update = std::env::var("LG_AUTO_UPDATE").ok().and_then(|s| {
            match s.trim().to_ascii_lowercase().as_str() {
                "1" | "true" | "on" | "yes" => Some(true),
                "0" | "false" | "off" | "no" => Some(false),
                _ => None,
            }
        });
        let vision_offload = std::env::var("AGY_VISION_OFFLOAD").ok().and_then(|s| {
            match s.trim().to_ascii_lowercase().as_str() {
                "1" | "true" | "on" | "yes" => Some(true),
                "0" | "false" | "off" | "no" => Some(false),
                _ => None,
            }
        });
        let mcp_tool_bridge = std::env::var("AGY_MCP_TOOL_BRIDGE").ok().and_then(|s| {
            match s.trim().to_ascii_lowercase().as_str() {
                "1" | "true" | "on" | "yes" => Some(true),
                "0" | "false" | "off" | "no" => Some(false),
                _ => None,
            }
        });
        let max_low_cache_records = std::env::var("AGY_MAX_LOW_CACHE_RECORDS")
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok());
        let low_cache_threshold_pct = std::env::var("AGY_LOW_CACHE_THRESHOLD_PCT")
            .ok()
            .and_then(|s| s.trim().parse::<u8>().ok());
        let low_cache_capture_payload = std::env::var("AGY_LOW_CACHE_CAPTURE_PAYLOAD")
            .ok()
            .and_then(|s| match s.trim().to_ascii_lowercase().as_str() {
                "1" | "true" | "on" | "yes" => Some(true),
                "0" | "false" | "off" | "no" => Some(false),
                _ => None,
            });
        let capture_full_context = std::env::var("AGY_CAPTURE_FULL_CONTEXT")
            .ok()
            .and_then(|s| match s.trim().to_ascii_lowercase().as_str() {
                "1" | "true" | "on" | "yes" => Some(true),
                "0" | "false" | "off" | "no" => Some(false),
                _ => None,
            });
        let max_context_captures = std::env::var("AGY_MAX_CONTEXT_CAPTURES")
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok());
        let max_context_capture_mib = std::env::var("AGY_MAX_CONTEXT_CAPTURE_MIB")
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok());

        Self {
            listen,
            ui_listen,
            web_origin: std::env::var("LIFTGATE_WEB_ORIGIN").ok(),
            agy_bin,
            default_model,
            acp_mode,
            acp_cwd,
            agy_client_workspace: AgyWorkspace::Auto,
            api_key,
            ui_dir,
            agy_proxy,
            agy_auto_update,
            no_agy_auto_update: false,
            lg_auto_update,
            no_lg_auto_update: false,
            vision_offload,
            no_vision_offload: false,
            mcp_tool_bridge,
            no_mcp_tool_bridge: false,
            max_low_cache_records,
            low_cache_threshold_pct,
            low_cache_capture_payload,
            no_low_cache_capture_payload: false,
            capture_full_context,
            no_capture_full_context: false,
            max_context_captures,
            max_context_capture_mib,
            max_line_bytes: None,
            max_body_bytes: None,
            channel_capacity: None,
            max_idle_sessions: None,
            max_stored_responses: None,
            turn_timeout_secs: None,
        }
    }
}

#[derive(Clone, Debug, Args)]
pub struct StartArgs {
    #[command(flatten)]
    pub serve: ServeArgs,

    /// Force a restart if a managed background gateway is already running.
    #[arg(long)]
    pub force: bool,

    /// Open the Web observability dashboard in the default browser once ready.
    #[arg(long)]
    pub open: bool,
}

#[derive(Clone, Debug, Default, Args)]
pub struct RestartArgs {
    /// Override bind socket address (`127.0.0.1:8787` by default).
    #[arg(long, visible_alias = "port", value_parser = crate::parse_listen)]
    pub listen: Option<SocketAddr>,

    /// Override extra Web UI socket address.
    #[arg(long)]
    pub ui_listen: Option<SocketAddr>,

    /// Enable the machine-key dashboard behind this HTTPS origin.
    #[arg(long)]
    pub web_origin: Option<String>,

    /// Switch to loopback only and close the remote dashboard listener.
    #[arg(long, conflicts_with_all = ["web_origin", "ui_listen", "listen"])]
    pub local: bool,

    /// Override default model ID.
    #[arg(long)]
    pub default_model: Option<String>,

    /// Override ACP mode (`auto`, `accept-edits`, `default`, `plan`).
    #[arg(long)]
    pub acp_mode: Option<String>,

    /// Override API key.
    #[arg(long)]
    pub api_key: Option<String>,

    /// Override `agy` executable path.
    #[arg(long)]
    pub agy_bin: Option<PathBuf>,

    /// Override workspace selection for the built-in agy instance or restore auto detection.
    #[arg(long, value_enum, num_args = 0..=1, default_missing_value = "true")]
    pub agy_client_workspace: Option<AgyWorkspace>,

    /// Override outbound proxy forced into `agy` (or `off` to disable).
    #[arg(long)]
    pub agy_proxy: Option<String>,

    /// Override background idle `agy` auto-update (`true` or `false`).
    #[arg(long)]
    pub agy_auto_update: Option<bool>,

    /// Disable background idle `agy` auto-update.
    #[arg(long, conflicts_with = "agy_auto_update")]
    pub no_agy_auto_update: bool,

    /// Override background idle `lg` self-update (`true` or `false`).
    #[arg(long)]
    pub lg_auto_update: Option<bool>,

    /// Disable background idle `lg` self-update.
    #[arg(long, conflicts_with = "lg_auto_update")]
    pub no_lg_auto_update: bool,

    /// Override `>=300k`-token ephemeral vision sub-session offload (`true` or `false`).
    #[arg(long)]
    pub vision_offload: Option<bool>,

    /// Disable `>=300k`-token ephemeral vision sub-session offload.
    #[arg(long, conflicts_with = "vision_offload")]
    pub no_vision_offload: bool,

    /// Override Hybrid Loopback MCP Tool Bridge (`true` or `false`).
    #[arg(long)]
    pub mcp_tool_bridge: Option<bool>,

    /// Disable Hybrid Loopback MCP Tool Bridge.
    #[arg(long, conflicts_with = "mcp_tool_bridge")]
    pub no_mcp_tool_bridge: bool,

    /// Override maximum persisted low-cache-hit diagnostic records (`1000` by default).
    #[arg(long)]
    pub max_low_cache_records: Option<usize>,

    /// Override percentage threshold (`0..=100`, `50` by default) for recording low cache hits.
    #[arg(long)]
    pub low_cache_threshold_pct: Option<u8>,

    /// Override full request payload capture on low-cache turns (`true` or `false`, `true` by default).
    #[arg(long)]
    pub low_cache_capture_payload: Option<bool>,

    /// Disable full request payload capture on low-cache turns.
    #[arg(long, conflicts_with = "low_cache_capture_payload")]
    pub no_low_cache_capture_payload: bool,

    /// Override full-context capture of every turn (`true` or `false`, `false` by default).
    #[arg(long)]
    pub capture_full_context: Option<bool>,

    /// Disable full-context capture.
    #[arg(long, conflicts_with = "capture_full_context")]
    pub no_capture_full_context: bool,

    /// Override the retained full-context capture count (`200` by default).
    #[arg(long)]
    pub max_context_captures: Option<usize>,

    /// Override the full-context capture disk quota in MiB (`512` by default).
    #[arg(long)]
    pub max_context_capture_mib: Option<usize>,

    /// Open the Web observability dashboard in the default browser after restarting.
    #[arg(long)]
    pub open: bool,
}

#[derive(Clone, Debug, Default, Args)]
pub struct StatusArgs {
    /// Target gateway socket address override.
    #[arg(long, visible_alias = "port", value_parser = crate::parse_listen)]
    pub listen: Option<SocketAddr>,

    /// Use a remote by saved name, IP, HTTPS URL or legacy host:port.
    #[arg(long, conflicts_with = "listen")]
    pub remote: Option<String>,

    /// Optional API key when inspecting an externally started authenticated gateway.
    #[arg(long)]
    pub api_key: Option<String>,

    /// Emit structured JSON output.
    #[arg(long)]
    pub json: bool,
}

#[derive(Clone, Debug, Args)]
pub struct LogsArgs {
    /// Number of trailing log lines to print.
    #[arg(short = 'n', long, default_value_t = 80)]
    pub lines: usize,

    /// Follow newly written log output in real time until interrupted.
    #[arg(short = 'f', long)]
    pub follow: bool,

    /// Include recent `agy acp` stderr diagnostics from live telemetry.
    #[arg(long)]
    pub acp: bool,

    /// Target remote `liftgate` endpoint override when fetching `--acp` stderr diagnostics.
    #[arg(long)]
    pub remote: Option<String>,

    /// Optional API key when fetching `--acp` stderr diagnostics.
    #[arg(long)]
    pub api_key: Option<String>,

    /// Truncate the managed gateway log file.
    #[arg(long)]
    pub clear: bool,

    /// Print the resolved gateway log file path and exit.
    #[arg(long)]
    pub path: bool,
}

#[derive(Clone, Copy, Debug, clap::Subcommand)]
pub enum TerminalCommand {
    /// Print a separate short-lived key on this TTY. Replaces the previous grant.
    Grant {
        /// Time to expiry in minutes (1 through 60).
        #[arg(long, default_value_t = 15, value_parser = clap::value_parser!(u64).range(1..=60))]
        minutes: u64,
    },
    /// Invalidate the current grant and close active terminals.
    Revoke,
}

#[derive(Clone, Copy, Debug, clap::Subcommand)]
pub enum WebCommand {
    /// Show this machine's Web sign-in key on the terminal.
    Key,
    /// Replace the machine key and revoke all devices while the gateway is stopped.
    RotateKey,
}

#[derive(Clone, Debug, Default, Args)]
#[command(args_conflicts_with_subcommands = true)]
pub struct UiArgs {
    #[command(subcommand)]
    pub command: Option<WebCommand>,

    /// Target gateway socket address override.
    #[arg(long, visible_alias = "port", value_parser = crate::parse_listen)]
    pub listen: Option<SocketAddr>,

    /// Use a remote by saved name, IP, HTTPS URL or legacy host:port.
    #[arg(long, conflicts_with = "listen")]
    pub remote: Option<String>,

    /// Optional API key passed via `#api_key=...` URL fragment (automatically stripped by UI).
    #[arg(long)]
    pub api_key: Option<String>,

    /// Print the dashboard URL to stdout without opening a browser.
    #[arg(long)]
    pub print: bool,

    /// Do not auto-start the background gateway if it is currently offline.
    #[arg(long)]
    pub no_start: bool,
}

#[derive(Clone, Debug, Default, Args)]
pub struct ModelsArgs {
    /// Target gateway socket address override.
    #[arg(long, visible_alias = "port", value_parser = crate::parse_listen)]
    pub listen: Option<SocketAddr>,

    /// Use a remote by saved name, IP, HTTPS URL or legacy host:port.
    #[arg(long, conflicts_with = "listen")]
    pub remote: Option<String>,

    /// Optional API key for `/v1/models`.
    #[arg(long)]
    pub api_key: Option<String>,

    /// Interactively filter, pick, and switch the active default model.
    #[arg(short = 'i', long)]
    pub pick: bool,

    /// Emit JSON output.
    #[arg(long)]
    pub json: bool,

    /// Do not auto-start the background gateway if it is currently offline.
    #[arg(long)]
    pub no_start: bool,
}

#[derive(Clone, Debug, Default, Args)]
pub struct DoctorArgs {
    /// Optional explicit path to `agy` executable.
    #[arg(long, env = "AGY_BIN")]
    pub agy_bin: Option<PathBuf>,

    /// Target gateway socket address override.
    #[arg(long, visible_alias = "port", value_parser = crate::parse_listen)]
    pub listen: Option<SocketAddr>,

    /// Use a remote by saved name, IP, HTTPS URL or legacy host:port.
    #[arg(long, conflicts_with = "listen")]
    pub remote: Option<String>,

    /// Optional API key for querying live gateway status.
    #[arg(long)]
    pub api_key: Option<String>,

    /// Emit structured JSON output.
    #[arg(long)]
    pub json: bool,
}

#[derive(Clone, Debug, Subcommand)]
pub enum ResourceEdit {
    /// Save one or more overrides, for example max_active_turns=2 queue_timeout_secs=15.
    Set {
        #[arg(required = true, value_name = "KEY=VALUE")]
        fields: Vec<String>,
    },
    /// Restore automatic values for the named settings, or for every setting if omitted.
    Reset {
        #[arg(value_name = "KEY")]
        fields: Vec<String>,
    },
}

#[derive(Clone, Debug, Default, Args)]
pub struct QuotaArgs {
    /// Local port or socket address. Overrides any selected remote.
    #[arg(long, visible_alias = "port", value_parser = crate::parse_listen)]
    pub listen: Option<SocketAddr>,
    /// Saved gateway name, address, or local.
    #[arg(long, conflicts_with = "listen")]
    pub remote: Option<String>,
    /// Limit the read to one provider instance.
    #[arg(long, short = 'P')]
    pub provider: Option<String>,
    /// Ask for an updated reading, subject to request coalescing.
    #[arg(long, conflicts_with = "cache_only")]
    pub refresh: bool,
    /// Never start a provider process or wait for an outstanding read.
    #[arg(long)]
    pub cache_only: bool,
    /// Emit the same JSON report as the dashboard.
    #[arg(long)]
    pub json: bool,
}

#[derive(Clone, Debug, Default, Args)]
pub struct ResourcesArgs {
    #[command(subcommand)]
    pub command: Option<ResourceEdit>,
    /// Take a live CPU, RAM, swap, disk and network reading on the selected host.
    #[arg(long)]
    pub live: bool,
    /// Inspect a running remote gateway. Edit resources on its host.
    #[arg(long)]
    pub remote: Option<String>,
    /// Show the resource report or the live sample as JSON.
    #[arg(long, global = true)]
    pub json: bool,
}

#[derive(Clone, Debug, Subcommand)]
pub enum RemoteCommand {
    /// Pair, remember, and select a gateway. Bare IPs and domains use HTTPS.
    Add { name: String, address: String },
    /// Select an existing gateway (or local) without forgetting the others.
    Use { name: String },
    /// Show saved gateways without connecting or printing credentials.
    #[command(visible_alias = "ls")]
    List,
    /// Revoke this computer on the server and forget a saved gateway.
    #[command(visible_alias = "rm")]
    Remove { name: String },
}

#[derive(Clone, Debug, Default, Args)]
#[command(
    subcommand_precedence_over_arg = true,
    args_conflicts_with_subcommands = true
)]
pub struct RemoteArgs {
    #[command(subcommand)]
    pub command: Option<RemoteCommand>,

    /// Saved name, IP, HTTPS URL, legacy host:port or local. Omit to show status.
    pub target: Option<String>,

    /// Return to the local gateway while retaining saved remotes.
    #[arg(long, visible_aliases = ["local", "clear", "unset", "disable"], conflicts_with = "target")]
    pub off: bool,

    /// Legacy HTTP gateway API key. HTTPS pairing uses a hidden prompt.
    #[arg(long, global = true)]
    pub api_key: Option<String>,

    /// Read the HTTPS machine key from standard input for first-time pairing.
    #[arg(long, global = true, conflicts_with_all = ["api_key", "clear_key", "no_verify"])]
    pub key_stdin: bool,

    /// Forget the selected gateway's legacy API key.
    #[arg(long, global = true, conflicts_with = "api_key")]
    pub clear_key: bool,

    /// Skip network checks. When removing an offline gateway, forget it locally only.
    #[arg(long, global = true)]
    pub no_verify: bool,

    /// Emit structured JSON output, never a credential.
    #[arg(long, global = true)]
    pub json: bool,
}

pub fn parse_listen(value: &str) -> Result<SocketAddr, String> {
    if let Ok(port) = value.parse::<std::num::NonZeroU16>() {
        return Ok(SocketAddr::from(([127, 0, 0, 1], port.get())));
    }
    value
        .parse::<SocketAddr>()
        .map_err(|_| "expected a port or an IP:port socket address".to_owned())
}

mod management;
pub use management::*;
mod sidebar;
pub use sidebar::*;

mod routing_args;
pub use routing_args::*;
