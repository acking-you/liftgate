use super::*;

pub(super) fn plan_install_targets(
    current_exe: &Path,
    staged: &StagedBinaries,
    target_triple: &str,
) -> Vec<(PathBuf, PathBuf)> {
    let ext = if target_triple.contains("windows") {
        ".exe"
    } else {
        ""
    };
    let Some(install_dir) = current_exe.parent() else {
        return vec![(staged.liftgate_bin.clone(), current_exe.to_path_buf())];
    };

    let canonical_liftgate = install_dir.join(format!("liftgate{ext}"));
    let canonical_lg = install_dir.join(format!("lg{ext}"));

    let mut targets: Vec<(PathBuf, PathBuf)> = Vec::new();
    let current_stem = current_exe
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("liftgate");
    if current_stem.eq_ignore_ascii_case("liftgate") {
        targets.push((staged.liftgate_bin.clone(), current_exe.to_path_buf()));
    } else {
        targets.push((staged.lg_bin.clone(), current_exe.to_path_buf()));
    }

    let is_cargo_build_dir = install_dir
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n == "debug" || n == "release")
        && install_dir
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .is_some_and(|n| n == "target" || n.contains('-'));

    for (src, candidate) in [
        (&staged.liftgate_bin, canonical_liftgate),
        (&staged.lg_bin, canonical_lg),
    ] {
        let already_listed = targets.iter().any(|(_, p)| same_file_path(p, &candidate));
        if !already_listed && (!is_cargo_build_dir || candidate.is_file()) {
            targets.push((src.clone(), candidate));
        }
    }

    targets
}

pub(super) fn same_file_path(a: &Path, b: &Path) -> bool {
    if cfg!(windows) {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    } else {
        a == b
    }
}

/// Atomically installs `staged_src` onto `dest_path`, handling Windows locked running executables
/// via same-volume rename + rollback protection.
pub fn replace_executable_atomic(staged_src: &Path, dest_path: &Path) -> Result<(), CliError> {
    let parent = dest_path.parent().unwrap_or_else(|| Path::new("."));
    sweep_stale_backups_in_dir(parent);

    let base_name = dest_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("liftgate");
    let tmp_new = parent.join(format!(".{base_name}.new.{}", Uuid::new_v4().simple()));

    copy_executable_with_sync(staged_src, &tmp_new)
        .map_err(|source| map_replace_io(dest_path, source))?;

    #[cfg(unix)]
    {
        if let Err(source) = fs::rename(&tmp_new, dest_path) {
            let _ = fs::remove_file(&tmp_new);
            return Err(map_replace_io(dest_path, source));
        }
        Ok(())
    }

    #[cfg(not(unix))]
    {
        if !dest_path.exists() {
            if let Err(source) = fs::rename(&tmp_new, dest_path) {
                let _ = fs::remove_file(&tmp_new);
                return Err(map_replace_io(dest_path, source));
            }
            return Ok(());
        }

        let primary_backup = parent.join(format!("{base_name}{BACKUP_MARKER}"));
        let _ = fs::remove_file(&primary_backup);
        let backup_path = if primary_backup.exists() {
            parent.join(format!(
                "{base_name}{BACKUP_MARKER}.{}.{}",
                std::process::id(),
                Uuid::new_v4().simple()
            ))
        } else {
            primary_backup
        };

        if let Err(source) = fs::rename(dest_path, &backup_path) {
            let _ = fs::remove_file(&tmp_new);
            return Err(map_replace_io(dest_path, source));
        }

        if let Err(source) = fs::rename(&tmp_new, dest_path) {
            // Roll back immediately so `dest_path` is never left missing.
            let _ = fs::rename(&backup_path, dest_path);
            let _ = fs::remove_file(&tmp_new);
            return Err(map_replace_io(dest_path, source));
        }

        // Succeeds immediately for non-running binaries; for the currently running `.exe` on
        // Windows, the `.old-upgrade` file is swept automatically on the next invocation.
        let _ = fs::remove_file(&backup_path);
        Ok(())
    }
}

pub(super) fn copy_executable_with_sync(src: &Path, dst: &Path) -> io::Result<()> {
    let mut reader = File::open(src)?;
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o755);
    }
    let mut writer = opts.open(dst)?;
    io::copy(&mut reader, &mut writer)?;
    writer.sync_all()?;
    Ok(())
}

pub(super) fn verify_install_targets_writable(
    targets: &[(PathBuf, PathBuf)],
) -> Result<(), CliError> {
    let mut checked_dirs: Vec<PathBuf> = Vec::new();
    for (_, dest_path) in targets {
        let parent = dest_path.parent().unwrap_or_else(|| Path::new("."));
        if checked_dirs.iter().any(|d| same_file_path(d, parent)) {
            continue;
        }
        let probe_path = parent.join(format!(
            ".liftgate-upgrade-probe.{}.{}",
            std::process::id(),
            Uuid::new_v4().simple()
        ));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe_path)
        {
            Ok(file) => {
                drop(file);
                let _ = fs::remove_file(&probe_path);
            }
            Err(source) => return Err(map_replace_io(dest_path, source)),
        }
        checked_dirs.push(parent.to_path_buf());
    }
    Ok(())
}

fn map_replace_io(target: &Path, source: io::Error) -> CliError {
    if matches!(
        source.kind(),
        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem
    ) {
        CliError::UpgradePermissionDenied {
            path: target.to_path_buf(),
            source,
        }
    } else {
        CliError::StateIo {
            path: target.to_path_buf(),
            source,
        }
    }
}

pub(super) fn validate_repo_slug(repo: &str) -> Result<(), CliError> {
    let trimmed = repo.trim();
    let Some((owner, name)) = trimmed.split_once('/') else {
        return Err(CliError::UpgradeInvalidInput {
            source: UpgradeInputError::InvalidRepoFormat {
                repo: repo.to_owned(),
            },
        });
    };
    let valid_part = |s: &str| {
        !s.is_empty()
            && s != "."
            && s != ".."
            && !s.contains('/')
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    if !valid_part(owner) || !valid_part(name) {
        return Err(CliError::UpgradeInvalidInput {
            source: UpgradeInputError::InvalidRepoSlug {
                repo: repo.to_owned(),
            },
        });
    }
    Ok(())
}

pub(super) fn normalize_tag_input(raw: &str) -> Result<String, CliError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains("..")
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+'))
    {
        return Err(CliError::UpgradeInvalidInput {
            source: UpgradeInputError::InvalidReleaseTag {
                tag: raw.to_owned(),
            },
        });
    }
    if trimmed.starts_with('v') || trimmed.starts_with('V') {
        Ok(format!("v{}", trimmed.get(1..).unwrap_or_default()))
    } else {
        Ok(format!("v{trimmed}"))
    }
}

pub(super) fn validate_target_triple(target: &str) -> Result<(), CliError> {
    if target.is_empty()
        || !target
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(CliError::UpgradeInvalidInput {
            source: UpgradeInputError::InvalidTargetTriple {
                target: target.to_owned(),
            },
        });
    }
    Ok(())
}
