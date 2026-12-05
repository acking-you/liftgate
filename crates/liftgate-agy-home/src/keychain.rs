//! The home's own keychain, kept with Apple's `security` tool run under that `HOME`, so it reads
//! and writes only that home's keychain list, never the user's.

use std::ffi::OsStr;
use std::io;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::{HomeError, KEYCHAIN};

const SECURITY: &str = "/usr/bin/security";
/// Written once every setup step has succeeded: until then each preparation runs them all again.
const READY: &str = "Library/Keychains/.liftgate-ready";
/// How long one `security` call may take.
const CALL_TIMEOUT: Duration = Duration::from_secs(15);
/// One preparation at a time in this process, so two never both create a keychain.
static PREPARING: Mutex<()> = Mutex::new(());

/// Sets the home's keychain up, as the home's only and default keychain, until that has fully
/// succeeded once, and unlocks it.
/// The keychain is not named `login`: macOS unlocks a login keychain only with the account's
/// own password.
pub(crate) fn prepare(home: &Path) -> Result<(), HomeError> {
    let _one = PREPARING.lock().unwrap_or_else(PoisonError::into_inner);
    let keychain = home.join(KEYCHAIN);
    for dir in ["Library/Keychains", "Library/Preferences"] {
        let dir = home.join(dir);
        std::fs::create_dir_all(&dir).map_err(|source| HomeError::Dir { path: dir, source })?;
    }
    let ready = home.join(READY);
    if !ready.is_file() {
        set_up(home, &keychain)?;
        std::fs::write(&ready, b"").map_err(|source| HomeError::Dir {
            path: ready.clone(),
            source,
        })?;
    }
    // Locked, the keychain would make `agy` ask for its password in a dialog.
    security(
        home,
        "unlock-keychain",
        &["-p".as_ref(), "".as_ref(), keychain.as_os_str()],
    )
}

/// Creates the keychain unless it is there, and makes it the home's only and default keychain.
/// Every step can be repeated.
fn set_up(home: &Path, keychain: &Path) -> Result<(), HomeError> {
    if !keychain.is_file() {
        // No password: the home's owner-only permissions protect the keychain, and nothing
        // secret ever reaches `security`'s arguments.
        let made = security(
            home,
            "create-keychain",
            &["-p".as_ref(), "".as_ref(), keychain.as_os_str()],
        );
        // Another process may have created it meanwhile.
        if made.is_err() && !keychain.is_file() {
            return made;
        }
    }
    // No lock timeout, no lock on sleep; a restart still locks it.
    security(home, "set-keychain-settings", &[keychain.as_os_str()])?;
    for action in ["list-keychains", "default-keychain"] {
        security(
            home,
            action,
            &[
                "-d".as_ref(),
                "user".as_ref(),
                "-s".as_ref(),
                keychain.as_os_str(),
            ],
        )?;
    }
    Ok(())
}

fn security(home: &Path, action: &'static str, args: &[&OsStr]) -> Result<(), HomeError> {
    let failed = |source| HomeError::Security { action, source };
    let mut child = Command::new(SECURITY)
        .arg(action)
        .args(args)
        .env("HOME", home)
        .env_remove("CFFIXED_USER_HOME")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(failed)?;
    let deadline = Instant::now() + CALL_TIMEOUT;
    loop {
        match child.try_wait().map_err(failed)? {
            Some(status) if status.success() => return Ok(()),
            Some(status) => {
                return Err(HomeError::SecurityExit {
                    action,
                    code: status.code(),
                });
            }
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(failed(io::ErrorKind::TimedOut.into()));
            }
            None => std::thread::sleep(Duration::from_millis(5)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AgyHome;

    fn security_out(home: Option<&Path>, args: &[&str]) -> String {
        let mut cmd = Command::new(SECURITY);
        cmd.args(args);
        if let Some(home) = home {
            cmd.env("HOME", home);
        }
        cmd.output()
            .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
            .unwrap_or_default()
    }

    #[test]
    fn the_home_keeps_its_own_default_keychain_and_never_the_users() {
        let user = || {
            (
                security_out(None, &["list-keychains", "-d", "user"]),
                security_out(None, &["default-keychain", "-d", "user"]),
            )
        };
        let before = user();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "liftgate-agy-keychain-{}-{nanos}",
            std::process::id()
        ));
        let home = AgyHome::new(&dir);
        home.prepare().unwrap();
        for args in [
            &["default-keychain", "-d", "user"][..],
            &["list-keychains", "-d", "user"][..],
        ] {
            let found = security_out(Some(&dir), args);
            assert!(found.contains(KEYCHAIN), "{args:?}: {found}");
            assert_eq!(found.lines().count(), 1, "{args:?}: {found}");
        }
        // Locked, as after a restart, it opens again without a password.
        let keychain = dir.join(KEYCHAIN);
        security(&dir, "lock-keychain", &[keychain.as_os_str()]).unwrap();
        home.prepare().unwrap();
        assert_eq!(user(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
