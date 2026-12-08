//! Owner-only (`0600`) state files: a unique sibling temp file, `sync_all`, then `rename`, so a
//! crash never leaves a half-written file. JSON gets typed helpers; other formats write bytes. Reads come in two kinds: lenient for caches,
//! strict for files a person may have edited, which are reported, never replaced, when corrupt.

#![forbid(unsafe_code)]

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Read as _, Write as _};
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
    #[error("`{}` is larger than {max_bytes} bytes", path.display())]
    TooLarge { path: PathBuf, max_bytes: u64 },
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

/// A file the gateway wrote and may have let grow: like [`read_json_strict`], reading at most
/// `max_bytes` of it and refusing a larger one, so a damaged file cannot take the memory of the
/// process that restores it.
pub fn read_json_bounded<T: DeserializeOwned>(
    path: &Path,
    max_bytes: u64,
) -> Result<Option<T>, StateFileError> {
    let read = |source| StateFileError::Read {
        path: path.to_path_buf(),
        source,
    };
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(read(err)),
    };
    let mut raw = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut raw)
        .map_err(read)?;
    if u64::try_from(raw.len()).map_or(true, |len| len > max_bytes) {
        return Err(StateFileError::TooLarge {
            path: path.to_path_buf(),
            max_bytes,
        });
    }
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
    write_private(path, &bytes)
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

/// Creates `dir` and its missing parents; on Unix those it creates are readable by their owner
/// only.
pub fn create_private_dir_all(dir: &Path) -> Result<(), StateFileError> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder
        .create(dir)
        .map_err(|source| StateFileError::CreateDir {
            path: dir.to_path_buf(),
            source,
        })
}

/// `bytes`, atomically replacing `target`, readable by its owner only.
pub fn write_private(target: &Path, bytes: &[u8]) -> Result<(), StateFileError> {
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
        assert!(matches!(
            read_json_bounded::<u32>(&path, 64),
            Err(StateFileError::Corrupt { .. })
        ));
        write_json_private(&path, &1234_u32).unwrap();
        // "1234\n": five bytes.
        assert_eq!(read_json_bounded::<u32>(&path, 5).unwrap(), Some(1234));
        assert!(matches!(
            read_json_bounded::<u32>(&path, 4),
            Err(StateFileError::TooLarge { max_bytes: 4, .. })
        ));
        remove_if_exists(&path).unwrap();
        assert!(matches!(read_json_bounded::<u32>(&path, 64), Ok(None)));
        remove_if_exists(&path).unwrap();
        let leftovers = fs::read_dir(dir.join("nested")).unwrap().count();
        assert_eq!(leftovers, 0, "no temp file stays behind");
        let _ = fs::remove_dir_all(dir);
    }
}
