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

    /// The lock every process takes for its changes could not be taken: nothing was saved.
    #[error("failed to lock `{}`", path.display())]
    Lock {
        path: PathBuf,
        #[source]
        source: std::io::Error,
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
    let raw = match fs::read(path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(ProviderRegistryError::ReadStateFile {
                path: path.to_path_buf(),
                source,
            });
        }
    };
    serde_json::from_slice(&raw).map(Some).map_err(|source| {
        ProviderRegistryError::CorruptStateFile {
            path: path.to_path_buf(),
            source,
        }
    })
}

/// Serializes `value` as pretty JSON and atomically replaces `path` with owner-only permissions.
pub fn write_json_private<T: Serialize>(path: &Path, value: &T) -> Result<(), PersistError> {
    let mut bytes = serde_json::to_vec_pretty(value).map_err(|source| PersistError::Serialize {
        path: path.to_path_buf(),
        source,
    })?;
    bytes.push(b'\n');
    write_bytes_private(path, &bytes)
}

fn write_bytes_private(target: &Path, bytes: &[u8]) -> Result<(), PersistError> {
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
    let mut guard = TempFileGuard(Some(tmp.clone()));

    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let mut file = opts.open(&tmp).map_err(|source| PersistError::WriteTemp {
        path: tmp.clone(),
        source,
    })?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|source| PersistError::WriteTemp {
            path: tmp.clone(),
            source,
        })?;
    drop(file);
    fs::rename(&tmp, target).map_err(|source| PersistError::Rename {
        path: target.to_path_buf(),
        source,
    })?;
    guard.0 = None;
    Ok(())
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
