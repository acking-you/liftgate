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
use liftgate_process_group::{ProcessGroupGuard, configure_command_session};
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

/// How to run the publisher's scripts in a freshly opened host terminal.
/// Windows PTYs start cmd.exe, while the script plans use PowerShell syntax.
#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum InstallTerminal {
    Posix,
    Cmd,
    PowerShell,
    Pwsh,
}

impl Host {
    #[must_use]
    pub fn install_terminal(&self) -> InstallTerminal {
        if !cfg!(windows) {
            return InstallTerminal::Posix;
        }
        match self.shell.as_deref().and_then(Path::file_stem) {
            Some(name) if name.eq_ignore_ascii_case("pwsh") => InstallTerminal::Pwsh,
            Some(_) => InstallTerminal::PowerShell,
            None => InstallTerminal::Cmd,
        }
    }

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
    let path_dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();
    off_path(tool, install_dirs(tool), &path_dirs)
}

/// The first `tool` in `dirs` that is not on `path_dirs` (what is on it was looked at already)
/// and that its provider could run: a `pi` older than Pi's provider takes is not one.
fn off_path(tool: CliTool, dirs: Vec<PathBuf>, path_dirs: &[PathBuf]) -> Located {
    dirs.into_iter()
        .filter(|dir| !path_dirs.contains(dir))
        .flat_map(|dir| executable_names(tool).map(move |name| dir.join(name)))
        .filter(|candidate| liftgate_executable_path::is_executable_file(candidate))
        .find(|candidate| match tool {
            CliTool::Pi => liftgate_pi_setup::require_cli(PiCli::Pi, Some(candidate)).is_ok(),
            CliTool::Codex | CliTool::Grok | CliTool::CodeBuddy | CliTool::Omp => true,
        })
        .map_or(Located::Missing, Located::OffPath)
}

/// Where an instance's CLI is (`found`): its own command when it has one, else the program on
/// `PATH`. When its own command is not there, `host` is where this host has the program, which
/// the instance does not run until its command changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstanceCli {
    pub found: Option<PathBuf>,
    pub host: Option<PathBuf>,
}

/// [`InstanceCli`] for `program` and the instance's `configured` command, `which` looking a
/// command up as the provider does.
pub fn instance_cli(
    program: &str,
    configured: Option<&str>,
    which: impl Fn(&str) -> Option<PathBuf>,
) -> InstanceCli {
    match configured {
        None => InstanceCli {
            found: which(program),
            host: None,
        },
        Some(command) => {
            let found = which(command);
            let host = if found.is_none() {
                which(program)
            } else {
                None
            };
            InstanceCli { found, host }
        }
    }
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

/// The directory `npm install -g` puts programs in: as npm itself says, else as it works it out.
fn npm_global_bin() -> Option<PathBuf> {
    let prefix = find_on_path(if cfg!(windows) {
        &["npm.cmd", "npm.exe"]
    } else {
        &["npm"]
    })
    .and_then(|npm| npm_prefix(&npm))
    .or_else(guessed_npm_prefix)?;
    Some(if cfg!(windows) {
        prefix
    } else {
        prefix.join("bin")
    })
}

/// How long npm may take to say its prefix.
const NPM_PREFIX_TIMEOUT: Duration = Duration::from_secs(5);

/// The global prefix `npm` says it installs under (`npm prefix -g`), which every configuration of
/// its (`.npmrc` variables included) has decided; nothing when it does not say within
/// [`NPM_PREFIX_TIMEOUT`]. Called off the async workers (as [`locate`] is): it waits for npm.
fn npm_prefix(npm: &Path) -> Option<PathBuf> {
    let probe = ask_npm_prefix(npm.to_path_buf());
    match tokio::runtime::Handle::try_current() {
        Ok(runtime) => runtime.block_on(probe),
        Err(_) => tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .ok()?
            .block_on(probe),
    }
}

/// [`npm_prefix`]: npm runs in a process group of its own, which is ended however the probe ends,
/// so nothing it started outlives it or keeps its output open.
async fn ask_npm_prefix(npm: PathBuf) -> Option<PathBuf> {
    use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, BufReader};
    /// How much of what it prints is read.
    const MAX_BYTES: u64 = 4096;
    let mut cmd = tokio::process::Command::new(&npm);
    cmd.args(["prefix", "-g"])
        // Where the install runs, so a project's `.npmrc` counts no more for one than the other.
        .current_dir(home_dir().unwrap_or_else(std::env::temp_dir))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    configure_command_session(&mut cmd);
    let mut child = cmd.spawn().ok()?;
    // Dropped, it ends the group; without it the child is killed as it is dropped.
    let group = ProcessGroupGuard::attach(&child).ok()?;
    let stdout = child.stdout.take()?;
    let said = tokio::time::timeout(NPM_PREFIX_TIMEOUT, async {
        // Its one line, not the end of its output: something npm left running may hold that.
        let mut line = String::new();
        BufReader::new(stdout.take(MAX_BYTES))
            .read_line(&mut line)
            .await
            .ok()?;
        child.wait().await.ok()?.success().then_some(line)
    })
    .await
    .ok()
    .flatten();
    group.terminate_now();
    drop(group);
    let prefix = PathBuf::from(said?.trim());
    prefix.is_absolute().then_some(prefix)
}

/// The global prefix as npm works it out, for a host where npm could not be asked: the
/// environment's, else `~/.npmrc`'s, else the one of the `node` on `PATH`.
fn guessed_npm_prefix() -> Option<PathBuf> {
    /// How much of `~/.npmrc` is read.
    const NPMRC_MAX_BYTES: u64 = 64 * 1024;
    let from_env = ["npm_config_prefix", "NPM_CONFIG_PREFIX"]
        .iter()
        .find_map(|key| std::env::var_os(key).filter(|value| !value.is_empty()))
        .map(PathBuf::from);
    let from_npmrc = || {
        let home = home_dir()?;
        let mut text = String::new();
        std::fs::File::open(home.join(".npmrc"))
            .ok()?
            .take(NPMRC_MAX_BYTES)
            .read_to_string(&mut text)
            .ok()?;
        npmrc_prefix(&text, &home, |name| std::env::var(name).ok())
    };
    // On Windows npm's own default (`%APPDATA%\npm`) is among the directories already.
    let from_node = || {
        if cfg!(windows) {
            return None;
        }
        // `<prefix>/bin/node`.
        let node = find_on_path(&["node"])?;
        Some(node.parent()?.parent()?.to_path_buf())
    };
    from_env.or_else(from_npmrc).or_else(from_node)
}

/// The `prefix` an `.npmrc` sets, with `${VAR}` replaced by `var(VAR)` and a leading `~/` by
/// `home`, as npm reads it; nothing when that is not an absolute path.
fn npmrc_prefix(text: &str, home: &Path, var: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let value = text.lines().rev().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        (key.trim() == "prefix").then(|| value.trim().trim_matches(['"', '\'']).to_owned())
    })?;
    let mut expanded = String::with_capacity(value.len());
    let mut rest = value.as_str();
    while let Some(start) = rest.find("${") {
        let (before, after) = rest.split_at(start);
        expanded.push_str(before);
        let after = after.get(2..)?;
        let end = after.find('}')?;
        // npm leaves an unset variable as it is written.
        let name = after.get(..end)?;
        match var(name) {
            Some(value) => expanded.push_str(&value),
            None => {
                expanded.push_str("${");
                expanded.push_str(name);
                expanded.push('}');
            }
        }
        rest = after.get(end + 1..)?;
    }
    expanded.push_str(rest);
    let prefix = match expanded.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None => PathBuf::from(expanded),
    };
    prefix.is_absolute().then_some(prefix)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn npmrc_prefix_expands_variables() {
        let home = std::env::temp_dir();
        let var = |name: &str| (name == "HOME").then(|| home.display().to_string());
        assert_eq!(
            npmrc_prefix("prefix=${HOME}/custom-bin-prefix\n", &home, var),
            Some(home.join("custom-bin-prefix"))
        );
        assert_eq!(
            npmrc_prefix("prefix = ~/.npm-global\n", &home, var),
            Some(home.join(".npm-global"))
        );
        // Unset, it stays as written, which is no absolute path.
        assert_eq!(npmrc_prefix("prefix=${NOPE}/x\n", &home, var), None);
    }

    /// An npm that answers and leaves a process holding its output: the answer is taken at once,
    /// and the process is gone with the probe.
    #[cfg(target_os = "linux")]
    #[test]
    fn npm_prefix_ends_what_npm_left_running() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = std::env::temp_dir().join(format!("lg-npm-probe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let npm = root.join("npm");
        let pid_file = root.join("left.pid");
        let setup = || -> std::io::Result<()> {
            std::fs::create_dir_all(&root)?;
            std::fs::write(
                &npm,
                format!(
                    "#!/bin/sh\necho /opt/npm-global\nsleep 30 &\necho $! > '{}'\n",
                    pid_file.display()
                ),
            )?;
            std::fs::set_permissions(&npm, std::fs::Permissions::from_mode(0o755))
        };
        assert!(setup().is_ok());

        let started = std::time::Instant::now();
        assert_eq!(npm_prefix(&npm), Some(PathBuf::from("/opt/npm-global")));
        assert!(started.elapsed() < NPM_PREFIX_TIMEOUT);

        let left = std::fs::read_to_string(&pid_file).unwrap_or_default();
        let alive = || {
            std::fs::read_to_string(format!("/proc/{}/stat", left.trim()))
                .is_ok_and(|stat| !stat.contains(") Z "))
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while alive() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!left.trim().is_empty() && !alive(), "pid {left}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn instance_cli_tells_the_host_from_the_instance() {
        let stub = PathBuf::from("/opt/stub/bin/codex");
        let which = |command: &str| (command == "codex").then(|| stub.clone());
        // The instance runs the default command, which this host has.
        assert_eq!(
            instance_cli("codex", None, which),
            InstanceCli {
                found: Some(stub.clone()),
                host: None
            }
        );
        // Its own command is missing: the host has Codex, which the instance does not run.
        assert_eq!(
            instance_cli("codex", Some("/missing/codex"), which),
            InstanceCli {
                found: None,
                host: Some(stub)
            }
        );
    }

    /// A `pi` installed off `PATH` whose package is older than Pi's provider takes.
    #[cfg(unix)]
    #[test]
    fn an_outdated_pi_off_path_is_not_found() {
        use std::os::unix::fs::{PermissionsExt as _, symlink};
        let root = std::env::temp_dir().join(format!("lg-pi-shim-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let package = root.join("lib/node_modules/@earendil-works/pi-coding-agent");
        let bin = root.join("bin");
        let setup = || -> std::io::Result<()> {
            std::fs::create_dir_all(package.join("dist"))?;
            std::fs::create_dir_all(&bin)?;
            let script = package.join("dist/cli.js");
            std::fs::write(&script, "#!/bin/sh\necho 1.0.0\n")?;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))?;
            symlink(&script, bin.join("pi"))
        };
        let write_version = |version: &str| {
            std::fs::write(
                package.join("package.json"),
                format!(r#"{{"name":"@earendil-works/pi-coding-agent","version":"{version}"}}"#),
            )
        };
        assert!(setup().is_ok());

        assert!(write_version("1.0.0").is_ok());
        assert_eq!(
            off_path(CliTool::Pi, vec![bin.clone()], &[]),
            Located::Missing
        );

        assert!(write_version("99.0.0").is_ok());
        assert_eq!(
            off_path(CliTool::Pi, vec![bin.clone()], &[]),
            Located::OffPath(bin.join("pi"))
        );
        // On `PATH` it was looked at already, and is not one installed elsewhere.
        assert_eq!(
            off_path(CliTool::Pi, vec![bin.clone()], std::slice::from_ref(&bin)),
            Located::Missing
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
