//! Owner-only (`0600`) JSON state files: a unique sibling temp file, `sync_all`, then `rename`,
//! so a crash never leaves a half-written file. Reads come in two kinds: lenient for caches,
//! strict for files a person may have edited, which are reported, never replaced, when corrupt.

#![forbid(unsafe_code)]

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;
use thiserror::Error;

/// Why a state file could not be read or written.
#[derive(Debug, Error)]
pub enum StateFileError {
    #[error("failed to read `{}`", path.display())]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("`{}` is not valid", path.display())]
    Corrupt {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error("failed to create directory `{}`", path.display())]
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
    #[error("failed to write `{}`", path.display())]
    Write {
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
}

/// A cache-like file: missing or unparsable reads as absent.
#[must_use]
pub fn read_json_lenient<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let raw = fs::read(path).ok()?;
    serde_json::from_slice(&raw).ok()
}

/// A file a person may edit: `Ok(None)` when absent, an error when unreadable or corrupt.
pub fn read_json_strict<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, StateFileError> {
    let raw = match fs::read(path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(StateFileError::Read {
                path: path.to_path_buf(),
                source,
            });
        }
    };
    serde_json::from_slice(&raw)
        .map(Some)
        .map_err(|source| StateFileError::Corrupt {
            path: path.to_path_buf(),
            source,
        })
}

/// Pretty JSON, atomically replacing `path`, readable by its owner only.
pub fn write_json_private<T: Serialize>(path: &Path, value: &T) -> Result<(), StateFileError> {
    let mut bytes =
        serde_json::to_vec_pretty(value).map_err(|source| StateFileError::Serialize {
            path: path.to_path_buf(),
            source,
        })?;
    bytes.push(b'\n');
    write_bytes_private(path, &bytes)
}

/// Removes `path`; a missing file is fine.
pub fn remove_if_exists(path: &Path) -> Result<(), StateFileError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(source) => Err(StateFileError::Remove {
            path: path.to_path_buf(),
            source,
        }),
    }
}

fn write_bytes_private(target: &Path, bytes: &[u8]) -> Result<(), StateFileError> {
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|source| StateFileError::CreateDir {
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
    let result = (|| {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, target)
    })();
    result.map_err(|source| {
        let _ = fs::remove_file(&tmp);
        StateFileError::Write {
            path: target.to_path_buf(),
            source,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_atomically_and_reads_strictly() {
        let dir = std::env::temp_dir().join(format!("lg-state-file-{}", uuid::Uuid::new_v4()));
        let path = dir.join("nested").join("a.json");
        assert!(matches!(read_json_strict::<u32>(&path), Ok(None)));
        write_json_private(&path, &7_u32).unwrap();
        assert_eq!(read_json_strict::<u32>(&path).unwrap(), Some(7));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        fs::write(&path, b"{not json").unwrap();
        assert!(matches!(
            read_json_strict::<u32>(&path),
            Err(StateFileError::Corrupt { .. })
        ));
        assert_eq!(read_json_lenient::<u32>(&path), None);
        remove_if_exists(&path).unwrap();
        remove_if_exists(&path).unwrap();
        let leftovers = fs::read_dir(dir.join("nested")).unwrap().count();
        assert_eq!(leftovers, 0, "no temp file stays behind");
        let _ = fs::remove_dir_all(dir);
    }
}
