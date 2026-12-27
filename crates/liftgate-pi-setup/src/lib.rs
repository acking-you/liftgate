//! Whether this host has a Pi (`pi`) new enough and Oh My Pi (`omp`), and what to do when it has
//! not: the version of the `pi` found, the Node.js on `PATH`, and the commands that install or
//! upgrade them. A Pi older than 1.9 has no `pi auth login` (it would send the words to a model
//! as a prompt), and Pi 1.9 from npm needs a Node.js many hosts do not have yet; Oh My Pi needs
//! none. Only `pi` and its version decide whether Pi can run: its own installer brings a Node.js
//! that is not on `PATH`.

use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use liftgate_executable_path::{
    canonicalize_clean, find_on_path, resolve_omp_binary, resolve_pi_binary,
};

/// The oldest Pi with `pi auth login` and the RPC mode Liftgate drives.
pub const PI_MIN_VERSION: Version = Version::new(1, 9, 0);
/// The oldest Node.js that Pi runs on (its `engines.node`).
pub const PI_MIN_NODE_VERSION: Version = Version::new(22, 19, 0);

const PI_PACKAGE: &str = "@earendil-works/pi-coding-agent";
/// The package Pi was published as before 1.9, whose versions are all older.
const PI_LEGACY_PACKAGE: &str = "@mariozechner/pi-coding-agent";
/// Installs Pi from npm.
pub const PI_NPM_INSTALL: &str = "npm install -g @earendil-works/pi-coding-agent@latest";
/// Installs Pi with Bun (it still runs on Node.js).
pub const PI_BUN_INSTALL: &str = "bun install -g @earendil-works/pi-coding-agent@latest";
/// Installs Oh My Pi with Bun.
pub const OMP_BUN_INSTALL: &str = "bun install -g @oh-my-pi/pi-coding-agent";
/// Oh My Pi's own installer.
pub const OMP_STANDALONE_INSTALL: &str = if cfg!(windows) {
    "irm https://omp.sh/install.ps1 | iex"
} else {
    "curl -fsSL https://omp.sh/install | sh"
};

/// A `major.minor.patch` version, as `--version` prints it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl Version {
    #[must_use]
    pub const fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    /// Reads the first word of `output` (`v20.20.1`, `1.9.1`, `22.19.0-nightly.1`).
    #[must_use]
    pub fn parse(output: &str) -> Option<Self> {
        let word = output.split_whitespace().next()?;
        let numbers = word
            .trim_start_matches(['v', 'V'])
            .split(['-', '+'])
            .next()?;
        let mut parts = numbers.split('.').map(str::parse);
        let major = parts.next()?.ok()?;
        let minor = parts.next().unwrap_or(Ok(0)).ok()?;
        let patch = parts.next().unwrap_or(Ok(0)).ok()?;
        Some(Self::new(major, minor, patch))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// One of the two CLIs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PiCli {
    Pi,
    Omp,
}

impl PiCli {
    /// The CLI's program name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Pi => "pi",
            Self::Omp => "omp",
        }
    }
}

/// What this host has of Pi, Oh My Pi and what they run on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PiSetup {
    /// The command the instance asked about is configured to run, when it names a path.
    pub configured: Option<PathBuf>,
    pub pi: Option<PathBuf>,
    /// The version of `pi`, when it could be read.
    pub pi_version: Option<Version>,
    pub omp: Option<PathBuf>,
    /// The Node.js on `PATH`, which is the one `pi` starts on.
    pub node_version: Option<Version>,
    /// Whether `bun` is on `PATH`, to install with.
    pub bun: bool,
    /// The command that installs a Node.js new enough for Pi, with the version manager this
    /// host has.
    pub node_upgrade_command: &'static str,
}

impl PiSetup {
    /// Looks for `pi` and `omp` (`explicit` being the instance's configured command for `cli`),
    /// and checks the runtime versions. Only Pi needs to run `pi --version`; an absent
    /// Oh My Pi must not start a different provider. Blocking, with a short deadline.
    #[must_use]
    pub fn detect(cli: PiCli, explicit: Option<&Path>) -> Self {
        let of = |wanted: PiCli| explicit.filter(|_| cli == wanted);
        let pi = resolve_pi_binary(of(PiCli::Pi));
        let pi_version = match cli {
            PiCli::Pi => pi.as_deref().and_then(pi_version),
            PiCli::Omp => None,
        };
        Self::with_pi(explicit, pi, pi_version, resolve_omp_binary(of(PiCli::Omp)))
    }

    fn with_pi(
        explicit: Option<&Path>,
        pi: Option<PathBuf>,
        pi_version: Option<Version>,
        omp: Option<PathBuf>,
    ) -> Self {
        Self {
            configured: explicit
                .filter(|path| path.components().count() > 1)
                .map(Path::to_path_buf),
            pi,
            pi_version,
            omp,
            node_version: node_on_path(),
            bun: find_on_path(BUN_NAMES).is_some(),
            node_upgrade_command: node_upgrade_command(),
        }
    }

    /// Whether the Node.js on `PATH` runs Pi.
    #[must_use]
    pub fn node_runs_pi(&self) -> bool {
        self.node_version
            .is_some_and(|found| found >= PI_MIN_NODE_VERSION)
    }

    /// The command that installs Pi, and another when `bun` could too.
    #[must_use]
    pub fn pi_install_commands(&self) -> (&'static str, Option<&'static str>) {
        (PI_NPM_INSTALL, self.bun.then_some(PI_BUN_INSTALL))
    }

    /// The commands that install Oh My Pi, the one this host is readier for first.
    #[must_use]
    pub const fn omp_install_commands(&self) -> (&'static str, &'static str) {
        if self.bun {
            (OMP_BUN_INSTALL, OMP_STANDALONE_INSTALL)
        } else {
            (OMP_STANDALONE_INSTALL, OMP_BUN_INSTALL)
        }
    }

    /// Why `cli` cannot run here, for an error message.
    #[must_use]
    pub fn problem(&self, cli: PiCli) -> String {
        let found = match cli {
            PiCli::Pi => &self.pi,
            PiCli::Omp => &self.omp,
        };
        match (&self.configured, found, self.pi_version) {
            (_, Some(_), Some(version)) if cli == PiCli::Pi => format!(
                "the installed `pi` is {version}, and Liftgate needs Pi {PI_MIN_VERSION} or later"
            ),
            (Some(configured), None, _) => {
                format!("`{}` is not an executable file", configured.display())
            }
            _ => format!("`{}` is not installed", cli.name()),
        }
    }

    /// What to run so that `cli` can, then signing `provider_id` in with the `bin` CLI.
    #[must_use]
    pub fn hint(&self, cli: PiCli, bin: &str, provider_id: &str) -> String {
        let login = format!("`{bin} provider login {provider_id}`");
        let (omp_install, omp_other) = self.omp_install_commands();
        if cli == PiCli::Omp {
            return format!(
                "Install Oh My Pi with `{omp_install}` (or `{omp_other}`), then run {login}."
            );
        }
        let (pi_install, pi_other) = self.pi_install_commands();
        if self.node_runs_pi() {
            let other = pi_other.map_or_else(String::new, |other| format!(" (or `{other}`)"));
            return format!(
                "Install Pi {PI_MIN_VERSION} or later with `{pi_install}`{other}, then run {login}."
            );
        }
        let node = self.node_version.map_or_else(
            || "none is on PATH".to_owned(),
            |found| format!("this host has {found}"),
        );
        let omp = if self.omp.is_some() {
            format!(
                "Oh My Pi (`omp`) is installed and needs no Node.js: run `{bin} provider login omp`."
            )
        } else {
            format!(
                "Oh My Pi (`omp`) needs no Node.js: install it with `{omp_install}`, then run `{bin} provider login omp`."
            )
        };
        format!(
            "Pi {PI_MIN_VERSION} needs Node.js {PI_MIN_NODE_VERSION} or later, and {node}. {omp} Or upgrade Node.js and install Pi with `{} && {pi_install}`, then run {login}.",
            self.node_upgrade_command
        )
    }
}

/// The version of the Node.js on `PATH`, when it prints one within a moment. Blocking.
#[must_use]
pub fn node_on_path() -> Option<Version> {
    find_on_path(NODE_NAMES).and_then(|node| printed_version(&node, NODE_VERSION_TIMEOUT))
}

/// The `cli` an instance runs (`explicit` being its configured command), or what the host has
/// when it cannot run: `omp` missing, or `pi` missing or older than [`PI_MIN_VERSION`]. Blocking,
/// like [`PiSetup::detect`], which a host that can run it is spared.
pub fn require_cli(cli: PiCli, explicit: Option<&Path>) -> Result<PathBuf, Box<PiSetup>> {
    match cli {
        PiCli::Omp => {
            resolve_omp_binary(explicit).ok_or_else(|| Box::new(PiSetup::detect(cli, explicit)))
        }
        PiCli::Pi => {
            let pi = resolve_pi_binary(explicit);
            let version = pi.as_deref().and_then(pi_version);
            match pi {
                Some(pi) if version.is_none_or(|found| found >= PI_MIN_VERSION) => Ok(pi),
                pi => Err(Box::new(PiSetup::with_pi(
                    explicit,
                    pi,
                    version,
                    resolve_omp_binary(None),
                ))),
            }
        }
    }
}

const NODE_NAMES: &[&str] = if cfg!(windows) {
    &["node.exe", "node.cmd"]
} else {
    &["node"]
};
const BUN_NAMES: &[&str] = if cfg!(windows) {
    &["bun.exe", "bun.cmd"]
} else {
    &["bun"]
};

const NODE_VERSION_TIMEOUT: Duration = Duration::from_millis(1500);
const PI_VERSION_TIMEOUT: Duration = Duration::from_secs(4);
const PACKAGE_JSON_MAX_BYTES: u64 = 16 * 1024;

/// The version of the Pi at `pi`: its package's when the package is found beside it (no process
/// started), else what `pi --version` prints.
#[must_use]
pub fn pi_version(pi: &Path) -> Option<Version> {
    packaged_pi_version(pi).or_else(|| printed_version(pi, PI_VERSION_TIMEOUT))
}

/// The version in the `package.json` of the Pi package `pi` belongs to (under either name it was
/// published as): beside the script a symlink in a `bin` directory points to, or under the
/// `node_modules` beside a Windows shim.
fn packaged_pi_version(pi: &Path) -> Option<Version> {
    #[derive(serde::Deserialize)]
    struct Package {
        name: String,
        version: String,
    }
    let script = canonicalize_clean(pi);
    let above_script = script.ancestors().skip(1).take(3).map(Path::to_path_buf);
    let beside_shim = [PI_PACKAGE, PI_LEGACY_PACKAGE]
        .into_iter()
        .filter_map(|package| Some(pi.parent()?.join("node_modules").join(package)));
    above_script.chain(beside_shim).find_map(|dir| {
        let mut raw = String::new();
        std::fs::File::open(dir.join("package.json"))
            .ok()?
            .take(PACKAGE_JSON_MAX_BYTES)
            .read_to_string(&mut raw)
            .ok()?;
        let package: Package = serde_json::from_str(&raw).ok()?;
        [PI_PACKAGE, PI_LEGACY_PACKAGE]
            .contains(&package.name.as_str())
            .then(|| Version::parse(&package.version))
            .flatten()
    })
}

/// What `program --version` prints, when it prints it and exits well within `timeout`.
fn printed_version(program: &Path, timeout: Duration) -> Option<Version> {
    let mut cmd = Command::new(program);
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(target_os = "macos")]
    let (mut child, _group) = {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
        let child = liftgate_process_group::spawn_std_group(cmd).ok()?;
        let group = liftgate_process_group::ProcessGroupGuard::attach_std(&child).ok()?;
        (child, group)
    };
    #[cfg(not(target_os = "macos"))]
    let mut child = cmd.spawn().ok()?;
    let deadline = Instant::now() + timeout;
    // Read on a thread of its own, once: a read waits on anything the launcher left running with
    // the pipe open, which no deadline here could end.
    let mut stdout = child.stdout.take()?;
    let (said, heard) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut printed = [0_u8; 64];
        let len = stdout.read(&mut printed).unwrap_or(0);
        let _ = said.send((printed, len));
    });
    let printed = heard.recv_timeout(timeout).ok();
    let exited_well = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(15)),
            Ok(None) | Err(_) => break false,
        }
    };
    if !exited_well {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    }
    let (printed, len) = printed?;
    Version::parse(&String::from_utf8_lossy(printed.get(..len)?))
}

/// The command that installs a Node.js new enough for Pi with the version manager this host
/// has, else with the one its system offers.
fn node_upgrade_command() -> &'static str {
    let set = |var| std::env::var_os(var).is_some();
    let has = |tool: &str| {
        let names = [
            format!("{tool}.exe"),
            format!("{tool}.cmd"),
            tool.to_owned(),
        ];
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let on_this_system = if cfg!(windows) {
            names.get(..2)
        } else {
            names.get(2..)
        };
        on_this_system.is_some_and(|names| find_on_path(names).is_some())
    };
    // The operator PTY has no shell startup files. Load the manager and
    // activate Node in this shell before the following npm command runs.
    // Only static commands travel to the client. Paths stay in the shell.
    let has_file = |var, file: &str| {
        std::env::var_os(var).is_some_and(|dir| Path::new(&dir).join(file).is_file())
    };
    if cfg!(windows) && (set("NVM_HOME") || has("nvm")) {
        "nvm install 22.19.0 && nvm use 22.19.0"
    } else if cfg!(unix) && has_file("NVM_DIR", "nvm.sh") {
        r#". "$NVM_DIR/nvm.sh" && nvm install 22 && nvm use 22 && nvm alias default 22"#
    } else if cfg!(unix) && has_file("XDG_CONFIG_HOME", "nvm/nvm.sh") {
        r#"export NVM_DIR="$XDG_CONFIG_HOME/nvm" && . "$NVM_DIR/nvm.sh" && nvm install 22 && nvm use 22 && nvm alias default 22"#
    } else if cfg!(unix) && has_file("HOME", ".nvm/nvm.sh") {
        r#"export NVM_DIR="$HOME/.nvm" && . "$NVM_DIR/nvm.sh" && nvm install 22 && nvm use 22 && nvm alias default 22"#
    } else if cfg!(unix) && has("fnm") {
        r#"eval "$(fnm env --shell bash)" && fnm install 22 && fnm default 22 && fnm use 22"#
    } else if cfg!(windows) && (set("FNM_DIR") || has("fnm")) {
        "fnm install 22 && fnm default 22"
    } else if set("VOLTA_HOME") || has("volta") {
        "volta install node@22"
    } else if has("mise") {
        "mise use -g node@22"
    } else if cfg!(target_os = "macos") && has("brew") {
        r#"brew install node@22 && export PATH="$(brew --prefix node@22)/bin:$PATH""#
    } else if cfg!(windows) {
        "winget install OpenJS.NodeJS.LTS"
    } else if cfg!(target_os = "macos") {
        r#"export NVM_DIR="${NVM_DIR:-$HOME/.nvm}" && mkdir -p "$NVM_DIR" && curl -fsSL https://raw.githubusercontent.com/nvm-sh/nvm/v0.40.3/install.sh | bash && . "$NVM_DIR/nvm.sh" && nvm install 22 && nvm use 22"#
    } else {
        r#"export FNM_DIR="${FNM_DIR:-$HOME/.local/share/fnm}" && curl -fsSL https://fnm.vercel.app/install | bash -s -- --install-dir "$FNM_DIR" && export PATH="$FNM_DIR:$PATH" && eval "$(fnm env --shell bash)" && fnm install 22 && fnm default 22 && fnm use 22"#
    }
}
