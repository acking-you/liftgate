//! Safe archive extraction with traversal guards, symlink validation, and executable discovery.

use std::fs::{self, File};
use std::io;
use std::path::{Component, Path, PathBuf};

use flate2::read::GzDecoder;
use tar::{Archive, EntryType};
use zip::ZipArchive;

use crate::error::SidebarInstallError;

const MAX_EXTRACTED_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_ARCHIVE_ENTRIES: usize = 32_768;

/// Extracts a verified `.tar.gz` or `.zip` sidebar bundle into `dest_dir`, rejecting path
/// traversal, absolute paths, and symlinks escaping `dest_dir`.
pub(crate) fn extract_bundle_archive(
    archive_path: &Path,
    archive_name: &str,
    dest_dir: &Path,
) -> Result<(), SidebarInstallError> {
    fs::create_dir_all(dest_dir).map_err(|source| SidebarInstallError::Io {
        path: dest_dir.to_path_buf(),
        source,
    })?;
    if archive_name.ends_with(".zip") {
        extract_zip(archive_path, archive_name, dest_dir)
    } else {
        extract_tar_gz(archive_path, archive_name, dest_dir)
    }
}

/// Finds the main desktop executable inside an extracted sidebar bundle for `target`.
pub(crate) fn locate_bundle_executable(
    bundle_root: &Path,
    target: &str,
    archive_name: &str,
) -> Result<PathBuf, SidebarInstallError> {
    if target.contains("apple-darwin") {
        for candidate in [
            bundle_root.join("Liftgate Sidebar.app/Contents/MacOS/liftgate_sidebar"),
            bundle_root.join("Liftgate Sidebar.app/Contents/MacOS/Liftgate Sidebar"),
            bundle_root
                .join("liftgate-sidebar/Liftgate Sidebar.app/Contents/MacOS/liftgate_sidebar"),
            bundle_root
                .join("liftgate-sidebar/Liftgate Sidebar.app/Contents/MacOS/Liftgate Sidebar"),
        ] {
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
        if let Some(found) = find_macos_app_executable(bundle_root) {
            return Ok(found);
        }
    } else if target.contains("windows") {
        for candidate in [
            bundle_root.join("liftgate_sidebar.exe"),
            bundle_root.join("liftgate-sidebar/liftgate_sidebar.exe"),
        ] {
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    } else {
        for candidate in [
            bundle_root.join("liftgate_sidebar"),
            bundle_root.join("liftgate-sidebar/liftgate_sidebar"),
        ] {
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }

    Err(SidebarInstallError::MissingExecutable {
        asset: archive_name.to_owned(),
        target: target.to_owned(),
    })
}

fn find_macos_app_executable(root: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(root).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() && path.extension().and_then(|e| e.to_str()) == Some("app") {
            let macos_dir = path.join("Contents/MacOS");
            if let Ok(bins) = fs::read_dir(macos_dir) {
                for bin in bins.flatten() {
                    let bin_path = bin.path();
                    if bin_path.is_file() {
                        return Some(bin_path);
                    }
                }
            }
        }
    }
    None
}

fn sanitize_relative_path(
    raw: &Path,
    archive_name: &str,
) -> Result<Option<PathBuf>, SidebarInstallError> {
    let mut clean = PathBuf::new();
    for component in raw.components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(SidebarInstallError::UnsafeArchivePath {
                    asset: archive_name.to_owned(),
                    entry: raw.display().to_string(),
                });
            }
        }
    }
    if clean.as_os_str().is_empty() {
        Ok(None)
    } else {
        Ok(Some(clean))
    }
}

fn validate_symlink_target(
    entry_rel: &Path,
    link_target: &Path,
    archive_name: &str,
) -> Result<(), SidebarInstallError> {
    if link_target.is_absolute() {
        return Err(SidebarInstallError::UnsafeArchivePath {
            asset: archive_name.to_owned(),
            entry: format!("{} -> {}", entry_rel.display(), link_target.display()),
        });
    }
    let mut depth: isize = entry_rel
        .parent()
        .map(|p| p.components().count() as isize)
        .unwrap_or(0);
    for comp in link_target.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(_) => depth += 1,
            Component::ParentDir => {
                depth -= 1;
                if depth < 0 {
                    return Err(SidebarInstallError::UnsafeArchivePath {
                        asset: archive_name.to_owned(),
                        entry: format!("{} -> {}", entry_rel.display(), link_target.display()),
                    });
                }
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(SidebarInstallError::UnsafeArchivePath {
                    asset: archive_name.to_owned(),
                    entry: format!("{} -> {}", entry_rel.display(), link_target.display()),
                });
            }
        }
    }
    Ok(())
}

fn extract_tar_gz(
    archive_path: &Path,
    archive_name: &str,
    dest_dir: &Path,
) -> Result<(), SidebarInstallError> {
    let file = File::open(archive_path).map_err(|source| SidebarInstallError::Io {
        path: archive_path.to_path_buf(),
        source,
    })?;
    let decoder = GzDecoder::new(file);
    let mut archive = Archive::new(decoder);
    let entries = archive
        .entries()
        .map_err(|err| SidebarInstallError::ExtractFailed {
            asset: archive_name.to_owned(),
            message: err.to_string(),
        })?;

    let mut total_bytes: u64 = 0;
    let mut entry_count: usize = 0;
    for entry_res in entries {
        entry_count += 1;
        if entry_count > MAX_ARCHIVE_ENTRIES {
            return Err(SidebarInstallError::ExtractFailed {
                asset: archive_name.to_owned(),
                message: "archive exceeds maximum entry count".to_owned(),
            });
        }
        let mut entry = entry_res.map_err(|err| SidebarInstallError::ExtractFailed {
            asset: archive_name.to_owned(),
            message: err.to_string(),
        })?;
        let raw_path = entry
            .path()
            .map_err(|err| SidebarInstallError::ExtractFailed {
                asset: archive_name.to_owned(),
                message: err.to_string(),
            })?
            .into_owned();
        let Some(rel) = sanitize_relative_path(&raw_path, archive_name)? else {
            continue;
        };
        if rel
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|name| name.starts_with("._"))
        {
            continue;
        }
        let out_path = dest_dir.join(&rel);
        let entry_type = entry.header().entry_type();
        let mode = entry.header().mode().ok();

        match entry_type {
            EntryType::Directory => {
                fs::create_dir_all(&out_path).map_err(|source| SidebarInstallError::Io {
                    path: out_path,
                    source,
                })?;
            }
            EntryType::Regular | EntryType::Continuous => {
                let size = entry.header().size().unwrap_or(0);
                total_bytes = total_bytes.saturating_add(size);
                if total_bytes > MAX_EXTRACTED_BYTES {
                    return Err(SidebarInstallError::ExtractFailed {
                        asset: archive_name.to_owned(),
                        message: "archive exceeds maximum extracted size".to_owned(),
                    });
                }
                if let Some(parent) = out_path.parent() {
                    fs::create_dir_all(parent).map_err(|source| SidebarInstallError::Io {
                        path: parent.to_path_buf(),
                        source,
                    })?;
                }
                let mut out_file =
                    File::create(&out_path).map_err(|source| SidebarInstallError::Io {
                        path: out_path.clone(),
                        source,
                    })?;
                io::copy(&mut entry, &mut out_file).map_err(|source| SidebarInstallError::Io {
                    path: out_path.clone(),
                    source,
                })?;
                apply_unix_mode(&out_path, mode)?;
            }
            EntryType::Symlink => {
                let Some(link_target) = entry
                    .link_name()
                    .map_err(|err| SidebarInstallError::ExtractFailed {
                        asset: archive_name.to_owned(),
                        message: err.to_string(),
                    })?
                    .map(|p| p.into_owned())
                else {
                    continue;
                };
                validate_symlink_target(&rel, &link_target, archive_name)?;
                if let Some(parent) = out_path.parent() {
                    fs::create_dir_all(parent).map_err(|source| SidebarInstallError::Io {
                        path: parent.to_path_buf(),
                        source,
                    })?;
                }
                create_symlink(&link_target, &out_path)?;
            }
            _ => {}
        }
    }
    Ok(())
}

fn extract_zip(
    archive_path: &Path,
    archive_name: &str,
    dest_dir: &Path,
) -> Result<(), SidebarInstallError> {
    let file = File::open(archive_path).map_err(|source| SidebarInstallError::Io {
        path: archive_path.to_path_buf(),
        source,
    })?;
    let mut zip = ZipArchive::new(file).map_err(|err| SidebarInstallError::ExtractFailed {
        asset: archive_name.to_owned(),
        message: err.to_string(),
    })?;
    if zip.len() > MAX_ARCHIVE_ENTRIES {
        return Err(SidebarInstallError::ExtractFailed {
            asset: archive_name.to_owned(),
            message: "archive exceeds maximum entry count".to_owned(),
        });
    }

    let mut total_bytes: u64 = 0;
    for index in 0..zip.len() {
        let mut entry = zip
            .by_index(index)
            .map_err(|err| SidebarInstallError::ExtractFailed {
                asset: archive_name.to_owned(),
                message: err.to_string(),
            })?;
        let raw_name = entry
            .name()
            .map_err(|err| SidebarInstallError::ExtractFailed {
                asset: archive_name.to_owned(),
                message: err.to_string(),
            })?
            .into_owned();
        let Some(rel) = sanitize_relative_path(Path::new(&raw_name), archive_name)? else {
            continue;
        };
        let out_path = dest_dir.join(&rel);
        if entry.is_dir() {
            fs::create_dir_all(&out_path).map_err(|source| SidebarInstallError::Io {
                path: out_path,
                source,
            })?;
            continue;
        }
        total_bytes = total_bytes.saturating_add(entry.size());
        if total_bytes > MAX_EXTRACTED_BYTES {
            return Err(SidebarInstallError::ExtractFailed {
                asset: archive_name.to_owned(),
                message: "archive exceeds maximum extracted size".to_owned(),
            });
        }
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent).map_err(|source| SidebarInstallError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let mut out_file = File::create(&out_path).map_err(|source| SidebarInstallError::Io {
            path: out_path.clone(),
            source,
        })?;
        io::copy(&mut entry, &mut out_file).map_err(|source| SidebarInstallError::Io {
            path: out_path.clone(),
            source,
        })?;
        apply_unix_mode(&out_path, entry.unix_mode())?;
    }
    Ok(())
}

#[cfg(unix)]
fn apply_unix_mode(path: &Path, mode: Option<u32>) -> Result<(), SidebarInstallError> {
    use std::os::unix::fs::PermissionsExt as _;
    let Some(raw) = mode else {
        return Ok(());
    };
    let perms = fs::Permissions::from_mode(raw & 0o777);
    fs::set_permissions(path, perms).map_err(|source| SidebarInstallError::Io {
        path: path.to_path_buf(),
        source,
    })
}

#[cfg(not(unix))]
fn apply_unix_mode(_path: &Path, _mode: Option<u32>) -> Result<(), SidebarInstallError> {
    Ok(())
}

#[cfg(unix)]
fn create_symlink(target: &Path, link_path: &Path) -> Result<(), SidebarInstallError> {
    if link_path.exists() || link_path.symlink_metadata().is_ok() {
        let _ = fs::remove_file(link_path);
    }
    std::os::unix::fs::symlink(target, link_path).map_err(|source| SidebarInstallError::Io {
        path: link_path.to_path_buf(),
        source,
    })
}

#[cfg(not(unix))]
fn create_symlink(_target: &Path, _link_path: &Path) -> Result<(), SidebarInstallError> {
    Ok(())
}
