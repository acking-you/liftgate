//! HTTPS transfers through the system `curl`.
//!
//! A file download is watched for progress rather than for its age: a slow link finishes, one
//! that stops moving does not hang. When the connection breaks it goes on from the bytes already
//! received. The caller verifies the checksum of the whole file.

use super::*;

/// A download that averages less than 1 KiB/s this long has stalled.
const STALL_SECS: &str = "60";
const STALL_BYTES_PER_SEC: &str = "1024";
/// Attempts in a row that may bring nothing new before a download gives up.
const MAX_IDLE_RESUMES: u32 = 5;
const MAX_RESUME_DELAY: Duration = Duration::from_secs(15);

/// One HTTPS transfer and its bounds.
pub(super) struct HttpsRequest<'a> {
    pub(super) url: &'a str,
    pub(super) dest: &'a Path,
    pub(super) max_bytes: u64,
    pub(super) proxy: Option<&'a str>,
    pub(super) force_direct_when_no_proxy: bool,
    pub(super) accept_github_json: bool,
    pub(super) progress: Option<&'a DownloadProgressContext<'a>>,
}

/// What has arrived of a file so far.
#[derive(Default)]
struct Partial {
    received: u64,
    total: Option<u64>,
}

/// How a transfer ended without the whole file.
pub(super) enum CurlError {
    /// `curl` is not installed.
    Missing,
    Failed(Error),
}

/// How one `curl` run ended without the whole file.
enum AttemptError {
    Missing,
    /// The connection broke or stalled, or the server is briefly unavailable.
    Interrupted(Error),
    /// The server cannot send the rest of a file.
    NoRanges,
    Failed(Error),
}

impl HttpsRequest<'_> {
    fn network(&self, source: TransferError) -> Error {
        Error::Network {
            url: self.url.to_owned(),
            source,
        }
    }

    fn dest_io(&self, source: io::Error) -> Error {
        Error::StateIo {
            path: self.dest.to_path_buf(),
            source,
        }
    }

    /// A single run that must end within `max_duration`, for small answers.
    pub(super) async fn fetch(&self, max_duration: Duration) -> Result<(), CurlError> {
        let deadline = Instant::now() + max_duration;
        self.bounded(deadline, async {
            match self.attempt(deadline, false, &mut Partial::default()).await {
                Ok(()) => Ok(()),
                Err(AttemptError::Missing) => Err(CurlError::Missing),
                Err(AttemptError::Interrupted(err) | AttemptError::Failed(err)) => {
                    Err(CurlError::Failed(err))
                }
                Err(AttemptError::NoRanges) => Err(CurlError::Failed(
                    self.network(TransferError::HttpStatus { status: 416 }),
                )),
            }
        })
        .await
    }

    /// A file download: fails when it stalls and cannot go on, or at `max_duration`.
    pub(super) async fn download(&self, max_duration: Duration) -> Result<(), CurlError> {
        let deadline = Instant::now() + max_duration;
        self.bounded(deadline, async {
            let mut partial = Partial {
                received: 0,
                total: self.progress.and_then(|p| p.known_total_bytes),
            };
            let mut idle_resumes = 0;
            let mut last_error = None;
            loop {
                let before = partial.received;
                let err = match self.attempt(deadline, true, &mut partial).await {
                    Ok(()) => return Ok(()),
                    Err(AttemptError::Missing) if before == 0 => return Err(CurlError::Missing),
                    Err(AttemptError::Missing) => TransferError::NoHttpsDownloadTool,
                    Err(AttemptError::Failed(err)) => return Err(CurlError::Failed(err)),
                    Err(AttemptError::NoRanges) => TransferError::HttpStatus { status: 416 },
                    Err(AttemptError::Interrupted(err)) => {
                        idle_resumes = if partial.received > before {
                            0
                        } else {
                            idle_resumes + 1
                        };
                        if partial.received == 0 || idle_resumes >= MAX_IDLE_RESUMES {
                            return Err(CurlError::Failed(err));
                        }
                        last_error = Some(err);
                        tokio::time::sleep(resume_delay(idle_resumes)).await;
                        continue;
                    }
                };
                // What broke the download says more than why it cannot go on.
                return Err(CurlError::Failed(
                    last_error.unwrap_or_else(|| self.network(err)),
                ));
            }
        })
        .await
    }

    /// Runs `transfer` up to `deadline` and leaves no partial file behind.
    async fn bounded(
        &self,
        deadline: Instant,
        transfer: impl Future<Output = Result<(), CurlError>>,
    ) -> Result<(), CurlError> {
        // `curl` has the same deadline; the grace lets it report the error itself.
        let deadline = tokio::time::Instant::from_std(deadline + Duration::from_secs(5));
        let result = tokio::time::timeout_at(deadline, transfer)
            .await
            .unwrap_or_else(|_| Err(CurlError::Failed(self.network(TransferError::TimedOut))));
        if result.is_err() {
            let _ = fs::remove_file(self.dest);
        }
        result
    }

    /// Runs `curl` once and adds what it receives to `partial`.
    async fn attempt(
        &self,
        deadline: Instant,
        watch_stall: bool,
        partial: &mut Partial,
    ) -> Result<(), AttemptError> {
        let failed = |err| AttemptError::Failed(self.network(err));
        let offset = partial.received;
        let header_path = self.dest.with_file_name(format!(
            "liftgate-hdr-{}-{}.tmp",
            std::process::id(),
            Uuid::new_v4().simple()
        ));
        let _header_guard = TempFileGuard {
            path: header_path.clone(),
        };
        let mut child = match self
            .command(&header_path, deadline, watch_stall, offset)
            .spawn()
        {
            Ok(child) => child,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                return Err(AttemptError::Missing);
            }
            Err(source) => {
                return Err(failed(TransferError::SpawnTool {
                    tool: "curl",
                    source,
                }));
            }
        };
        if let Some(mut stdin_pipe) = child.stdin.take() {
            let _ = stdin_pipe.write_all(self.config().as_bytes()).await;
            let _ = stdin_pipe.shutdown().await;
        }
        let Some(mut stdout_pipe) = child.stdout.take() else {
            return Err(failed(TransferError::MissingStdoutPipe { tool: "curl" }));
        };
        let stderr_pipe = child.stderr.take();
        // Ends with the child, which dies when this future is dropped.
        let stderr_task = tokio::spawn(async move {
            let mut out = Vec::new();
            if let Some(pipe) = stderr_pipe {
                let mut limited = pipe.take(MAX_CURL_STDERR_BYTES as u64);
                let _ = limited.read_to_end(&mut out).await;
            }
            out
        });

        let file = tokio::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(offset == 0)
            .append(offset > 0)
            .open(self.dest)
            .await
            .map_err(|source| AttemptError::Failed(self.dest_io(source)))?;
        let mut writer = BufWriter::with_capacity(64 * 1024, file);
        let mut buf = vec![0u8; 32 * 1024];
        let mut tracker = SpeedTracker::new(Instant::now());
        let mut last_emit = None;
        self.report("Downloading", partial, 0.0);

        loop {
            let n = stdout_pipe.read(&mut buf).await.map_err(|source| {
                failed(TransferError::ToolIo {
                    tool: "curl",
                    source,
                })
            })?;
            let Some(chunk) = buf.get(..n).filter(|chunk| !chunk.is_empty()) else {
                break;
            };
            if partial.total.is_none() {
                partial.total = parse_http_headers_file(&header_path)
                    .content_length
                    .map(|rest| offset.saturating_add(rest));
            }
            let downloaded = partial.received.saturating_add(n as u64);
            if downloaded > self.max_bytes {
                let _ = child.kill().await;
                return Err(failed(TransferError::PayloadTooLarge {
                    limit_mib: (self.max_bytes / (1024 * 1024)).max(1),
                }));
            }
            writer
                .write_all(chunk)
                .await
                .map_err(|source| AttemptError::Failed(self.dest_io(source)))?;
            partial.received = downloaded;

            let now = Instant::now();
            let rate = tracker.record(now, downloaded - offset);
            if last_emit.is_none_or(|last| now.duration_since(last) >= PROGRESS_EMIT_INTERVAL) {
                last_emit = Some(now);
                self.report("Downloading", partial, rate);
            }
        }
        writer
            .flush()
            .await
            .map_err(|source| AttemptError::Failed(self.dest_io(source)))?;
        drop(writer);

        let exit_status = child.wait().await.map_err(|source| {
            failed(TransferError::ToolIo {
                tool: "curl",
                source,
            })
        })?;
        let stderr = stderr_task.await.unwrap_or_default();
        // `--fail` can miss an error answer, so success needs its status checked too.
        let status = parse_http_headers_file(&header_path).status_code;
        let refused = refused_status(status, offset);
        if refused.is_some() || !exit_status.success() {
            return Err(self.classify(deadline, exit_status, refused, &stderr));
        }
        // Nothing left to send, though part of the file is missing.
        if status == Some(416) && partial.total.is_some_and(|total| total != partial.received) {
            return Err(AttemptError::NoRanges);
        }
        let rate = tracker.record(Instant::now(), partial.received - offset);
        partial.total = partial.total.or(Some(partial.received));
        self.report("Downloaded", partial, rate);
        Ok(())
    }

    fn command(
        &self,
        header_path: &Path,
        deadline: Instant,
        watch_stall: bool,
        offset: u64,
    ) -> Command {
        let mut cmd = Command::new(if cfg!(windows) { "curl.exe" } else { "curl" });
        let max_secs = deadline
            .saturating_duration_since(Instant::now())
            .as_secs()
            .max(1);
        // `--fail` keeps the body of an error answer out of the file.
        cmd.args(["-sSL", "--fail", "--proto", "=https"])
            .args(["--proto-redir", "=https", "--max-redirs", "8"])
            .args(["--connect-timeout", "15"])
            .args(["--max-time", &max_secs.to_string()])
            .args(["--max-filesize", &self.max_bytes.to_string()]);
        if watch_stall {
            cmd.args(["--speed-limit", STALL_BYTES_PER_SEC])
                .args(["--speed-time", STALL_SECS]);
        }
        if offset > 0 {
            cmd.args(["--continue-at", &offset.to_string()]);
        }
        cmd.args(["--config", "-", "-D"])
            .arg(header_path)
            .arg(self.url)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        suppress_windows_console(&mut cmd);
        cmd
    }

    /// What goes to `curl` over stdin: secrets never show on the command line.
    fn config(&self) -> String {
        let mut config = String::from("user-agent = \"Liftgate-CLI-Updater\"\n");
        match self.proxy.map(str::trim).filter(|s| !s.is_empty()) {
            Some(proxy) => config.push_str(&curl_proxy_config(proxy)),
            None if self.force_direct_when_no_proxy => config.push_str("noproxy = \"*\"\n"),
            None => {}
        }
        if self.accept_github_json {
            config.push_str("header = \"Accept: application/vnd.github+json\"\n");
        }
        if is_official_github_host(self.url)
            && let Some(tok) = github_auth_token()
        {
            let _ = writeln!(
                config,
                "header = \"Authorization: Bearer {}\"",
                curl_config_escape(&tok)
            );
        }
        config
    }

    fn classify(
        &self,
        deadline: Instant,
        exit_status: std::process::ExitStatus,
        refused: Option<u16>,
        stderr: &[u8],
    ) -> AttemptError {
        if let Some(status) = refused {
            let err = self.network(TransferError::HttpStatus { status });
            return match status {
                408 | 429 | 500 | 502..=504 => AttemptError::Interrupted(err),
                _ => AttemptError::Failed(err),
            };
        }
        // `curl`'s exit codes: could not resolve or connect, HTTP/2 or HTTP/3 stream error, partial
        // file, timed out or stalled, TLS handshake, empty reply, send or receive error.
        const BROKEN: [i32; 13] = [5, 6, 7, 16, 18, 28, 35, 52, 55, 56, 92, 95, 96];
        const RANGE_ERROR: i32 = 33;
        let code = exit_status.code();
        if code == Some(RANGE_ERROR) {
            return AttemptError::NoRanges;
        }
        if Instant::now() >= deadline {
            return AttemptError::Failed(self.network(TransferError::TimedOut));
        }
        let stderr = String::from_utf8_lossy(stderr).trim().to_owned();
        let err = self.network(if stderr.is_empty() {
            TransferError::ToolExitStatus {
                tool: "curl",
                status: exit_status,
            }
        } else {
            TransferError::ToolStderr {
                tool: "curl",
                stderr,
            }
        });
        if code.is_some_and(|code| BROKEN.contains(&code)) {
            AttemptError::Interrupted(err)
        } else {
            AttemptError::Failed(err)
        }
    }

    fn report(&self, verb: &str, partial: &Partial, rate: f64) {
        let Some(p) = self.progress else { return };
        let done = verb == "Downloaded";
        let _ = p.tx.send_replace(TransferProgress {
            stage: TransferStage::Downloading,
            message: format!("{verb} {}{}", p.asset_name, if done { "" } else { "…" }),
            asset_name: Some(p.asset_name.clone()),
            target_version: p.target_version.clone(),
            downloaded_bytes: partial.received,
            total_bytes: partial.total,
            bytes_per_sec: rate,
            eta_secs: if done {
                Some(0)
            } else {
                estimate_eta_secs(partial.received, partial.total, rate)
            },
        });
    }
}

/// The status of an answer that holds no file. Asked to go on from `offset`, 416 means that
/// nothing was left to send.
fn refused_status(status: Option<u16>, offset: u64) -> Option<u16> {
    status.filter(|status| *status >= 400 && !(*status == 416 && offset > 0))
}

/// 1, 2, 4… seconds plus up to a second of jitter, which keeps the gateways an outage cut off
/// from all coming back at once.
fn resume_delay(idle_resumes: u32) -> Duration {
    let jitter = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |now| now.subsec_millis());
    Duration::from_secs(1 << idle_resumes.min(5)).min(MAX_RESUME_DELAY)
        + Duration::from_millis(u64::from(jitter))
}

/// A value quoted for a curl `--config` file.
fn curl_config_escape(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

/// The `proxy` line of a curl config read from stdin: a proxy may hold a password, which must
/// never show on the command line.
pub(super) fn curl_proxy_config(proxy: &str) -> String {
    format!("proxy = \"{}\"\n", curl_config_escape(proxy))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_answer_never_counts_as_a_finished_download() {
        let refused = |headers: &str, offset| {
            refused_status(parse_http_headers_text(headers).status_code, offset)
        };
        let moved = "HTTP/1.1 302 Found\r\nLocation: /b\r\n\r\n";
        for status in [401, 407, 503] {
            let headers = format!("{moved}HTTP/2 {status}\r\ncontent-length: 5\r\n\r\n");
            assert_eq!(refused(&headers, 0), Some(status));
            assert_eq!(refused(&headers, 7), Some(status));
        }
        assert_eq!(refused(&format!("{moved}HTTP/2 200\r\n\r\n"), 0), None);
        assert_eq!(refused("HTTP/1.1 206 Partial Content\r\n\r\n", 7), None);
        // Only a file that is already whole has nothing left to send.
        assert_eq!(refused("HTTP/1.1 416 Range\r\n\r\n", 7), None);
        assert_eq!(refused("HTTP/1.1 416 Range\r\n\r\n", 0), Some(416));
    }
}
