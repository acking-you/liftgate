//! GitHub Releases resolution for Liftgate Sidebar desktop bundles.

use std::time::Duration;

use liftgate_upgrade::fetch_bytes_with_policy;
use serde::Deserialize;

use crate::error::SidebarInstallError;

const MAX_METADATA_BYTES: u64 = 4 * 1024 * 1024;
const METADATA_TIMEOUT: Duration = Duration::from_secs(25);

#[derive(Debug, Deserialize)]
struct GithubRelease {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: Option<u64>,
}

#[derive(Clone, Debug)]
pub(crate) struct ResolvedSidebarRelease {
    pub repo: String,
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

/// Maps a Rust compile-time target triple onto desktop sidebar bundle targets in preference order.
#[must_use]
pub fn candidate_sidebar_targets(desired: &str) -> Vec<String> {
    match desired {
        "x86_64-unknown-linux-musl" | "x86_64-unknown-linux-gnu" => {
            vec!["x86_64-unknown-linux-gnu".to_owned()]
        }
        "aarch64-unknown-linux-musl" | "aarch64-unknown-linux-gnu" => {
            vec![
                "aarch64-unknown-linux-gnu".to_owned(),
                "x86_64-unknown-linux-gnu".to_owned(),
            ]
        }
        "aarch64-pc-windows-msvc" => vec![
            "aarch64-pc-windows-msvc".to_owned(),
            "x86_64-pc-windows-msvc".to_owned(),
        ],
        other => vec![other.to_owned()],
    }
}

#[must_use]
pub fn sidebar_archive_name(target: &str) -> String {
    let ext = if target.contains("windows") {
        "zip"
    } else {
        "tar.gz"
    };
    format!("liftgate-sidebar-{target}.{ext}")
}

pub(crate) fn validate_repo_slug(repo: &str) -> Result<(), SidebarInstallError> {
    let Some((owner, name)) = repo.split_once('/') else {
        return Err(SidebarInstallError::InvalidRepo {
            raw: repo.to_owned(),
        });
    };
    let valid_part = |part: &str| {
        !part.is_empty()
            && part.len() <= 100
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    if valid_part(owner) && valid_part(name) && !name.contains('/') {
        Ok(())
    } else {
        Err(SidebarInstallError::InvalidRepo {
            raw: repo.to_owned(),
        })
    }
}

pub(crate) fn validate_target(target: &str) -> Result<(), SidebarInstallError> {
    if !target.is_empty()
        && target.len() <= 64
        && target
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        Ok(())
    } else {
        Err(SidebarInstallError::InvalidTarget {
            raw: target.to_owned(),
        })
    }
}

pub(crate) fn validate_tag(tag: &str) -> Result<(), SidebarInstallError> {
    if !tag.is_empty()
        && tag.len() <= 96
        && tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        Ok(())
    } else {
        Err(SidebarInstallError::InvalidTag {
            raw: tag.to_owned(),
        })
    }
}

pub(crate) async fn resolve_sidebar_release(
    repo: &str,
    requested_tag: Option<&str>,
    include_prerelease: bool,
    desired_target: &str,
    proxy: Option<&str>,
    base_url_override: Option<&str>,
) -> Result<ResolvedSidebarRelease, SidebarInstallError> {
    let (api_base, web_base) = match base_url_override.map(str::trim).filter(|s| !s.is_empty()) {
        Some(custom) => {
            let clean = custom.trim_end_matches('/').to_owned();
            (clean.clone(), clean)
        }
        None => (
            "https://api.github.com".to_owned(),
            "https://github.com".to_owned(),
        ),
    };
    let candidates = candidate_sidebar_targets(desired_target);

    if let Some(raw_tag) = requested_tag {
        let mut tag_candidates = vec![raw_tag.to_owned()];
        if !raw_tag.starts_with("sidebar-") && !raw_tag.ends_with("-sidebar") {
            let stripped = raw_tag.trim_start_matches('v');
            tag_candidates.push(format!("sidebar-v{stripped}"));
            tag_candidates.push(format!("v{stripped}-sidebar"));
            if !raw_tag.starts_with('v') {
                tag_candidates.push(format!("v{raw_tag}"));
            }
        }
        let mut last_err = None;
        for tag in tag_candidates {
            let url = format!("{api_base}/repos/{repo}/releases/tags/{tag}");
            match fetch_bytes_with_policy(
                &url,
                MAX_METADATA_BYTES,
                METADATA_TIMEOUT,
                proxy,
                false,
                true,
            )
            .await
            {
                Ok(raw) => {
                    if let Ok(rel) = serde_json::from_slice::<GithubRelease>(&raw)
                        && let Some(resolved) = match_release(repo, &web_base, rel, &candidates)?
                    {
                        return Ok(resolved);
                    }
                }
                Err(err) => last_err = Some(err),
            }
        }
        if let Some(err) = last_err {
            return Err(SidebarInstallError::Transfer(err));
        }
        return Err(SidebarInstallError::NoMatchingRelease {
            repo: repo.to_owned(),
            target: desired_target.to_owned(),
        });
    }

    let list_url = format!("{api_base}/repos/{repo}/releases?per_page=30");
    let raw = fetch_bytes_with_policy(
        &list_url,
        MAX_METADATA_BYTES,
        METADATA_TIMEOUT,
        proxy,
        false,
        true,
    )
    .await?;
    let releases: Vec<GithubRelease> =
        serde_json::from_slice(&raw).map_err(|err| SidebarInstallError::ExtractFailed {
            asset: list_url,
            message: format!("invalid GitHub releases JSON: {err}"),
        })?;

    for rel in releases {
        if rel.draft {
            continue;
        }
        if rel.prerelease && !include_prerelease {
            continue;
        }
        if let Some(resolved) = match_release(repo, &web_base, rel, &candidates)? {
            return Ok(resolved);
        }
    }

    Err(SidebarInstallError::NoMatchingRelease {
        repo: repo.to_owned(),
        target: desired_target.to_owned(),
    })
}

fn match_release(
    repo: &str,
    web_base: &str,
    rel: GithubRelease,
    candidates: &[String],
) -> Result<Option<ResolvedSidebarRelease>, SidebarInstallError> {
    let mut matched = None;
    for target in candidates {
        let archive_name = sidebar_archive_name(target);
        if let Some(asset) = rel.assets.iter().find(|a| a.name == archive_name) {
            matched = Some((
                target.clone(),
                archive_name,
                asset.browser_download_url.clone(),
                asset.size,
            ));
            break;
        }
    }
    let Some((target_triple, archive_name, archive_url, archive_size_bytes)) = matched else {
        return Ok(None);
    };

    let checksums_asset = rel
        .assets
        .iter()
        .find(|a| a.name == "SHA256SUMS-sidebar" || a.name == "SHA256SUMS")
        .ok_or_else(|| SidebarInstallError::MissingChecksumsAsset {
            tag: rel.tag_name.clone(),
        })?;

    let version = extract_version_from_tag(&rel.tag_name);
    let release_url = rel
        .html_url
        .filter(|u| !u.trim().is_empty())
        .unwrap_or_else(|| format!("{web_base}/{repo}/releases/tag/{}", rel.tag_name));
    let _ = rel.name;

    Ok(Some(ResolvedSidebarRelease {
        repo: repo.to_owned(),
        tag: rel.tag_name,
        version,
        release_url,
        published_at: rel.published_at,
        prerelease: rel.prerelease,
        target_triple,
        archive_name,
        archive_url,
        archive_size_bytes,
        checksums_url: checksums_asset.browser_download_url.clone(),
    }))
}

fn extract_version_from_tag(tag: &str) -> String {
    let trimmed = tag
        .trim()
        .strip_prefix("sidebar-")
        .unwrap_or(tag.trim())
        .strip_suffix("-sidebar")
        .unwrap_or(tag.trim().strip_prefix("sidebar-").unwrap_or(tag.trim()));
    trimmed.strip_prefix('v').unwrap_or(trimmed).to_owned()
}
