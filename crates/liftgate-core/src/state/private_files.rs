use super::*;

pub(super) fn ensure_private_dir(dir: &Path) -> Result<(), CliError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        builder.create(dir).map_err(|source| CliError::StateIo {
            path: dir.to_path_buf(),
            source,
        })
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(dir).map_err(|source| CliError::StateIo {
            path: dir.to_path_buf(),
            source,
        })
    }
}

struct UnlinkOnDrop<'a> {
    pub(super) path: &'a Path,
    pub(super) armed: bool,
}

impl Drop for UnlinkOnDrop<'_> {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(self.path);
        }
    }
}

/// Atomically writes `bytes` to `target` via a sibling temporary file, `sync_all`, and `rename`.
pub fn write_file_atomic(target: &Path, bytes: &[u8], secret_mode: bool) -> Result<(), CliError> {
    if let Some(parent) = target.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|source| CliError::StateIo {
            path: parent.to_path_buf(),
            source,
        })?;
    }

    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("state");
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let tmp_path = parent.join(format!(".{file_name}.tmp.{}", Uuid::new_v4().simple()));

    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    if secret_mode {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    #[cfg(not(unix))]
    let _ = secret_mode;

    let mut guard = UnlinkOnDrop {
        path: &tmp_path,
        armed: true,
    };

    let mut file = opts.open(&tmp_path).map_err(|source| CliError::StateIo {
        path: tmp_path.clone(),
        source,
    })?;
    file.write_all(bytes).map_err(|source| CliError::StateIo {
        path: tmp_path.clone(),
        source,
    })?;
    file.sync_all().map_err(|source| CliError::StateIo {
        path: tmp_path.clone(),
        source,
    })?;
    drop(file);

    fs::rename(&tmp_path, target).map_err(|source| CliError::StateIo {
        path: target.to_path_buf(),
        source,
    })?;
    guard.armed = false;
    Ok(())
}

/// Synchronous `Drop` guard that writes a temporary config/catalog file under `~/.liftgate/ephemeral`
/// and unlinks it automatically when the launched child CLI exits.
#[derive(Debug)]
pub struct EphemeralFileGuard {
    pub(super) path: PathBuf,
    pub(super) armed: bool,
}

impl EphemeralFileGuard {
    pub fn create(
        state_paths: &StatePaths,
        prefix: &str,
        extension: &str,
        contents: &[u8],
    ) -> Result<Self, CliError> {
        let dir = state_paths.ensure_ephemeral_dir()?;
        sweep_dead_ephemeral_files(&dir);
        let filename = format!(
            "{prefix}-{}-{}.{extension}",
            std::process::id(),
            Uuid::new_v4().simple()
        );
        let path = dir.join(filename);
        write_file_atomic(&path, contents, true)?;
        Ok(Self { path, armed: true })
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Transfers cleanup responsibility to a detached terminal wrapper (with crash fallback via
    /// `sweep_dead_ephemeral_files` once this process exits).
    #[must_use]
    pub fn disarm(mut self) -> PathBuf {
        self.armed = false;
        self.path.clone()
    }
}

impl Drop for EphemeralFileGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

pub(super) fn sweep_dead_ephemeral_files(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let mut parts = stem.rsplitn(3, '-');
        let _uuid_part = parts.next();
        let Some(pid_part) = parts.next() else {
            continue;
        };
        if let Ok(pid) = pid_part.parse::<u32>()
            && !crate::daemon::is_pid_alive(pid)
        {
            if fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_dir()) {
                let _ = fs::remove_dir_all(&path);
            } else {
                let _ = fs::remove_file(&path);
            }
        }
    }
}

#[must_use]
pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}
