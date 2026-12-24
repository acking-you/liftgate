use super::*;

/// The most a transfer may take where nothing notices that it stalled.
const UNWATCHED_TIMEOUT: Duration = Duration::from_secs(600);

enum Transfer {
    /// A small answer, wanted soon.
    Answer,
    /// A file, which takes as long as the link needs.
    File,
}

pub(super) async fn fetch_bytes_bounded(
    url: &str,
    max_bytes: u64,
    max_duration: Duration,
    proxy: Option<&str>,
    accept_github_json: bool,
) -> Result<Vec<u8>, Error> {
    fetch_bytes_with_policy(
        url,
        max_bytes,
        max_duration,
        proxy,
        false,
        accept_github_json,
    )
    .await
}

pub async fn fetch_bytes_with_policy(
    url: &str,
    max_bytes: u64,
    max_duration: Duration,
    proxy: Option<&str>,
    force_direct_when_no_proxy: bool,
    accept_github_json: bool,
) -> Result<Vec<u8>, Error> {
    if let Some(loopback) = parse_loopback_http_url(url) {
        return fetch_loopback_http(&loopback, max_bytes, max_duration).await;
    }
    let temp_file = std::env::temp_dir().join(format!(
        "liftgate-fetch-{}-{}.part",
        std::process::id(),
        Uuid::new_v4().simple()
    ));
    let request = HttpsRequest {
        url,
        dest: &temp_file,
        max_bytes,
        proxy,
        force_direct_when_no_proxy,
        accept_github_json,
        progress: None,
    };
    let res = run_https(request, max_duration, Transfer::Answer).await;
    if let Err(err) = res {
        let _ = fs::remove_file(&temp_file);
        return Err(err);
    }
    let bytes = read_file_bounded(&temp_file, url, max_bytes);
    let _ = fs::remove_file(&temp_file);
    bytes
}

pub(super) async fn download_url_to_path_with_progress(
    url: &str,
    dest: &Path,
    max_bytes: u64,
    max_duration: Duration,
    proxy: Option<&str>,
    progress: Option<&DownloadProgressContext<'_>>,
) -> Result<(), Error> {
    download_url_with_policy_and_progress(
        url,
        dest,
        max_bytes,
        max_duration,
        proxy,
        false,
        progress,
    )
    .await
}

/// Downloads a file. Over HTTPS it may take up to `max_duration` as long as bytes keep coming,
/// and goes on where it stopped when the connection breaks.
pub async fn download_url_with_policy_and_progress(
    url: &str,
    dest: &Path,
    max_bytes: u64,
    max_duration: Duration,
    proxy: Option<&str>,
    force_direct_when_no_proxy: bool,
    progress: Option<&DownloadProgressContext<'_>>,
) -> Result<(), Error> {
    if let Some(loopback) = parse_loopback_http_url(url) {
        let max_duration = max_duration.min(UNWATCHED_TIMEOUT);
        return download_loopback_http_to_path(&loopback, dest, max_bytes, max_duration, progress)
            .await;
    }
    let request = HttpsRequest {
        url,
        dest,
        max_bytes,
        proxy,
        force_direct_when_no_proxy,
        accept_github_json: false,
        progress,
    };
    run_https(request, max_duration, Transfer::File).await
}

async fn run_https(
    request: HttpsRequest<'_>,
    max_duration: Duration,
    transfer: Transfer,
) -> Result<(), Error> {
    if !request.url.starts_with("https://") {
        return Err(Error::InvalidInput {
            source: UpgradeInputError::NonHttpsUrl {
                url: request.url.to_owned(),
            },
        });
    }
    let result = match transfer {
        Transfer::Answer => request.fetch(max_duration).await,
        Transfer::File => request.download(max_duration).await,
    };
    match result {
        Ok(()) => Ok(()),
        Err(CurlError::Failed(err)) => Err(err),
        Err(CurlError::Missing) => {
            download_https_fallback(
                request.url,
                request.dest,
                max_duration.min(UNWATCHED_TIMEOUT),
                request.proxy,
                request.force_direct_when_no_proxy,
                request.progress,
            )
            .await
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct HttpHeaderMeta {
    pub(super) status_code: Option<u16>,
    pub(super) content_length: Option<u64>,
}

/// Parses `curl -D` response headers and returns the final non-1xx, non-CONNECT HTTP block.
pub(super) fn parse_http_headers_file(path: &Path) -> HttpHeaderMeta {
    let Ok(bytes) = read_file_bounded(path, "", MAX_HTTP_HEADER_FILE_BYTES) else {
        return HttpHeaderMeta::default();
    };
    parse_http_headers_text(&String::from_utf8_lossy(&bytes))
}

pub(super) fn parse_http_headers_text(text: &str) -> HttpHeaderMeta {
    let mut result = HttpHeaderMeta::default();
    let mut in_ignored_block = false;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if line
            .get(..5)
            .is_some_and(|p| p.eq_ignore_ascii_case("HTTP/"))
        {
            let code = line
                .split_whitespace()
                .nth(1)
                .and_then(|tok| tok.parse::<u16>().ok());
            let is_proxy_connect = line.to_ascii_lowercase().contains("connection established");
            if is_proxy_connect || code.is_some_and(|c| (100..200).contains(&c)) {
                in_ignored_block = true;
            } else {
                in_ignored_block = false;
                result = HttpHeaderMeta {
                    status_code: code,
                    content_length: None,
                };
            }
            continue;
        }
        if in_ignored_block {
            continue;
        }
        if let Some((name, val)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("content-length")
            && let Ok(len) = val.trim().parse::<u64>()
        {
            result.content_length = Some(len);
        }
    }
    result
}

async fn wait_child_with_file_progress(
    tool: &'static str,
    child: tokio::process::Child,
    dest: &Path,
    max_duration: Duration,
    progress: Option<&DownloadProgressContext<'_>>,
) -> Result<std::process::Output, TransferError> {
    let Some(p) = progress else {
        return match timeout(max_duration, child.wait_with_output()).await {
            Ok(res) => res.map_err(|source| TransferError::ToolIo { tool, source }),
            Err(_) => Err(TransferError::TimedOut),
        };
    };

    let mut tracker = SpeedTracker::new(Instant::now());
    let mut wait_fut = std::pin::pin!(child.wait_with_output());
    let mut tick = tokio::time::interval(Duration::from_millis(120));
    let deadline = tokio::time::Instant::now() + max_duration;
    loop {
        tokio::select! {
            res = &mut wait_fut => {
                return res.map_err(|source| TransferError::ToolIo { tool, source });
            }
            () = tokio::time::sleep_until(deadline) => {
                return Err(TransferError::TimedOut);
            }
            _ = tick.tick() => {
                let downloaded = fs::metadata(dest).map_or(0, |m| m.len());
                let rate = tracker.record(Instant::now(), downloaded);
                let _ = p.tx.send_replace(TransferProgress {
                    stage: TransferStage::Downloading,
                    message: format!("Downloading {}…", p.asset_name),
                    asset_name: Some(p.asset_name.clone()),
                    target_version: p.target_version.clone(),
                    downloaded_bytes: downloaded,
                    total_bytes: p.known_total_bytes,
                    bytes_per_sec: rate,
                    eta_secs: estimate_eta_secs(downloaded, p.known_total_bytes, rate),
                });
            }
        }
    }
}

async fn download_https_fallback(
    url: &str,
    dest: &Path,
    max_duration: Duration,
    proxy: Option<&str>,
    force_direct_when_no_proxy: bool,
    progress: Option<&DownloadProgressContext<'_>>,
) -> Result<(), Error> {
    #[cfg(windows)]
    {
        let mut cmd = Command::new("powershell.exe");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "$ProgressPreference='SilentlyContinue'; if ($env:LG_UPG_PROXY) { Invoke-WebRequest -UseBasicParsing -Uri $env:LG_UPG_URL -OutFile $env:LG_UPG_OUT -Proxy $env:LG_UPG_PROXY } else { Invoke-WebRequest -UseBasicParsing -Uri $env:LG_UPG_URL -OutFile $env:LG_UPG_OUT }",
        ])
        .env("LG_UPG_URL", url)
        .env("LG_UPG_OUT", dest)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
        if let Some(p) = proxy.map(str::trim).filter(|s| !s.is_empty()) {
            cmd.env("LG_UPG_PROXY", p);
        } else {
            cmd.env_remove("LG_UPG_PROXY");
            if force_direct_when_no_proxy {
                for &k in liftgate_proxy_env::OUTBOUND_PROXY_ENV_KEYS {
                    cmd.env_remove(k);
                }
            }
        }
        suppress_windows_console(&mut cmd);
        let child = cmd.spawn().map_err(|err| Error::Network {
            url: url.to_owned(),
            source: TransferError::SpawnTool {
                tool: "powershell.exe",
                source: err,
            },
        })?;
        let out =
            wait_child_with_file_progress("powershell.exe", child, dest, max_duration, progress)
                .await
                .map_err(|source| {
                    let _ = fs::remove_file(dest);
                    Error::Network {
                        url: url.to_owned(),
                        source,
                    }
                })?;
        if !out.status.success() {
            let _ = fs::remove_file(dest);
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            return Err(Error::Network {
                url: url.to_owned(),
                source: if stderr.is_empty() {
                    TransferError::ToolExitStatus {
                        tool: "powershell.exe",
                        status: out.status,
                    }
                } else {
                    TransferError::ToolStderr {
                        tool: "powershell.exe",
                        stderr,
                    }
                },
            });
        }
        Ok(())
    }

    #[cfg(not(windows))]
    {
        for (tool, args) in [
            ("wget", vec!["--https-only", "-q", "-O"]),
            ("fetch", vec!["-q", "-o"]),
        ] {
            let mut cmd = Command::new(tool);
            if force_direct_when_no_proxy && proxy.is_none() && tool == "wget" {
                cmd.arg("--no-proxy");
            }
            cmd.args(&args)
                .arg(dest)
                .arg(url)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .kill_on_drop(true);
            if let Some(p) = proxy.map(str::trim).filter(|s| !s.is_empty()) {
                cmd.env("https_proxy", p).env("HTTPS_PROXY", p);
            } else if force_direct_when_no_proxy {
                for &k in liftgate_proxy_env::OUTBOUND_PROXY_ENV_KEYS {
                    cmd.env_remove(k);
                }
            }
            match cmd.spawn() {
                Ok(child) => {
                    let out =
                        wait_child_with_file_progress(tool, child, dest, max_duration, progress)
                            .await
                            .map_err(|source| {
                                let _ = fs::remove_file(dest);
                                Error::Network {
                                    url: url.to_owned(),
                                    source,
                                }
                            })?;
                    if out.status.success() {
                        return Ok(());
                    }
                    let _ = fs::remove_file(dest);
                    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                    return Err(Error::Network {
                        url: url.to_owned(),
                        source: if stderr.is_empty() {
                            TransferError::ToolExitStatus {
                                tool,
                                status: out.status,
                            }
                        } else {
                            TransferError::ToolStderr { tool, stderr }
                        },
                    });
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
                Err(err) => {
                    return Err(Error::Network {
                        url: url.to_owned(),
                        source: TransferError::SpawnTool { tool, source: err },
                    });
                }
            }
        }
        Err(Error::Network {
            url: url.to_owned(),
            source: TransferError::NoHttpsDownloadTool,
        })
    }
}
