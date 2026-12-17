//! The CLI's own `agy` runs for an isolated instance: making its home ready, running `agy` in it,
//! and asking `agy usage` whether a home is signed in.

use liftgate_provider_instances::AgyHome;

use super::*;

/// Cap on what `agy usage --json` may print.
const USAGE_OUTPUT_LIMIT: u64 = 1024 * 1024;
/// How long `agy usage` may take.
const USAGE_TIMEOUT: Duration = Duration::from_secs(30);

/// The isolated empty directory provider CLIs run in, as in a turn (the system temporary
/// directory when it cannot be made).
#[must_use]
pub fn session_cwd() -> PathBuf {
    liftgate_server::platform::prepare_isolated_session_cwd(None)
        .map_or_else(|_| std::env::temp_dir(), |(_, canonical)| canonical)
}

/// Makes `home` ready off the async workers: on macOS its own keychain, unlocked.
pub async fn prepare_agy_home(home: &AgyHome) -> Result<(), CliError> {
    let ready = home.clone();
    let path = home.dir().to_path_buf();
    tokio::task::spawn_blocking(move || ready.prepare())
        .await
        .map_err(|join| CliError::StateIo {
            path: path.clone(),
            source: io::Error::other(join),
        })?
        .map_err(|source| CliError::AgyHome { path, source })
}

/// The environment of an `agy` child: the one every `agy` gets, and in `home` that home's.
pub fn configure_agy_env(cmd: &mut Command, proxy: Option<&ProxyUrl>, home: Option<&AgyHome>) {
    configure_acp_child_env(cmd, proxy);
    if let Some(home) = home {
        home.apply_env(cmd.as_std_mut());
    }
}

/// Small hosts use the official ACP catalog in the same home to avoid the
/// extra CLI processes that a signed-in usage query starts.
/// On other hosts this reports what `agy usage --json` says of the sign-in in `home`, or in the user's own state: `true`
/// signed in (it answers with the quota), `false` signed out (it says so, or fails without a
/// verdict, as it does at once in an empty home), and an error when it answers neither way: it
/// did not start or finish, or reported another failure. agy has no sign-in status command, and
/// this is the check that never starts a sign-in: `agy -p /usage` opens one when signed out.
pub async fn agy_usage_answers(
    agy_bin: &Path,
    proxy: Option<&ProxyUrl>,
    home: Option<&AgyHome>,
) -> Result<bool, CliError> {
    if !liftgate_resource_budget::limits().agy_usage {
        return match probe::standalone_models(agy_bin, proxy, home).await {
            Ok(models) if !models.is_empty() => Ok(true),
            Err(CliError::AcpInit {
                source: liftgate_server::error::AcpError::Rpc { code: -32000, .. },
            }) => Ok(false),
            Ok(_) => Err(CliError::AgyUsageNoAnswer),
            Err(err) => Err(err),
        };
    }
    if let Some(home) = home {
        prepare_agy_home(home).await?;
    }
    let _slot =
        liftgate_resource_budget::WorkerPermit::acquire().map_err(|_| CliError::AgyMemoryBusy)?;
    let mut cmd = Command::new(agy_bin);
    cmd.args(liftgate_provider_quota::AGY_USAGE_ARGS)
        .current_dir(session_cwd())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    configure_agy_env(&mut cmd, proxy, home);
    suppress_windows_console(&mut cmd);
    let mut child = cmd.spawn().map_err(|source| CliError::HarnessSpawn {
        tool: "agy",
        path: agy_bin.to_path_buf(),
        source,
    })?;
    let mut out = Vec::new();
    let finished = async {
        if let Some(stdout) = child.stdout.take() {
            stdout
                .take(USAGE_OUTPUT_LIMIT)
                .read_to_end(&mut out)
                .await?;
        }
        child.wait().await
    };
    let Ok(Ok(status)) = timeout(USAGE_TIMEOUT, finished).await else {
        return Err(CliError::AgyUsageNoAnswer);
    };
    let text = String::from_utf8_lossy(&out);
    match liftgate_provider_quota::parse_agy_usage(&text) {
        Ok(_) if status.success() => Ok(true),
        Err(liftgate_provider_quota::QuotaError::SignedOut) => Ok(false),
        _ if !status.success() && !text.lines().any(|line| line.trim_start().starts_with('{')) => {
            Ok(false)
        }
        _ => Err(CliError::AgyUsageNoAnswer),
    }
}

/// Whether `agy` finds a sign-in in a new, empty home made ready like an instance's. It must
/// not: that is what shows, for this computer and this `agy`, that a sign-in stays in the home
/// it was made in, and that the user's own sign-in is out of an instance's reach.
pub async fn a_new_agy_home_is_signed_in(
    state_paths: &StatePaths,
    agy_bin: &Path,
    proxy: Option<&ProxyUrl>,
) -> Result<bool, CliError> {
    let dir = state_paths
        .root()
        .join("tmp")
        .join(format!("agy-home-check-{}", Uuid::new_v4().simple()));
    let answered = agy_usage_answers(agy_bin, proxy, Some(&AgyHome::new(&dir))).await;
    let _ = tokio::fs::remove_dir_all(&dir).await;
    answered
}
