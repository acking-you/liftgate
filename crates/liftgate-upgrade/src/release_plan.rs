use super::*;

pub(super) async fn resolve_release_plan(
    product: Product,
    repo: &str,
    requested_tag: Option<&str>,
    desired_target: &str,
    proxy: Option<&str>,
    base_url_override: Option<&str>,
) -> Result<ResolvedReleasePlan, Error> {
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

    let api_url = match requested_tag {
        Some(tag) => format!("{api_base}/repos/{repo}/releases/tags/{tag}"),
        None => format!("{api_base}/repos/{repo}/releases/latest"),
    };

    match fetch_bytes_bounded(
        &api_url,
        MAX_METADATA_BYTES,
        FETCH_METADATA_TIMEOUT,
        proxy,
        true,
    )
    .await
    {
        Ok(raw_json) => {
            let rel: GithubReleaseResponse =
                serde_json::from_slice(&raw_json).map_err(|source| Error::Network {
                    url: api_url.clone(),
                    source: TransferError::InvalidJson { source },
                })?;
            build_plan_from_api_release(product, repo, &web_base, rel, desired_target)
        }
        Err(Error::Network {
            source: TransferError::HttpStatus { status: 403 | 429 },
            ..
        }) if base_url_override.is_none() => {
            // Fallback when unauthenticated `api.github.com` is rate-limited on shared NAT/VPN IPs.
            let resolved_tag = match requested_tag {
                Some(t) => t.to_owned(),
                None => resolve_latest_tag_via_redirect(repo, &web_base, proxy).await?,
            };
            Ok(build_synthetic_plan(
                product,
                repo,
                &web_base,
                &resolved_tag,
                desired_target,
            ))
        }
        Err(other) => Err(other),
    }
}

fn build_plan_from_api_release(
    product: Product,
    repo: &str,
    web_base: &str,
    rel: GithubReleaseResponse,
    desired_target: &str,
) -> Result<ResolvedReleasePlan, Error> {
    let candidates = candidate_targets_for(desired_target);
    let mut matched: Option<(String, String, GithubAsset)> = None;
    for cand in &candidates {
        let asset_name = product.archive_name(cand);
        if let Some(found) = rel.assets.iter().find(|a| a.name == asset_name) {
            matched = Some((cand.clone(), asset_name, found.clone()));
            break;
        }
    }
    let Some((chosen_target, archive_name, asset)) = matched else {
        return Err(Error::UnsupportedTarget {
            tag: rel.tag_name,
            target: desired_target.to_owned(),
        });
    };

    let checksums_url = rel
        .assets
        .iter()
        .find(|a| a.name == "SHA256SUMS")
        .map_or_else(
            || {
                format!(
                    "{web_base}/{repo}/releases/download/{}/SHA256SUMS",
                    rel.tag_name
                )
            },
            |a| a.browser_download_url.clone(),
        );

    let api_sha256 = asset
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
        .filter(|hex| is_valid_sha256_hex(hex))
        .map(str::to_ascii_lowercase);

    let release_title = rel
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&rel.tag_name)
        .to_owned();
    let release_url = rel
        .html_url
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("{web_base}/{repo}/releases/tag/{}", rel.tag_name));
    let notes_excerpt = rel.body.as_deref().and_then(extract_notes_headline);

    Ok(ResolvedReleasePlan {
        repo: repo.to_owned(),
        tag: rel.tag_name,
        release_title,
        release_url,
        published_at: rel.published_at,
        prerelease: rel.prerelease,
        notes_excerpt,
        target_triple: chosen_target,
        archive_name,
        archive_url: asset.browser_download_url,
        archive_size: (asset.size > 0).then_some(asset.size),
        api_sha256,
        checksums_url,
    })
}

fn build_synthetic_plan(
    product: Product,
    repo: &str,
    web_base: &str,
    tag: &str,
    desired_target: &str,
) -> ResolvedReleasePlan {
    let archive_name = product.archive_name(desired_target);
    ResolvedReleasePlan {
        repo: repo.to_owned(),
        tag: tag.to_owned(),
        release_title: format!("Liftgate {tag}"),
        release_url: format!("{web_base}/{repo}/releases/tag/{tag}"),
        published_at: None,
        prerelease: tag.contains('-'),
        notes_excerpt: None,
        target_triple: desired_target.to_owned(),
        archive_url: format!("{web_base}/{repo}/releases/download/{tag}/{archive_name}"),
        archive_name,
        archive_size: None,
        api_sha256: None,
        checksums_url: format!("{web_base}/{repo}/releases/download/{tag}/SHA256SUMS"),
    }
}

fn candidate_targets_for(desired: &str) -> Vec<String> {
    let mut out = vec![desired.to_owned()];
    // Portable static musl fallback when a Linux host binary was built on a custom gnu triple.
    if let Some(arch) = desired.strip_suffix("-unknown-linux-gnu") {
        out.push(format!("{arch}-unknown-linux-musl"));
    } else if desired == "armv7-unknown-linux-gnueabihf" {
        out.push("armv7-unknown-linux-musleabihf".to_owned());
    }
    out
}

impl Product {
    pub fn archive_name(self, target: &str) -> String {
        let name = match self {
            Self::Liftgate => "liftgate",
            Self::Bench => "lg-bench",
        };
        let suffix = if target.contains("windows") {
            "zip"
        } else {
            "tar.gz"
        };
        format!("{name}-{target}.{suffix}")
    }
}

fn extract_notes_headline(body: &str) -> Option<String> {
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with('#')
            || trimmed.starts_with('|')
            || trimmed.starts_with("> ")
        {
            continue;
        }
        let clean: String = trimmed.chars().take(120).collect();
        return Some(clean);
    }
    None
}

async fn resolve_latest_tag_via_redirect(
    repo: &str,
    web_base: &str,
    proxy: Option<&str>,
) -> Result<String, Error> {
    let latest_url = format!("{web_base}/{repo}/releases/latest");
    let curl_bin = if cfg!(windows) { "curl.exe" } else { "curl" };
    let mut cmd = Command::new(curl_bin);
    cmd.args([
        "-sSL",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--max-redirs",
        "6",
        "--connect-timeout",
        "15",
        "--max-time",
        "20",
        "-o",
        if cfg!(windows) { "NUL" } else { "/dev/null" },
        "-w",
        "%{http_code}\t%{url_effective}",
    ]);
    // A proxy may hold a password: curl reads it from a config on stdin, not from argv.
    let config = proxy
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(curl_proxy_config);
    if config.is_some() {
        cmd.args(["--config", "-"]);
    }
    cmd.arg(&latest_url)
        .stdin(if config.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    suppress_windows_console(&mut cmd);

    let run = async {
        let mut child = cmd.spawn()?;
        if let (Some(config), Some(mut stdin)) = (config, child.stdin.take()) {
            stdin.write_all(config.as_bytes()).await?;
        }
        child.wait_with_output().await
    };
    let out = timeout(FETCH_METADATA_TIMEOUT, run)
        .await
        .map_err(|_| Error::Network {
            url: latest_url.clone(),
            source: TransferError::TimedOut,
        })?
        .map_err(|err| Error::Network {
            url: latest_url.clone(),
            source: TransferError::SpawnTool {
                tool: "curl",
                source: err,
            },
        })?;

    let meta = String::from_utf8_lossy(&out.stdout);
    let (_, effective) = meta.trim().split_once('\t').unwrap_or(("", meta.trim()));
    if let Some((_, tag)) = effective.rsplit_once("/releases/tag/") {
        let clean_tag = tag.split(['?', '#']).next().unwrap_or(tag).trim();
        if !clean_tag.is_empty() {
            return normalize_tag_input(clean_tag);
        }
    }
    Err(Error::Network {
        url: latest_url,
        source: TransferError::MissingReleaseRedirectTag,
    })
}
