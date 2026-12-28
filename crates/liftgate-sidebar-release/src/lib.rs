//! Read-only Sidebar inspection shared by the installer and the idle scheduler.
#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use liftgate_executable_path::is_executable_file;
use liftgate_upgrade::{SemVer, fetch_bytes_with_policy};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use url::Url;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid sidebar release URL or unexpected download host")]
    InvalidUrl,
    #[error("invalid sidebar release metadata: {0}")]
    Metadata(serde_json::Error),
    #[error("release server returned the same page twice")]
    RepeatedPage,
    #[error("timed out looking up sidebar releases")]
    Timeout,
    #[error("invalid GitHub repository slug `{raw}` (expected `owner/repo`)")]
    InvalidRepo { raw: String },
    #[error("invalid release target triple `{raw}`")]
    InvalidTarget { raw: String },
    #[error("invalid release tag `{raw}`")]
    InvalidTag { raw: String },
    #[error(
        "no GitHub release in `{repo}` publishes a Liftgate Sidebar bundle for target `{target}`"
    )]
    NoMatchingRelease { repo: String, target: String },
    #[error("release `{tag}` has no checksums file (`SHA256SUMS`)")]
    MissingChecksumsAsset { tag: String },
    #[error("unexpected files in the sidebar install directory at {0}")]
    Unmanaged(PathBuf),
    #[error(transparent)]
    State(#[from] liftgate_state_file::StateFileError),
    #[error("network or transfer error: {0}")]
    Transfer(#[from] liftgate_upgrade::Error),
}

pub const MANIFEST_FILE: &str = "installed.json";
pub const APP_DIR: &str = "app";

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

pub fn receipt(dir: &Path) -> Result<Option<InstalledSidebarManifest>, Error> {
    let file = dir.join(MANIFEST_FILE);
    if dir.is_symlink() || file.is_symlink() {
        return Err(Error::Unmanaged(dir.into()));
    }
    Ok(liftgate_state_file::read_json_bounded(&file, 64 * 1024)?)
}

/// Inspect a complete installation without taking the install lock or recovering
/// a partially committed upgrade. Recovery belongs to the installer.
pub fn installed(root: &Path) -> Result<Option<InstalledSidebarManifest>, Error> {
    let app = root.join(APP_DIR);
    let Some(mut manifest) = receipt(&app)? else {
        return Ok(None);
    };
    let target = desktop_target(&manifest.target_triple)?;
    if !complete(&app, target) {
        return Ok(None);
    }
    manifest.bundle_dir = app.display().to_string();
    manifest.executable_path = executable(&app, target).display().to_string();
    Ok(Some(manifest))
}

/// The installer and launcher agree on a fixed entry point. A receipt never
/// supplies an arbitrary executable, even after moving the state directory.
pub fn executable(root: &Path, target: &str) -> PathBuf {
    root.join(if target.ends_with("-apple-darwin") {
        "Liftgate Sidebar.app/Contents/MacOS/liftgate_sidebar"
    } else if target.ends_with("-windows-msvc") {
        "liftgate-sidebar/liftgate_sidebar.exe"
    } else {
        "liftgate-sidebar/liftgate_sidebar"
    })
}

pub fn complete(root: &Path, target: &str) -> bool {
    let exe = executable(root, target);
    let Some(dir) = exe.parent() else {
        return false;
    };
    let required: &[&str] = if target.ends_with("-apple-darwin") {
        &[
            "../Frameworks/libliftgate_sidebar_ffi.dylib",
            "../Frameworks/App.framework/App",
            "../Frameworks/FlutterMacOS.framework/FlutterMacOS",
            "../Frameworks/cnativeapi.framework/cnativeapi",
        ]
    } else if target.ends_with("-windows-msvc") {
        &[
            "liftgate_sidebar_ffi.dll",
            "flutter_windows.dll",
            "data/app.so",
            "data/icudtl.dat",
        ]
    } else {
        &[
            "lib/libliftgate_sidebar_ffi.so",
            "lib/libflutter_linux_gtk.so",
            "lib/libapp.so",
            "data/icudtl.dat",
        ]
    };
    let regular = |p: &Path| p.metadata().is_ok_and(|m| m.is_file() && m.len() > 0);
    is_executable_file(&exe)
        && !exe.is_symlink()
        && regular(&exe)
        && required.iter().all(|name| regular(&dir.join(name)))
}

const PAGE_SIZE: usize = 30;
const MAX_METADATA_BYTES: u64 = 4 * 1024 * 1024;
const METADATA_TIMEOUT: Duration = Duration::from_secs(25);

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    published_at: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
    size: Option<u64>,
}

pub struct ResolvedSidebarRelease {
    pub tag: String,
    pub version: String,
    pub release_url: String,
    pub published_at: Option<String>,
    pub prerelease: bool,
    pub target_triple: String,
    pub archive_name: String,
    pub archive_url: String,
    pub archive_size_bytes: Option<u64>,
    pub checksums_url: String,
}

/// The static CLI also runs on glibc. Never substitute a different CPU on Linux.
pub fn desktop_target(triple: &str) -> Result<&str, Error> {
    match triple {
        "x86_64-unknown-linux-musl" => Ok("x86_64-unknown-linux-gnu"),
        "aarch64-unknown-linux-musl" => Ok("aarch64-unknown-linux-gnu"),
        "aarch64-pc-windows-msvc" | "x86_64-pc-windows-msvc" => Ok("x86_64-pc-windows-msvc"),
        "aarch64-apple-darwin"
        | "x86_64-apple-darwin"
        | "aarch64-unknown-linux-gnu"
        | "x86_64-unknown-linux-gnu" => Ok(triple),
        _ => Err(Error::InvalidTarget { raw: triple.into() }),
    }
}

fn valid_component(part: &str) -> bool {
    !matches!(part, "" | "." | "..")
        && part.len() <= 100
        && part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn version(raw: &str) -> Option<&str> {
    let v = raw
        .strip_prefix("sidebar-v")
        .or_else(|| raw.strip_prefix('v'))
        .unwrap_or(raw);
    (valid_component(v)
        && v.starts_with(|c: char| c.is_ascii_digit())
        && SemVer::parse(v).is_some())
    .then_some(v)
}

fn download_url(raw: &str) -> Result<Url, Error> {
    let url = Url::parse(raw).map_err(|_| Error::InvalidUrl)?;
    let loopback = url
        .host_str()
        .is_some_and(|h| matches!(h, "localhost" | "127.0.0.1" | "[::1]"));
    if !(url.scheme() == "https" || loopback && url.scheme() == "http")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(Error::InvalidUrl);
    }
    Ok(url)
}

async fn metadata<T: DeserializeOwned>(url: &str, proxy: Option<&str>) -> Result<T, Error> {
    let bytes = fetch_bytes_with_policy(
        url,
        MAX_METADATA_BYTES,
        METADATA_TIMEOUT,
        proxy,
        false,
        true,
    )
    .await?;
    serde_json::from_slice(&bytes).map_err(Error::Metadata)
}

pub async fn resolve_sidebar_release(
    args: &liftgate_cli_args::SidebarInstallArgs,
    proxy: Option<&str>,
) -> Result<ResolvedSidebarRelease, Error> {
    tokio::time::timeout(Duration::from_secs(90), resolve(args, proxy))
        .await
        .map_err(|_| Error::Timeout)?
}

async fn resolve(
    args: &liftgate_cli_args::SidebarInstallArgs,
    proxy: Option<&str>,
) -> Result<ResolvedSidebarRelease, Error> {
    let repo = &args.repo;
    if !repo
        .split_once('/')
        .is_some_and(|(org, name)| valid_component(org) && valid_component(name))
    {
        return Err(Error::InvalidRepo { raw: repo.clone() });
    }
    let target = desktop_target(
        args.target
            .as_deref()
            .unwrap_or(liftgate_upgrade::COMPILE_TARGET),
    )?;
    let ext = if target.contains("windows") {
        "zip"
    } else {
        "tar.gz"
    };
    let archive = format!("liftgate-sidebar-{target}.{ext}");
    let mirror = args.base_url.as_deref().map(|s| s.trim_end_matches('/'));
    let web = download_url(mirror.unwrap_or("https://github.com"))?;
    let api = mirror.unwrap_or("https://api.github.com");
    let base = format!("{api}/repos/{repo}/releases");
    let requested = args
        .version
        .as_deref()
        .map(|raw| {
            let v = version(raw.trim()).ok_or_else(|| Error::InvalidTag { raw: raw.into() })?;
            Ok::<_, Error>(format!("sidebar-v{v}"))
        })
        .transpose()?;

    // Release pages are shared with the far more frequent CLI releases.
    // Stop on the first match, a short page, or a broken mirror repeating a page.
    let mut previous = None;
    for page in 1.. {
        let releases: Vec<Release> = if let Some(tag) = &requested {
            vec![metadata(&format!("{base}/tags/{tag}"), proxy).await?]
        } else {
            metadata(&format!("{base}?per_page={PAGE_SIZE}&page={page}"), proxy).await?
        };
        let full_page = releases.len() == PAGE_SIZE;
        if full_page {
            let first = &releases[0].tag_name;
            if previous.as_ref() == Some(first) {
                return Err(Error::RepeatedPage);
            }
            previous = Some(first.clone());
        }
        for release in releases {
            let tag = release.tag_name;
            let Some(v) = tag
                .strip_prefix("sidebar-v")
                .filter(|v| version(v) == Some(*v))
            else {
                continue;
            };
            let prerelease = release.prerelease || v.contains('-');
            if release.draft
                || requested.as_ref().is_some_and(|pin| pin != &tag)
                || (requested.is_none() && prerelease && !args.prerelease)
            {
                continue;
            }
            let mut sums = None;
            let mut bundle = None;
            for asset in release.assets {
                if asset.name == archive {
                    bundle = Some(asset);
                } else if asset.name == "SHA256SUMS" {
                    sums = Some(asset);
                }
            }
            let Some(bundle) = bundle else {
                continue;
            };
            let sums = sums.ok_or_else(|| Error::MissingChecksumsAsset { tag: tag.clone() })?;
            for asset in [&bundle, &sums] {
                if download_url(&asset.browser_download_url)?.origin() != web.origin() {
                    return Err(Error::InvalidUrl);
                }
            }
            return Ok(ResolvedSidebarRelease {
                release_url: format!(
                    "{}/{repo}/releases/tag/{tag}",
                    web.as_str().trim_end_matches('/')
                ),
                version: v.into(),
                tag,
                prerelease,
                published_at: release.published_at,
                target_triple: target.into(),
                archive_name: bundle.name,
                archive_url: bundle.browser_download_url,
                archive_size_bytes: bundle.size,
                checksums_url: sums.browser_download_url,
            });
        }
        if !full_page {
            break;
        }
    }
    Err(Error::NoMatchingRelease {
        repo: repo.clone(),
        target: target.into(),
    })
}
