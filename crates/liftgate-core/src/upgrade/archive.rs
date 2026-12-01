use super::*;

/// Extracts the expected 64-character lowercase SHA-256 hex digest for `asset_name` from `SHA256SUMS`.
#[must_use]
pub fn lookup_sha256_in_sums(sums_content: &str, asset_name: &str) -> Option<String> {
    for raw_line in sums_content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(hash_cand) = parts.next() else {
            continue;
        };
        let Some(file_cand) = parts.next() else {
            continue;
        };
        let clean_name = file_cand
            .trim_start_matches('*')
            .trim_start_matches("./")
            .rsplit('/')
            .next()
            .unwrap_or(file_cand);
        if clean_name == asset_name && is_valid_sha256_hex(hash_cand) {
            return Some(hash_cand.to_ascii_lowercase());
        }
    }
    None
}

pub(super) fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn compute_file_sha256(path: &Path) -> Result<String, CliError> {
    let mut file = File::open(path).map_err(|source| CliError::StateIo {
        path: path.to_path_buf(),
        source,
    })?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65_536];
    loop {
        let n = file.read(&mut buf).map_err(|source| CliError::StateIo {
            path: path.to_path_buf(),
            source,
        })?;
        if n == 0 {
            break;
        }
        if let Some(slice) = buf.get(..n) {
            hasher.update(slice);
        }
    }
    let digest = hasher.finalize();
    Ok(hex_lower(&digest))
}

pub(super) fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

pub(super) struct StagedBinaries {
    pub(super) liftgate_bin: PathBuf,
    pub(super) lg_bin: PathBuf,
}

pub(super) fn unpack_release_binaries(
    archive_path: &Path,
    archive_name: &str,
    stage_dir: &Path,
) -> Result<StagedBinaries, CliError> {
    let is_zip = archive_name
        .rsplit('.')
        .next()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"));
    let expected_liftgate = if is_zip { "liftgate.exe" } else { "liftgate" };
    let expected_lg = if is_zip { "lg.exe" } else { "lg" };

    let staged_liftgate = stage_dir.join(format!("staged-{expected_liftgate}"));
    let staged_lg = stage_dir.join(format!("staged-{expected_lg}"));

    if is_zip {
        extract_zip_binaries(
            archive_path,
            archive_name,
            expected_liftgate,
            expected_lg,
            &staged_liftgate,
            &staged_lg,
        )?;
    } else {
        extract_targz_binaries(
            archive_path,
            archive_name,
            expected_liftgate,
            expected_lg,
            &staged_liftgate,
            &staged_lg,
        )?;
    }

    if !staged_liftgate.is_file() {
        return Err(CliError::UpgradeArchive {
            asset: archive_name.to_owned(),
            source: ArchiveError::MissingExecutable {
                expected: expected_liftgate.to_owned(),
            },
        });
    }
    if !staged_lg.is_file() {
        fs::copy(&staged_liftgate, &staged_lg).map_err(|source| CliError::StateIo {
            path: staged_lg.clone(),
            source,
        })?;
        set_executable_permissions(&staged_lg)?;
    }

    Ok(StagedBinaries {
        liftgate_bin: staged_liftgate,
        lg_bin: staged_lg,
    })
}

fn extract_zip_binaries(
    archive_path: &Path,
    archive_name: &str,
    expected_liftgate: &str,
    expected_lg: &str,
    staged_liftgate: &Path,
    staged_lg: &Path,
) -> Result<(), CliError> {
    let file = File::open(archive_path).map_err(|source| CliError::StateIo {
        path: archive_path.to_path_buf(),
        source,
    })?;
    let mut zip = ZipArchive::new(file).map_err(|source| CliError::UpgradeArchive {
        asset: archive_name.to_owned(),
        source: ArchiveError::CorruptZip { source },
    })?;

    for idx in 0..zip.len() {
        let entry = zip
            .by_index(idx)
            .map_err(|source| CliError::UpgradeArchive {
                asset: archive_name.to_owned(),
                source: ArchiveError::ZipEntry { index: idx, source },
            })?;
        if entry.is_dir() || entry.is_symlink() {
            continue;
        }
        let dest = {
            let entry_name = entry.name().map_err(|source| CliError::UpgradeArchive {
                asset: archive_name.to_owned(),
                source: ArchiveError::ZipEntry { index: idx, source },
            })?;
            let base_name = entry_name
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(entry_name.as_ref());
            if base_name == expected_liftgate {
                Some(staged_liftgate)
            } else if base_name == expected_lg {
                Some(staged_lg)
            } else {
                None
            }
        };
        if let Some(out_path) = dest {
            write_bounded_stream_to_executable(entry, out_path, archive_name)?;
        }
    }
    Ok(())
}

fn extract_targz_binaries(
    archive_path: &Path,
    archive_name: &str,
    expected_liftgate: &str,
    expected_lg: &str,
    staged_liftgate: &Path,
    staged_lg: &Path,
) -> Result<(), CliError> {
    let file = File::open(archive_path).map_err(|source| CliError::StateIo {
        path: archive_path.to_path_buf(),
        source,
    })?;
    let gz = GzDecoder::new(file);
    let mut archive = Archive::new(gz);
    let entries = archive
        .entries()
        .map_err(|source| CliError::UpgradeArchive {
            asset: archive_name.to_owned(),
            source: ArchiveError::CorruptTarGz { source },
        })?;

    for item in entries {
        let entry = item.map_err(|source| CliError::UpgradeArchive {
            asset: archive_name.to_owned(),
            source: ArchiveError::CorruptTarEntry { source },
        })?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let entry_path = entry.path().map_err(|source| CliError::UpgradeArchive {
            asset: archive_name.to_owned(),
            source: ArchiveError::InvalidTarEntryPath { source },
        })?;
        let Some(base_name) = entry_path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let dest = if base_name == expected_liftgate {
            Some(staged_liftgate)
        } else if base_name == expected_lg {
            Some(staged_lg)
        } else {
            None
        };
        if let Some(out_path) = dest {
            write_bounded_stream_to_executable(entry, out_path, archive_name)?;
        }
    }
    Ok(())
}

fn write_bounded_stream_to_executable<R: io::Read>(
    reader: R,
    dest: &Path,
    archive_name: &str,
) -> Result<(), CliError> {
    let mut out = File::create(dest).map_err(|source| CliError::StateIo {
        path: dest.to_path_buf(),
        source,
    })?;
    let mut limited = reader.take(MAX_BINARY_EXTRACT_BYTES.saturating_add(1));
    let copied = io::copy(&mut limited, &mut out).map_err(|source| CliError::UpgradeArchive {
        asset: archive_name.to_owned(),
        source: ArchiveError::Decompress { source },
    })?;
    if copied > MAX_BINARY_EXTRACT_BYTES {
        let _ = fs::remove_file(dest);
        return Err(CliError::UpgradeArchive {
            asset: archive_name.to_owned(),
            source: ArchiveError::ExtractedBinaryTooLarge {
                limit_mib: MAX_BINARY_EXTRACT_BYTES / (1024 * 1024),
            },
        });
    }
    out.sync_all().map_err(|source| CliError::StateIo {
        path: dest.to_path_buf(),
        source,
    })?;
    drop(out);
    set_executable_permissions(dest)
}

fn set_executable_permissions(path: &Path) -> Result<(), CliError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).map_err(|source| {
            CliError::StateIo {
                path: path.to_path_buf(),
                source,
            }
        })?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

pub(super) async fn smoke_check_staged_binary(staged_exe: &Path) -> Result<(), CliError> {
    let mut cmd = Command::new(staged_exe);
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    suppress_windows_console(&mut cmd);

    let out = timeout(Duration::from_secs(5), cmd.output())
        .await
        .map_err(|_| CliError::UpgradeArchive {
            asset: staged_exe.display().to_string(),
            source: ArchiveError::SmokeCheckTimeout,
        })?
        .map_err(|source| CliError::UpgradeArchive {
            asset: staged_exe.display().to_string(),
            source: ArchiveError::SmokeCheckExec { source },
        })?;
    if !out.status.success() {
        return Err(CliError::UpgradeArchive {
            asset: staged_exe.display().to_string(),
            source: ArchiveError::SmokeCheckFailed {
                status: out.status,
                stderr: String::from_utf8_lossy(&out.stderr).trim().to_owned(),
            },
        });
    }
    Ok(())
}
