//! Only stable sidebar tags participate in automatic updates by default.

use std::time::Duration;

use liftgate_upgrade::{SemVer, fetch_bytes_with_policy};
use serde::{Deserialize, de::DeserializeOwned};
use url::Url;

use crate::SidebarInstallError as Error;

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

pub(crate) struct ResolvedSidebarRelease {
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
pub(crate) fn desktop_target(triple: &str) -> Result<&str, Error> {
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

pub(crate) async fn resolve_sidebar_release(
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
