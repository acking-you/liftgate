//! One supervised run of an install command: its own process group, its output read as it
//! comes, a deadline, cancellation, and a check that the CLI is then where its provider looks.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use liftgate_process_group::{ProcessGroupGuard, configure_command_session};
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
    /// None, for an instance set to connect directly: every proxy the installer could take is
    /// turned off (its own configuration's too, for npm, `curl` and PowerShell).
    Direct,
    /// None is set anywhere: the installer goes as its own configuration says.
    Unset,
}

impl InstallProxy {
    /// `liftgate`'s proxy when there is one, else none when the instance is set to connect
    /// directly (`force_direct`), else the one the gateway's environment names, else unset.
    #[must_use]
    pub fn choose(liftgate: Option<String>, force_direct: bool) -> Self {
        if let Some(url) = liftgate.filter(|url| !url.trim().is_empty()) {
            return Self::Liftgate(url);
        }
        if force_direct {
            return Self::Direct;
        }
        ENV_PROXY_KEYS
            .iter()
            .find_map(|key| std::env::var(key).ok().filter(|v| !v.trim().is_empty()))
            .map_or(Self::Unset, Self::Environment)
    }

    /// Where downloads go, without any password.
    #[must_use]
    pub fn view(&self) -> ProxyView {
        let (source, url) = match self {
            Self::Liftgate(url) => (ProxySource::Liftgate, Some(url)),
            Self::Environment(url) => (ProxySource::Environment, Some(url)),
            Self::Direct => (ProxySource::Direct, None),
            Self::Unset => (ProxySource::Unset, None),
        };
        ProxyView {
            source,
            host: url.and_then(|url| proxy_host(url)),
        }
    }

    /// What must never show in the output: the address, its user information, and the user
    /// and password each on their own (a user alone is often a token), as written and decoded.
    fn hidden(&self) -> Vec<String> {
        /// Shorter pieces are left: hiding them would hide ordinary words of the output.
        const SHORTEST: usize = 3;
        let (Self::Liftgate(url) | Self::Environment(url)) = self else {
            return Vec::new();
        };
        let mut hidden = vec![url.clone()];
        if let Some((user_info, _)) = split_user_info(url) {
            let (user, password) = user_info
                .split_once(':')
                .map_or((user_info, None), |(user, password)| (user, Some(password)));
            for piece in std::iter::once(user_info)
                .chain(std::iter::once(user))
                .chain(password)
            {
                let decoded = percent_decode(piece);
                hidden.extend([piece.to_owned(), decoded]);
            }
        }
        hidden.retain(|piece| piece.chars().count() >= SHORTEST);
        // Longest first, so a whole address or `user:password` goes before the user name inside it.
        hidden.sort_unstable_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        hidden.dedup();
        hidden
    }
}

/// Where downloads go.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxySource {
    /// The proxy Liftgate uses (the instance's own, else the default).
    Liftgate,
    /// The one the gateway's environment names.
    Environment,
    /// None: the instance is set to connect directly.
    Direct,
    /// None is set: the installer's own configuration decides.
    Unset,
}

/// `url`'s user information (before the last `@` ahead of its host) and its `host[:port]`.
fn split_user_info(url: &str) -> Option<(&str, &str)> {
    let after_scheme = url.split_once("://").map_or(url, |(_, rest)| rest);
    let (user_info, rest) = after_scheme.rsplit_once('@')?;
    Some((user_info, rest.split('/').next().unwrap_or(rest)))
}

/// `%XX` escapes decoded, where they make UTF-8; else `text` as it is.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&byte) = bytes.get(i) {
        let escaped = (byte == b'%')
            .then(|| bytes.get(i + 1..i + 3))
            .flatten()
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        if let Some(decoded) = escaped {
            out.push(decoded);
            i += 3;
        } else {
            out.push(byte);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_owned())
}

/// The proxy downloads go through, as the page shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ProxyView {
    pub source: ProxySource,
    /// `host:port`, never a user or password.
    pub host: Option<String>,
}

fn proxy_host(url: &str) -> Option<String> {
    let host = split_user_info(url).map_or_else(
        || {
            let after_scheme = url.split_once("://").map_or(url, |(_, rest)| rest);
            after_scheme.split('/').next().unwrap_or(after_scheme)
        },
        |(_, host)| host,
    );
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
    /// Its exit could not be learned.
    Lost,
    /// It succeeded, and the CLI is still nowhere Liftgate looks.
    NotFound,
}

/// A run as the page follows it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct InstallSnapshot {
    /// Names this run alone, across gateway restarts too (a random UUID).
    pub id: String,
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
    /// How long it has run, or ran (by the gateway's clock, which the page's may not match).
    pub elapsed_ms: u64,
    /// Where the CLI was found afterwards (as text: a path that is not UTF-8 shown lossily).
    pub installed_path: Option<String>,
    /// Whether that is where the provider looks (`false`: a directory not on its `PATH`).
    pub on_path: bool,
    pub failure: Option<InstallFailure>,
}

impl InstallSnapshot {
    pub(crate) fn starting(
        id: String,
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
            elapsed_ms: 0,
            installed_path: None,
            on_path: false,
            failure: None,
        }
    }

    fn end(&mut self, state: InstallState, failure: Option<InstallFailure>) {
        self.state = state;
        self.failure = failure;
        let finished = now_ms();
        self.finished_at_ms = Some(finished);
        self.elapsed_ms = finished.saturating_sub(self.started_at_ms);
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
    pub method: InstallMethod,
    pub command: &'static str,
    pub shell: PathBuf,
    pub proxy: InstallProxy,
    /// Variables the installer must not see (the gateway's and its providers' keys).
    pub scrub: Vec<String>,
}

/// Has a script's download (`irm`) go through the proxy the variables name, or not run: Windows
/// PowerShell 5.1 takes the system proxy instead and only an `http://` one, PowerShell 7.2 and
/// later (.NET 6) the variables' `http://` or SOCKS one, PowerShell 7.0 and 7.1 only `http://`.
/// A proxy written without a scheme (`host:port`) is an `http://` one, as .NET and npm read it.
const POWERSHELL_PROXY: &str = "$lgProxy = @($env:HTTPS_PROXY, $env:https_proxy, \
$env:ALL_PROXY, $env:all_proxy, $env:HTTP_PROXY, $env:http_proxy) | Where-Object { $_ } | \
Select-Object -First 1; \
if ($lgProxy -and $lgProxy -notmatch '://') { $lgProxy = 'http://' + $lgProxy }; \
$lgUri = $null; try { $lgUri = [Uri]$lgProxy; if (-not $lgUri.IsAbsoluteUri) { $lgUri = $null } } \
catch { $lgUri = $null }; \
$lgSchemes = @('http'); \
if ($PSVersionTable.PSVersion -ge [version]'7.2') { $lgSchemes = @('http', 'socks4', 'socks4a', 'socks5') }; \
if (-not $lgUri -or $lgSchemes -notcontains $lgUri.Scheme) { Write-Output ('This PowerShell \
downloads only through a proxy of the kind ' + ($lgSchemes -join ', ') + ', and the chosen one \
is not, so nothing was downloaded.'); exit 1 }; \
if ($PSVersionTable.PSVersion.Major -lt 6) { \
try { $lgWeb = New-Object System.Net.WebProxy(($lgUri.Scheme + '://' + $lgUri.Authority)); \
if ($lgUri.UserInfo) { $lgUser, $lgPass = $lgUri.UserInfo.Split(':', 2); \
$lgWeb.Credentials = New-Object System.Net.NetworkCredential(\
[Uri]::UnescapeDataString($lgUser), [Uri]::UnescapeDataString([string]$lgPass)) }; \
[System.Net.WebRequest]::DefaultWebProxy = $lgWeb } \
catch { Write-Output 'The chosen proxy could not be set up, so nothing was downloaded.'; exit 1 } }; ";

/// Has a script's download (`irm`) go direct, not through the system proxy.
const POWERSHELL_DIRECT: &str = "try { if ($PSVersionTable.PSVersion.Major -lt 6) { \
[System.Net.WebRequest]::DefaultWebProxy = $null } else { \
[System.Net.Http.HttpClient]::DefaultProxy = New-Object System.Net.WebProxy } } \
catch { Write-Output 'The system proxy could not be turned off, so nothing was downloaded.'; \
exit 1 }; ";

/// The variables an install's npm reads its proxy from besides the outbound ones.
const NPM_PROXY_KEYS: &[&str] = &[
    "npm_config_proxy",
    "npm_config_https_proxy",
    "NPM_CONFIG_PROXY",
    "NPM_CONFIG_HTTPS_PROXY",
];
/// The variables that keep every host from a proxy, whatever configured it (`curl`'s own
/// configuration included).
const NO_PROXY_KEYS: &[&str] = &["NO_PROXY", "no_proxy"];

/// `run.command` in `run.shell`, through `run.proxy`.
fn command(run: &Run) -> Command {
    let mut cmd = Command::new(&run.shell);
    if cfg!(windows) {
        // Only a script downloads in PowerShell itself; npm and Bun read the variables.
        let proxy = match (&run.proxy, run.method) {
            (InstallProxy::Liftgate(_) | InstallProxy::Environment(_), InstallMethod::Script) => {
                POWERSHELL_PROXY
            }
            (InstallProxy::Direct, InstallMethod::Script) => POWERSHELL_DIRECT,
            (InstallProxy::Unset, _)
            | (_, InstallMethod::Npm | InstallMethod::Bun | InstallMethod::Brew) => "",
        };
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
        ])
        .arg(format!(
            // Windows PowerShell 5.1 turns a program's stderr (all of npm's log) into error
            // records and sets `$?` false for it, so the preference stays `Continue` and the exit
            // code decides; an exception (a download `irm` could not make) still fails the run.
            // Output is read as UTF-8, not the console's code page (a localized error would read
            // garbled); with no console the setting may throw, which changes nothing.
            "try {{ [Console]::OutputEncoding = [Text.Encoding]::UTF8 }} catch {{ }}; \
             {proxy}$global:LASTEXITCODE = 0; \
             try {{ {} }} catch {{ $_ | Out-String | Write-Output; exit 1 }}; \
             exit $LASTEXITCODE",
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
    for key in &run.scrub {
        cmd.env_remove(key);
    }
    match &run.proxy {
        // Every variable names the chosen one: `curl` reads only `https_proxy`/`HTTPS_PROXY` for an
        // https download (and never `HTTP_PROXY`), and another proxy's address would not be hidden.
        InstallProxy::Liftgate(url) | InstallProxy::Environment(url) => {
            for key in OUTBOUND_PROXY_ENV_KEYS.iter().chain(NPM_PROXY_KEYS) {
                cmd.env(key, url);
            }
        }
        InstallProxy::Direct => {
            for key in OUTBOUND_PROXY_ENV_KEYS.iter().chain(NPM_PROXY_KEYS) {
                cmd.env_remove(key);
            }
            // npm's own configuration (`.npmrc`) may name a proxy, which this turns off.
            cmd.env("npm_config_proxy", "false")
                .env("npm_config_https_proxy", "false");
            for key in NO_PROXY_KEYS {
                cmd.env(key, "*");
            }
        }
        InstallProxy::Unset => {}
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
    // A session of its own: an installer that asks the terminal (`sudo`) fails at once rather
    // than stopping, unseen, in the gateway's.
    configure_command_session(&mut cmd);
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
    // Dropped, it kills whatever the installer left running. Without it a cancel would reach
    // the shell alone, so the run does not go on.
    let group = match ProcessGroupGuard::attach(&child) {
        Ok(group) => group,
        Err(error) => {
            tracing::warn!(
                tool = run.tool.program(),
                ?error,
                "could not supervise an installer"
            );
            let _ = child.start_kill();
            let _ = child.wait().await;
            tx.send_modify(|s| s.end(InstallState::Failed, Some(InstallFailure::Spawn)));
            return;
        }
    };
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
                        break Some((InstallState::Failed, Some(InstallFailure::Lost)));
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
            s.installed_path = Some(path.display().to_string());
            s.on_path = true;
            s.end(InstallState::Succeeded, None);
        }
        Located::OffPath(path) => {
            s.installed_path = Some(path.display().to_string());
            s.end(InstallState::Succeeded, None);
        }
        Located::Missing => s.end(InstallState::Failed, Some(InstallFailure::NotFound)),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_run(method: InstallMethod, proxy: InstallProxy, command: &'static str) -> Run {
        Run {
            tool: CliTool::Codex,
            method,
            command,
            shell: PathBuf::from(if cfg!(windows) {
                "powershell.exe"
            } else {
                "sh"
            }),
            proxy,
            scrub: Vec::new(),
        }
    }

    /// What a fake installer prints and how it exits.
    async fn ran(run: &Run) -> (String, Option<i32>) {
        let output = match command(run).output().await {
            Ok(output) => output,
            Err(error) => panic!("the shell did not start: {error}"),
        };
        (
            String::from_utf8_lossy(&output.stdout).trim().to_owned(),
            output.status.code(),
        )
    }

    /// An instance set to connect directly turns off a proxy the installer's own configuration
    /// names: npm's with its own settings, `curl`'s (and any other) by keeping every host from it.
    #[cfg(unix)]
    #[tokio::test]
    async fn direct_turns_off_every_proxy() {
        let run = fake_run(
            InstallMethod::Npm,
            InstallProxy::Direct,
            "echo \"[$npm_config_proxy|$npm_config_https_proxy|$NO_PROXY|$no_proxy|$HTTPS_PROXY]\"",
        );
        assert_eq!(ran(&run).await, ("[false|false|*|*|]".to_owned(), Some(0)));
    }

    /// The prelude parses in Windows PowerShell 5.1, and a download it cannot route as the card
    /// says does not run.
    #[cfg(windows)]
    #[tokio::test]
    async fn powershell_routes_a_script_as_shown_or_stops() {
        let script = |proxy| fake_run(InstallMethod::Script, proxy, "Write-Output ran");
        let (said, code) = ran(&script(InstallProxy::Direct)).await;
        assert_eq!((said.as_str(), code), ("ran", Some(0)));
        let http = InstallProxy::Liftgate("http://user:p%40ss@127.0.0.1:9".to_owned());
        let (said, code) = ran(&script(http)).await;
        assert_eq!((said.as_str(), code), ("ran", Some(0)));
        // Written without a scheme, as an environment may have it: an `http://` one.
        let bare = InstallProxy::Environment("127.0.0.1:9".to_owned());
        let (said, code) = ran(&script(bare)).await;
        assert_eq!((said.as_str(), code), ("ran", Some(0)));
        let socks = InstallProxy::Liftgate("socks5://127.0.0.1:9".to_owned());
        let (said, code) = ran(&script(socks)).await;
        assert_eq!(code, Some(1), "{said}");
        assert!(!said.contains("ran"), "{said}");
        // npm reads the variables itself, so no proxy stops it.
        let socks = InstallProxy::Liftgate("socks5://127.0.0.1:9".to_owned());
        let npm = fake_run(InstallMethod::Npm, socks, "Write-Output ran");
        let (said, code) = ran(&npm).await;
        assert_eq!((said.as_str(), code), ("ran", Some(0)));
    }
}
