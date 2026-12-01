use super::*;

/// Queries `<agy> --version` with bounded timeout and returns the normalized version string.
pub async fn probe_agy_version(agy_path: &Path, proxy: Option<&ProxyUrl>) -> Option<String> {
    let mut cmd = Command::new(agy_path);
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure_acp_child_env(&mut cmd, proxy);
    suppress_windows_console(&mut cmd);

    let (status_ok, stdout_str, stderr_str) = run_command_bounded(&mut cmd, Duration::from_secs(6))
        .await
        .ok()?;
    if !status_ok {
        return None;
    }
    let combined = if stdout_str.trim().is_empty() {
        stderr_str.trim()
    } else {
        stdout_str.trim()
    };
    extract_version_token(combined)
}

fn extract_version_token(raw: &str) -> Option<String> {
    let first_line = raw.lines().map(str::trim).find(|l| !l.is_empty())?;
    for token in first_line.split_whitespace() {
        let cleaned = token.trim_matches(|c: char| c == 'v' || c == 'V' || c == ',' || c == ';');
        if SemVer::parse(cleaned).is_some() {
            return Some(cleaned.to_owned());
        }
    }
    Some(first_line.to_owned())
}

/// Checks whether `agy` is signed in using either an active local gateway catalog or `agy models`.
pub async fn probe_agy_auth(
    state_paths: &StatePaths,
    agy_path: &Path,
    proxy: Option<&ProxyUrl>,
) -> AgyAuthStatus {
    if let Ok(Some(daemon)) = state_paths.read_daemon()
        && daemon::is_pid_alive(daemon.pid)
    {
        let same_bin = daemon
            .agy_bin
            .as_ref()
            .is_none_or(|b| canonicalize_clean(b) == canonicalize_clean(agy_path));
        let same_proxy = daemon.agy_proxy.as_deref() == proxy.map(ProxyUrl::as_str);
        if same_bin && same_proxy {
            let client = GatewayClient::new(daemon.listen, daemon.api_key.clone());
            if client.check_health(Duration::from_millis(500)).await
                && let Ok(models) = client.fetch_models().await
                && models.len() > 1
            {
                return AgyAuthStatus::SignedIn {
                    model_count: models.len(),
                    source: "live gateway",
                };
            }
        }
    }

    let mut cmd = Command::new(agy_path);
    cmd.arg("models")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure_acp_child_env(&mut cmd, proxy);
    suppress_windows_console(&mut cmd);

    match run_command_bounded(&mut cmd, Duration::from_secs(10)).await {
        Ok((status_ok, stdout_str, stderr_str)) => {
            let model_count = count_agy_models_output(&stdout_str);
            if status_ok && model_count > 0 {
                return AgyAuthStatus::SignedIn {
                    model_count,
                    source: "agy models",
                };
            }
            classify_auth_probe_failure(&stdout_str, &stderr_str)
        }
        Err(err) => AgyAuthStatus::NetworkError {
            detail: format_error_chain(&err),
        },
    }
}

pub(super) fn count_agy_models_output(stdout_text: &str) -> usize {
    stdout_text
        .lines()
        .map(str::trim)
        .filter(|line| {
            if line.is_empty() || line.starts_with("Fetching") {
                return false;
            }
            if let Some((id_part, _name_part)) = line.split_once('\t') {
                let id = id_part.trim();
                !id.is_empty() && !id.contains(' ')
            } else {
                false
            }
        })
        .count()
}

pub(super) fn classify_auth_probe_failure(stdout_text: &str, stderr_text: &str) -> AgyAuthStatus {
    let combined = format!("{}\n{}", stderr_text.trim(), stdout_text.trim())
        .trim()
        .to_owned();
    let summary_line = combined
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty() && !l.starts_with("Fetching"))
        .unwrap_or("authentication required")
        .to_owned();
    let lower = combined.to_ascii_lowercase();

    let looks_like_auth = lower.contains("login")
        || lower.contains("sign in")
        || lower.contains("signin")
        || lower.contains("unauthenticated")
        || lower.contains("not authenticated")
        || lower.contains("credential")
        || lower.contains("oauth")
        || lower.contains("token expired")
        || lower.contains("401")
        || lower.contains("permission_denied");
    if looks_like_auth {
        return AgyAuthStatus::NotSignedIn {
            detail: summary_line,
        };
    }

    let looks_like_network = lower.contains("proxy")
        || lower.contains("timeout")
        || lower.contains("timed out")
        || lower.contains("connection refused")
        || lower.contains("connection reset")
        || lower.contains("no such host")
        || lower.contains("dial tcp")
        || lower.contains("tls")
        || lower.contains("certificate")
        || lower.contains("unreachable")
        || lower.contains("context deadline exceeded");
    if looks_like_network {
        return AgyAuthStatus::NetworkError {
            detail: summary_line,
        };
    }

    AgyAuthStatus::NotSignedIn {
        detail: summary_line,
    }
}

#[derive(Debug, Error)]
pub(super) enum CommandExecError {
    #[error("failed to spawn process")]
    Spawn(#[source] io::Error),

    #[error("failed waiting for child process")]
    Wait(#[source] io::Error),

    #[error("command timed out after {secs}s")]
    TimedOut { secs: u64 },
}

pub(super) async fn run_command_bounded(
    cmd: &mut Command,
    max_wait: Duration,
) -> Result<(bool, String, String), CommandExecError> {
    let mut child = cmd.spawn().map_err(CommandExecError::Spawn)?;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let read_pair = async {
        let out_fut = read_pipe_bounded(stdout_pipe, MAX_CLI_CAPTURE_BYTES);
        let err_fut = read_pipe_bounded(stderr_pipe, MAX_CLI_CAPTURE_BYTES);
        let (out_bytes, err_bytes) = tokio::join!(out_fut, err_fut);
        let status = child.wait().await.map_err(CommandExecError::Wait)?;
        Ok::<_, CommandExecError>((
            status.success(),
            String::from_utf8_lossy(&out_bytes).into_owned(),
            String::from_utf8_lossy(&err_bytes).into_owned(),
        ))
    };

    if let Ok(res) = timeout(max_wait, read_pair).await {
        res
    } else {
        let _ = child.kill().await;
        let _ = child.wait().await;
        Err(CommandExecError::TimedOut {
            secs: max_wait.as_secs(),
        })
    }
}

pub(super) fn map_agy_transfer_error(err: CliError) -> CliError {
    match err {
        CliError::UpgradeNetwork { url, source } => CliError::AgyNetwork { url, source },
        other => other,
    }
}

async fn read_pipe_bounded<R: tokio::io::AsyncRead + Unpin>(
    pipe: Option<R>,
    cap_bytes: usize,
) -> Vec<u8> {
    let Some(r) = pipe else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut limited = r.take(cap_bytes as u64);
    let _ = limited.read_to_end(&mut out).await;
    out
}
