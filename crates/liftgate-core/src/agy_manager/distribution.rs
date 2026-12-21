use super::*;

/// Fetches and validates the official Antigravity CLI release manifest for `platform_slug`.
pub async fn fetch_agy_manifest(
    manifest_base_override: Option<&str>,
    platform_slug: &str,
    proxy: Option<&ProxyUrl>,
) -> Result<AgyManifest, CliError> {
    let base = manifest_base_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_AGY_MANIFEST_BASE_URL)
        .trim_end_matches('/');
    let manifest_url = format!("{base}/manifests/{platform_slug}.json");
    let bytes = fetch_bytes_with_policy(
        &manifest_url,
        MAX_MANIFEST_BYTES,
        MANIFEST_TIMEOUT,
        proxy.map(ProxyUrl::as_str),
        true,
        false,
    )
    .await
    .map_err(map_agy_transfer_error)?;

    let parsed: AgyManifest =
        serde_json::from_slice(&bytes).map_err(|source| CliError::AgyArchive {
            asset: format!("{platform_slug}.json"),
            source: ArchiveError::MalformedManifestJson { source },
        })?;
    let clean_ver = parsed.version.trim().to_owned();
    let clean_url = parsed.url.trim().to_owned();
    let clean_hash = parsed.sha512.trim().to_ascii_lowercase();
    if clean_ver.is_empty() || clean_url.is_empty() || !is_valid_sha512_hex(&clean_hash) {
        return Err(CliError::AgyArchive {
            asset: format!("{platform_slug}.json"),
            source: ArchiveError::InvalidManifestFields,
        });
    }
    Ok(AgyManifest {
        version: clean_ver,
        url: clean_url,
        sha512: clean_hash,
    })
}

pub(super) fn is_valid_sha512_hex(s: &str) -> bool {
    s.len() == 128 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(super) fn compute_file_sha512_hex(path: &Path) -> Result<String, CliError> {
    let mut file = File::open(path).map_err(|source| CliError::StateIo {
        path: path.to_path_buf(),
        source,
    })?;
    let mut hasher = Sha512::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|source| CliError::StateIo {
            path: path.to_path_buf(),
            source,
        })?;
        if n == 0 {
            break;
        }
        if let Some(chunk) = buf.get(..n) {
            hasher.update(chunk);
        }
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(128);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    Ok(out)
}

fn is_tar_gz_url(url: &str) -> bool {
    let without_query = url.split(['?', '#']).next().unwrap_or(url);
    let lower = without_query.to_ascii_lowercase();
    lower.ends_with(".tar.gz") || lower.ends_with(".tgz")
}

pub(super) fn asset_name_from_url(url: &str) -> String {
    let without_query = url.split(['?', '#']).next().unwrap_or(url);
    without_query
        .rsplit('/')
        .find(|seg| !seg.is_empty())
        .unwrap_or("agy-payload")
        .to_owned()
}

pub(super) fn extract_agy_from_tar_gz(
    archive_path: &Path,
    dest_bin: &Path,
) -> Result<(), CliError> {
    extract_agy_from_tar_gz_with_limit(archive_path, dest_bin, MAX_EXTRACTED_BINARY_BYTES)
}

pub(super) fn extract_agy_from_tar_gz_with_limit(
    archive_path: &Path,
    dest_bin: &Path,
    max_extracted_bytes: u64,
) -> Result<(), CliError> {
    let asset_name = archive_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("agy.tar.gz")
        .to_owned();
    let file = File::open(archive_path).map_err(|source| CliError::StateIo {
        path: archive_path.to_path_buf(),
        source,
    })?;
    let gz = GzDecoder::new(file);
    let mut archive = Archive::new(gz);
    let entries = archive.entries().map_err(|source| CliError::AgyArchive {
        asset: asset_name.clone(),
        source: ArchiveError::CorruptTarGz { source },
    })?;

    for entry_res in entries {
        let entry = entry_res.map_err(|source| CliError::AgyArchive {
            asset: asset_name.clone(),
            source: ArchiveError::CorruptTarEntry { source },
        })?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let entry_path = entry.path().map_err(|source| CliError::AgyArchive {
            asset: asset_name.clone(),
            source: ArchiveError::InvalidTarEntryPath { source },
        })?;
        let Some(fname) = entry_path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if matches!(fname, "antigravity" | "agy" | "antigravity.exe" | "agy.exe") {
            let mut out = File::create(dest_bin).map_err(|source| CliError::StateIo {
                path: dest_bin.to_path_buf(),
                source,
            })?;
            let mut bounded = entry.take(max_extracted_bytes.saturating_add(1));
            let written =
                io::copy(&mut bounded, &mut out).map_err(|source| CliError::AgyArchive {
                    asset: asset_name.clone(),
                    source: ArchiveError::Decompress { source },
                })?;
            if written > max_extracted_bytes {
                let _ = fs::remove_file(dest_bin);
                return Err(CliError::AgyArchive {
                    asset: asset_name,
                    source: ArchiveError::ExtractedBinaryTooLarge {
                        limit_mib: (max_extracted_bytes / (1024 * 1024)).max(1),
                    },
                });
            }
            out.sync_all().map_err(|source| CliError::StateIo {
                path: dest_bin.to_path_buf(),
                source,
            })?;
            return Ok(());
        }
    }

    Err(CliError::AgyArchive {
        asset: asset_name,
        source: ArchiveError::MissingExecutable {
            expected: "agy".to_owned(),
        },
    })
}

fn make_executable_and_unquarantine(bin_path: &Path) -> Result<(), CliError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = fs::Permissions::from_mode(0o755);
        fs::set_permissions(bin_path, perms).map_err(|source| CliError::StateIo {
            path: bin_path.to_path_buf(),
            source,
        })?;
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("xattr")
            .args(["-d", "com.apple.quarantine"])
            .arg(bin_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(not(unix))]
    {
        let _ = bin_path;
    }
    Ok(())
}

/// Downloads the official `agy` payload into `stage_dir`, verifies its SHA-512 checksum
/// fail-closed, extracts if `.tar.gz`, marks executable, and smoke-tests `--version`.
pub(super) async fn download_and_verify_agy_staged(
    manifest: &AgyManifest,
    stage_dir: &Path,
    proxy: Option<&ProxyUrl>,
    progress_tx: Option<&watch::Sender<TransferProgress>>,
) -> Result<PathBuf, CliError> {
    let payload_path = stage_dir.join("agy-payload.download");
    let asset_name = asset_name_from_url(&manifest.url);
    let target_version = Some(format!("v{}", manifest.version));
    let dl_ctx = progress_tx.map(|tx| DownloadProgressContext {
        tx,
        asset_name: asset_name.clone(),
        target_version: target_version.clone(),
        known_total_bytes: None,
    });
    download_url_with_policy_and_progress(
        &manifest.url,
        &payload_path,
        MAX_PAYLOAD_BYTES,
        PAYLOAD_TIMEOUT,
        proxy.map(ProxyUrl::as_str),
        true,
        dl_ctx.as_ref(),
    )
    .await
    .map_err(map_agy_transfer_error)?;

    emit_progress(
        progress_tx,
        TransferProgress::stage(
            TransferStage::Verifying,
            format!("Verifying SHA-512 checksum of {asset_name}…"),
            Some(asset_name.clone()),
            target_version.clone(),
        ),
    );
    let actual_sha512 = compute_file_sha512_hex(&payload_path)?;
    if !actual_sha512.eq_ignore_ascii_case(&manifest.sha512) {
        let _ = fs::remove_file(&payload_path);
        return Err(CliError::AgyChecksumMismatch {
            asset: manifest.url.clone(),
            expected: manifest.sha512.clone(),
            actual: actual_sha512,
        });
    }

    let staged_bin = stage_dir.join(agy_binary_filename());
    if is_tar_gz_url(&manifest.url) {
        emit_progress(
            progress_tx,
            TransferProgress::stage(
                TransferStage::Extracting,
                format!("Extracting `agy` binary from {asset_name}…"),
                Some(asset_name.clone()),
                target_version.clone(),
            ),
        );
        extract_agy_from_tar_gz(&payload_path, &staged_bin)?;
        let _ = fs::remove_file(&payload_path);
    } else {
        fs::rename(&payload_path, &staged_bin).map_err(|source| CliError::StateIo {
            path: staged_bin.clone(),
            source,
        })?;
    }

    make_executable_and_unquarantine(&staged_bin)?;

    // Smoke-test `--version` before ever touching the destination path.
    emit_progress(
        progress_tx,
        TransferProgress::stage(
            TransferStage::Testing,
            "Running `agy --version` smoke check…",
            Some(asset_name.clone()),
            target_version,
        ),
    );
    if probe_agy_version(&staged_bin, proxy).await.is_none() {
        return Err(CliError::AgyArchive {
            asset: asset_name,
            source: ArchiveError::AgySmokeCheckFailed,
        });
    }

    Ok(staged_bin)
}

/// Atomically swaps `staged_bin` onto `target_bin`, returning a [`BinarySwapGuard`] that
/// restores the previous binary if dropped before `.commit()`.
pub fn install_staged_agy_binary(
    staged_bin: &Path,
    target_bin: &Path,
) -> io::Result<BinarySwapGuard> {
    if let Some(parent) = target_bin.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let backup_path = if target_bin.exists() {
        let file_name = target_bin
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(agy_binary_filename());
        let bak = target_bin.with_file_name(format!("{file_name}{AGY_BACKUP_SUFFIX}"));
        let _ = fs::remove_file(&bak);
        fs::rename(target_bin, &bak)?;
        Some(bak)
    } else {
        None
    };

    let guard = BinarySwapGuard::new(target_bin.to_path_buf(), backup_path);
    if fs::rename(staged_bin, target_bin).is_err() {
        fs::copy(staged_bin, target_bin)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(target_bin, fs::Permissions::from_mode(0o755));
        }
        let _ = fs::remove_file(staged_bin);
    }
    Ok(guard)
}

pub(super) fn map_install_io_error(target: &Path, source: io::Error) -> CliError {
    if source.kind() == io::ErrorKind::PermissionDenied {
        liftgate_upgrade::Error::PermissionDenied {
            path: target.to_path_buf(),
            source,
        }
        .into()
    } else {
        CliError::StateIo {
            path: target.to_path_buf(),
            source,
        }
    }
}
