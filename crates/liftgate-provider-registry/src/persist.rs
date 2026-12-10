//! Owner-only (`0600`) atomic JSON persistence: unique sibling temp file, `sync_all`, `rename`.

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;
use thiserror::Error;

use crate::error::ProviderRegistryError;

/// Failure while atomically replacing a state file.
#[derive(Debug, Error)]
pub enum PersistError {
    #[error("failed to create state directory `{}`", path.display())]
    CreateDir {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("failed to serialize `{}`", path.display())]
    Serialize {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },

    #[error("failed to write temporary file `{}`", path.display())]
    WriteTemp {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("failed to replace `{}`", path.display())]
    Rename {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("failed to remove `{}`", path.display())]
    Remove {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    /// A save of several files failed part-way, and `path`, which it had already replaced,
    /// could not get its previous content back.
    #[error("a failed save could not restore `{}`", path.display())]
    Restore {
        path: PathBuf,
        /// Why `path` could not be put back.
        restore: Box<PersistError>,
        /// The failure that stopped the save.
        #[source]
        source: Box<PersistError>,
    },
}

/// Reads a cache-like JSON file, treating a missing or unparsable file as absent.
pub(crate) fn read_json_lenient<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let raw = fs::read(path).ok()?;
    serde_json::from_slice(&raw).ok()
}

/// Reads an authoritative JSON state file: `Ok(None)` when absent, an error when unreadable or
/// corrupt, so callers never silently replace a user's hand-edited file with defaults.
pub(crate) fn read_json_strict<T: DeserializeOwned>(
    path: &Path,
) -> Result<Option<T>, ProviderRegistryError> {
    read_bytes_strict(path)?
        .map(|raw| parse_json_strict(path, &raw))
        .transpose()
}

/// The bytes of an authoritative state file: `Ok(None)` when it does not exist.
pub(crate) fn read_bytes_strict(path: &Path) -> Result<Option<Vec<u8>>, ProviderRegistryError> {
    match fs::read(path) {
        Ok(raw) => Ok(Some(raw)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(source) => Err(ProviderRegistryError::ReadStateFile {
            path: path.to_path_buf(),
            source,
        }),
    }
}

/// `raw`, read from `path`, as the JSON `T`; a file that does not parse is reported as corrupt.
pub(crate) fn parse_json_strict<T: DeserializeOwned>(
    path: &Path,
    raw: &[u8],
) -> Result<T, ProviderRegistryError> {
    serde_json::from_slice(raw).map_err(|source| ProviderRegistryError::CorruptStateFile {
        path: path.to_path_buf(),
        source,
    })
}

/// Serializes `value` as pretty JSON and atomically replaces `path` with owner-only permissions.
pub fn write_json_private<T: Serialize>(path: &Path, value: &T) -> Result<(), PersistError> {
    write_bytes_private(path, &json_bytes(path, value)?)
}

/// `value` as the pretty JSON, ending in a newline, that a state file at `path` holds.
pub(crate) fn json_bytes<T: Serialize>(path: &Path, value: &T) -> Result<Vec<u8>, PersistError> {
    let mut bytes = serde_json::to_vec_pretty(value).map_err(|source| PersistError::Serialize {
        path: path.to_path_buf(),
        source,
    })?;
    bytes.push(b'\n');
    Ok(bytes)
}

/// One state file a save replaces: its new bytes, and the bytes it held when the save read it
/// (`None`: it did not exist), so a save that fails part-way can put it back.
pub(crate) struct FileChange {
    pub(crate) path: PathBuf,
    pub(crate) next: Vec<u8>,
    pub(crate) previous: Option<Vec<u8>>,
}

/// Replaces every file in `changes` as one save. Each replacement is first written and synced
/// beside its target, so running out of space or permission fails before any file changes; the
/// files are then renamed into place in the order given. When a rename fails, the files already
/// renamed get their previous bytes back (or are removed when they did not exist), and the save
/// fails as a whole.
///
/// The caller orders `changes` so that every prefix leaves the files consistent with each other:
/// the files on disk stay valid even if putting a file back fails too.
pub(crate) fn save_all(changes: &[FileChange]) -> Result<(), PersistError> {
    let staged = changes
        .iter()
        .map(|change| stage_bytes_private(&change.path, &change.next))
        .collect::<Result<Vec<_>, _>>()?;
    for (done, file) in staged.into_iter().enumerate() {
        if let Err(source) = file.install() {
            return Err(restore_installed(
                changes.get(..done).unwrap_or_default(),
                source,
            ));
        }
    }
    Ok(())
}

/// Puts back the files of `installed`, newest first, after `source` stopped a save. It stops at
/// the first file it cannot put back, so the files still changed are a prefix of the save, which
/// its order keeps consistent.
fn restore_installed(installed: &[FileChange], source: PersistError) -> PersistError {
    for change in installed.iter().rev() {
        let restored = match &change.previous {
            Some(bytes) => write_bytes_private(&change.path, bytes),
            None => fs::remove_file(&change.path).or_else(|err| match err.kind() {
                ErrorKind::NotFound => Ok(()),
                _ => Err(PersistError::Remove {
                    path: change.path.clone(),
                    source: err,
                }),
            }),
        };
        if let Err(restore) = restored {
            return PersistError::Restore {
                path: change.path.clone(),
                restore: Box::new(restore),
                source: Box::new(source),
            };
        }
    }
    source
}

fn write_bytes_private(target: &Path, bytes: &[u8]) -> Result<(), PersistError> {
    stage_bytes_private(target, bytes)?.install()
}

/// A replacement written and synced beside its target, not yet renamed over it. Dropping it
/// removes the temp file.
struct StagedFile {
    target: PathBuf,
    tmp: TempFileGuard,
}

impl StagedFile {
    /// Renames the replacement over its target; on failure the guard removes the temp file.
    fn install(mut self) -> Result<(), PersistError> {
        let Some(tmp) = self.tmp.0.take() else {
            return Ok(());
        };
        match rename(&tmp, &self.target) {
            Ok(()) => Ok(()),
            Err(source) => {
                self.tmp.0 = Some(tmp);
                Err(PersistError::Rename {
                    path: self.target,
                    source,
                })
            }
        }
    }
}

fn rename(tmp: &Path, target: &Path) -> std::io::Result<()> {
    #[cfg(test)]
    fault::check(fault::Step::Rename, target)?;
    fs::rename(tmp, target)
}

fn stage_bytes_private(target: &Path, bytes: &[u8]) -> Result<StagedFile, PersistError> {
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|source| PersistError::CreateDir {
        path: parent.to_path_buf(),
        source,
    })?;
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("state.json");
    let tmp = parent.join(format!(
        ".{file_name}.{}.tmp",
        uuid::Uuid::new_v4().simple()
    ));
    let guard = TempFileGuard(Some(tmp.clone()));

    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let write_temp = |source| PersistError::WriteTemp {
        path: tmp.clone(),
        source,
    };
    #[cfg(test)]
    fault::check(fault::Step::Stage, target).map_err(write_temp)?;
    let mut file = opts.open(&tmp).map_err(write_temp)?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(write_temp)?;
    drop(file);
    Ok(StagedFile {
        target: target.to_path_buf(),
        tmp: guard,
    })
}

/// Removes an abandoned temp file when a write fails midway (best-effort, never panics).
struct TempFileGuard(Option<PathBuf>);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = fs::remove_file(path);
        }
    }
}

/// Makes chosen steps of writes fail on the current thread, so tests can stop a save part-way.
#[cfg(test)]
pub(crate) mod fault {
    use std::cell::RefCell;
    use std::ffi::OsString;
    use std::path::Path;

    /// The step of a write that fails.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Step {
        /// Writing the replacement beside its target.
        Stage,
        /// Renaming the replacement over its target.
        Rename,
    }

    struct Fault {
        step: Step,
        /// The file it fails; `None`: any file.
        file_name: Option<OsString>,
        /// Matching writes that still succeed before this one fails.
        skip: usize,
    }

    thread_local! {
        static FAULTS: RefCell<Vec<Fault>> = const { RefCell::new(Vec::new()) };
    }

    /// For each `(step, file_name, skip)`, makes `step` fail for the write to a file named
    /// `file_name` (any file for `None`) that comes after `skip` such writes, on this thread,
    /// until the returned guard drops.
    #[must_use]
    pub(crate) fn arm(faults: &[(Step, Option<&str>, usize)]) -> Armed {
        FAULTS.with(|armed| {
            armed
                .borrow_mut()
                .extend(faults.iter().map(|&(step, file_name, skip)| Fault {
                    step,
                    file_name: file_name.map(OsString::from),
                    skip,
                }));
        });
        Armed(())
    }

    /// Disarms every fault when dropped.
    pub(crate) struct Armed(());

    impl Drop for Armed {
        fn drop(&mut self) {
            FAULTS.with(|armed| armed.borrow_mut().clear());
        }
    }

    pub(super) fn check(step: Step, target: &Path) -> std::io::Result<()> {
        let fails = FAULTS.with(|armed| {
            let mut armed = armed.borrow_mut();
            let Some(at) = armed.iter().position(|fault| {
                fault.step == step
                    && fault
                        .file_name
                        .as_deref()
                        .is_none_or(|name| target.file_name() == Some(name))
            }) else {
                return false;
            };
            match armed.get_mut(at) {
                Some(fault) if fault.skip > 0 => {
                    fault.skip -= 1;
                    false
                }
                Some(_) => {
                    armed.remove(at);
                    true
                }
                None => false,
            }
        });
        if fails {
            Err(std::io::Error::other("injected write failure"))
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_read_distinguishes_missing_from_corrupt_and_writes_are_private() {
        let dir = std::env::temp_dir().join(format!("lg-persist-{}", uuid::Uuid::new_v4()));
        let path = dir.join("providers.json");
        assert!(matches!(
            read_json_strict::<serde_json::Value>(&path),
            Ok(None)
        ));

        write_json_private(&path, &serde_json::json!({ "a": 1 })).unwrap();
        let back: Option<serde_json::Value> = read_json_strict(&path).unwrap();
        assert_eq!(back, Some(serde_json::json!({ "a": 1 })));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());

        fs::write(&path, b"{ not json").unwrap();
        assert!(matches!(
            read_json_strict::<serde_json::Value>(&path),
            Err(ProviderRegistryError::CorruptStateFile { .. })
        ));
        assert!(read_json_lenient::<serde_json::Value>(&path).is_none());
        let _ = fs::remove_dir_all(dir);
    }
}
