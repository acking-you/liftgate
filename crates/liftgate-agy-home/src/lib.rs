//! A home of its own for each Antigravity CLI (`agy`) instance, which gives it a sign-in of its
//! own.
//!
//! `agy` keeps its Google sign-in in the system credential store under one fixed entry (the
//! macOS login keychain, the Linux Secret Service, the Windows Credential Manager) and falls
//! back to a file under `~/.gemini/antigravity-cli`. `--gemini-dir` does not move the entry, so
//! instances told apart only by it share the user's own sign-in, and signing one of them in
//! replaces it.
//! An isolated instance therefore runs every `agy` process (`acp`, `acp --login`, `usage`) with
//! its state directory as `HOME` (and `USERPROFILE` on Windows), where `agy` keeps its data
//! (`.gemini`) and its sign-in:
//!
//! - **macOS** finds keychains through `HOME`, so the home gets a keychain of its own,
//!   [`KEYCHAIN`], as its only and default keychain. `agy` then never reaches the user's
//!   keychains, and never finds the default keychain missing, which makes macOS offer to reset
//!   the user's keychain. The keychain has no password and never locks by itself: the home's
//!   owner-only permissions protect it, as they protect `agy`'s own token file.
//! - **Linux**: its session bus address connects nowhere (`disabled:`), so `agy` reaches no
//!   keyring, not even the user's own through the bus D-Bus libraries look for at
//!   `$XDG_RUNTIME_DIR/bus` when no address is set, and keeps the sign-in in its file under
//!   `HOME`.
//! - **Windows**: sets `USERPROFILE` alongside `HOME`, removes `HOMEDRIVE` and `HOMEPATH`, and
//!   sets `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1`, so `agy` skips Windows Credential Manager and
//!   keeps the sign-in in its file under the instance's home.
//!
//! Nothing here reads, copies or inspects a credential: `agy` saves its own sign-in in the home
//! it is given. The user's own `agy` keeps its `HOME`, its data and its sign-in.
//!
//! In any home, the gateway's sessions run with an [`AgySessionFolder`], which keeps what a person
//! set up for `agy`, and `agy`'s own commands, out of them.

use std::io;
use std::path::{Path, PathBuf};

use liftgate_home_links::LinkError;
use liftgate_state_file::StateFileError;

mod folder;
#[cfg(target_os = "macos")]
mod keychain;

pub use folder::{AgySessionFolder, prepare, prepare_command};

/// Whether running `agy` in a home of its own also gives it a sign-in of its own here.
pub const ISOLATES_SIGN_IN: bool = cfg!(any(
    target_os = "macos",
    target_os = "linux",
    target_os = "windows"
));

/// The home's own keychain (macOS), relative to the home.
pub const KEYCHAIN: &str = "Library/Keychains/liftgate-agy.keychain-db";

/// The session bus would hand an isolated `agy` the user's keyring. Unset, its address is
/// looked up again (`$XDG_RUNTIME_DIR/bus`, X11), so it is set to one that connects nowhere.
#[cfg(target_os = "linux")]
const ISOLATION_ENV: &[(&str, &str)] = &[("DBUS_SESSION_BUS_ADDRESS", "disabled:")];
/// Windows Credential Manager belongs to the whole account, so `agy` is told to store its sign-in
/// token as a file under the instance's home instead.
#[cfg(target_os = "windows")]
const ISOLATION_ENV: &[(&str, &str)] = &[("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "1")];
#[cfg(not(any(target_os = "linux", target_os = "windows")))]
const ISOLATION_ENV: &[(&str, &str)] = &[];
/// Variables an isolated `agy` must not inherit: the user's XDG base directories would share
/// their settings and caches with it, and a fixed CoreFoundation home would point it back at the
/// user's preferences.
#[cfg(target_os = "macos")]
const INHERITED: &[&str] = &[
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
    "XDG_CACHE_HOME",
    "CFFIXED_USER_HOME",
];
/// Variables an isolated `agy` must not inherit: the user's XDG base directories and legacy
/// Windows home variables would point it back at the user's home.
#[cfg(target_os = "windows")]
const INHERITED: &[&str] = &[
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
    "XDG_CACHE_HOME",
    "HOMEDRIVE",
    "HOMEPATH",
];
/// Variables an isolated `agy` must not inherit: the user's XDG base directories would share
/// their settings and caches with it.
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
const INHERITED: &[&str] = &[
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
    "XDG_CACHE_HOME",
];

/// The home one isolated `agy` instance runs in: its state directory.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AgyHome {
    dir: PathBuf,
}

/// A home or a session folder that could not be made ready for `agy`.
#[derive(Debug, thiserror::Error)]
pub enum HomeError {
    #[error("failed to create the agy home `{}`", path.display())]
    Dir {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("`security {action}` did not finish for the agy home's keychain")]
    Security {
        action: &'static str,
        #[source]
        source: io::Error,
    },
    #[error("`security {action}` failed for the agy home's keychain ({})", exit_label(*code))]
    SecurityExit {
        action: &'static str,
        code: Option<i32>,
    },
    #[error(transparent)]
    State(#[from] StateFileError),
    #[error(transparent)]
    Link(#[from] LinkError),
    #[error("`agy agents` gave no answer")]
    ListAgents(#[source] io::Error),
    /// It would run its own main agent instead, and say nothing.
    #[error(
        "this agy does not take Liftgate's agents, so its own tools would work on the gateway host. Update it with `lg agy update`. If that does not help, update Liftgate"
    )]
    NoAgents,
}

impl HomeError {
    /// Whether this `agy` did not show that it can keep its own tools out of a session. Another
    /// one may.
    #[must_use]
    pub const fn refuses_agy(&self) -> bool {
        matches!(self, Self::ListAgents(_) | Self::NoAgents)
    }
}

fn exit_label(code: Option<i32>) -> String {
    code.map_or_else(
        || "terminated by a signal".to_owned(),
        |code| format!("exit status {code}"),
    )
}

impl AgyHome {
    #[must_use]
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Gives `cmd`, an `agy` process of the instance, the home's environment: `HOME` (and
    /// `USERPROFILE` on Windows), none of the user's own home or XDG variables, no session bus on
    /// Linux, and file token storage on Windows.
    pub fn apply_env(&self, cmd: &mut std::process::Command) {
        let (set, remove) = self.env_overrides();
        for key in remove {
            cmd.env_remove(key);
        }
        for (key, value) in set {
            cmd.env(key, value);
        }
    }

    /// Returns `(env_set, env_remove)` pairs isolating an `agy` child inside this home.
    #[must_use]
    pub fn env_overrides(&self) -> (Vec<(String, String)>, Vec<String>) {
        // A shell key must never pass verification in an empty home or
        // silently take precedence over this account in the CLI, App or ACP.
        let remove = INHERITED
            .iter()
            .copied()
            .chain([
                "AGY_API_KEY",
                "GEMINI_API_KEY",
                "GOOGLE_API_KEY",
                "GOOGLE_APPLICATION_CREDENTIALS",
            ])
            .map(str::to_owned)
            .collect();
        let home_str = self.dir.display().to_string();
        let mut set = vec![("HOME".to_owned(), home_str.clone())];
        #[cfg(target_os = "windows")]
        set.push(("USERPROFILE".to_owned(), home_str));
        for (key, value) in ISOLATION_ENV {
            set.push(((*key).to_owned(), (*value).to_owned()));
        }
        (set, remove)
    }

    /// Makes the home ready for `agy`: the directory, owner-only on Unix, and on macOS the home's
    /// own keychain, created once and unlocked again after a restart locked it. Blocking: call it
    /// off the async workers. Safe to repeat, also while another process prepares the same home.
    pub fn prepare(&self) -> Result<(), HomeError> {
        create_private_dir(&self.dir)?;
        #[cfg(target_os = "macos")]
        keychain::prepare(&self.dir)?;
        Ok(())
    }
}

fn create_private_dir(dir: &Path) -> Result<(), HomeError> {
    let failed = |source| HomeError::Dir {
        path: dir.to_path_buf(),
        source,
    };
    std::fs::create_dir_all(dir).map_err(failed)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).map_err(failed)?;
    }
    Ok(())
}
