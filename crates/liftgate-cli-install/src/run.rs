//! One supervised run of an install command: its own process group, its output read as it
//! comes, a deadline, cancellation, and a check that the CLI is then where its provider looks.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use liftgate_process_group::{ProcessGroupGuard, configure_command_group};
use liftgate_proxy_env::OUTBOUND_PROXY_ENV_KEYS;
use liftgate_transfer_progress::TransferStage;
use serde::Serialize;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::watch;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::output::OutputLog;
use crate::{CliTool, InstallMethod, Located};

/// How long an install may take.
const RUN_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// How long output may still come once the installer has exited (from what it left running).
const DRAIN_AFTER_EXIT: Duration = Duration::from_secs(2);
/// The proxy variables an environment may name, the ones `curl` and npm prefer first.
const ENV_PROXY_KEYS: &[&str] = &[
    "HTTPS_PROXY",
    "https_proxy",
    "ALL_PROXY",
    "all_proxy",
    "HTTP_PROXY",
    "http_proxy",
];

/// The proxy an install goes through.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallProxy {
    /// The one Liftgate uses (its address, which may hold a password).
    Liftgate(String),
    /// The one the gateway's environment names, which the installer inherits.
    Environment(String),
    Direct,
}

impl InstallProxy {
    /// `liftgate`'s proxy when there is one, else the one the gateway's environment names,
    /// else none.
    #[must_use]
    pub fn choose(liftgate: Option<String>) -> Self {
        if let Some(url) = liftgate.filter(|url| !url.trim().is_empty()) {
            return Self::Liftgate(url);
        }
        ENV_PROXY_KEYS
            .iter()
            .find_map(|key| std::env::var(key).ok().filter(|v| !v.trim().is_empty()))
            .map_or(Self::Direct, Self::Environment)
    }

    /// Where downloads go, without any password.
    #[must_use]
    pub fn view(&self) -> ProxyView {
        let (source, url) = match self {
            Self::Liftgate(url) => ("liftgate", Some(url)),
            Self::Environment(url) => ("environment", Some(url)),
            Self::Direct => ("direct", None),
        };
        ProxyView {
            source,
            host: url.and_then(|url| proxy_host(url)),
        }
    }

    /// What must never show in the output: the address, and its user and password.
    fn hidden(&self) -> Vec<String> {
        let (Self::Liftgate(url) | Self::Environment(url)) = self else {
            return Vec::new();
        };
        let after_scheme = url.split_once("://").map_or(url.as_str(), |(_, rest)| rest);
        let authority = after_scheme.split('/').next().unwrap_or(after_scheme);
        // A user alone may be a short, common word; with its password it is not.
        let user_info = authority
            .rsplit_once('@')
            .map(|(user, _)| user.to_owned())
            .filter(|user| user.contains(':'));
        std::iter::once(url.clone()).chain(user_info).collect()
    }
}

/// The proxy downloads go through, as the page shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ProxyView {
    /// `liftgate`, `environment` or `direct`.
    pub source: &'static str,
    /// `host:port`, never a user or password.
    pub host: Option<String>,
}

fn proxy_host(url: &str) -> Option<String> {
    let after_scheme = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = after_scheme.split('/').next().unwrap_or(after_scheme);
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    (!host.is_empty()).then(|| host.to_owned())
}

/// Where a run stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallState {
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

/// Why a run failed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InstallFailure {
    /// The command could not be started.
    Spawn,
    /// It exited unsuccessfully (`code`: none when a signal ended it).
    Exited {
        code: Option<i32>,
    },
    TimedOut,
    /// It succeeded, and the CLI is still nowhere Liftgate looks.
    NotFound,
}

/// A run as the page follows it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct InstallSnapshot {
    pub id: u64,
    pub tool: CliTool,
    pub method: InstallMethod,
    pub command: &'static str,
    pub state: InstallState,
    pub stage: TransferStage,
    /// The last percentage the installer printed in this stage.
    pub percent: Option<f32>,
    pub proxy: ProxyView,
    /// Its last lines of output.
    pub log: VecDeque<String>,
    pub started_at_ms: u64,
    pub finished_at_ms: Option<u64>,
    /// Where the CLI was found afterwards.
    pub installed_path: Option<PathBuf>,
    /// Whether that is where the provider looks (`false`: a directory not on its `PATH`).
    pub on_path: bool,
    pub failure: Option<InstallFailure>,
}

impl InstallSnapshot {
    pub(crate) fn starting(
        id: u64,
        tool: CliTool,
        method: InstallMethod,
        command: &'static str,
        proxy: &InstallProxy,
    ) -> Self {
        Self {
            id,
            tool,
            method,
            command,
            state: InstallState::Running,
            stage: TransferStage::Checking,
            percent: None,
            proxy: proxy.view(),
            log: VecDeque::new(),
            started_at_ms: now_ms(),
            finished_at_ms: None,
            installed_path: None,
            on_path: false,
            failure: None,
        }
    }

    fn end(&mut self, state: InstallState, failure: Option<InstallFailure>) {
        self.state = state;
        self.failure = failure;
        self.finished_at_ms = Some(now_ms());
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// What to run.
pub(crate) struct Run {
    pub tool: CliTool,
    pub command: &'static str,
    pub shell: PathBuf,
    pub proxy: InstallProxy,
}

/// `run.command` in `run.shell`, with the proxy's variables when it is Liftgate's.
fn command(run: &Run) -> Command {
    let mut cmd = Command::new(&run.shell);
    if cfg!(windows) {
        // Windows PowerShell's `irm` takes the system proxy, not the variables.
        let proxy = if matches!(run.proxy, InstallProxy::Liftgate(_)) {
            "[System.Net.WebRequest]::DefaultWebProxy = New-Object System.Net.WebProxy($env:HTTPS_PROXY); "
        } else {
            ""
        };
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
        ])
        .arg(format!(
            "$ErrorActionPreference = 'Stop'; {proxy}{}",
            run.command
        ));
    } else {
        if run.shell.file_stem().is_some_and(|stem| stem == "bash") {
            // `curl … | sh` fails when the download does.
            cmd.args(["-o", "pipefail"]);
        }
        cmd.arg("-c").arg(run.command);
    }
    cmd.env("NONINTERACTIVE", "1")
        .env("npm_config_fund", "false")
        .env("npm_config_audit", "false")
        .env("npm_config_update_notifier", "false")
        // Without a terminal npm says nothing until it is done; this has it name each download.
        .env("npm_config_loglevel", "http");
    if let InstallProxy::Liftgate(url) = &run.proxy {
        for key in OUTBOUND_PROXY_ENV_KEYS {
            cmd.env(key, url);
        }
        cmd.env("npm_config_proxy", url)
            .env("npm_config_https_proxy", url);
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .filter(|home| home.is_dir())
        .unwrap_or_else(std::env::temp_dir);
    cmd.current_dir(home)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure_command_group(&mut cmd);
    cmd
}

/// Runs `run`, keeping `tx` current, until it ends or `cancel` fires.
pub(crate) async fn run(run: Run, tx: watch::Sender<InstallSnapshot>, cancel: CancellationToken) {
    let mut log = OutputLog::hiding(run.proxy.hidden());
    let mut child = match command(&run).spawn() {
        Ok(child) => child,
        Err(error) => {
            tracing::warn!(
                tool = run.tool.program(),
                ?error,
                "could not start an installer"
            );
            tx.send_modify(|s| s.end(InstallState::Failed, Some(InstallFailure::Spawn)));
            return;
        }
    };
    // Dropped, it kills whatever the installer left running.
    let group = ProcessGroupGuard::attach(&child).ok();
    let (Some(mut stdout), Some(mut stderr)) = (child.stdout.take(), child.stderr.take()) else {
        tx.send_modify(|s| s.end(InstallState::Failed, Some(InstallFailure::Spawn)));
        return;
    };
    let mut out_buf = [0_u8; 8192];
    let mut err_buf = [0_u8; 8192];
    let mut open = [true, true];
    let mut exited: Option<ExitStatus> = None;
    let deadline = Instant::now() + RUN_TIMEOUT;
    let mut drain_until = deadline;
    let ended = loop {
        if exited.is_some() && open == [false, false] {
            break None;
        }
        let (stream, read) = tokio::select! {
            biased;
            () = cancel.cancelled() => break Some((InstallState::Cancelled, None)),
            () = tokio::time::sleep_until(deadline) => {
                break Some((InstallState::Failed, Some(InstallFailure::TimedOut)));
            }
            () = tokio::time::sleep_until(drain_until), if exited.is_some() => break None,
            status = child.wait(), if exited.is_none() => {
                match status {
                    Ok(status) => {
                        exited = Some(status);
                        drain_until = Instant::now() + DRAIN_AFTER_EXIT;
                    }
                    Err(error) => {
                        tracing::warn!(tool = run.tool.program(), ?error, "lost an installer");
                        break Some((InstallState::Failed, Some(InstallFailure::Spawn)));
                    }
                }
                continue;
            }
            read = stdout.read(&mut out_buf), if open[0] => (0, read.map(|n| out_buf.get(..n))),
            read = stderr.read(&mut err_buf), if open[1] => (1, read.map(|n| err_buf.get(..n))),
        };
        match read {
            Ok(Some(chunk)) if !chunk.is_empty() => {
                let heard = log.feed(stream, chunk);
                let lines = log.lines();
                tx.send_modify(|s| {
                    // Installers name stages in their own order (a script may say it is
                    // installing before it downloads), so the page shows the last one named.
                    match heard.stage {
                        Some(stage) if stage != s.stage => {
                            s.stage = stage;
                            s.percent = heard.percent;
                        }
                        _ if heard.percent.is_some() => s.percent = heard.percent,
                        _ => {}
                    }
                    s.log = lines;
                });
            }
            _ => {
                if let Some(open) = open.get_mut(stream) {
                    *open = false;
                }
            }
        }
    };
    log.finish();
    let lines = log.lines();
    if ended.is_some() {
        let _ = child.start_kill();
    }
    drop(group);
    let _ = child.wait().await;
    if let Some((state, failure)) = ended {
        tx.send_modify(|s| {
            s.log = lines;
            s.end(state, failure);
        });
        return;
    }
    let status = exited.filter(ExitStatus::success);
    tx.send_modify(|s| {
        s.log = lines;
        if status.is_some() {
            s.stage = TransferStage::Testing;
            s.percent = None;
        }
    });
    if status.is_none() {
        let code = exited.and_then(|status| status.code());
        tx.send_modify(|s| {
            s.end(InstallState::Failed, Some(InstallFailure::Exited { code }));
        });
        return;
    }
    let tool = run.tool;
    let located = tokio::task::spawn_blocking(move || crate::locate(tool))
        .await
        .unwrap_or(Located::Missing);
    tx.send_modify(|s| match located {
        Located::Ready(path) => {
            s.installed_path = Some(path);
            s.on_path = true;
            s.end(InstallState::Succeeded, None);
        }
        Located::OffPath(path) => {
            s.installed_path = Some(path);
            s.end(InstallState::Succeeded, None);
        }
        Located::Missing => s.end(InstallState::Failed, Some(InstallFailure::NotFound)),
    });
}
