//! Links from a config home Liftgate runs a harness in (`liftgate-codex-home`,
//! `liftgate-workbuddy-home`) to the user's own home of that harness, so history, skills and
//! instructions stay where they always were. On Windows, directories are junctions, which need no
//! privilege; files are shared only where symbolic links are allowed.

#![forbid(unsafe_code)]

use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use liftgate_state_file::{StateFileError, create_private_dir_all};
use sha2::{Digest as _, Sha256};
use thiserror::Error;

/// How an entry of the user's home is shared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shared {
    /// Created in the user's home when missing (owner-only), so the first session lands in their
    /// history instead of a copy the user's own app never lists.
    HistoryDir,
    /// Linked once the user's home has it.
    Dir,
    /// Linked once the user's home has it.
    File,
    /// Always linked: the harness creates the file where the link points when it first appends.
    Log,
}

impl Shared {
    const fn is_dir(self) -> bool {
        match self {
            Self::HistoryDir | Self::Dir => true,
            Self::File | Self::Log => false,
        }
    }
}

/// Why an entry could not be shared.
#[derive(Debug, Error)]
pub enum LinkError {
    #[error("failed to access `{}`", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error(transparent)]
    State(#[from] StateFileError),
}

/// Shares each `(name, kind)` of the user's home `native` into `home`. An entry the harness
/// created in `home` before `native` had one is kept as it is: replacing it could lose what the
/// harness wrote there. A link whose target is gone is removed, so the harness can create the
/// entry again instead of failing on it.
pub fn share_all(native: &Path, home: &Path, entries: &[(&str, Shared)]) -> Result<(), LinkError> {
    entries
        .iter()
        .try_for_each(|&(name, kind)| share(&native.join(name), &home.join(name), kind))
}

/// Whether any of `paths` is a link, which a directory of Liftgate's own never is.
#[must_use]
pub fn is_redirected(paths: &[&Path]) -> bool {
    paths
        .iter()
        .any(|path| fs::symlink_metadata(path).is_ok_and(|meta| meta.is_symlink()))
}

/// A home's directory name: 128 bits of SHA-256 over `parts`, each length-prefixed, in hex.
#[must_use]
pub fn home_id(parts: &[&[u8]]) -> String {
    let mut digest = Sha256::new();
    for part in parts {
        digest.update(part.len().to_le_bytes());
        digest.update(part);
    }
    let mut id = String::with_capacity(32);
    for byte in digest.finalize().iter().take(16) {
        let _ = write!(id, "{byte:02x}");
    }
    id
}

/// Shares the entry `target` as `link`, under the rules of [`share_all`].
pub fn share(target: &Path, link: &Path, kind: Shared) -> Result<(), LinkError> {
    if kind == Shared::HistoryDir {
        create_private_dir_all(target)?;
    }
    let io_error = |source| LinkError::Io {
        path: link.to_owned(),
        source,
    };
    let wanted = match kind {
        Shared::HistoryDir | Shared::Log => true,
        Shared::Dir | Shared::File => target.exists(),
    };
    match fs::symlink_metadata(link) {
        Ok(meta) if meta.is_symlink() => {
            if wanted && links_to(link, target) {
                return Ok(());
            }
            remove_link(link, kind).map_err(io_error)?;
        }
        Ok(_) => return Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(source) => return Err(io_error(source)),
    }
    if !wanted {
        return Ok(());
    }
    match create_link(target, link, kind) {
        // Another process was faster.
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists && links_to(link, target) => Ok(()),
        made => made.map_err(io_error),
    }
}

fn links_to(link: &Path, target: &Path) -> bool {
    fs::read_link(link).is_ok_and(|points_to| points_to == target)
        || matches!(
            (dunce::canonicalize(link), dunce::canonicalize(target)),
            (Ok(a), Ok(b)) if a == b
        )
}

/// Windows removes a directory link (a junction or a symbolic link) as a directory.
fn remove_link(link: &Path, kind: Shared) -> io::Result<()> {
    if cfg!(windows) && kind.is_dir() {
        fs::remove_dir(link)
    } else {
        fs::remove_file(link)
    }
}

#[cfg(unix)]
fn create_link(target: &Path, link: &Path, _kind: Shared) -> io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn create_link(target: &Path, link: &Path, kind: Shared) -> io::Result<()> {
    const ERROR_PRIVILEGE_NOT_HELD: i32 = 1314;
    let linked = if kind.is_dir() {
        junction::create(target, link)
    } else {
        std::os::windows::fs::symlink_file(target, link)
    };
    match linked {
        // Without the right to create symbolic links the file stays unshared.
        Err(err) if !kind.is_dir() && err.raw_os_error() == Some(ERROR_PRIVILEGE_NOT_HELD) => {
            Ok(())
        }
        linked => linked,
    }
}
