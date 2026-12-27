use super::*;

#[derive(Clone, Debug, Subcommand)]
pub enum InstallCommand {
    /// Install or update Liftgate Sidebar for the current user.
    Sidebar(SidebarInstallArgs),
}

#[derive(Clone, Debug, Subcommand)]
pub enum UninstallCommand {
    /// Remove Liftgate Sidebar. Use --purge to also remove preferences.
    Sidebar(SidebarUninstallArgs),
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
    /// Install the verified bundle first if missing.
    #[arg(long)]
    pub install: bool,

    /// Target local gateway socket address override.
    #[arg(long, visible_alias = "port", value_parser = crate::parse_listen)]
    pub listen: Option<SocketAddr>,

    /// Use a remote gateway by saved name, IP, HTTPS URL, or legacy host:port.
    #[arg(long, conflicts_with = "listen")]
    pub remote: Option<String>,

    /// Initial dock placement (`auto`, `top`, `bottom-right`).
    #[arg(long, value_enum, ignore_case = true)]
    pub edge: Option<SidebarDockEdge>,

    /// Preferred UI language (`auto`, `zh`, `en`). Defaults to following OS locale.
    #[arg(
        long,
        visible_alias = "locale",
        env = "LIFTGATE_LANG",
        value_enum,
        ignore_case = true
    )]
    pub lang: Option<SidebarLang>,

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
    #[arg(short = 'c', long, conflicts_with_all = ["launch", "force"])]
    pub check: bool,

    /// Install a specific GitHub release tag (for example `sidebar-v0.1.0` or `0.1.0`).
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
        default_value = management::DEFAULT_RELEASE_REPO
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

impl SidebarInstallArgs {
    /// Apply the same release source to the implicit install in `lg sidebar --install`.
    #[must_use]
    pub fn for_launch() -> Self {
        Self {
            repo: management::default_release_repo(),
            base_url: std::env::var("LIFTGATE_SIDEBAR_RELEASE_BASE_URL").ok(),
            ..Self::default()
        }
    }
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
