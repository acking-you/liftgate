//! The CLI's own `agy` runs for an isolated instance: making its home ready, running `agy` in it,
//! and asking the CLI whether a home is signed in.

use liftgate_provider_instances::{AgyHome, AgySessionFolder, agy_session_folder, prepare_command};
use liftgate_server::error::AcpError;
use liftgate_types::provider::{ProviderDriverKind, ProviderId, ProviderProfileConfig};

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

/// The folder that keeps what the user set up for `agy` out of the built-in instance's sessions.
#[must_use]
pub fn builtin_session_folder(state_paths: &StatePaths) -> Option<AgySessionFolder> {
    let agy = ProviderProfileConfig::builtin(ProviderId::agy(), ProviderDriverKind::AgyAcp);
    agy_session_folder(&agy, None, Some(state_paths.root()))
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

/// `agy` about to run another command than `acp`, in `home` and with `folder`, both made ready off
/// the async workers.
pub(super) async fn agy_command(
    agy_bin: &Path,
    proxy: Option<&ProxyUrl>,
    home: Option<&AgyHome>,
    folder: Option<AgySessionFolder>,
) -> Result<Command, CliError> {
    let mut agy = std::process::Command::new(agy_bin);
    liftgate_server::platform::configure_acp_std_child_env(&mut agy, proxy);
    let home = home.cloned();
    let ready = tokio::task::spawn_blocking(move || {
        prepare_command(&mut agy, home.as_ref(), folder.as_ref()).map(|()| agy)
    })
    .await
    .map_err(|join| CliError::StateIo {
        path: agy_bin.to_owned(),
        source: io::Error::other(join),
    })?;
    let agy = ready.map_err(|source| AcpError::NotIsolated {
        path: agy_bin.to_owned(),
        source,
    })?;
    Ok(agy.into())
}

/// Fails before a sign-in with an `agy` that Liftgate would not use afterwards.
pub(crate) async fn require_usable_agy(
    state_paths: &StatePaths,
    agy_bin: &Path,
    proxy: Option<&ProxyUrl>,
) -> Result<(), CliError> {
    let folder = builtin_session_folder(state_paths);
    agy_command(agy_bin, proxy, None, folder).await.map(drop)
}

/// The environment of an `agy` child: the one every `agy` gets, and in `home` that home's.
pub fn configure_agy_env(cmd: &mut Command, proxy: Option<&ProxyUrl>, home: Option<&AgyHome>) {
    configure_acp_child_env(cmd, proxy);
    if let Some(home) = home {
        home.apply_env(cmd.as_std_mut());
    }
}

/// Only use an optional flag when the installed CLI advertises it. In
/// particular, never try an unknown flag on a command that starts a login.
pub(crate) async fn agy_flags<const N: usize>(
    bin: &Path,
    proxy: Option<&ProxyUrl>,
    home: Option<&AgyHome>,
    help: &[&str],
    flags: [&str; N],
) -> [bool; N] {
    let mut cmd = Command::new(bin);
    cmd.args(help)
        .current_dir(session_cwd())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    configure_agy_env(&mut cmd, proxy, home);
    suppress_windows_console(&mut cmd);
    let Ok((true, stdout, stderr)) =
        probe::run_command_bounded(&mut cmd, Duration::from_secs(5)).await
    else {
        return [false; N];
    };
    flags.map(|flag| {
        stdout
            .lines()
            .chain(stderr.lines())
            .any(|line| line.split_whitespace().next() == Some(flag))
    })
}

/// Use the same probe for the empty-home controls and the login itself.
/// A transient quota-service failure is not evidence of being signed out.
#[derive(Clone, Copy)]
pub(crate) enum AgyLoginCheck {
    Status,
    Legacy,
}

impl AgyLoginCheck {
    pub(crate) async fn signed_in(
        self,
        state_paths: &StatePaths,
        bin: &Path,
        proxy: Option<&ProxyUrl>,
        home: Option<&AgyHome>,
    ) -> Result<bool, CliError> {
        if matches!(self, Self::Legacy) {
            return agy_usage_answers(state_paths, bin, proxy, home).await;
        }
        let home = home.ok_or(CliError::AgyUsageNoAnswer)?;
        prepare_agy_home(home).await?;
        let _slot = liftgate_resource_budget::WorkerPermit::acquire()
            .map_err(|_| CliError::AgyMemoryBusy)?;
        let mut cmd = Command::new(bin);
        cmd.args(["login", "--status"])
            .current_dir(session_cwd())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        configure_agy_env(&mut cmd, proxy, Some(home));
        suppress_windows_console(&mut cmd);
        match timeout(USAGE_TIMEOUT, cmd.status()).await {
            Ok(Ok(status)) if status.success() => Ok(true),
            Ok(Ok(status)) if status.code() == Some(1) => Ok(false),
            _ => Err(CliError::AgyUsageNoAnswer),
        }
    }
}

/// Small hosts use the official ACP catalog in the same home to avoid the
/// extra CLI processes that a signed-in usage query starts.
/// On other hosts this reports what `agy usage --json` says of the sign-in in `home`, or in the user's own state: `true`
/// signed in (it answers with the quota), `false` signed out (it says so, or fails without a
/// verdict, as it does at once in an empty home), and an error when it answers neither way: it
/// did not start or finish, or reported another failure. Older clients lack
/// `login --status`. Never use `agy -p /usage`, which opens a login when signed out.
pub async fn agy_usage_answers(
    state_paths: &StatePaths,
    agy_bin: &Path,
    proxy: Option<&ProxyUrl>,
    home: Option<&AgyHome>,
) -> Result<bool, CliError> {
    // The user's own state comes with the servers that they set up for `agy`.
    let folder = match home {
        Some(_) => None,
        None => builtin_session_folder(state_paths),
    };
    if !liftgate_resource_budget::limits().agy_usage {
        return match probe::standalone_models(agy_bin, proxy, home, folder).await {
            Ok(models) if !models.is_empty() => Ok(true),
            Err(CliError::AcpInit {
                source: liftgate_server::error::AcpError::Rpc { code: -32000, .. },
            }) => Ok(false),
            Ok(_) => Err(CliError::AgyUsageNoAnswer),
            Err(err) => Err(err),
        };
    }
    let _slot =
        liftgate_resource_budget::WorkerPermit::acquire().map_err(|_| CliError::AgyMemoryBusy)?;
    let mut cmd = agy_command(agy_bin, proxy, home, folder).await?;
    cmd.args(liftgate_provider_quota::AGY_USAGE_ARGS)
        .current_dir(session_cwd())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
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
pub(crate) async fn a_new_agy_home_is_signed_in(
    state_paths: &StatePaths,
    agy_bin: &Path,
    proxy: Option<&ProxyUrl>,
    check: AgyLoginCheck,
) -> Result<bool, CliError> {
    let dir = state_paths
        .root()
        .join("tmp")
        .join(format!("agy-home-check-{}", Uuid::new_v4().simple()));
    let answered = check
        .signed_in(state_paths, agy_bin, proxy, Some(&AgyHome::new(&dir)))
        .await;
    let _ = tokio::fs::remove_dir_all(&dir).await;
    answered
}
