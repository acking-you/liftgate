use super::*;

pub(super) struct LoopbackUrl {
    pub(super) addr: SocketAddr,
    host_header: String,
    path_and_query: String,
    raw_url: String,
}

pub(super) fn parse_loopback_http_url(url: &str) -> Option<LoopbackUrl> {
    let rest = url.strip_prefix("http://")?;
    let (authority, path_part) = match rest.split_once('/') {
        Some((a, p)) => (a, format!("/{p}")),
        None => (rest, "/".to_owned()),
    };
    let addr: SocketAddr = if let Some(port_str) = authority.strip_prefix("localhost:") {
        let port = port_str.parse::<u16>().ok()?;
        SocketAddr::from(([127, 0, 0, 1], port))
    } else {
        authority.parse::<SocketAddr>().ok()?
    };
    if !addr.ip().is_loopback() {
        return None;
    }
    Some(LoopbackUrl {
        addr,
        host_header: authority.to_owned(),
        path_and_query: path_part,
        raw_url: url.to_owned(),
    })
}

pub(super) async fn download_loopback_http_to_path(
    target: &LoopbackUrl,
    dest: &Path,
    max_bytes: u64,
    max_duration: Duration,
    progress: Option<&DownloadProgressContext<'_>>,
) -> Result<(), CliError> {
    let res = timeout(max_duration, async {
        let mut stream = TcpStream::connect(target.addr).await.map_err(|err| {
            CliError::UpgradeNetwork {
                url: target.raw_url.clone(),
                source: TransferError::LoopbackIo {
                    op: "connect",
                    source: err,
                },
            }
        })?;
        let req = format!(
            "GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: Liftgate-CLI-Updater\r\nConnection: close\r\n\r\n",
            target.path_and_query, target.host_header
        );
        stream
            .write_all(req.as_bytes())
            .await
            .map_err(|err| CliError::UpgradeNetwork {
                url: target.raw_url.clone(),
                source: TransferError::LoopbackIo {
                    op: "write",
                    source: err,
                },
            })?;

        let mut header_buf = Vec::new();
        let mut buf = vec![0u8; 32 * 1024];
        let hdr_end = loop {
            let n = stream
                .read(&mut buf)
                .await
                .map_err(|err| CliError::UpgradeNetwork {
                    url: target.raw_url.clone(),
                    source: TransferError::LoopbackIo {
                        op: "read",
                        source: err,
                    },
                })?;
            if n == 0 {
                return Err(CliError::UpgradeNetwork {
                    url: target.raw_url.clone(),
                    source: TransferError::MalformedHttpHeader,
                });
            }
            if let Some(chunk) = buf.get(..n) {
                header_buf.extend_from_slice(chunk);
            }
            if let Some(pos) = header_buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos;
            }
            if header_buf.len() > 65_536 {
                return Err(CliError::UpgradeNetwork {
                    url: target.raw_url.clone(),
                    source: TransferError::HttpHeaderTooLarge,
                });
            }
        };

        let header_str = String::from_utf8_lossy(header_buf.get(..hdr_end).unwrap_or_default());
        let meta = parse_http_headers_text(&header_str);
        let status = meta.status_code.unwrap_or(0);
        if !(200..300).contains(&status) {
            return Err(CliError::UpgradeNetwork {
                url: target.raw_url.clone(),
                source: TransferError::HttpStatus { status },
            });
        }

        let total_bytes = progress
            .and_then(|p| p.known_total_bytes)
            .or(meta.content_length);
        let file = tokio::fs::File::create(dest)
            .await
            .map_err(|source| CliError::StateIo {
                path: dest.to_path_buf(),
                source,
            })?;
        let mut writer = BufWriter::with_capacity(64 * 1024, file);
        let mut downloaded: u64 = 0;
        let mut tracker = SpeedTracker::new(Instant::now());
        let mut last_emit = Instant::now();

        let initial_body = header_buf.get(hdr_end + 4..).unwrap_or_default();
        if !initial_body.is_empty() {
            downloaded = downloaded.saturating_add(initial_body.len() as u64);
            if downloaded > max_bytes {
                return Err(CliError::UpgradeNetwork {
                    url: target.raw_url.clone(),
                    source: TransferError::PayloadTooLarge {
                        limit_mib: (max_bytes / (1024 * 1024)).max(1),
                    },
                });
            }
            writer
                .write_all(initial_body)
                .await
                .map_err(|source| CliError::StateIo {
                    path: dest.to_path_buf(),
                    source,
                })?;
        }

        loop {
            let n = stream
                .read(&mut buf)
                .await
                .map_err(|err| CliError::UpgradeNetwork {
                    url: target.raw_url.clone(),
                    source: TransferError::LoopbackIo {
                        op: "read",
                        source: err,
                    },
                })?;
            if n == 0 {
                break;
            }
            downloaded = downloaded.saturating_add(n as u64);
            if downloaded > max_bytes {
                return Err(CliError::UpgradeNetwork {
                    url: target.raw_url.clone(),
                    source: TransferError::PayloadTooLarge {
                        limit_mib: (max_bytes / (1024 * 1024)).max(1),
                    },
                });
            }
            if let Some(chunk) = buf.get(..n) {
                writer
                    .write_all(chunk)
                    .await
                    .map_err(|source| CliError::StateIo {
                        path: dest.to_path_buf(),
                        source,
                    })?;
            }
            if let Some(p) = progress {
                let now = Instant::now();
                let rate = tracker.record(now, downloaded);
                if now.duration_since(last_emit) >= PROGRESS_EMIT_INTERVAL {
                    last_emit = now;
                    let _ = p.tx.send_replace(TransferProgress {
                        stage: TransferStage::Downloading,
                        message: format!("Downloading {}…", p.asset_name),
                        asset_name: Some(p.asset_name.clone()),
                        target_version: p.target_version.clone(),
                        downloaded_bytes: downloaded,
                        total_bytes,
                        bytes_per_sec: rate,
                        eta_secs: estimate_eta_secs(downloaded, total_bytes, rate),
                    });
                }
            }
        }

        writer.flush().await.map_err(|source| CliError::StateIo {
            path: dest.to_path_buf(),
            source,
        })?;
        if let Some(p) = progress {
            let rate = tracker.record(Instant::now(), downloaded);
            let _ = p.tx.send_replace(TransferProgress {
                stage: TransferStage::Downloading,
                message: format!("Downloaded {}", p.asset_name),
                asset_name: Some(p.asset_name.clone()),
                target_version: p.target_version.clone(),
                downloaded_bytes: downloaded,
                total_bytes: total_bytes.or(Some(downloaded)),
                bytes_per_sec: rate,
                eta_secs: Some(0),
            });
        }
        Ok(())
    })
    .await
    .map_err(|_| CliError::UpgradeNetwork {
        url: target.raw_url.clone(),
        source: TransferError::TimedOut,
    })?;
    if res.is_err() {
        let _ = fs::remove_file(dest);
    }
    res
}

pub(super) async fn fetch_loopback_http(
    target: &LoopbackUrl,
    max_bytes: u64,
    max_duration: Duration,
) -> Result<Vec<u8>, CliError> {
    timeout(max_duration, async {
        let mut stream = TcpStream::connect(target.addr).await.map_err(|err| {
            CliError::UpgradeNetwork {
                url: target.raw_url.clone(),
                source: TransferError::LoopbackIo {
                    op: "connect",
                    source: err,
                },
            }
        })?;
        let req = format!(
            "GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: Liftgate-CLI-Updater\r\nConnection: close\r\n\r\n",
            target.path_and_query, target.host_header
        );
        stream
            .write_all(req.as_bytes())
            .await
            .map_err(|err| CliError::UpgradeNetwork {
                url: target.raw_url.clone(),
                source: TransferError::LoopbackIo {
                    op: "write",
                    source: err,
                },
            })?;

        let cap = usize::try_from(max_bytes.saturating_add(65_536)).unwrap_or(usize::MAX);
        let mut raw = Vec::new();
        let mut buf = [0u8; 16_384];
        loop {
            let n = stream
                .read(&mut buf)
                .await
                .map_err(|err| CliError::UpgradeNetwork {
                    url: target.raw_url.clone(),
                    source: TransferError::LoopbackIo {
                        op: "read",
                        source: err,
                    },
                })?;
            if n == 0 {
                break;
            }
            if let Some(chunk) = buf.get(..n) {
                raw.extend_from_slice(chunk);
            }
            if raw.len() > cap {
                return Err(CliError::UpgradeNetwork {
                    url: target.raw_url.clone(),
                    source: TransferError::PayloadTooLarge {
                        limit_mib: (max_bytes / (1024 * 1024)).max(1),
                    },
                });
            }
        }

        let Some(hdr_end) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
            return Err(CliError::UpgradeNetwork {
                url: target.raw_url.clone(),
                source: TransferError::MalformedHttpHeader,
            });
        };
        let header_slice = raw.get(..hdr_end).unwrap_or_default();
        let body_slice = raw.get(hdr_end + 4..).unwrap_or_default();
        let header_str = String::from_utf8_lossy(header_slice);
        let status = header_str
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse::<u16>().ok())
            .unwrap_or(0);
        if !(200..300).contains(&status) {
            return Err(CliError::UpgradeNetwork {
                url: target.raw_url.clone(),
                source: TransferError::HttpStatus { status },
            });
        }
        if u64::try_from(body_slice.len()).unwrap_or(u64::MAX) > max_bytes {
            return Err(CliError::UpgradeNetwork {
                url: target.raw_url.clone(),
                source: TransferError::PayloadTooLarge {
                    limit_mib: (max_bytes / (1024 * 1024)).max(1),
                },
            });
        }
        Ok(body_slice.to_vec())
    })
    .await
    .map_err(|_| CliError::UpgradeNetwork {
        url: target.raw_url.clone(),
        source: TransferError::TimedOut,
    })?
}

pub(super) fn is_official_github_host(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split('/').next().unwrap_or("");
    host.eq_ignore_ascii_case("api.github.com") || host.eq_ignore_ascii_case("github.com")
}

pub(super) fn github_auth_token() -> Option<String> {
    for key in ["GITHUB_TOKEN", "GH_TOKEN"] {
        if let Ok(val) = std::env::var(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() && !trimmed.contains(['\r', '\n']) {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

pub(super) fn suppress_windows_console(cmd: &mut Command) {
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

pub(super) fn read_file_bounded(
    path: &Path,
    url: &str,
    max_bytes: u64,
) -> Result<Vec<u8>, CliError> {
    let file = File::open(path).map_err(|source| CliError::StateIo {
        path: path.to_path_buf(),
        source,
    })?;
    let mut out = Vec::new();
    let mut limited = file.take(max_bytes.saturating_add(1));
    limited
        .read_to_end(&mut out)
        .map_err(|source| CliError::StateIo {
            path: path.to_path_buf(),
            source,
        })?;
    if u64::try_from(out.len()).unwrap_or(u64::MAX) > max_bytes {
        return Err(CliError::UpgradeNetwork {
            url: url.to_owned(),
            source: TransferError::PayloadTooLarge {
                limit_mib: (max_bytes / (1024 * 1024)).max(1),
            },
        });
    }
    Ok(out)
}
