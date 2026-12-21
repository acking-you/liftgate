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

pub fn compute_file_sha256(path: &Path) -> Result<String, Error> {
    let mut file = File::open(path).map_err(|source| Error::StateIo {
        path: path.to_path_buf(),
        source,
    })?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65_536];
    loop {
        let n = file.read(&mut buf).map_err(|source| Error::StateIo {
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

pub fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

pub(super) fn unpack_release_binaries(
    archive_path: &Path,
    archive_name: &str,
    stage_dir: &Path,
    product: Product,
) -> Result<Vec<PathBuf>, Error> {
    let zip = archive_name.ends_with(".zip");
    let names: &[&str] = match (product, zip) {
        (Product::Liftgate, false) => &["liftgate", "lg"],
        (Product::Liftgate, true) => &["liftgate.exe", "lg.exe"],
        (Product::Bench, false) => &["lg-bench"],
        (Product::Bench, true) => &["lg-bench.exe"],
    };
    let files: Vec<_> = names.iter().map(|name| stage_dir.join(name)).collect();
    let destination = |base: &str| {
        names
            .iter()
            .position(|&name| name == base)
            .map(|n| files[n].as_path())
    };
    if zip {
        extract_zip_binaries(archive_path, archive_name, destination)?;
    } else {
        extract_targz_binaries(archive_path, archive_name, destination)?;
    }
    if !files[0].is_file() {
        return Err(Error::Archive {
            asset: archive_name.to_owned(),
            source: ArchiveError::MissingExecutable {
                expected: names[0].to_owned(),
            },
        });
    }
    if let Some(alias) = files.get(1)
        && !alias.is_file()
    {
        fs::copy(&files[0], alias).map_err(|source| Error::StateIo {
            path: alias.clone(),
            source,
        })?;
        set_executable_permissions(alias)?;
    }
    Ok(files)
}

fn extract_zip_binaries<'a>(
    archive_path: &Path,
    archive_name: &str,
    destination: impl Fn(&str) -> Option<&'a Path>,
) -> Result<(), Error> {
    let file = File::open(archive_path).map_err(|source| Error::StateIo {
        path: archive_path.to_path_buf(),
        source,
    })?;
    let mut zip = ZipArchive::new(file).map_err(|source| Error::Archive {
        asset: archive_name.to_owned(),
        source: ArchiveError::CorruptZip { source },
    })?;

    for idx in 0..zip.len() {
        let entry = zip.by_index(idx).map_err(|source| Error::Archive {
            asset: archive_name.to_owned(),
            source: ArchiveError::ZipEntry { index: idx, source },
        })?;
        if entry.is_dir() || entry.is_symlink() {
            continue;
        }
        let dest = {
            let entry_name = entry.name().map_err(|source| Error::Archive {
                asset: archive_name.to_owned(),
                source: ArchiveError::ZipEntry { index: idx, source },
            })?;
            let base_name = entry_name
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(entry_name.as_ref());
            destination(base_name)
        };
        if let Some(out_path) = dest {
            write_bounded_stream_to_executable(entry, out_path, archive_name)?;
        }
    }
    Ok(())
}

fn extract_targz_binaries<'a>(
    archive_path: &Path,
    archive_name: &str,
    destination: impl Fn(&str) -> Option<&'a Path>,
) -> Result<(), Error> {
    let file = File::open(archive_path).map_err(|source| Error::StateIo {
        path: archive_path.to_path_buf(),
        source,
    })?;
    let gz = GzDecoder::new(file);
    let mut archive = Archive::new(gz);
    let entries = archive.entries().map_err(|source| Error::Archive {
        asset: archive_name.to_owned(),
        source: ArchiveError::CorruptTarGz { source },
    })?;

    for item in entries {
        let entry = item.map_err(|source| Error::Archive {
            asset: archive_name.to_owned(),
            source: ArchiveError::CorruptTarEntry { source },
        })?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let entry_path = entry.path().map_err(|source| Error::Archive {
            asset: archive_name.to_owned(),
            source: ArchiveError::InvalidTarEntryPath { source },
        })?;
        let Some(base_name) = entry_path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let dest = destination(base_name);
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
) -> Result<(), Error> {
    let mut out = File::create(dest).map_err(|source| Error::StateIo {
        path: dest.to_path_buf(),
        source,
    })?;
    let mut limited = reader.take(MAX_BINARY_EXTRACT_BYTES.saturating_add(1));
    let copied = io::copy(&mut limited, &mut out).map_err(|source| Error::Archive {
        asset: archive_name.to_owned(),
        source: ArchiveError::Decompress { source },
    })?;
    if copied > MAX_BINARY_EXTRACT_BYTES {
        let _ = fs::remove_file(dest);
        return Err(Error::Archive {
            asset: archive_name.to_owned(),
            source: ArchiveError::ExtractedBinaryTooLarge {
                limit_mib: MAX_BINARY_EXTRACT_BYTES / (1024 * 1024),
            },
        });
    }
    out.sync_all().map_err(|source| Error::StateIo {
        path: dest.to_path_buf(),
        source,
    })?;
    drop(out);
    set_executable_permissions(dest)
}

fn set_executable_permissions(path: &Path) -> Result<(), Error> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).map_err(|source| {
            Error::StateIo {
                path: path.to_path_buf(),
                source,
            }
        })?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

pub(super) async fn smoke_check_staged_binary(staged_exe: &Path) -> Result<(), Error> {
    let mut cmd = Command::new(staged_exe);
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    suppress_windows_console(&mut cmd);

    let out = timeout(Duration::from_secs(5), cmd.output())
        .await
        .map_err(|_| Error::Archive {
            asset: staged_exe.display().to_string(),
            source: ArchiveError::SmokeCheckTimeout,
        })?
        .map_err(|source| Error::Archive {
            asset: staged_exe.display().to_string(),
            source: ArchiveError::SmokeCheckExec { source },
        })?;
    if !out.status.success() {
        return Err(Error::Archive {
            asset: staged_exe.display().to_string(),
            source: ArchiveError::SmokeCheckFailed {
                status: out.status,
                stderr: String::from_utf8_lossy(&out.stderr).trim().to_owned(),
            },
        });
    }
    Ok(())
}
