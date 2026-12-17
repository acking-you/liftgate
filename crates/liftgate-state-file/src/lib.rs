//! Owner-only (`0600`) state files: a unique sibling temp file, `sync_all`, then `rename`, so a
//! crash never leaves a half-written file. JSON gets typed helpers; other formats write bytes. Reads come in two kinds: lenient for caches,
//! strict for files a person may have edited, which are reported, never replaced, when corrupt.

#![forbid(unsafe_code)]

use std::fs::{self, OpenOptions};
use std::io::{BufWriter, ErrorKind, Read as _, Write as _};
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
    write_buffered_json(path, u64::MAX, |file| {
        serde_json::to_writer_pretty(file, value)
    })
}

/// Compact machine-managed JSON. Stream directly into the private temp file so
/// even multi-megabyte ledgers only need a bounded serialization buffer.
pub fn write_compact_json_private<T: Serialize>(
    path: &Path,
    value: &T,
) -> Result<(), StateFileError> {
    write_buffered_json(path, u64::MAX, |file| serde_json::to_writer(file, value))
}

fn write_buffered_json(
    path: &Path,
    max_bytes: u64,
    encode: impl FnOnce(&mut BufWriter<&fs::File>) -> serde_json::Result<()>,
) -> Result<(), StateFileError> {
    replace_private(path, |file| {
        let mut writer = BufWriter::new(file);
        encode(&mut writer).map_err(|source| {
            if source.is_io() {
                write_error(path, source.into())
            } else {
                StateFileError::Serialize {
                    path: path.to_owned(),
                    source,
                }
            }
        })?;
        writer
            .write_all(b"\n")
            .and_then(|()| writer.flush())
            .map_err(|source| write_error(path, source))?;
        // Include indentation and the trailing newline. Never replace a valid
        // file with one the next bounded reader would have to reject.
        if max_bytes != u64::MAX
            && file
                .metadata()
                .map_err(|source| write_error(path, source))?
                .len()
                > max_bytes
        {
            return Err(StateFileError::TooLarge {
                path: path.to_owned(),
                max_bytes,
            });
        }
        Ok(())
    })
}

/// Serialize updates across independent CLI and dashboard writers. The lock
/// lives beside the file because each successful write replaces its inode.
/// Keep the closure short and synchronous. Never prompt or wait for network I/O here.
pub fn update_json_private<T, E>(
    path: &Path,
    edit: impl FnOnce(&mut T) -> Result<(), E>,
) -> Result<T, E>
where
    T: DeserializeOwned + Serialize + Default,
    E: From<StateFileError>,
{
    update_json_private_bounded(path, u64::MAX, edit)
}

/// As [`update_json_private`], with an upper bound on both the existing file and its replacement.
pub fn update_json_private_bounded<T, E>(
    path: &Path,
    max_bytes: u64,
    edit: impl FnOnce(&mut T) -> Result<(), E>,
) -> Result<T, E>
where
    T: DeserializeOwned + Serialize + Default,
    E: From<StateFileError>,
{
    if let Some(dir) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        create_private_dir_all(dir)?;
    }
    let lock_path = path.with_added_extension("lock");
    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let lock_error = |source| StateFileError::Write {
        path: lock_path.clone(),
        source,
    };
    let lock = opts.open(&lock_path).map_err(lock_error)?;
    lock.lock().map_err(lock_error)?;
    let mut value = read_json_bounded(path, max_bytes)?.unwrap_or_default();
    edit(&mut value)?;
    write_buffered_json(path, max_bytes, |file| {
        serde_json::to_writer_pretty(file, &value)
    })?;
    Ok(value)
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
    replace_private(target, |mut file| {
        file.write_all(bytes)
            .map_err(|source| write_error(target, source))
    })
}

fn write_error(path: &Path, source: std::io::Error) -> StateFileError {
    StateFileError::Write {
        path: path.to_path_buf(),
        source,
    }
}

struct TempFile<'a>(Option<&'a Path>);

impl Drop for TempFile<'_> {
    fn drop(&mut self) {
        if let Some(path) = self.0 {
            let _ = fs::remove_file(path);
        }
    }
}

fn replace_private(
    target: &Path,
    write: impl FnOnce(&fs::File) -> Result<(), StateFileError>,
) -> Result<(), StateFileError> {
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    create_private_dir_all(parent)?;
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("state.json");
    let tmp = parent.join(format!(
        ".{file_name}.{}.tmp",
        uuid::Uuid::new_v4().simple()
    ));
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let fail = |source| write_error(target, source);
    let opened = opts.open(&tmp).map_err(fail)?;
    // Arm cleanup only after create_new succeeds. The file handle must drop
    // before the guard for Windows to remove a failed write.
    let mut cleanup = TempFile(Some(&tmp));
    let file = opened;
    write(&file)?;
    file.sync_all().map_err(fail)?;
    drop(file);
    fs::rename(&tmp, target).map_err(fail)?;
    cleanup.0 = None;
    Ok(())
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
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    update_json_private::<u32, StateFileError>(&path, |current| {
                        *current += 1;
                        Ok(())
                    })
                    .unwrap();
                });
            }
        });
        assert_eq!(read_json_strict::<u32>(&path).unwrap(), Some(11));
        let invalid = std::collections::BTreeMap::from([((1_u8, 2_u8), "bad key")]);
        assert!(matches!(
            write_compact_json_private(&path, &invalid),
            Err(StateFileError::Serialize { .. })
        ));
        assert_eq!(read_json_strict::<u32>(&path).unwrap(), Some(11));
        fs::write(&path, b"{not json").unwrap();
        assert!(matches!(
            update_json_private::<u32, StateFileError>(&path, |_| Ok(())),
            Err(StateFileError::Corrupt { .. })
        ));
        assert_eq!(fs::read(&path).unwrap(), b"{not json");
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
        // "1234\n": five bytes. Reject an oversized replacement before rename.
        assert!(matches!(
            update_json_private_bounded::<u32, StateFileError>(&path, 5, |value| {
                *value = 12_345;
                Ok(())
            }),
            Err(StateFileError::TooLarge { max_bytes: 5, .. })
        ));
        assert_eq!(read_json_bounded::<u32>(&path, 5).unwrap(), Some(1234));
        assert!(matches!(
            read_json_bounded::<u32>(&path, 4),
            Err(StateFileError::TooLarge { max_bytes: 4, .. })
        ));
        remove_if_exists(&path).unwrap();
        assert!(matches!(read_json_bounded::<u32>(&path, 64), Ok(None)));
        remove_if_exists(&path).unwrap();
        let leftovers: Vec<_> = fs::read_dir(dir.join("nested"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(
            leftovers,
            [path.with_added_extension("lock")],
            "only the stable lock remains"
        );
        let _ = fs::remove_dir_all(dir);
    }
}
