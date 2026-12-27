//! Verified GitHub Release installer, status inspector, uninstaller, and launcher for the
//! Flutter+Rust Liftgate Sidebar HUD (`lg sidebar install`, `lg sidebar`).
#![forbid(unsafe_code)]

mod archive;
pub mod error;
mod launch;
mod release;

use std::fs;
use std::path::Path;
use std::time::Duration;

use liftgate_cli_args::SidebarInstallArgs;
use liftgate_core::state::{StatePaths, now_unix_ms};
use liftgate_transfer_progress::{TransferProgress, TransferStage};
use liftgate_upgrade::{
    COMPILE_TARGET, DownloadProgressContext, SemVer, compute_file_sha256,
    download_url_with_policy_and_progress, emit_progress, fetch_bytes_with_policy,
    lookup_sha256_in_sums,
};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

pub use crate::error::SidebarInstallError;
use crate::error::SidebarInstallError as Error;
pub use crate::launch::launch_sidebar;
use release::ResolvedSidebarRelease;

const MAX_CHECKSUMS_BYTES: u64 = 1024 * 1024;
const MAX_BUNDLE_ARCHIVE_BYTES: u64 = 512 * 1024 * 1024;
const CHECKSUMS_TIMEOUT: Duration = Duration::from_secs(25);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);
const MANIFEST_FILE: &str = "installed.json";
const APP_DIR: &str = "app";
const PREVIOUS: &str = "app.previous";
const PREFS_FILE: &str = "prefs.json";

/// Persisted installation receipt stored at `<state_dir>/sidebar/app/installed.json`.
#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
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
#[derive(Debug, Serialize)]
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
#[derive(Debug, Serialize)]
pub struct SidebarStatusReport {
    pub installed: bool,
    pub host_target: String,
    pub install_dir: String,
    pub manifest: Option<InstalledSidebarManifest>,
    pub executable_exists: bool,
    pub prefs_path: String,
}

/// Structured uninstall outcome returned by [`uninstall_sidebar`].
#[derive(Debug, Serialize)]
pub struct SidebarUninstallOutcome {
    pub removed_bundle: bool,
    pub removed_prefs: bool,
    pub sidebar_dir: String,
}

fn io(path: &Path, source: std::io::Error) -> Error {
    Error::Io {
        path: path.into(),
        source,
    }
}

fn exclusive(paths: &StatePaths) -> Result<fs::File, Error> {
    let file = paths.open_sidebar_lock()?;
    file.try_lock().map_err(|err| match err {
        fs::TryLockError::WouldBlock => Error::InUse,
        fs::TryLockError::Error(source) => io(&paths.sidebar_dir(), source),
    })?;
    Ok(file)
}

fn rename(from: &Path, to: &Path) -> Result<(), Error> {
    fs::rename(from, to).map_err(|source| io(to, source))
}

fn receipt(dir: &Path) -> Result<Option<InstalledSidebarManifest>, Error> {
    let file = dir.join(MANIFEST_FILE);
    if dir.is_symlink() || file.is_symlink() {
        return Err(Error::Unmanaged(dir.into()));
    }
    Ok(liftgate_state_file::read_json_bounded(&file, 64 * 1024)?)
}

fn managed(dir: &Path) -> Result<InstalledSidebarManifest, Error> {
    receipt(dir)?.ok_or_else(|| Error::Unmanaged(dir.into()))
}

/// A crash between the two directory renames must not lose the previous
/// version. Its receipt is inside the same directory as the application.
fn recover(root: &Path) -> Result<(), Error> {
    let old = root.join(PREVIOUS);
    let app = root.join(APP_DIR);
    if old.try_exists().map_err(|e| io(&old, e))? {
        managed(&old)?;
        if app.exists() {
            managed(&app)?;
            fs::remove_dir_all(&old).map_err(|e| io(&old, e))?;
        } else {
            rename(&old, &app)?;
        }
    }
    Ok(())
}

pub fn inspect_sidebar_status(paths: &StatePaths) -> Result<SidebarStatusReport, Error> {
    let root = paths.sidebar_dir();
    let app = root.join(APP_DIR);
    if !app.exists() && root.join(PREVIOUS).exists() {
        let _lock = exclusive(paths)?;
        recover(&root)?;
    }
    let mut manifest = receipt(&app)?;
    let mut executable_exists = false;
    let mut installed = false;
    if let Some(m) = &mut manifest {
        let target = release::desktop_target(&m.target_triple)?;
        let exe = archive::executable(&app, target);
        executable_exists = exe.is_file();
        installed = archive::complete(&app, target);
        m.bundle_dir = app.display().to_string();
        m.executable_path = exe.display().to_string();
    }
    Ok(SidebarStatusReport {
        installed,
        executable_exists,
        manifest,
        host_target: COMPILE_TARGET.into(),
        install_dir: app.display().to_string(),
        prefs_path: root.join(PREFS_FILE).display().to_string(),
    })
}

pub fn uninstall_sidebar(
    paths: &StatePaths,
    purge: bool,
) -> Result<SidebarUninstallOutcome, Error> {
    let root = paths.sidebar_dir();
    let mut report = SidebarUninstallOutcome {
        removed_bundle: false,
        removed_prefs: false,
        sidebar_dir: root.display().to_string(),
    };
    if !root.try_exists().map_err(|e| io(&root, e))? {
        return Ok(report);
    }
    let _lock = exclusive(paths)?;
    recover(&root)?;
    let app = root.join(APP_DIR);
    if app.try_exists().map_err(|e| io(&app, e))? {
        managed(&app)?;
        liftgate_sidebar_startup::disable(&root).map_err(|e| io(&root, e))?;
        fs::remove_dir_all(&app).map_err(|e| io(&app, e))?;
        report.removed_bundle = true;
    }
    let prefs = root.join(PREFS_FILE);
    if purge && prefs.try_exists().map_err(|e| io(&prefs, e))? {
        liftgate_state_file::remove_if_exists(&prefs)?;
        report.removed_prefs = true;
    }
    Ok(report)
}

fn progress(
    tx: Option<&watch::Sender<TransferProgress>>,
    stage: TransferStage,
    message: String,
    r: &ResolvedSidebarRelease,
) {
    if tx.is_some() {
        emit_progress(
            tx,
            TransferProgress::stage(
                stage,
                message,
                Some(r.archive_name.clone()),
                Some(r.version.clone()),
            ),
        );
    }
}

async fn download(
    root: &Path,
    r: &ResolvedSidebarRelease,
    proxy: Option<&str>,
    tx: Option<&watch::Sender<TransferProgress>>,
) -> Result<(tempfile::TempDir, String), Error> {
    progress(
        tx,
        TransferStage::Verifying,
        format!("Fetching checksums for {}…", r.tag),
        r,
    );
    let sums = fetch_bytes_with_policy(
        &r.checksums_url,
        MAX_CHECKSUMS_BYTES,
        CHECKSUMS_TIMEOUT,
        proxy,
        false,
        false,
    )
    .await?;
    let expected = lookup_sha256_in_sums(&String::from_utf8_lossy(&sums), &r.archive_name)
        .ok_or_else(|| Error::MissingChecksum {
            tag: r.tag.clone(),
            asset: r.archive_name.clone(),
        })?;
    let stage = tempfile::Builder::new()
        .prefix(".stage-")
        .tempdir_in(root)
        .map_err(|e| io(root, e))?;
    let archive = stage.path().join(&r.archive_name);
    let ctx = tx.map(|tx| DownloadProgressContext {
        tx,
        asset_name: r.archive_name.clone(),
        target_version: Some(r.version.clone()),
        known_total_bytes: r.archive_size_bytes,
    });
    download_url_with_policy_and_progress(
        &r.archive_url,
        &archive,
        MAX_BUNDLE_ARCHIVE_BYTES,
        DOWNLOAD_TIMEOUT,
        proxy,
        false,
        ctx.as_ref(),
    )
    .await?;

    progress(
        tx,
        TransferStage::Verifying,
        format!("Verifying SHA-256 for {}…", r.archive_name),
        r,
    );
    let asset = r.archive_name.clone();
    let target = r.target_triple.clone();
    // Keep the temporary directory alive for the entire blocking operation,
    // including when its waiter is cancelled during verification.
    tokio::task::spawn_blocking(move || {
        let actual = compute_file_sha256(&archive)?;
        if !expected.eq_ignore_ascii_case(&actual) {
            return Err(Error::ChecksumMismatch {
                asset,
                expected,
                actual,
            });
        }
        let app = stage.path().join(APP_DIR);
        archive::extract(&archive, &app).map_err(|source| Error::ExtractFailed {
            asset: asset.clone(),
            source,
        })?;
        if !archive::complete(&app, &target) {
            return Err(Error::MissingExecutable { asset, target });
        }
        Ok((stage, actual))
    })
    .await?
}

fn commit(
    paths: &StatePaths,
    stage: &Path,
    expected: Option<&InstalledSidebarManifest>,
    new: &InstalledSidebarManifest,
) -> Result<(), Error> {
    let next = stage.join(APP_DIR);
    liftgate_state_file::write_json_private(&next.join(MANIFEST_FILE), new)?;
    let _lock = exclusive(paths)?;
    let root = paths.sidebar_dir();
    recover(&root)?;
    let app = root.join(APP_DIR);
    let old = root.join(PREVIOUS);
    // The network transfer ran without a lock. Never undo a newer update
    // or resurrect a bundle that was removed while we downloaded it.
    if inspect_sidebar_status(paths)?.manifest.as_ref() != expected {
        return Err(Error::Changed);
    }
    let replacing = expected.is_some();
    if replacing {
        rename(&app, &old)?;
    } else if app.try_exists().map_err(|e| io(&app, e))? {
        return Err(Error::Unmanaged(app));
    }
    if let Err(err) = rename(&next, &app) {
        if replacing {
            rename(&old, &app)?;
        }
        return Err(err);
    }
    if replacing {
        // The new bundle is committed. Recovery can retry a transient cleanup failure.
        let _ = fs::remove_dir_all(old);
    }
    Ok(())
}

pub async fn install_sidebar_with_progress(
    paths: &StatePaths,
    args: &SidebarInstallArgs,
    tx: Option<&watch::Sender<TransferProgress>>,
) -> Result<SidebarInstallOutcome, Error> {
    let existing = inspect_sidebar_status(paths)?;
    let proxy = resolve_proxy(paths, args.proxy.as_deref())?;
    emit_progress(
        tx,
        TransferProgress::checking(format!("Checking sidebar releases in {}…", args.repo)),
    );
    let r = tokio::time::timeout(
        Duration::from_secs(90),
        release::resolve_sidebar_release(args, proxy.as_deref()),
    )
    .await
    .map_err(|_| Error::Timeout)??;
    let current = existing.manifest.as_ref().filter(|_| existing.installed);
    let source = current.filter(|m| m.repo == args.repo && m.target_triple == r.target_triple);
    let exact = source.filter(|m| m.tag == r.tag);
    let newer = source.is_some_and(|m| SemVer::parse(&m.version) > SemVer::parse(&r.version));
    // Switching back from a preview to an older stable build requires an
    // explicit version. --force only reinstalls an otherwise identical bundle.
    let update_available = exact.is_none() && (!newer || args.version.is_some());
    let mut status = if update_available {
        "update_available"
    } else if newer {
        "newer_version_installed"
    } else {
        "up_to_date"
    };
    let mut installed = None;
    if !args.check && (update_available || args.force && exact.is_some()) {
        // Avoid holding an exclusive installation lock over network I/O.
        drop(exclusive(paths)?);
        let root = paths.ensure_sidebar_dir()?;
        let (stage, sha256) = download(&root, &r, proxy.as_deref(), tx).await?;
        let app = root.join(APP_DIR);
        let manifest = InstalledSidebarManifest {
            tag: r.tag.clone(),
            version: r.version.clone(),
            repo: args.repo.clone(),
            target_triple: r.target_triple.clone(),
            archive_name: r.archive_name.clone(),
            sha256,
            installed_at_unix_ms: now_unix_ms(),
            bundle_dir: app.display().to_string(),
            executable_path: archive::executable(&app, &r.target_triple)
                .display()
                .to_string(),
            release_url: r.release_url.clone(),
        };
        progress(
            tx,
            TransferStage::Installing,
            format!("Installing Liftgate Sidebar {}…", r.tag),
            &r,
        );
        commit(paths, stage.path(), existing.manifest.as_ref(), &manifest)?;
        status = match source {
            None => "installed",
            Some(_) if exact.is_some() => "reinstalled",
            Some(_) if newer => "downgraded",
            Some(_) => "upgraded",
        };
        installed = Some(manifest);
    }
    let active = installed.as_ref().or(current);
    Ok(SidebarInstallOutcome {
        status,
        installed_version: active.map(|m| m.version.clone()),
        target_version: r.version,
        installed: active.is_some(),
        update_available: installed.is_none() && update_available,
        target_triple: r.target_triple,
        archive_name: r.archive_name,
        archive_url: r.archive_url,
        archive_size_bytes: r.archive_size_bytes,
        sha256: installed.as_ref().or(exact).map(|m| m.sha256.clone()),
        tag: r.tag,
        release_url: r.release_url,
        published_at: r.published_at,
        prerelease: r.prerelease,
        bundle_dir: existing.install_dir,
        executable_path: active.map(|m| m.executable_path.clone()),
    })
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
mod tests;
