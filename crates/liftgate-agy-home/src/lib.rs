//! A home of its own for each Antigravity CLI (`agy`) instance, which gives it a sign-in of its
//! own.
//!
//! `agy` keeps its Google sign-in in the system credential store under one fixed entry (the
//! macOS login keychain, the Linux Secret Service, the Windows Credential Manager) and falls
//! back to a file under `~/.gemini/antigravity-cli`. `--gemini-dir` moves neither, so instances
//! told apart only by it share the user's own sign-in, and signing one of them in replaces it.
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

use std::io;
use std::path::{Path, PathBuf};

#[cfg(target_os = "macos")]
mod keychain;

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

/// A home that could not be made ready for `agy`.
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
        for key in INHERITED {
            cmd.env_remove(key);
        }
        cmd.env("HOME", &self.dir);
        #[cfg(target_os = "windows")]
        cmd.env("USERPROFILE", &self.dir);
        for (key, value) in ISOLATION_ENV {
            cmd.env(key, value);
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(label: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        std::env::temp_dir().join(format!(
            "liftgate-agy-home-{label}-{}-{nanos}",
            std::process::id()
        ))
    }

    #[test]
    fn agy_sees_only_the_home() {
        let mut cmd = std::process::Command::new("agy");
        AgyHome::new("/state/providers/agy-2").apply_env(&mut cmd);
        let env: std::collections::HashMap<_, _> = cmd.get_envs().collect();
        let value = |key: &str| env.get(std::ffi::OsStr::new(key)).copied();
        assert_eq!(
            value("HOME"),
            Some(Some(std::ffi::OsStr::new("/state/providers/agy-2")))
        );
        for key in [
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "XDG_STATE_HOME",
            "XDG_CACHE_HOME",
        ] {
            assert_eq!(value(key), Some(None), "{key} is removed");
        }
        // Set, not removed: unset, D-Bus libraries would find the user's own bus.
        #[cfg(target_os = "linux")]
        assert_eq!(
            value("DBUS_SESSION_BUS_ADDRESS"),
            Some(Some(std::ffi::OsStr::new("disabled:")))
        );
        #[cfg(target_os = "windows")]
        {
            assert_eq!(
                value("USERPROFILE"),
                Some(Some(std::ffi::OsStr::new("/state/providers/agy-2")))
            );
            assert_eq!(
                value("AGY_CLI_FORCE_FILE_TOKEN_STORAGE"),
                Some(Some(std::ffi::OsStr::new("1")))
            );
            for key in ["HOMEDRIVE", "HOMEPATH"] {
                assert_eq!(value(key), Some(None), "{key} is removed");
            }
        }
    }

    #[test]
    fn preparing_makes_an_owner_only_home_and_repeats() {
        let root = scratch("dir");
        let home = AgyHome::new(root.join("agy-2"));
        home.prepare().unwrap();
        home.prepare().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(home.dir()).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
