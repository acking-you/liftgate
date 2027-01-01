use liftgate_provider_instances::{AgyHome, AgySessionFolder};
use liftgate_types::provider::ProviderId;

use super::*;

/// Queries `<agy> --version` with bounded timeout and returns the normalized version string.
pub async fn probe_agy_version(agy_path: &Path, proxy: Option<&ProxyUrl>) -> Option<String> {
    let _process = liftgate_resource_budget::WorkerPermit::acquire().ok()?;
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

/// The running gateway that uses this `agy` with the built-in instance. If that one is turned off,
/// the gateway does not run it, and the CLI is asked itself.
fn matching_gateway(
    state_paths: &StatePaths,
    agy_path: &Path,
    proxy: Option<&ProxyUrl>,
) -> Option<GatewayClient> {
    let registry = state_paths.read_provider_registry();
    if registry
        .providers
        .iter()
        .any(|p| p.id == ProviderId::agy() && !p.enabled)
    {
        return None;
    }
    let running = state_paths.read_daemon().ok()??;
    let same_bin = running
        .agy_bin
        .as_ref()
        .is_none_or(|b| canonicalize_clean(b) == canonicalize_clean(agy_path));
    let same_proxy = running.agy_proxy.as_deref() == proxy.map(ProxyUrl::as_str);
    (same_bin && same_proxy && daemon::is_pid_alive(running.pid))
        .then(|| GatewayClient::new(running.listen, running.api_key))
}

/// The CLI's models command can launch several additional processes. On
/// constrained hosts ask the same official ACP catalog as the gateway.
pub(super) async fn small_host_models(
    state_paths: &StatePaths,
    agy_path: &Path,
    proxy: Option<&ProxyUrl>,
) -> Result<Vec<liftgate_types::acp::AvailableModel>, CliError> {
    if let Some(client) = matching_gateway(state_paths, agy_path, proxy)
        && client.check_health(Duration::from_millis(500)).await
    {
        return client.fetch_agy_catalog().await;
    }

    standalone_models(agy_path, proxy, None, builtin_session_folder(state_paths)).await
}

/// A login check must use the exact requested home, never a previous gateway catalog.
pub(super) async fn standalone_models(
    agy_path: &Path,
    proxy: Option<&ProxyUrl>,
    home: Option<&AgyHome>,
    folder: Option<AgySessionFolder>,
) -> Result<Vec<liftgate_types::acp::AvailableModel>, CliError> {
    use liftgate_server::acp_client::AcpBackend;
    standalone_read(agy_path, proxy, home, folder, async |client| {
        let session = client.create_session("").await?;
        let _ = client.close_session(&session.session_id).await;
        Ok(session.models.available_models)
    })
    .await
}

/// A direct CLI invocation concerns this local installation even when a
/// different remote is selected for harnesses.
pub async fn local_acp_quota(
    paths: &StatePaths,
    explicit_agy_bin: Option<PathBuf>,
) -> Result<liftgate_types::quota::QuotaReport, CliError> {
    use liftgate_server::acp_client::AcpBackend;
    use liftgate_types::{
        provider::ProviderDriverKind,
        quota::{ProviderQuota, QuotaReport},
    };
    let settings = paths.read_settings()?;
    let env_proxy = std::env::var("AGY_PROXY").ok();
    let proxy = paths.resolve_effective_default_proxy(env_proxy.as_deref(), &settings)?;
    let agy = resolve_effective_agy_bin(explicit_agy_bin, &settings)
        .ok_or(CliError::AgyBinaryNotFound)?;
    if let Some(client) = matching_gateway(paths, &agy, proxy.as_ref())
        && client.check_health(Duration::from_millis(500)).await
    {
        return client
            .fetch_quota(Some(&ProviderId::agy()), true, false)
            .await;
    }
    let folder = builtin_session_folder(paths);
    let reading = standalone_read(&agy, proxy.as_ref(), None, folder, async |client| {
        let permit = liftgate_resource_budget::Permit::try_turn().ok_or(CliError::AgyMemoryBusy)?;
        Ok(client.read_plan_quota(&permit).await)
    })
    .await?;
    let (snapshot, error) = match reading {
        Ok(snapshot) => (Some(snapshot), None),
        Err(error) => (None, Some(error)),
    };
    Ok(QuotaReport {
        providers: vec![ProviderQuota {
            provider_id: ProviderId::AGY.to_owned(),
            display_name: ProviderDriverKind::AgyAcp.display_name().to_owned(),
            driver: ProviderDriverKind::AgyAcp,
            launch_revision: None,
            fetched_at_unix_ms: liftgate_server::telemetry::unix_timestamp_ms(),
            cached: false,
            background_refresh: None,
            last_windows: Vec::new(),
            snapshot,
            error,
        }],
    })
}

pub fn use_acp_for_usage() -> bool {
    let limits = liftgate_resource_budget::limits();
    limits.agy_quota_acp && !limits.agy_usage
}

async fn standalone_read<T>(
    agy_path: &Path,
    proxy: Option<&ProxyUrl>,
    home: Option<&AgyHome>,
    folder: Option<AgySessionFolder>,
    read: impl AsyncFnOnce(&Arc<LiveAcpClient>) -> Result<T, CliError>,
) -> Result<T, CliError> {
    use liftgate_server::acp_client::LiveAcpConfig;
    use liftgate_server::error::AcpError;
    let policy = liftgate_resource_budget::limits();
    let (_, session_cwd) = liftgate_server::platform::prepare_isolated_session_cwd(None)?;
    let client = Arc::new(
        LiveAcpClient::spawn_and_init(LiveAcpConfig {
            binary_path: agy_path.to_owned(),
            extra_args: Vec::new(),
            client_workspace: false,
            session_cwd,
            spill_dir: None,
            limits: crate::resources::gateway_limits(policy)?,
            agy_proxy: proxy.cloned(),
            auto_update_enabled: false,
            home: home.cloned(),
            folder,
        })
        .await?,
    );
    let seconds = policy.catalog_timeout_secs;
    let result = timeout(Duration::from_secs(seconds), read(&client)).await;
    client.shutdown().await;
    result.map_err(|_| AcpError::TurnTimeout { seconds })?
}

/// Checks whether `agy` is signed in using its official model catalog.
pub async fn probe_agy_auth(
    state_paths: &StatePaths,
    agy_path: &Path,
    proxy: Option<&ProxyUrl>,
) -> AgyAuthStatus {
    if !liftgate_resource_budget::limits().agy_usage {
        return match small_host_models(state_paths, agy_path, proxy).await {
            Ok(models) if !models.is_empty() => AgyAuthStatus::SignedIn {
                model_count: models.len(),
                source: "Antigravity ACP",
            },
            Ok(_)
            | Err(CliError::AcpInit {
                source: liftgate_server::error::AcpError::Rpc { code: -32000, .. },
            }) => AgyAuthStatus::NotSignedIn {
                detail: "No account models available. Open `lg web` and check Providers.".into(),
            },
            Err(CliError::AcpInit {
                source: err @ liftgate_server::error::AcpError::NotIsolated { .. },
            }) => AgyAuthStatus::Refused {
                detail: format_error_chain(&err),
            },
            Err(_) => AgyAuthStatus::NetworkError {
                detail: "Could not check the Antigravity catalog. Retry when the gateway is idle."
                    .into(),
            },
        };
    }
    if let Some(client) = matching_gateway(state_paths, agy_path, proxy)
        && client.check_health(Duration::from_millis(500)).await
        && let Ok(models) = client.fetch_agy_catalog().await
        && !models.is_empty()
    {
        return AgyAuthStatus::SignedIn {
            model_count: models.len(),
            source: "live gateway",
        };
    }

    let Ok(_slot) = liftgate_resource_budget::WorkerPermit::acquire() else {
        return AgyAuthStatus::Skipped;
    };
    let folder = builtin_session_folder(state_paths);
    let mut cmd = match agy_command(agy_path, proxy, None, folder).await {
        Ok(cmd) => cmd,
        Err(err) => {
            let err = match err {
                CliError::AcpInit { source } => format_error_chain(&source),
                other => format_error_chain(&other),
            };
            return AgyAuthStatus::Refused { detail: err };
        }
    };
    cmd.arg("models")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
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

pub(super) fn map_agy_transfer_error(err: liftgate_upgrade::Error) -> CliError {
    match err {
        liftgate_upgrade::Error::Network { url, source } => CliError::AgyNetwork { url, source },
        other => other.into(),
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
