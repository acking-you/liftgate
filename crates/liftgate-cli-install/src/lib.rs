//! The agent CLIs Liftgate drives as providers that a host may lack (Codex, Grok Build,
//! CodeBuddy Code, Pi, Oh My Pi): the commands their publishers document for installing each,
//! which of them this host can run ([`install_plans`]), and one supervised run of one at a time
//! ([`InstallSlot`]) whose output, progress and outcome the dashboard follows. A run goes through
//! the proxy Liftgate uses, else the one the gateway's environment names, else direct.

mod output;
mod run;
mod slot;

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use liftgate_executable_path::{find_on_path, resolve_omp_binary};
use liftgate_pi_setup::{
    OMP_BUN_INSTALL, OMP_STANDALONE_INSTALL, PI_BUN_INSTALL, PI_MIN_NODE_VERSION, PI_NPM_INSTALL,
    PiCli, Version,
};
use serde::{Deserialize, Serialize};

pub use run::{
    InstallFailure, InstallProxy, InstallSnapshot, InstallState, ProxySource, ProxyView,
};
pub use slot::{InstallSlot, StartError};

const CODEX_NPM_INSTALL: &str = "npm install -g @openai/codex";
const CODEX_BREW_INSTALL: &str = "brew install --cask codex";
const CODEX_SCRIPT_INSTALL: &str = if cfg!(windows) {
    "irm https://chatgpt.com/codex/install.ps1 | iex"
} else {
    "curl -fsSL https://chatgpt.com/codex/install.sh | sh"
};
const GROK_SCRIPT_INSTALL: &str = if cfg!(windows) {
    "irm https://x.ai/cli/unified/install.ps1 | iex"
} else {
    "curl -fsSL https://x.ai/cli/unified/install.sh | bash"
};
const CODEBUDDY_NPM_INSTALL: &str = "npm install -g @tencent-ai/codebuddy-code";
/// The oldest Node.js CodeBuddy Code runs on.
const CODEBUDDY_MIN_NODE_VERSION: Version = Version::new(18, 20, 0);

/// An agent CLI a provider runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CliTool {
    Codex,
    Grok,
    CodeBuddy,
    Pi,
    Omp,
}

impl CliTool {
    /// The program the provider runs.
    #[must_use]
    pub const fn program(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Grok => "grok",
            Self::CodeBuddy => "codebuddy",
            Self::Pi => "pi",
            Self::Omp => "omp",
        }
    }
}

/// How a CLI is installed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallMethod {
    Npm,
    Bun,
    Brew,
    /// The publisher's own install script.
    Script,
}

/// A program an install command runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Program {
    Npm,
    Bun,
    Brew,
    Curl,
    Bash,
    Sh,
    PowerShell,
}

impl Program {
    /// Its name on `PATH`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Npm => "npm",
            Self::Bun => "bun",
            Self::Brew => "brew",
            Self::Curl => "curl",
            Self::Bash => "bash",
            Self::Sh => "sh",
            Self::PowerShell => "powershell",
        }
    }
}

/// Why this host cannot run an install command as it is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Blocked {
    /// A program the command runs is not on `PATH`.
    Missing { program: Program },
    /// The CLI runs on a newer Node.js than the one on `PATH` (`found`: none).
    NodeTooOld {
        found: Option<String>,
        needed: String,
    },
}

impl std::fmt::Display for Blocked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing { program } => write!(f, "`{}` is not on PATH", program.name()),
            Self::NodeTooOld {
                found: Some(found),
                needed,
            } => write!(
                f,
                "it needs Node.js {needed} or later, and PATH has {found}"
            ),
            Self::NodeTooOld {
                found: None,
                needed,
            } => write!(f, "it needs Node.js {needed} or later, and PATH has none"),
        }
    }
}

/// One documented way to install a CLI.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct InstallPlan {
    pub method: InstallMethod,
    /// The command as its publisher documents it, which runs as shown.
    pub command: &'static str,
    /// Why it cannot run here (`None`: it can).
    pub blocked: Option<Blocked>,
}

/// What this host has to install with.
#[derive(Clone, Debug, Default)]
pub struct Host {
    pub npm: bool,
    pub bun: bool,
    pub brew: bool,
    pub curl: bool,
    pub bash: bool,
    pub node: Option<Version>,
    /// What runs a command: `bash` (else `sh`), or PowerShell on Windows.
    pub shell: Option<PathBuf>,
}

impl Host {
    /// Looks on `PATH` and asks `node` for its version. Blocking.
    #[must_use]
    pub fn detect() -> Self {
        let has = |names: &[&str]| find_on_path(names).is_some();
        let (npm, bun, brew): (&[&str], &[&str], &[&str]) = if cfg!(windows) {
            (&["npm.cmd", "npm.exe"], &["bun.exe", "bun.cmd"], &[])
        } else {
            (&["npm"], &["bun"], &["brew"])
        };
        let bash = find_on_path(&["bash"]);
        let shell = if cfg!(windows) {
            find_on_path(&["pwsh.exe", "powershell.exe"])
        } else {
            bash.clone().or_else(|| find_on_path(&["sh"]))
        };
        Self {
            npm: has(npm),
            bun: has(bun),
            brew: !brew.is_empty() && has(brew),
            curl: cfg!(windows) || has(&["curl"]),
            bash: cfg!(windows) || bash.is_some(),
            node: liftgate_pi_setup::node_on_path(),
            shell,
        }
    }

    fn missing(&self, program: Program) -> Option<Blocked> {
        let found = match program {
            Program::Npm => self.npm,
            Program::Bun => self.bun,
            Program::Brew => self.brew,
            Program::Curl => self.curl,
            Program::Bash => self.bash,
            // Windows runs every command in PowerShell.
            Program::Sh => cfg!(windows) || self.shell.is_some(),
            Program::PowerShell => !cfg!(windows) || self.shell.is_some(),
        };
        (!found).then_some(Blocked::Missing { program })
    }

    fn missing_shell(&self) -> Option<Blocked> {
        self.missing(if cfg!(windows) {
            Program::PowerShell
        } else {
            Program::Sh
        })
    }

    fn node_below(&self, needed: Version) -> Option<Blocked> {
        self.node
            .is_none_or(|found| found < needed)
            .then(|| Blocked::NodeTooOld {
                found: self.node.map(|v| v.to_string()),
                needed: needed.to_string(),
            })
    }
}

/// The documented ways to install `tool`, the ones this host can run first, each group in the
/// order that most likely leaves the CLI on the `PATH` Liftgate runs with.
#[must_use]
pub fn install_plans(tool: CliTool, host: &Host) -> Vec<InstallPlan> {
    let plan = |method, command, blocked: Option<Blocked>| InstallPlan {
        method,
        command,
        blocked,
    };
    let npm = |command, node: Option<Version>| {
        let blocked = host
            .missing(Program::Npm)
            .or_else(|| node.and_then(|needed| host.node_below(needed)));
        plan(InstallMethod::Npm, command, blocked)
    };
    let script = |command, shell: Program| {
        let blocked = host
            .missing(Program::Curl)
            .or_else(|| host.missing(shell))
            .or_else(|| host.missing_shell());
        plan(InstallMethod::Script, command, blocked)
    };
    let mut plans = match tool {
        CliTool::Codex => {
            let mut plans = vec![npm(CODEX_NPM_INSTALL, None)];
            if cfg!(target_os = "macos") {
                plans.push(plan(
                    InstallMethod::Brew,
                    CODEX_BREW_INSTALL,
                    host.missing(Program::Brew),
                ));
            }
            plans.push(script(CODEX_SCRIPT_INSTALL, Program::Sh));
            plans
        }
        CliTool::Grok => vec![script(GROK_SCRIPT_INSTALL, Program::Bash)],
        CliTool::CodeBuddy => vec![npm(CODEBUDDY_NPM_INSTALL, Some(CODEBUDDY_MIN_NODE_VERSION))],
        CliTool::Pi => vec![
            npm(PI_NPM_INSTALL, Some(PI_MIN_NODE_VERSION)),
            // Bun installs it, and it still runs on Node.js.
            plan(
                InstallMethod::Bun,
                PI_BUN_INSTALL,
                host.missing(Program::Bun)
                    .or_else(|| host.node_below(PI_MIN_NODE_VERSION)),
            ),
        ],
        CliTool::Omp => {
            let bun = plan(
                InstallMethod::Bun,
                OMP_BUN_INSTALL,
                host.missing(Program::Bun),
            );
            let standalone = script(OMP_STANDALONE_INSTALL, Program::Sh);
            if host.bun {
                vec![bun, standalone]
            } else {
                vec![standalone, bun]
            }
        }
    };
    plans.sort_by_key(|plan| plan.blocked.is_some());
    plans
}

/// Where a CLI was found after an install.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Located {
    /// Where the provider finds it.
    Ready(PathBuf),
    /// In a directory that is not on the `PATH` Liftgate runs with.
    OffPath(PathBuf),
    Missing,
}

/// Finds `tool` where its provider looks for it, else in the directories installers put it.
/// Blocking.
#[must_use]
pub fn locate(tool: CliTool) -> Located {
    let ready = match tool {
        // A `pi` too old for its provider earlier on `PATH` hides the new one.
        CliTool::Pi => liftgate_pi_setup::require_cli(PiCli::Pi, None).ok(),
        CliTool::Omp => resolve_omp_binary(None),
        CliTool::Codex | CliTool::Grok | CliTool::CodeBuddy => {
            let program = tool.program();
            let names: Vec<String> = if cfg!(windows) {
                ["exe", "cmd", "bat"]
                    .iter()
                    .map(|ext| format!("{program}.{ext}"))
                    .collect()
            } else {
                vec![program.to_owned()]
            };
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            find_on_path(&names)
        }
    };
    if let Some(found) = ready {
        return Located::Ready(found);
    }
    install_dirs(tool)
        .into_iter()
        .flat_map(|dir| executable_names(tool).map(move |name| dir.join(name)))
        .find(|candidate| liftgate_executable_path::is_executable_file(candidate))
        .map_or(Located::Missing, Located::OffPath)
}

fn executable_names(tool: CliTool) -> impl Iterator<Item = String> {
    let program = tool.program();
    let extensions: &[&str] = if cfg!(windows) {
        &[".exe", ".cmd", ".bat"]
    } else {
        &[""]
    };
    extensions.iter().map(move |ext| format!("{program}{ext}"))
}

/// The directories the documented installers put a CLI in.
fn install_dirs(tool: CliTool) -> Vec<PathBuf> {
    let home = home_dir();
    let under_home = |parts: &[&str]| {
        home.as_ref()
            .map(|home| parts.iter().fold(home.clone(), |dir, part| dir.join(part)))
    };
    let mut dirs: Vec<PathBuf> = [
        under_home(&[".local", "bin"]),
        under_home(&[".bun", "bin"]),
        under_home(&[".npm-global", "bin"]),
        under_home(&[&format!(".{}", tool.program()), "bin"]),
    ]
    .into_iter()
    .flatten()
    .collect();
    // Where `npm install -g` puts programs, which a prefix of its own may move.
    if matches!(tool, CliTool::Codex | CliTool::CodeBuddy | CliTool::Pi)
        && let Some(bin) = npm_global_bin()
    {
        dirs.insert(0, bin);
    }
    if cfg!(windows) {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            dirs.push(Path::new(&appdata).join("npm"));
        }
    } else {
        dirs.extend(
            [
                "/opt/homebrew/bin",
                "/usr/local/bin",
                "/home/linuxbrew/.linuxbrew/bin",
            ]
            .map(PathBuf::from),
        );
    }
    dirs
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .filter(|home| home.is_dir())
}

/// The directory `npm install -g` puts programs in (`npm prefix -g`, then `bin` but on Windows),
/// when `npm` answers within a few seconds.
fn npm_global_bin() -> Option<PathBuf> {
    const ANSWER_WITHIN: Duration = Duration::from_secs(5);
    let npm = find_on_path(if cfg!(windows) {
        &["npm.cmd", "npm.exe"]
    } else {
        &["npm"]
    })?;
    let mut command = std::process::Command::new(npm);
    // Away from the gateway's directory, whose `.npmrc` could name another prefix.
    if let Some(home) = home_dir() {
        command.current_dir(home);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        /// No console window flashes up for it.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command
        .args(["prefix", "-g"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take();
    // Read on a thread of its own: anything npm left running could hold the pipe open.
    let (said, heard) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut printed = Vec::new();
        if let Some(stdout) = stdout {
            let _ = stdout.take(4096).read_to_end(&mut printed);
        }
        let _ = said.send(printed);
    });
    let printed = heard.recv_timeout(ANSWER_WITHIN).ok();
    let _ = child.kill();
    let _ = child.wait();
    let prefix = PathBuf::from(String::from_utf8(printed?).ok()?.trim());
    if prefix.as_os_str().is_empty() {
        return None;
    }
    Some(if cfg!(windows) {
        prefix
    } else {
        prefix.join("bin")
    })
}
