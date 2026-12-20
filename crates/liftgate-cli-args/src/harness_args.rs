//! Clap argument definitions for `claude`, `codex`, `opencode`, `omp`, `pi`, `dsh`, desktop apps,
//! and `config`.

use std::net::SocketAddr;
use std::path::PathBuf;

use clap::{Args, ValueEnum};

#[derive(Clone, Debug, Args)]
pub struct ClaudeArgs {
    /// Use a local port or socket address, overriding any saved remote.
    #[arg(long, visible_alias = "port", value_parser = crate::parse_listen)]
    pub listen: Option<SocketAddr>,

    /// Use a remote by saved name, IP, HTTPS URL or legacy host:port for this launch.
    #[arg(long, conflicts_with = "listen")]
    pub remote: Option<String>,

    /// Optional gateway API key.
    #[arg(long)]
    pub api_key: Option<String>,

    /// Provider for this session only (`openai`, `anthropic@passthrough`, ...); see `lg provider`.
    #[arg(short = 'P', long, value_name = "PROVIDER[@MODE]")]
    pub provider: Option<String>,

    /// Send only image generation to this provider or route (e.g. agy). Defaults to the chat route.
    #[arg(long, env = "LIFTGATE_IMAGE_PROVIDER", value_name = "PROVIDER")]
    pub image_provider: Option<String>,

    /// Optimization preset for this session only (`optimized` or `passthrough`).
    #[arg(long, value_name = "MODE")]
    pub opt: Option<String>,

    /// Give the harness Liftgate's MCP tools for this session (`lg mcp`), so its agent can read
    /// and tune its own routing. Nothing outside the session is configured.
    #[arg(long)]
    pub mcp: bool,

    /// Primary model ID override for this session.
    #[arg(short = 'm', long)]
    pub model: Option<String>,

    /// Fast/subagent model override (`ANTHROPIC_SMALL_FAST_MODEL` / `ANTHROPIC_DEFAULT_HAIKU_MODEL`).
    #[arg(long)]
    pub fast_model: Option<String>,

    /// Keep Claude Code's normal permission prompts instead of `--dangerously-skip-permissions`.
    #[arg(long)]
    pub no_bypass: bool,

    /// Disable Claude Code's experimental Code Mode (`CLAUDE_CODE_EXPERIMENTAL_CODE_MODE=0`) for this session (enabled by default).
    #[arg(long)]
    pub no_code_mode: bool,

    /// Launch Claude Desktop GUI instead of Claude Code CLI.
    #[arg(long, visible_alias = "app")]
    pub desktop: bool,

    /// Restart Claude Desktop automatically if it is already running (used with `--desktop`).
    #[arg(long)]
    pub restart_app: bool,

    /// Wait in the foreground until Claude Desktop exits instead of detaching the cleanup watcher (used with `--desktop`).
    #[arg(short = 'w', long)]
    pub wait: bool,

    /// Explicit path to `claude` executable.
    #[arg(long, env = "CLAUDE_BIN")]
    pub claude_bin: Option<PathBuf>,

    /// Explicit path to Claude Desktop executable or `.app` bundle (used with `--desktop`).
    #[arg(long, env = "CLAUDE_DESKTOP_BIN")]
    pub claude_desktop_bin: Option<PathBuf>,

    /// Arguments forwarded verbatim to `claude` (works with or without `--`).
    #[arg(last = true, value_name = "CLAUDE_ARGS")]
    pub passthrough_args: Vec<String>,
}

impl ClaudeArgs {
    #[must_use]
    pub fn default_interactive() -> Self {
        Self {
            listen: None,
            remote: None,
            api_key: None,
            provider: None,
            image_provider: None,
            opt: None,
            mcp: false,
            model: None,
            fast_model: None,
            no_bypass: false,
            no_code_mode: false,
            desktop: false,
            restart_app: false,
            wait: false,
            claude_bin: std::env::var_os("CLAUDE_BIN")
                .filter(|s| !s.is_empty())
                .map(PathBuf::from),
            claude_desktop_bin: std::env::var_os("CLAUDE_DESKTOP_BIN")
                .filter(|s| !s.is_empty())
                .map(PathBuf::from),
            passthrough_args: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Args)]
pub struct ClaudeDesktopArgs {
    /// Use a local port or socket address, overriding any saved remote.
    #[arg(long, visible_alias = "port", value_parser = crate::parse_listen)]
    pub listen: Option<SocketAddr>,

    /// Use a remote by saved name, IP, HTTPS URL or legacy host:port for this launch.
    #[arg(long, conflicts_with = "listen")]
    pub remote: Option<String>,

    /// Optional gateway API key.
    #[arg(long)]
    pub api_key: Option<String>,

    /// Provider for this session only (`openai`, `anthropic@passthrough`, ...); see `lg provider`.
    #[arg(short = 'P', long, value_name = "PROVIDER[@MODE]")]
    pub provider: Option<String>,

    /// Send only image generation to this provider or route (e.g. agy). Defaults to the chat route.
    #[arg(long, env = "LIFTGATE_IMAGE_PROVIDER", value_name = "PROVIDER")]
    pub image_provider: Option<String>,

    /// Optimization preset for this session only (`optimized` or `passthrough`).
    #[arg(long, value_name = "MODE")]
    pub opt: Option<String>,

    /// Primary model ID selected by default in Claude Desktop.
    #[arg(short = 'm', long)]
    pub model: Option<String>,

    /// Gracefully restart Claude Desktop if an instance is already running.
    #[arg(long)]
    pub restart_app: bool,

    /// Immediately restore any active or interrupted Liftgate 3P session back to original Claude Desktop state without launching.
    #[arg(long)]
    pub restore: bool,

    /// Wait in the foreground until Claude Desktop closes instead of spawning a detached cleanup watcher.
    #[arg(short = 'w', long)]
    pub wait: bool,

    /// Explicit path to Claude Desktop executable or `.app` bundle.
    #[arg(long, env = "CLAUDE_DESKTOP_BIN")]
    pub claude_desktop_bin: Option<PathBuf>,

    /// Extra arguments forwarded to Claude Desktop.
    #[arg(last = true, value_name = "CLAUDE_DESKTOP_ARGS")]
    pub passthrough_args: Vec<String>,
}

impl ClaudeDesktopArgs {
    #[must_use]
    pub fn default_interactive() -> Self {
        Self {
            listen: None,
            remote: None,
            api_key: None,
            provider: None,
            image_provider: None,
            opt: None,
            model: None,
            restart_app: false,
            restore: false,
            wait: false,
            claude_desktop_bin: std::env::var_os("CLAUDE_DESKTOP_BIN")
                .filter(|s| !s.is_empty())
                .map(PathBuf::from),
            passthrough_args: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Default, Args)]
#[group(id = "native_selection", multiple = true, conflicts_with_all = [
    "listen", "remote", "local", "api_key", "provider", "opt",
    "history_profile", "ephemeral", "gateway_info", "resume", "restart_app",
    "approve_for_me", "full_access", "code_mode", "code_mode_only", "no_code_mode"
])]
pub struct NativeSelection {
    /// Use the official profile or the login selected with `lg account use`, without a gateway.
    #[arg(long)]
    pub native: bool,

    /// Use a saved login or @local (the original profile) once. Implies --native.
    #[arg(long, value_name = "NAME")]
    pub native_account: Option<String>,
}

impl NativeSelection {
    #[must_use]
    pub fn requested(&self) -> bool {
        self.native || self.native_account.is_some()
    }
}

#[derive(Clone, Debug, Args)]
pub struct CodexArgs {
    #[command(flatten)]
    pub selection: NativeSelection,

    /// Use a local port or socket address, overriding any saved remote.
    #[arg(long, visible_alias = "port", value_parser = crate::parse_listen)]
    pub listen: Option<SocketAddr>,

    /// Use a saved gateway, IP, HTTPS URL, host:port or ssh://HOST (App).
    #[arg(long, conflicts_with = "listen")]
    pub remote: Option<String>,

    /// Use the managed local gateway, including when a remote is selected.
    #[arg(long, requires = "app", conflicts_with_all = ["listen", "remote"])]
    pub local: bool,

    /// Optional gateway API key.
    #[arg(long)]
    pub api_key: Option<String>,

    /// Provider for this session only (`openai`, `anthropic@passthrough`, ...); see `lg provider`.
    #[arg(short = 'P', long, value_name = "PROVIDER[@MODE]")]
    pub provider: Option<String>,

    /// Send only image generation to this provider or route (e.g. agy). Defaults to the chat route.
    #[arg(long, env = "LIFTGATE_IMAGE_PROVIDER", value_name = "PROVIDER")]
    pub image_provider: Option<String>,

    /// Optimization preset for this session only (`optimized` or `passthrough`).
    #[arg(long, value_name = "MODE")]
    pub opt: Option<String>,

    /// Give the harness Liftgate's MCP tools for this session (`lg mcp`), so its agent can read
    /// and tune its own routing. Nothing outside the session is configured.
    #[arg(long, conflicts_with = "native_selection")]
    pub mcp: bool,

    /// Primary model ID override for this session.
    #[arg(short = 'm', long)]
    pub model: Option<String>,

    /// Keep Codex CLI's normal approval/sandbox prompts instead of `--dangerously-bypass-approvals-and-sandbox`.
    #[arg(long)]
    pub no_bypass: bool,

    /// Use Codex Approve for me (automatic review and workspace-write sandbox).
    #[arg(long, conflicts_with_all = ["gateway_info","no_bypass"])]
    pub approve_for_me: bool,

    /// Select Codex Full Access explicitly (the default for a new launch).
    #[arg(long, conflicts_with_all = ["gateway_info","no_bypass","approve_for_me"])]
    pub full_access: bool,

    /// Explicitly select hybrid Codex Code Mode (`exec` + `wait` JavaScript orchestration alongside direct tools; enabled by default).
    #[arg(long, conflicts_with_all = ["code_mode_only", "no_code_mode"])]
    pub code_mode: bool,

    /// Enable strict Codex Code Mode Only (`exec` + `wait` JavaScript tool orchestration exclusively) for this session.
    #[arg(long, conflicts_with_all = ["code_mode", "no_code_mode"])]
    pub code_mode_only: bool,

    /// Disable Codex Code Mode (`tool_mode = "direct"`, `features.code_mode = false`) for this session.
    #[arg(long, conflicts_with_all = ["code_mode", "code_mode_only"])]
    pub no_code_mode: bool,

    /// Launch Codex App GUI instead of Codex CLI.
    #[arg(long, visible_alias = "desktop")]
    pub app: bool,

    /// Open a saved Liftgate App thread by UUID (used with --app).
    #[arg(long, requires = "app", conflicts_with_all = ["ephemeral", "gateway_info", "passthrough_args"])]
    pub resume: Option<uuid::Uuid>,

    /// Print gateway and model discovery settings and save a fallback catalog without launching Codex App.
    #[arg(long, requires = "app", conflicts_with_all = ["restart_app", "ephemeral", "history_profile", "wait", "passthrough_args", "no_bypass", "mcp"])]
    pub gateway_info: bool,

    /// Restart only the selected Liftgate Codex App profile (used with `--app`).
    #[arg(long)]
    pub restart_app: bool,

    /// Discard this Codex App session's history and Electron profile on exit.
    #[arg(long)]
    pub ephemeral: bool,

    /// Reopen a surviving Codex App profile by the ID shown under Launchers in the dashboard.
    #[arg(long, requires = "app", conflicts_with = "ephemeral")]
    pub history_profile: Option<uuid::Uuid>,

    /// Wait for Codex App to close (used with `--app`).
    #[arg(short = 'w', long)]
    pub wait: bool,

    /// Explicit path to `codex` executable.
    #[arg(long, env = "CODEX_BIN")]
    pub codex_bin: Option<PathBuf>,

    /// Explicit path to Codex App executable or `.app` bundle (used with `--app`).
    #[arg(long, env = "CODEX_APP_BIN")]
    pub codex_app_bin: Option<PathBuf>,

    /// Arguments forwarded verbatim to `codex` (works with or without `--`).
    #[arg(last = true, value_name = "CODEX_ARGS")]
    pub passthrough_args: Vec<String>,
}

impl CodexArgs {
    #[must_use]
    pub fn default_interactive() -> Self {
        Self {
            selection: NativeSelection::default(),
            listen: None,
            remote: None,
            local: false,
            api_key: None,
            provider: None,
            image_provider: None,
            opt: None,
            mcp: false,
            model: None,
            no_bypass: false,
            approve_for_me: false,
            full_access: false,
            code_mode: false,
            code_mode_only: false,
            no_code_mode: false,
            app: false,
            resume: None,
            gateway_info: false,
            restart_app: false,
            ephemeral: false,
            history_profile: None,
            wait: false,
            codex_bin: std::env::var_os("CODEX_BIN")
                .filter(|s| !s.is_empty())
                .map(PathBuf::from),
            codex_app_bin: std::env::var_os("CODEX_APP_BIN")
                .filter(|s| !s.is_empty())
                .map(PathBuf::from),
            passthrough_args: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Args)]
pub struct CodexAppArgs {
    #[command(flatten)]
    pub selection: NativeSelection,

    /// Use a local port or socket address, overriding any saved remote.
    #[arg(long, visible_alias = "port", value_parser = crate::parse_listen)]
    pub listen: Option<SocketAddr>,

    /// Use a saved gateway, IP, HTTPS URL, host:port or ssh://HOST (App).
    #[arg(long, conflicts_with = "listen")]
    pub remote: Option<String>,

    /// Use the managed local gateway, including when a remote is selected.
    #[arg(long, conflicts_with_all = ["listen", "remote"])]
    pub local: bool,

    /// Optional gateway API key.
    #[arg(long)]
    pub api_key: Option<String>,

    /// Provider for this session only (`openai`, `anthropic@passthrough`, ...); see `lg provider`.
    #[arg(short = 'P', long, value_name = "PROVIDER[@MODE]")]
    pub provider: Option<String>,

    /// Send only image generation to this provider or route (e.g. agy). Defaults to the chat route.
    #[arg(long, env = "LIFTGATE_IMAGE_PROVIDER", value_name = "PROVIDER")]
    pub image_provider: Option<String>,

    /// Optimization preset for this session only (`optimized` or `passthrough`).
    #[arg(long, value_name = "MODE")]
    pub opt: Option<String>,

    /// Primary model ID configured as default in Codex App.
    #[arg(short = 'm', long)]
    pub model: Option<String>,

    /// Open a saved Liftgate thread in the App by UUID.
    #[arg(long, conflicts_with_all = ["ephemeral", "gateway_info", "passthrough_args"])]
    pub resume: Option<uuid::Uuid>,

    /// Show native gateway and model discovery settings and save a fallback catalog without opening the App.
    #[arg(long, conflicts_with_all = ["restart_app", "ephemeral", "history_profile", "wait", "passthrough_args", "codex_bin", "no_bypass"])]
    pub gateway_info: bool,

    /// Keep the configured Codex App sandbox and approval settings.
    #[arg(long)]
    pub no_bypass: bool,

    /// Use Codex Approve for me (automatic review and workspace-write sandbox).
    #[arg(long, conflicts_with_all = ["gateway_info","no_bypass"])]
    pub approve_for_me: bool,

    /// Select Codex Full Access explicitly (the default for a new launch).
    #[arg(long, conflicts_with_all = ["gateway_info","no_bypass","approve_for_me"])]
    pub full_access: bool,

    /// Explicitly select hybrid Codex Code Mode (`exec` + `wait` JavaScript orchestration alongside direct tools; enabled by default).
    #[arg(long, conflicts_with_all = ["code_mode_only", "no_code_mode"])]
    pub code_mode: bool,

    /// Enable strict Codex Code Mode Only (`exec` + `wait` JavaScript tool orchestration exclusively) for this session.
    #[arg(long, conflicts_with_all = ["code_mode", "no_code_mode"])]
    pub code_mode_only: bool,

    /// Disable Codex Code Mode (`tool_mode = "direct"`, `features.code_mode = false`) for this session.
    #[arg(long, conflicts_with_all = ["code_mode", "code_mode_only"])]
    pub no_code_mode: bool,

    /// Restart only the selected Liftgate Codex App profile, leaving other windows open.
    #[arg(long)]
    pub restart_app: bool,

    /// Discard this Codex App session's history and Electron profile on exit.
    #[arg(long)]
    pub ephemeral: bool,

    /// Reopen a surviving Codex App profile by the ID shown under Launchers in the dashboard.
    #[arg(long, conflicts_with = "ephemeral")]
    pub history_profile: Option<uuid::Uuid>,

    /// Wait for Codex App to close.
    #[arg(short = 'w', long)]
    pub wait: bool,

    /// Explicit path to Codex App executable or `.app` bundle.
    #[arg(long, env = "CODEX_APP_BIN")]
    pub codex_app_bin: Option<PathBuf>,

    /// Optional explicit `codex` CLI binary injected via `CODEX_CLI_PATH` (uses Codex App's bundled binary by default).
    #[arg(long)]
    pub codex_bin: Option<PathBuf>,

    /// Optional workspace path or extra arguments forwarded to Codex App.
    #[arg(last = true, value_name = "CODEX_APP_ARGS")]
    pub passthrough_args: Vec<String>,
}

impl From<CodexArgs> for CodexAppArgs {
    fn from(args: CodexArgs) -> Self {
        Self {
            selection: args.selection,
            listen: args.listen,
            remote: args.remote,
            local: args.local,
            resume: args.resume,
            api_key: args.api_key,
            provider: args.provider,
            image_provider: args.image_provider,
            opt: args.opt,
            model: args.model,
            gateway_info: args.gateway_info,
            no_bypass: args.no_bypass,
            approve_for_me: args.approve_for_me,
            full_access: args.full_access,
            code_mode: args.code_mode,
            code_mode_only: args.code_mode_only,
            no_code_mode: args.no_code_mode,
            restart_app: args.restart_app,
            ephemeral: args.ephemeral,
            history_profile: args.history_profile,
            wait: args.wait,
            codex_app_bin: args.codex_app_bin,
            codex_bin: None,
            passthrough_args: args.passthrough_args,
        }
    }
}

impl CodexAppArgs {
    #[must_use]
    pub fn default_interactive() -> Self {
        Self {
            selection: NativeSelection::default(),
            listen: None,
            remote: None,
            local: false,
            api_key: None,
            provider: None,
            image_provider: None,
            opt: None,
            model: None,
            resume: None,
            gateway_info: false,
            no_bypass: false,
            approve_for_me: false,
            full_access: false,
            code_mode: false,
            code_mode_only: false,
            no_code_mode: false,
            restart_app: false,
            ephemeral: false,
            history_profile: None,
            wait: false,
            codex_app_bin: std::env::var_os("CODEX_APP_BIN")
                .filter(|s| !s.is_empty())
                .map(PathBuf::from),
            codex_bin: None,
            passthrough_args: Vec::new(),
        }
    }
}

/// One of the two WorkBuddy builds `lg wb` launches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum WorkBuddyBuild {
    /// The China build (`WorkBuddy.app`, `~/.workbuddy`).
    #[default]
    #[value(alias = "china")]
    Cn,
    /// The international build (`WorkBuddy AI.app`, `~/.workbuddy-ai`); `lg wba` picks it too.
    #[value(aliases = ["intl", "international"])]
    Ai,
}

#[derive(Clone, Debug, Args)]
pub struct WorkBuddyArgs {
    /// Use a local port or socket address, overriding any saved remote.
    #[arg(long, visible_alias = "port", value_parser = crate::parse_listen)]
    pub listen: Option<SocketAddr>,

    /// Use a remote by saved name, IP, HTTPS URL or legacy host:port for this launch.
    #[arg(long, conflicts_with = "listen")]
    pub remote: Option<String>,

    /// Optional gateway API key.
    #[arg(long)]
    pub api_key: Option<String>,

    /// Provider for this session only (`openai`, `anthropic@passthrough`, ...); see `lg provider`.
    #[arg(short = 'P', long, value_name = "PROVIDER[@MODE]")]
    pub provider: Option<String>,

    /// Send only image generation to this provider or route (e.g. agy). Defaults to the chat route.
    #[arg(long, env = "LIFTGATE_IMAGE_PROVIDER", value_name = "PROVIDER")]
    pub image_provider: Option<String>,

    /// Optimization preset for this session only (`optimized` or `passthrough`).
    #[arg(long, value_name = "MODE")]
    pub opt: Option<String>,

    /// Which WorkBuddy to launch: `cn` (`WorkBuddy`, the default of `lg wb`) or `ai`
    /// (`WorkBuddy AI`, the default of `lg wba`).
    #[arg(long, value_enum, value_name = "BUILD")]
    pub build: Option<WorkBuddyBuild>,

    /// Gracefully quit a running WorkBuddy and start it again on Liftgate's config home.
    #[arg(long, visible_alias = "restart-app")]
    pub restart: bool,

    /// Explicit path to the WorkBuddy executable or `.app` bundle (else `WORKBUDDY_BIN`, or
    /// `WORKBUDDY_AI_BIN` for WorkBuddy AI).
    #[arg(long)]
    pub workbuddy_bin: Option<PathBuf>,

    /// Extra arguments forwarded to WorkBuddy.
    #[arg(last = true, value_name = "WORKBUDDY_ARGS")]
    pub passthrough_args: Vec<String>,
}

impl WorkBuddyArgs {
    #[must_use]
    pub fn default_interactive() -> Self {
        Self {
            listen: None,
            remote: None,
            api_key: None,
            provider: None,
            image_provider: None,
            opt: None,
            build: None,
            restart: false,
            workbuddy_bin: None,
            passthrough_args: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum ConfigTarget {
    /// Configure Claude Code, Codex CLI, OpenCode, Oh My Pi (`omp`), Pi (`pi`), and DeepSeek Harness (`dsh`).
    #[default]
    All,
    /// Configure Claude Code (`.claude/settings.local.json` or `~/.claude/settings.json`).
    Claude,
    /// Configure Codex CLI (`.codex/config.toml` + `agy-models.json` or `~/.codex/...`).
    Codex,
    /// Configure OpenCode (`./opencode.json` or `~/.config/opencode/opencode.json`).
    #[value(alias = "oc")]
    Opencode,
    /// Configure Oh My Pi (`.omp/config.yml` + `liftgate-agy-provider.ts` or `~/.omp/agent/{models.yml,config.yml}`).
    #[value(alias = "oh-my-pi")]
    Omp,
    /// Configure Pi (`.pi/settings.json` + `.pi/extensions/liftgate-agy-provider.ts` or `~/.pi/agent/{settings.json,models.json}`).
    #[value(alias = "pi-agent")]
    Pi,
    /// Configure DeepSeek Harness (`.dsh/liftgate.patch.yml` or `~/.dsh/{cordis.patch.yml,.credentials.yaml}`).
    #[value(alias = "deepseek-harness")]
    Dsh,
    /// Configure WorkBuddy's own home (`~/.workbuddy/models.json`) for WorkBuddy started without `lg wb`; only when named, never by `all`.
    #[value(name = "workbuddy", alias = "wb")]
    WorkBuddy,
    /// Configure WorkBuddy AI's own home (`~/.workbuddy-ai/models.json`); only when named, never by `all`.
    #[value(name = "workbuddy-ai", alias = "wba")]
    WorkBuddyAi,
}

#[derive(Clone, Debug, Args)]
pub struct OpencodeArgs {
    /// Use a local port or socket address, overriding any saved remote.
    #[arg(long, visible_alias = "port", value_parser = crate::parse_listen)]
    pub listen: Option<SocketAddr>,

    /// Use a remote by saved name, IP, HTTPS URL or legacy host:port for this launch.
    #[arg(long, conflicts_with = "listen")]
    pub remote: Option<String>,

    /// Optional gateway API key.
    #[arg(long)]
    pub api_key: Option<String>,

    /// Provider for this session only (`openai`, `anthropic@passthrough`, ...); see `lg provider`.
    #[arg(short = 'P', long, value_name = "PROVIDER[@MODE]")]
    pub provider: Option<String>,

    /// Send only image generation to this provider or route (e.g. agy). Defaults to the chat route.
    #[arg(long, env = "LIFTGATE_IMAGE_PROVIDER", value_name = "PROVIDER")]
    pub image_provider: Option<String>,

    /// Optimization preset for this session only (`optimized` or `passthrough`).
    #[arg(long, value_name = "MODE")]
    pub opt: Option<String>,

    /// Give the harness Liftgate's MCP tools for this session (`lg mcp`), so its agent can read
    /// and tune its own routing. Nothing outside the session is configured.
    #[arg(long)]
    pub mcp: bool,

    /// Primary Antigravity model ID override for this session.
    #[arg(short = 'm', long)]
    pub model: Option<String>,

    /// Fast/title model override (`small_model` / `agents.title.model`).
    #[arg(long)]
    pub fast_model: Option<String>,

    /// Keep OpenCode's standard permission prompts instead of auto-allowing tool permissions.
    #[arg(long)]
    pub no_bypass: bool,

    /// Force OpenCode v2 full Code Mode (`full_codemode`: built-in file/shell tools + `Bun.file`/`Bun.write` inside `execute`; enabled by default on v2). OpenCode 1.x has no full Code Mode: its `execute` only wraps MCP tools.
    #[arg(
        long,
        visible_alias = "code-mode-only",
        conflicts_with_all = ["mcp_code_mode", "no_code_mode"]
    )]
    pub full_code_mode: bool,

    /// Use OpenCode v2's partial MCP/namespace-only Code Mode (`OPENCODE_FLAGS=-full_codemode`) while keeping built-in file and shell tools direct.
    #[arg(long, conflicts_with_all = ["full_code_mode", "no_code_mode"])]
    pub mcp_code_mode: bool,

    /// Disable OpenCode Code Mode (`execute: deny`) so all MCP and namespace tools run as direct tool calls.
    #[arg(long, conflicts_with_all = ["full_code_mode", "mcp_code_mode"])]
    pub no_code_mode: bool,

    /// Explicit path to `opencode` executable.
    #[arg(long, env = "OPENCODE_BIN")]
    pub opencode_bin: Option<PathBuf>,

    /// Arguments forwarded verbatim to `opencode` (works with or without `--`).
    #[arg(last = true, value_name = "OPENCODE_ARGS")]
    pub passthrough_args: Vec<String>,
}

impl OpencodeArgs {
    #[must_use]
    pub fn default_interactive() -> Self {
        Self {
            listen: None,
            remote: None,
            api_key: None,
            provider: None,
            image_provider: None,
            opt: None,
            mcp: false,
            model: None,
            fast_model: None,
            no_bypass: false,
            full_code_mode: false,
            mcp_code_mode: false,
            no_code_mode: false,
            opencode_bin: std::env::var_os("OPENCODE_BIN")
                .filter(|s| !s.is_empty())
                .map(PathBuf::from),
            passthrough_args: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Args)]
pub struct OmpArgs {
    /// Use a local port or socket address, overriding any saved remote.
    #[arg(long, visible_alias = "port", value_parser = crate::parse_listen)]
    pub listen: Option<SocketAddr>,

    /// Use a remote by saved name, IP, HTTPS URL or legacy host:port for this launch.
    #[arg(long, conflicts_with = "listen")]
    pub remote: Option<String>,

    /// Optional gateway API key.
    #[arg(long)]
    pub api_key: Option<String>,

    /// Provider for this session only (`openai`, `anthropic@passthrough`, ...); see `lg provider`.
    #[arg(short = 'P', long, value_name = "PROVIDER[@MODE]")]
    pub provider: Option<String>,

    /// Send only image generation to this provider or route (e.g. agy). Defaults to the chat route.
    #[arg(long, env = "LIFTGATE_IMAGE_PROVIDER", value_name = "PROVIDER")]
    pub image_provider: Option<String>,

    /// Optimization preset for this session only (`optimized` or `passthrough`).
    #[arg(long, value_name = "MODE")]
    pub opt: Option<String>,

    /// Primary Antigravity model ID override for this session (`modelRoles.default`).
    #[arg(short = 'm', long)]
    pub model: Option<String>,

    /// Fast/auxiliary model override (`modelRoles.smol`, `commit`, `tiny`, `memory`, `widget`).
    #[arg(long)]
    pub fast_model: Option<String>,

    /// Require interactive confirmation for write/exec tools (`tools.approvalMode: always-ask`) instead of `yolo`.
    #[arg(long)]
    pub no_bypass: bool,

    /// Mount MCP servers directly as global namespaces inside `eval` (`mcp.evalNamespaces: true`).
    #[arg(
        long,
        visible_alias = "code-mode-only",
        conflicts_with = "no_code_mode"
    )]
    pub full_code_mode: bool,

    /// Disable Oh My Pi's `eval` Python/JS Code Mode (`PI_PY=0`, `PI_JS=0`) so all tools run as direct calls.
    #[arg(long, conflicts_with = "full_code_mode")]
    pub no_code_mode: bool,

    /// Give Oh My Pi Liftgate's MCP tools for this session (`lg mcp`), so its agent can read and
    /// tune its own routing. Nothing outside the session is configured.
    #[arg(long)]
    pub mcp: bool,

    /// Explicit path to `omp` executable.
    #[arg(long, env = "OMP_BIN")]
    pub omp_bin: Option<PathBuf>,

    /// Arguments forwarded verbatim to `omp` (works with or without `--`).
    #[arg(last = true, value_name = "OMP_ARGS")]
    pub passthrough_args: Vec<String>,
}

impl OmpArgs {
    #[must_use]
    pub fn default_interactive() -> Self {
        Self {
            listen: None,
            remote: None,
            api_key: None,
            provider: None,
            image_provider: None,
            opt: None,
            model: None,
            fast_model: None,
            no_bypass: false,
            full_code_mode: false,
            no_code_mode: false,
            mcp: false,
            omp_bin: std::env::var_os("OMP_BIN")
                .filter(|s| !s.is_empty())
                .map(PathBuf::from),
            passthrough_args: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Args)]
pub struct PiArgs {
    /// Use a local port or socket address, overriding any saved remote.
    #[arg(long, visible_alias = "port", value_parser = crate::parse_listen)]
    pub listen: Option<SocketAddr>,

    /// Use a remote by saved name, IP, HTTPS URL or legacy host:port for this launch.
    #[arg(long, conflicts_with = "listen")]
    pub remote: Option<String>,

    /// Optional gateway API key.
    #[arg(long)]
    pub api_key: Option<String>,

    /// Provider for this session only (`openai`, `anthropic@passthrough`, ...); see `lg provider`.
    #[arg(short = 'P', long, value_name = "PROVIDER[@MODE]")]
    pub provider: Option<String>,

    /// Send only image generation to this provider or route (e.g. agy). Defaults to the chat route.
    #[arg(long, env = "LIFTGATE_IMAGE_PROVIDER", value_name = "PROVIDER")]
    pub image_provider: Option<String>,

    /// Optimization preset for this session only (`optimized` or `passthrough`).
    #[arg(long, value_name = "MODE")]
    pub opt: Option<String>,

    /// Primary model ID override for this session.
    #[arg(short = 'm', long)]
    pub model: Option<String>,

    /// Fast/auxiliary model override.
    #[arg(long)]
    pub fast_model: Option<String>,

    /// Preserve standard approval prompts for this session.
    #[arg(long)]
    pub no_bypass: bool,

    /// Disable Pi's QuickJS `codemode` (`--tools +codemode`) so all tools run as direct calls.
    #[arg(long)]
    pub no_code_mode: bool,

    /// Give Pi Liftgate's MCP tools for this session (`lg mcp`), so its agent can read and
    /// tune its own routing. Nothing outside the session is configured.
    #[arg(long)]
    pub mcp: bool,

    /// Explicit path to `pi` executable.
    #[arg(long, env = "PI_BIN")]
    pub pi_bin: Option<PathBuf>,

    /// Arguments forwarded verbatim to `pi` (works with or without `--`).
    #[arg(last = true, value_name = "PI_ARGS")]
    pub passthrough_args: Vec<String>,
}

impl PiArgs {
    #[must_use]
    pub fn default_interactive() -> Self {
        Self {
            listen: None,
            remote: None,
            api_key: None,
            provider: None,
            image_provider: None,
            opt: None,
            model: None,
            fast_model: None,
            no_bypass: false,
            no_code_mode: false,
            mcp: false,
            pi_bin: std::env::var_os("PI_BIN")
                .filter(|s| !s.is_empty())
                .map(PathBuf::from),
            passthrough_args: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Args)]
pub struct DshArgs {
    /// Use a local port or socket address, overriding any saved remote.
    #[arg(long, visible_alias = "port", value_parser = crate::parse_listen)]
    pub listen: Option<SocketAddr>,

    /// Use a remote by saved name, IP, HTTPS URL or legacy host:port for this launch.
    #[arg(long, conflicts_with = "listen")]
    pub remote: Option<String>,

    /// Optional gateway API key.
    #[arg(long)]
    pub api_key: Option<String>,

    /// Provider for this session only (`openai`, `anthropic@passthrough`, ...); see `lg provider`.
    #[arg(short = 'P', long, value_name = "PROVIDER[@MODE]")]
    pub provider: Option<String>,

    /// Send only image generation to this provider or route (e.g. agy). Defaults to the chat route.
    #[arg(long, env = "LIFTGATE_IMAGE_PROVIDER", value_name = "PROVIDER")]
    pub image_provider: Option<String>,

    /// Optimization preset for this session only (`optimized` or `passthrough`).
    #[arg(long, value_name = "MODE")]
    pub opt: Option<String>,

    /// Primary model ID override for this session (`agent-default-model`).
    #[arg(short = 'm', long)]
    pub model: Option<String>,

    /// Fast/auxiliary model override.
    #[arg(long)]
    pub fast_model: Option<String>,

    /// Preserve standard approval prompts for this session.
    #[arg(long)]
    pub no_bypass: bool,

    /// Disable DeepSeek Harness's PTC `run_code` TypeScript REPL and keep native tool registry active.
    #[arg(long)]
    pub no_code_mode: bool,

    /// Give DeepSeek Harness Liftgate's MCP tools for this session (`lg mcp`), so its agent can read and
    /// tune its own routing. Nothing outside the session is configured.
    #[arg(long)]
    pub mcp: bool,

    /// Explicit path to `dsh` executable.
    #[arg(long, env = "DSH_BIN")]
    pub dsh_bin: Option<PathBuf>,

    /// Arguments forwarded to `dsh` (`[profile] [--patch ...] [app-args...]`; defaults to `web` profile).
    #[arg(last = true, value_name = "DSH_ARGS")]
    pub passthrough_args: Vec<String>,
}

impl DshArgs {
    #[must_use]
    pub fn default_interactive() -> Self {
        Self {
            listen: None,
            remote: None,
            api_key: None,
            provider: None,
            image_provider: None,
            opt: None,
            model: None,
            fast_model: None,
            no_bypass: false,
            no_code_mode: false,
            mcp: false,
            dsh_bin: std::env::var_os("DSH_BIN")
                .filter(|s| !s.is_empty())
                .map(PathBuf::from),
            passthrough_args: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Args)]
pub struct ConfigArgs {
    /// Target harness to configure (`all`, `claude`, `codex`, `opencode`, `omp`, `pi`, `dsh`, `workbuddy` or `workbuddy-ai`).
    #[arg(value_enum, default_value_t = ConfigTarget::All)]
    pub target: ConfigTarget,

    /// Write to user-global config (`~/.claude/settings.json`, `~/.codex/config.toml`, `~/.config/opencode/opencode.json`, `~/.omp/agent/...`) instead of current project.
    #[arg(short = 'g', long)]
    pub global: bool,

    /// Target project directory when `--global` is not set (defaults to current working directory).
    #[arg(long)]
    pub dir: Option<PathBuf>,

    /// Target gateway socket address.
    #[arg(long, visible_alias = "port", value_parser = crate::parse_listen)]
    pub listen: Option<SocketAddr>,

    /// Target remote `liftgate` endpoint (`host:port` or `http://host:port`).
    #[arg(long, conflicts_with = "listen")]
    pub remote: Option<String>,

    /// Optional gateway API key.
    #[arg(long)]
    pub api_key: Option<String>,

    /// Primary model ID to configure.
    #[arg(short = 'm', long)]
    pub model: Option<String>,

    /// Fast/subagent model override for Claude Code.
    #[arg(long)]
    pub fast_model: Option<String>,

    /// Preserve standard permission/sandbox prompts instead of auto-bypassing.
    #[arg(long)]
    pub no_bypass: bool,

    /// Disable default Code Mode in generated Claude Code and Codex CLI configurations.
    #[arg(long)]
    pub no_code_mode: bool,

    /// Do not start or query the live gateway; synthesize config from fallback catalog if offline.
    #[arg(long)]
    pub offline: bool,

    /// Print generated configuration to stdout without writing any files.
    #[arg(long)]
    pub print: bool,

    /// Cleanly remove Liftgate-managed settings/provider while preserving unrelated user config.
    #[arg(long, visible_alias = "remove")]
    pub uninstall: bool,
}

impl ConfigArgs {
    #[must_use]
    pub fn default_local() -> Self {
        Self {
            target: ConfigTarget::All,
            global: false,
            dir: None,
            listen: None,
            remote: None,
            api_key: None,
            model: None,
            fast_model: None,
            no_bypass: false,
            no_code_mode: false,
            offline: false,
            print: false,
            uninstall: false,
        }
    }
}
