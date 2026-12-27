//! Verified GitHub Release installer, status inspector, uninstaller, and launcher for the
//! Flutter+Rust Liftgate Sidebar HUD (`lg sidebar install`, `lg sidebar`).
#![forbid(unsafe_code)]

mod archive;
pub mod error;
mod launch;
mod release;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use liftgate_cli_args::SidebarInstallArgs;
use liftgate_core::state::{StatePaths, now_unix_ms};
use liftgate_transfer_progress::{TransferProgress, TransferStage};
use liftgate_upgrade::{
    COMPILE_TARGET, DownloadProgressContext, compute_file_sha256,
    download_url_with_policy_and_progress, emit_progress, fetch_bytes_with_policy,
    lookup_sha256_in_sums,
};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use uuid::Uuid;

pub use crate::error::SidebarInstallError;
pub use crate::launch::launch_sidebar;
pub use crate::release::{candidate_sidebar_targets, sidebar_archive_name};

const MAX_CHECKSUMS_BYTES: u64 = 1024 * 1024;
const MAX_BUNDLE_ARCHIVE_BYTES: u64 = 512 * 1024 * 1024;
const CHECKSUMS_TIMEOUT: Duration = Duration::from_secs(25);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);
const MANIFEST_FILE: &str = "installed.json";
const APP_DIR: &str = "app";
const PREFS_FILE: &str = "prefs.json";

/// Persisted installation receipt stored at `<state_dir>/sidebar/installed.json`.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct InstalledSidebarManifest {
    pub tag: String,
    pub version: String,
    pub repo: String,
    pub target_triple: String,
    pub archive_name: String,
    pub sha256: String,
    pub installed_at_unix_ms: u64,
    pub bundle_dir: String,
    pub executable_path: String,
    #[serde(default)]
    pub release_url: String,
}

/// Structured installation outcome returned by [`install_sidebar_with_progress`].
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SidebarInstallOutcome {
    pub status: &'static str,
    pub installed_version: Option<String>,
    pub target_version: String,
    pub tag: String,
    pub installed: bool,
    pub update_available: bool,
    pub target_triple: String,
    pub archive_name: String,
    pub archive_url: String,
    pub archive_size_bytes: Option<u64>,
    pub sha256: Option<String>,
    pub release_url: String,
    pub published_at: Option<String>,
    pub prerelease: bool,
    pub bundle_dir: String,
    pub executable_path: Option<String>,
}

/// Structured status returned by [`inspect_sidebar_status`].
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SidebarStatusReport {
    pub installed: bool,
    pub host_target: String,
    pub install_dir: String,
    pub manifest: Option<InstalledSidebarManifest>,
    pub executable_exists: bool,
    pub prefs_path: String,
}

/// Structured uninstall outcome returned by [`uninstall_sidebar`].
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SidebarUninstallOutcome {
    pub removed_bundle: bool,
    pub removed_prefs: bool,
    pub sidebar_dir: String,
}

struct StageDirGuard {
    path: PathBuf,
}

impl StageDirGuard {
    fn create(base: &Path) -> Result<Self, SidebarInstallError> {
        let path = base.join(format!(
            "stage-{}-{}",
            std::process::id(),
            Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&path).map_err(|source| SidebarInstallError::Io {
            path: path.clone(),
            source,
        })?;
        Ok(Self { path })
    }
}

impl Drop for StageDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Reads the persisted installation manifest if present.
pub fn read_installed_manifest(
    state_paths: &StatePaths,
) -> Result<Option<InstalledSidebarManifest>, SidebarInstallError> {
    let path = state_paths.sidebar_dir().join(MANIFEST_FILE);
    if !path.is_file() {
        return Ok(None);
    }
    let raw = fs::read_to_string(&path).map_err(|source| SidebarInstallError::Io {
        path: path.clone(),
        source,
    })?;
    let parsed: InstalledSidebarManifest =
        serde_json::from_str(&raw).map_err(|err| SidebarInstallError::ExtractFailed {
            asset: path.display().to_string(),
            message: format!("invalid sidebar install manifest: {err}"),
        })?;
    Ok(Some(parsed))
}

/// Inspects the current installation state of the Liftgate Sidebar bundle.
pub fn inspect_sidebar_status(
    state_paths: &StatePaths,
) -> Result<SidebarStatusReport, SidebarInstallError> {
    let sidebar_dir = state_paths.sidebar_dir();
    let manifest = read_installed_manifest(state_paths)?;
    let executable_exists = manifest
        .as_ref()
        .is_some_and(|m| Path::new(&m.executable_path).is_file());
    Ok(SidebarStatusReport {
        installed: manifest.is_some() && executable_exists,
        host_target: COMPILE_TARGET.to_owned(),
        install_dir: sidebar_dir.join(APP_DIR).display().to_string(),
        manifest,
        executable_exists,
        prefs_path: sidebar_dir.join(PREFS_FILE).display().to_string(),
    })
}

/// Removes the installed Liftgate Sidebar bundle and receipt, preserving user preferences unless
/// `purge_prefs` is true.
pub fn uninstall_sidebar(
    state_paths: &StatePaths,
    purge_prefs: bool,
) -> Result<SidebarUninstallOutcome, SidebarInstallError> {
    let sidebar_dir = state_paths.sidebar_dir();
    let app_dir = sidebar_dir.join(APP_DIR);
    let manifest_path = sidebar_dir.join(MANIFEST_FILE);
    let prefs_path = sidebar_dir.join(PREFS_FILE);

    let mut removed_bundle = false;
    if app_dir.exists() {
        fs::remove_dir_all(&app_dir).map_err(|source| SidebarInstallError::Io {
            path: app_dir,
            source,
        })?;
        removed_bundle = true;
    }
    if manifest_path.exists() {
        fs::remove_file(&manifest_path).map_err(|source| SidebarInstallError::Io {
            path: manifest_path,
            source,
        })?;
        removed_bundle = true;
    }
    let mut removed_prefs = false;
    if purge_prefs && prefs_path.exists() {
        fs::remove_file(&prefs_path).map_err(|source| SidebarInstallError::Io {
            path: prefs_path,
            source,
        })?;
        removed_prefs = true;
    }

    Ok(SidebarUninstallOutcome {
        removed_bundle,
        removed_prefs,
        sidebar_dir: sidebar_dir.display().to_string(),
    })
}

/// Checks GitHub Releases, verifies SHA-256 against `SHA256SUMS`, safely extracts the desktop
/// bundle, and atomically installs it into `<state_dir>/sidebar/app/`.
pub async fn install_sidebar_with_progress(
    state_paths: &StatePaths,
    args: &SidebarInstallArgs,
    progress_tx: Option<&watch::Sender<TransferProgress>>,
) -> Result<SidebarInstallOutcome, SidebarInstallError> {
    release::validate_repo_slug(&args.repo)?;
    let requested_tag = args
        .version
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(tag) = requested_tag {
        release::validate_tag(tag)?;
    }
    let desired_target = args
        .target
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(COMPILE_TARGET);
    release::validate_target(desired_target)?;

    let proxy_url = resolve_proxy(state_paths, args.proxy.as_deref())?;
    let proxy_str = proxy_url.as_deref();

    emit_progress(
        progress_tx,
        TransferProgress::checking(format!("Checking sidebar releases in {}…", args.repo)),
    );
    let resolved = release::resolve_sidebar_release(
        &args.repo,
        requested_tag,
        args.prerelease,
        desired_target,
        proxy_str,
        args.base_url.as_deref(),
    )
    .await?;

    let existing = read_installed_manifest(state_paths)?;
    let existing_ok = existing
        .as_ref()
        .is_some_and(|m| Path::new(&m.executable_path).is_file());
    let installed_version = existing.as_ref().map(|m| m.version.clone());
    let already_same_tag = existing_ok
        && existing
            .as_ref()
            .is_some_and(|m| m.tag == resolved.tag && m.target_triple == resolved.target_triple);

    let sidebar_dir = state_paths.sidebar_dir();
    let app_dir = sidebar_dir.join(APP_DIR);

    if args.check {
        let status = if already_same_tag {
            "up_to_date"
        } else {
            "update_available"
        };
        return Ok(SidebarInstallOutcome {
            status,
            installed_version,
            target_version: resolved.version,
            tag: resolved.tag,
            installed: false,
            update_available: !already_same_tag,
            target_triple: resolved.target_triple,
            archive_name: resolved.archive_name,
            archive_url: resolved.archive_url,
            archive_size_bytes: resolved.archive_size_bytes,
            sha256: None,
            release_url: resolved.release_url,
            published_at: resolved.published_at,
            prerelease: resolved.prerelease,
            bundle_dir: app_dir.display().to_string(),
            executable_path: existing.map(|m| m.executable_path),
        });
    }

    if already_same_tag && !args.force {
        return Ok(SidebarInstallOutcome {
            status: "up_to_date",
            installed_version,
            target_version: resolved.version,
            tag: resolved.tag,
            installed: false,
            update_available: false,
            target_triple: resolved.target_triple,
            archive_name: resolved.archive_name,
            archive_url: resolved.archive_url,
            archive_size_bytes: resolved.archive_size_bytes,
            sha256: existing.as_ref().map(|m| m.sha256.clone()),
            release_url: resolved.release_url,
            published_at: resolved.published_at,
            prerelease: resolved.prerelease,
            bundle_dir: app_dir.display().to_string(),
            executable_path: existing.map(|m| m.executable_path),
        });
    }

    let sidebar_root = state_paths.ensure_sidebar_dir()?;
    let stage = StageDirGuard::create(&sidebar_root)?;

    // 1. Download and parse mandatory SHA-256 checksums BEFORE extracting anything.
    emit_progress(
        progress_tx,
        TransferProgress::stage(
            TransferStage::Verifying,
            format!("Fetching SHA-256 checksums for {}…", resolved.tag),
            Some(resolved.archive_name.clone()),
            Some(resolved.version.clone()),
        ),
    );
    let sums_bytes = fetch_bytes_with_policy(
        &resolved.checksums_url,
        MAX_CHECKSUMS_BYTES,
        CHECKSUMS_TIMEOUT,
        proxy_str,
        false,
        false,
    )
    .await?;
    let sums_text = String::from_utf8_lossy(&sums_bytes);
    let expected_sha256 =
        lookup_sha256_in_sums(&sums_text, &resolved.archive_name).ok_or_else(|| {
            SidebarInstallError::MissingChecksum {
                tag: resolved.tag.clone(),
                asset: resolved.archive_name.clone(),
            }
        })?;

    // 2. Download the release bundle archive into the private staging directory.
    let archive_path = stage.path.join(&resolved.archive_name);
    let progress_ctx = progress_tx.map(|tx| DownloadProgressContext {
        tx,
        asset_name: resolved.archive_name.clone(),
        target_version: Some(resolved.version.clone()),
        known_total_bytes: resolved.archive_size_bytes,
    });
    download_url_with_policy_and_progress(
        &resolved.archive_url,
        &archive_path,
        MAX_BUNDLE_ARCHIVE_BYTES,
        DOWNLOAD_TIMEOUT,
        proxy_str,
        false,
        progress_ctx.as_ref(),
    )
    .await?;

    // 3. Strictly verify the downloaded archive's SHA-256 digest.
    emit_progress(
        progress_tx,
        TransferProgress::stage(
            TransferStage::Verifying,
            format!("Verifying SHA-256 for {}…", resolved.archive_name),
            Some(resolved.archive_name.clone()),
            Some(resolved.version.clone()),
        ),
    );
    let actual_sha256 = compute_file_sha256(&archive_path)?;
    if !actual_sha256.eq_ignore_ascii_case(&expected_sha256) {
        return Err(SidebarInstallError::ChecksumMismatch {
            asset: resolved.archive_name,
            expected: expected_sha256,
            actual: actual_sha256,
        });
    }

    // 4. Safely extract into staging and verify the desktop executable is present.
    emit_progress(
        progress_tx,
        TransferProgress::stage(
            TransferStage::Installing,
            format!("Installing Liftgate Sidebar {}…", resolved.tag),
            Some(resolved.archive_name.clone()),
            Some(resolved.version.clone()),
        ),
    );
    let extracted_dir = stage.path.join("extracted");
    archive::extract_bundle_archive(&archive_path, &resolved.archive_name, &extracted_dir)?;
    let staged_exe = archive::locate_bundle_executable(
        &extracted_dir,
        &resolved.target_triple,
        &resolved.archive_name,
    )?;
    let rel_exe = staged_exe
        .strip_prefix(&extracted_dir)
        .map(Path::to_path_buf)
        .unwrap_or(staged_exe);

    // 5. Atomically swap the bundle directory into `<state_dir>/sidebar/app`.
    let final_app_dir = sidebar_root.join(APP_DIR);
    swap_directory_atomic(&extracted_dir, &final_app_dir)?;
    let final_exe = final_app_dir.join(rel_exe);

    let manifest = InstalledSidebarManifest {
        tag: resolved.tag.clone(),
        version: resolved.version.clone(),
        repo: resolved.repo.clone(),
        target_triple: resolved.target_triple.clone(),
        archive_name: resolved.archive_name.clone(),
        sha256: expected_sha256.clone(),
        installed_at_unix_ms: now_unix_ms(),
        bundle_dir: final_app_dir.display().to_string(),
        executable_path: final_exe.display().to_string(),
        release_url: resolved.release_url.clone(),
    };
    let manifest_path = sidebar_root.join(MANIFEST_FILE);
    liftgate_state_file::write_json_private(&manifest_path, &manifest).map_err(|err| {
        SidebarInstallError::ExtractFailed {
            asset: manifest_path.display().to_string(),
            message: err.to_string(),
        }
    })?;

    let status = if existing_ok { "upgraded" } else { "installed" };
    Ok(SidebarInstallOutcome {
        status,
        installed_version,
        target_version: resolved.version,
        tag: resolved.tag,
        installed: true,
        update_available: true,
        target_triple: resolved.target_triple,
        archive_name: resolved.archive_name,
        archive_url: resolved.archive_url,
        archive_size_bytes: resolved.archive_size_bytes,
        sha256: Some(expected_sha256),
        release_url: resolved.release_url,
        published_at: resolved.published_at,
        prerelease: resolved.prerelease,
        bundle_dir: final_app_dir.display().to_string(),
        executable_path: Some(final_exe.display().to_string()),
    })
}

fn swap_directory_atomic(staged_dir: &Path, target_dir: &Path) -> Result<(), SidebarInstallError> {
    let backup = target_dir
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!("app.old-{}", Uuid::new_v4().simple()));
    let had_previous = target_dir.exists();
    if had_previous {
        fs::rename(target_dir, &backup).map_err(|source| SidebarInstallError::Io {
            path: target_dir.to_path_buf(),
            source,
        })?;
    }
    if let Err(source) = fs::rename(staged_dir, target_dir) {
        if had_previous {
            let _ = fs::rename(&backup, target_dir);
        }
        return Err(SidebarInstallError::Io {
            path: target_dir.to_path_buf(),
            source,
        });
    }
    if had_previous {
        let _ = fs::remove_dir_all(&backup);
    }
    Ok(())
}

fn resolve_proxy(
    state_paths: &StatePaths,
    cli_proxy: Option<&str>,
) -> Result<Option<String>, SidebarInstallError> {
    let settings = state_paths.read_settings()?;
    let env_proxy = std::env::var("AGY_PROXY").ok();
    let resolved = state_paths
        .resolve_effective_default_proxy(cli_proxy.or(env_proxy.as_deref()), &settings)?;
    Ok(resolved.map(|p| p.as_str().to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::GzEncoder};
    use sha2::{Digest as _, Sha256};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;

    fn build_fake_macos_bundle_tar_gz(include_traversal: bool) -> Vec<u8> {
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        {
            let mut builder = tar::Builder::new(&mut enc);
            let payload = b"#!/bin/sh\necho liftgate-sidebar-ok\n";
            let mut header = tar::Header::new_gnu();
            header.set_size(payload.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder
                .append_data(
                    &mut header,
                    "Liftgate Sidebar.app/Contents/MacOS/liftgate_sidebar",
                    &payload[..],
                )
                .expect("append executable");
            if include_traversal {
                let evil = b"pwn";
                let mut bad = tar::Header::new_gnu();
                bad.set_size(evil.len() as u64);
                bad.set_mode(0o644);
                bad.set_path("../escape.txt").ok();
                // Use raw GNU header path bytes to test traversal defense.
                let raw = bad.as_gnu_mut().expect("gnu header");
                let bytes = b"../escape.txt";
                raw.name[..bytes.len()].copy_from_slice(bytes);
                bad.set_cksum();
                builder
                    .append(&bad, &evil[..])
                    .expect("append traversal entry");
            }
            builder.finish().expect("finish tar");
        }
        enc.finish().expect("finish gzip")
    }

    async fn serve_mock_release(
        archive_name: &'static str,
        archive_bytes: Vec<u8>,
        checksums_body: String,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let base = format!("http://{addr}");
        let base_clone = base.clone();
        let handle = tokio::spawn(async move {
            for _ in 0..8 {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                let (status, body): (&str, Vec<u8>) = if path.contains("/releases")
                    && !path.contains("/download/")
                {
                    let json = serde_json::json!([{
                        "tag_name": "sidebar-v0.1.0",
                        "name": "Liftgate Sidebar v0.1.0",
                        "html_url": format!("{base_clone}/acking-you/liftgate/releases/tag/sidebar-v0.1.0"),
                        "draft": false,
                        "prerelease": false,
                        "assets": [
                            {
                                "name": archive_name,
                                "browser_download_url": format!("{base_clone}/download/{archive_name}"),
                                "size": archive_bytes.len()
                            },
                            {
                                "name": "SHA256SUMS",
                                "browser_download_url": format!("{base_clone}/download/SHA256SUMS"),
                                "size": checksums_body.len()
                            }
                        ]
                    }]);
                    ("200 OK", serde_json::to_vec(&json).expect("json"))
                } else if path.ends_with("/SHA256SUMS") {
                    ("200 OK", checksums_body.as_bytes().to_vec())
                } else if path.ends_with(archive_name) {
                    ("200 OK", archive_bytes.clone())
                } else {
                    ("404 Not Found", b"not found".to_vec())
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.write_all(&body).await;
            }
        });
        (base, handle)
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        let digest = Sha256::digest(bytes);
        liftgate_upgrade::hex_lower(&digest)
    }

    #[tokio::test]
    async fn download_integrity_verifies_sha256_and_rejects_tampered_or_missing_digests() {
        let archive_name = "liftgate-sidebar-aarch64-apple-darwin.tar.gz";
        let archive_bytes = build_fake_macos_bundle_tar_gz(false);
        let good_sha = sha256_hex(&archive_bytes);

        // 1. Valid SHA-256 installs cleanly and writes manifest.
        let (base_ok, server_ok) = serve_mock_release(
            archive_name,
            archive_bytes.clone(),
            format!("{good_sha}  {archive_name}\n"),
        )
        .await;
        let tmp_ok = tempfile::tempdir().expect("tempdir");
        let state_ok = StatePaths::resolve(Some(tmp_ok.path().to_path_buf())).expect("state");
        let args_ok = SidebarInstallArgs {
            repo: "acking-you/liftgate".to_owned(),
            target: Some("aarch64-apple-darwin".to_owned()),
            base_url: Some(base_ok),
            ..SidebarInstallArgs::default()
        };
        let out = install_sidebar_with_progress(&state_ok, &args_ok, None)
            .await
            .expect("valid archive must install");
        assert_eq!(out.status, "installed");
        assert_eq!(out.sha256.as_deref(), Some(good_sha.as_str()));
        let status = inspect_sidebar_status(&state_ok).expect("status");
        assert!(status.installed);
        assert!(status.executable_exists);
        server_ok.abort();

        // 2. Tampered checksum MUST fail with ChecksumMismatch and install nothing.
        let wrong_sha = "0".repeat(64);
        let (base_bad, server_bad) = serve_mock_release(
            archive_name,
            archive_bytes.clone(),
            format!("{wrong_sha}  {archive_name}\n"),
        )
        .await;
        let tmp_bad = tempfile::tempdir().expect("tempdir");
        let state_bad = StatePaths::resolve(Some(tmp_bad.path().to_path_buf())).expect("state");
        let args_bad = SidebarInstallArgs {
            repo: "acking-you/liftgate".to_owned(),
            target: Some("aarch64-apple-darwin".to_owned()),
            base_url: Some(base_bad),
            ..SidebarInstallArgs::default()
        };
        let err = install_sidebar_with_progress(&state_bad, &args_bad, None)
            .await
            .expect_err("tampered checksum must fail");
        assert!(matches!(err, SidebarInstallError::ChecksumMismatch { .. }));
        assert!(
            !inspect_sidebar_status(&state_bad)
                .expect("status")
                .installed
        );
        server_bad.abort();

        // 3. Missing digest line MUST fail with MissingChecksum.
        let (base_missing, server_missing) = serve_mock_release(
            archive_name,
            archive_bytes,
            format!("{good_sha}  other-file.tar.gz\n"),
        )
        .await;
        let tmp_missing = tempfile::tempdir().expect("tempdir");
        let state_missing =
            StatePaths::resolve(Some(tmp_missing.path().to_path_buf())).expect("state");
        let args_missing = SidebarInstallArgs {
            repo: "acking-you/liftgate".to_owned(),
            target: Some("aarch64-apple-darwin".to_owned()),
            base_url: Some(base_missing),
            ..SidebarInstallArgs::default()
        };
        let err = install_sidebar_with_progress(&state_missing, &args_missing, None)
            .await
            .expect_err("missing digest must fail");
        assert!(matches!(err, SidebarInstallError::MissingChecksum { .. }));
        server_missing.abort();

        // 4. Path-traversal archive entry MUST be rejected even with a matching checksum.
        let evil_bytes = build_fake_macos_bundle_tar_gz(true);
        let evil_sha = sha256_hex(&evil_bytes);
        let (base_evil, server_evil) = serve_mock_release(
            archive_name,
            evil_bytes,
            format!("{evil_sha}  {archive_name}\n"),
        )
        .await;
        let tmp_evil = tempfile::tempdir().expect("tempdir");
        let state_evil = StatePaths::resolve(Some(tmp_evil.path().to_path_buf())).expect("state");
        let args_evil = SidebarInstallArgs {
            repo: "acking-you/liftgate".to_owned(),
            target: Some("aarch64-apple-darwin".to_owned()),
            base_url: Some(base_evil),
            ..SidebarInstallArgs::default()
        };
        let err = install_sidebar_with_progress(&state_evil, &args_evil, None)
            .await
            .expect_err("traversal archive must fail");
        assert!(matches!(err, SidebarInstallError::UnsafeArchivePath { .. }));
        server_evil.abort();
    }
}
