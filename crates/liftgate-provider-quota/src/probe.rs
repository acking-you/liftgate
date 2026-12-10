//! The [`QuotaSource`] contract, its zero-sized implementations, and [`QuotaDriver`], the
//! closed set of sources a provider driver maps to.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::Duration;

use liftgate_agy_home::AgyHome;
use liftgate_provider_stateful::adapters::StatefulDialect;
use liftgate_types::{provider::ProviderDriverKind, quota::QuotaSnapshot};
use serde_json::{Value, json};
use tokio::time::{Instant, timeout_at};

use crate::{
    agy::{AGY_USAGE_ARGS, parse_agy_usage},
    codex::{parse_codex_account, parse_codex_rate_limits},
    error::QuotaError,
    grok::{GROK_USAGE_ARGS, GROK_WHOAMI_ARGS, parse_grok_usage, parse_grok_whoami},
    transport::{RpcSession, run_one_shot},
};

/// Bounds for one quota read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct QuotaLimits {
    /// Deadline for the whole read (spawn, handshake, answer), computed once.
    pub timeout: Duration,
    /// Cap on everything the CLI writes to stdout during the read.
    pub max_output_bytes: usize,
}

impl Default for QuotaLimits {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(30),
            max_output_bytes: 1024 * 1024,
        }
    }
}

/// Which credentials the provider's CLI signs in with for a turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ProbeLogin {
    /// The CLI's own sign-in (`agy` Google login, `codex login`, `grok login`).
    Cli,
    /// An API key, which has no plan quota: the read answers `unsupported` without starting
    /// the CLI (and without the key ever reaching the probe).
    ApiKey,
    /// Quota probing is not supported for this provider configuration; answers `unsupported`
    /// without starting the CLI.
    Unsupported { reason: &'static str },
}

/// How to launch a provider's CLI for a quota read. Equal probes give equal answers, so the
/// cache keys on it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct QuotaProbe {
    pub program: PathBuf,
    pub args: Vec<String>,
    /// Working directory: the gateway's isolated empty session directory.
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    /// Variables removed from the inherited environment before `env` is applied.
    pub env_remove: Vec<String>,
    /// The home an isolated agy instance runs in: made ready (its keychain unlocked) before the
    /// CLI starts with it as `HOME`.
    pub home: Option<AgyHome>,
    pub login: ProbeLogin,
    pub limits: QuotaLimits,
}

/// What a read has learned about the login it reads, which decides whether the last good answer
/// may stand in when the read then fails.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LoginSeen {
    /// Nothing about the login: a passing failure keeps the probe's last good answer.
    #[default]
    Unseen,
    /// The CLI answered which login it uses without a stable id for the workspace it reads
    /// (Codex `account/read`), so an earlier answer may belong to another account or workspace,
    /// and a failure keeps none.
    Unconfirmed,
}

/// Reads the remaining plan allowance of one provider account through its official CLI.
///
/// The built-in sources are zero-sized and [`QuotaDriver`] dispatches to them with a
/// `match`, so a read costs exactly the CLI round trip.
pub trait QuotaSource {
    /// Arguments that start the CLI in the mode this source talks to.
    fn default_args(&self, program: &Path) -> Vec<String>;

    /// Whether a provider profile's own `command_args` start that same mode.
    fn accepts_profile_args(&self) -> bool;

    /// Environment variables that make the CLI sign in with an API key instead of its own
    /// login when they are set. A turn child inherits them from the gateway, so a probe that
    /// would inherit one too is an API-key login.
    fn env_api_keys(&self) -> &'static [&'static str] {
        &[]
    }

    /// Reads the quota; `deadline` bounds every step of the read. A source records in `login`
    /// what the CLI said about its login as soon as it says it, so the record outlives a later
    /// failure or timeout.
    fn read(
        &self,
        probe: &QuotaProbe,
        deadline: Instant,
        login: &mut LoginSeen,
    ) -> impl Future<Output = Result<QuotaSnapshot, QuotaError>> + Send;
}

/// Reads `source` within `probe.limits.timeout` and normalizes the answer (shorter windows
/// first). API-key logins answer `unsupported` before anything starts. Every spawned CLI is
/// killed with its process group when the read finishes, fails, times out or is dropped.
pub async fn read_quota<S: QuotaSource + Sync>(
    source: &S,
    probe: &QuotaProbe,
) -> Result<QuotaSnapshot, QuotaError> {
    let deadline = Instant::now() + probe.limits.timeout;
    read_quota_until(source, probe, deadline, &mut LoginSeen::default()).await
}

/// [`read_quota`] bounded by `deadline` instead, recording what the CLI says about its login.
/// Nothing starts once `deadline` has passed.
pub(crate) async fn read_quota_until<S: QuotaSource + Sync>(
    source: &S,
    probe: &QuotaProbe,
    deadline: Instant,
    login: &mut LoginSeen,
) -> Result<QuotaSnapshot, QuotaError> {
    match probe.login {
        ProbeLogin::ApiKey => {
            return Err(QuotaError::Unsupported {
                reason: "API-key logins have no plan quota",
            });
        }
        ProbeLogin::Unsupported { reason } => {
            return Err(QuotaError::Unsupported { reason });
        }
        ProbeLogin::Cli => {}
    }
    // `timeout_at` polls the read before its deadline, and that first poll spawns the CLI.
    if Instant::now() >= deadline {
        return Err(QuotaError::Timeout {
            after: probe.limits.timeout,
        });
    }
    let mut snapshot = timeout_at(deadline, source.read(probe, deadline, login))
        .await
        .unwrap_or(Err(QuotaError::Timeout {
            after: probe.limits.timeout,
        }))?;
    for group in &mut snapshot.groups {
        group
            .meters
            .sort_by_key(|m| m.window_mins.map_or(u64::MAX, u64::from));
    }
    Ok(snapshot)
}

/// `agy usage --json`: the account's quota, which the CLI answers without a model turn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct AgyUsage;

/// `codex app-server` `account/read` + `account/rateLimits/read`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct CodexRateLimits;

/// `grok usage --json`: Grok Build's plan usage limit, answered by the CLI's own service.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct GrokUsage;

impl QuotaSource for AgyUsage {
    fn default_args(&self, _program: &Path) -> Vec<String> {
        AGY_USAGE_ARGS.map(str::to_owned).to_vec()
    }

    /// Profile args configure `agy acp`, not `agy usage`.
    fn accepts_profile_args(&self) -> bool {
        false
    }

    async fn read(
        &self,
        probe: &QuotaProbe,
        deadline: Instant,
        _login: &mut LoginSeen,
    ) -> Result<QuotaSnapshot, QuotaError> {
        let out = run_one_shot(probe, deadline).await?;
        let parsed = parse_agy_usage(&String::from_utf8_lossy(&out.stdout));
        if out.status.success() {
            return parsed;
        }
        match parsed {
            // A failing CLI that still printed its JSON verdict explains itself best.
            Err(err @ (QuotaError::Reported { .. } | QuotaError::SignedOut)) => Err(err),
            // A failed run never counts as an answer, whatever it printed.
            Ok(_) | Err(_) => Err(out.exit_error(probe)),
        }
    }
}

impl QuotaSource for CodexRateLimits {
    /// The same mode and flags as a turn (`codex app-server` with the browser and shell
    /// features off).
    fn default_args(&self, program: &Path) -> Vec<String> {
        StatefulDialect::CodexAppServer.default_args_for_program(program, false)
    }

    fn accepts_profile_args(&self) -> bool {
        true
    }

    // `codex app-server` signs in with a key only through `account/login/start`, and
    // `account/read` reports which login it uses, so no variable needs checking up front.

    async fn read(
        &self,
        probe: &QuotaProbe,
        deadline: Instant,
        login: &mut LoginSeen,
    ) -> Result<QuotaSnapshot, QuotaError> {
        let rpc = RpcSession::spawn(probe, deadline).await?;
        let _: Value = rpc
            .request(
                "initialize",
                json!({"clientInfo": {"name": "liftgate", "title": "Liftgate", "version": env!("CARGO_PKG_VERSION")}}),
            )
            .await?;
        rpc.notify("initialized", json!({})).await?;
        let account = rpc.request("account/read", json!({})).await?;
        // `account/read` names the login but not the workspace (only its display name), and a
        // switched workspace would show another allowance. Recorded before the login is judged,
        // so an API key or a sign-out ends the fallback like any later failure.
        *login = LoginSeen::Unconfirmed;
        let plan = parse_codex_account(account)?;
        let limits = rpc
            .request(
                "account/rateLimits/read",
                json!({"excludeResetCreditDetails": true}),
            )
            .await?;
        parse_codex_rate_limits(limits, plan)
    }
}

impl QuotaSource for GrokUsage {
    fn default_args(&self, _program: &Path) -> Vec<String> {
        GROK_USAGE_ARGS.map(str::to_owned).to_vec()
    }

    /// Profile args configure `grok agent stdio`, not `grok usage`.
    fn accepts_profile_args(&self) -> bool {
        false
    }

    // Grok prefers its own sign-in to `XAI_API_KEY`, so an inherited key decides nothing; a
    // profile with a key of its own is an API-key login before anything starts.

    async fn read(
        &self,
        probe: &QuotaProbe,
        deadline: Instant,
        _login: &mut LoginSeen,
    ) -> Result<QuotaSnapshot, QuotaError> {
        let out = run_one_shot(probe, deadline).await?;
        if out.status.success() {
            return parse_grok_usage(&String::from_utf8_lossy(&out.stdout));
        }
        // A failed read explains itself only in words; the CLI's own sign-in state tells a
        // sign-out from everything else.
        match grok_signed_in(probe, deadline).await {
            Ok(false) => Err(QuotaError::SignedOut),
            Ok(true) | Err(_) => Err(out.exit_error(probe)),
        }
    }
}

/// `probe`'s CLI, started the same way, with other arguments.
fn with_args(probe: &QuotaProbe, args: &[&str]) -> QuotaProbe {
    QuotaProbe {
        args: args.iter().map(|a| (*a).to_owned()).collect(),
        ..probe.clone()
    }
}

/// `grok whoami --format json`.
async fn grok_signed_in(probe: &QuotaProbe, deadline: Instant) -> Result<bool, QuotaError> {
    let whoami = with_args(probe, &GROK_WHOAMI_ARGS);
    let out = run_one_shot(&whoami, deadline).await?;
    if !out.status.success() {
        return Err(out.exit_error(&whoami));
    }
    parse_grok_whoami(&String::from_utf8_lossy(&out.stdout))
}

/// `codex login status`, which exits with `0` only when signed in. The profile's arguments
/// before its `app-server` subcommand (a script that runs Codex, global `-c` flags) lead, as
/// they do in a turn.
async fn codex_signed_in(probe: &QuotaProbe, deadline: Instant) -> Result<bool, QuotaError> {
    let lead = probe
        .args
        .iter()
        .position(|arg| arg == "app-server")
        .and_then(|at| probe.args.get(..at))
        .unwrap_or_default();
    let args: Vec<&str> = lead
        .iter()
        .map(String::as_str)
        .chain(["login", "status"])
        .collect();
    let status = with_args(probe, &args);
    Ok(run_one_shot(&status, deadline).await?.status.success())
}

/// Asks a stateful CLI, through its own status command, whether it is signed in to an account:
/// `codex login status` or `grok whoami --format json`. `probe` is the CLI's quota probe (the
/// same program, environment and state directory as a turn); only its arguments are replaced.
/// `None` for a CLI without such a command (`agy`). Nothing starts for an API-key login.
pub async fn check_sign_in(
    driver: QuotaDriver,
    probe: &QuotaProbe,
) -> Option<Result<bool, QuotaError>> {
    if probe.login != ProbeLogin::Cli {
        return None;
    }
    let deadline = Instant::now() + probe.limits.timeout;
    match driver {
        QuotaDriver::Agy(_) => None,
        QuotaDriver::Codex(_) => Some(codex_signed_in(probe, deadline).await),
        QuotaDriver::Grok(_) => Some(grok_signed_in(probe, deadline).await),
    }
}

/// The quota source of each stateful provider driver.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum QuotaDriver {
    Agy(AgyUsage),
    Codex(CodexRateLimits),
    Grok(GrokUsage),
}

impl QuotaDriver {
    /// `None` for metered HTTP APIs (which have no plan allowance to read), for
    /// [`ProviderDriverKind::GrokBot`] (which reads plan quota via Connect RPC
    /// `DashboardService/GetSandUsageStatus` rather than a local CLI binary) and for CodeBuddy,
    /// whose CLI has no interface that reads the account's balance: its quota is only what it
    /// reports on a refusal (see [`crate::observed`]).
    #[must_use]
    pub const fn for_driver(kind: ProviderDriverKind) -> Option<Self> {
        match kind {
            ProviderDriverKind::AgyAcp => Some(Self::Agy(AgyUsage)),
            ProviderDriverKind::CodexAppServer => Some(Self::Codex(CodexRateLimits)),
            ProviderDriverKind::GrokAcp => Some(Self::Grok(GrokUsage)),
            ProviderDriverKind::GrokBot
            | ProviderDriverKind::OpenAiResponses
            | ProviderDriverKind::AnthropicMessages
            | ProviderDriverKind::GoogleGemini
            | ProviderDriverKind::CodeBuddyAcp => None,
        }
    }
}

impl QuotaSource for QuotaDriver {
    fn default_args(&self, program: &Path) -> Vec<String> {
        match self {
            Self::Agy(s) => s.default_args(program),
            Self::Codex(s) => s.default_args(program),
            Self::Grok(s) => s.default_args(program),
        }
    }

    fn accepts_profile_args(&self) -> bool {
        match self {
            Self::Agy(s) => s.accepts_profile_args(),
            Self::Codex(s) => s.accepts_profile_args(),
            Self::Grok(s) => s.accepts_profile_args(),
        }
    }

    fn env_api_keys(&self) -> &'static [&'static str] {
        match self {
            Self::Agy(s) => s.env_api_keys(),
            Self::Codex(s) => s.env_api_keys(),
            Self::Grok(s) => s.env_api_keys(),
        }
    }

    async fn read(
        &self,
        probe: &QuotaProbe,
        deadline: Instant,
        login: &mut LoginSeen,
    ) -> Result<QuotaSnapshot, QuotaError> {
        match self {
            Self::Agy(s) => s.read(probe, deadline, login).await,
            Self::Codex(s) => s.read(probe, deadline, login).await,
            Self::Grok(s) => s.read(probe, deadline, login).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use liftgate_types::quota::QuotaFailureKind;

    use super::*;

    const ALL: [QuotaDriver; 3] = [
        QuotaDriver::Agy(AgyUsage),
        QuotaDriver::Codex(CodexRateLimits),
        QuotaDriver::Grok(GrokUsage),
    ];

    fn probe(program: &str, args: &[&str]) -> QuotaProbe {
        QuotaProbe {
            program: PathBuf::from(program),
            args: args.iter().map(|a| (*a).to_owned()).collect(),
            cwd: std::env::temp_dir(),
            env: Vec::new(),
            env_remove: Vec::new(),
            home: None,
            login: ProbeLogin::Cli,
            limits: QuotaLimits::default(),
        }
    }

    #[test]
    fn dispatch_adds_no_state() {
        assert_eq!(
            size_of::<AgyUsage>() + size_of::<CodexRateLimits>() + size_of::<GrokUsage>(),
            0
        );
        assert_eq!(size_of::<QuotaDriver>(), 1);
    }

    #[test]
    fn only_stateful_drivers_have_a_quota_source() {
        for kind in ProviderDriverKind::ALL {
            let cli_quota = matches!(
                kind,
                ProviderDriverKind::AgyAcp
                    | ProviderDriverKind::CodexAppServer
                    | ProviderDriverKind::GrokAcp
            );
            assert_eq!(
                QuotaDriver::for_driver(kind).is_some(),
                cli_quota,
                "{kind:?}"
            );
        }
        assert!(QuotaDriver::for_driver(ProviderDriverKind::GrokBot).is_none());
    }

    #[tokio::test]
    async fn missing_cli_is_not_installed() {
        for driver in ALL {
            let err = read_quota(&driver, &probe("/definitely/not/a/liftgate-cli", &[]))
                .await
                .unwrap_err();
            assert_eq!(err.kind(), QuotaFailureKind::NotInstalled, "{driver:?}");
        }
    }

    #[tokio::test]
    async fn a_bare_name_missing_from_the_child_path_is_not_installed() {
        let empty = std::env::temp_dir().join("liftgate-quota-empty-path");
        std::fs::create_dir_all(&empty).unwrap();
        let mut on_empty = probe("liftgate-definitely-missing-cli", &[]);
        on_empty.env = vec![("PATH".to_owned(), empty.display().to_string())];
        let mut no_path = probe("liftgate-definitely-missing-cli", &[]);
        no_path.env_remove = vec!["PATH".to_owned()];
        for p in [on_empty, no_path] {
            for driver in ALL {
                let err = read_quota(&driver, &p).await.unwrap_err();
                assert_eq!(err.kind(), QuotaFailureKind::NotInstalled, "{driver:?}");
            }
        }
    }

    #[tokio::test]
    async fn api_key_logins_are_unsupported_without_spawning() {
        let mut p = probe("/definitely/not/a/liftgate-cli", &[]);
        p.login = ProbeLogin::ApiKey;
        for driver in ALL {
            let err = read_quota(&driver, &p).await.unwrap_err();
            // A spawn attempt would have failed with "not installed" instead.
            assert_eq!(err.kind(), QuotaFailureKind::Unsupported, "{driver:?}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn one_shot_output_is_bounded_parsed_and_sorted() {
        let mut p = probe("/bin/sh", &["-c", "head -c 4096 /dev/zero"]);
        p.limits.max_output_bytes = 1024;
        let err = read_quota(&AgyUsage, &p).await.unwrap_err();
        assert!(
            matches!(err, QuotaError::OutputTooLarge { limit: 1024 }),
            "{err:?}"
        );

        let ok = probe(
            "/bin/sh",
            &[
                "-c",
                r#"echo '{"status":"SUCCESS","command":{"data":{"groups":[{"name":"G","buckets":[{"id":"w","window":"weekly","remaining_fraction":1},{"id":"h","window":"5h","remaining_fraction":1}]}]}}}'"#,
            ],
        );
        let snap = read_quota(&AgyUsage, &ok).await.unwrap();
        let ids: Vec<&str> = snap.groups[0]
            .meters
            .iter()
            .map(|m| m.id.as_str())
            .collect();
        assert_eq!(ids, ["h", "w"], "shorter windows first");

        let failed = probe("/bin/sh", &["-c", "echo 'token sk-123' >&2; exit 3"]);
        let failure = read_quota(&AgyUsage, &failed)
            .await
            .unwrap_err()
            .to_failure();
        assert_eq!(failure.message, "`/bin/sh` exited with status 3");
    }

    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn a_hung_cli_times_out_and_is_killed() {
        use std::io::Read;

        let dir = std::env::temp_dir().join(format!("liftgate-quota-hung-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fifo = dir.join("alive");
        for driver in [QuotaDriver::Agy(AgyUsage), QuotaDriver::Grok(GrokUsage)] {
            // The CLI holds the FIFO open for as long as it lives.
            let _ = std::fs::remove_file(&fifo);
            let made = std::process::Command::new("mkfifo").arg(&fifo).status();
            assert!(made.unwrap().success());
            let script = format!("exec 3>'{}'; exec sleep 600", fifo.display());
            let p = probe("/bin/sh", &["-c", script.as_str()]);
            let read = tokio::spawn(async move { read_quota(&driver, &p).await });
            // Opening the FIFO waits until the CLI has opened its end; a blocking task keeps the
            // paused clock still meanwhile. Then the clock jumps to the deadline.
            let path = fifo.clone();
            let opened = tokio::task::spawn_blocking(move || std::fs::File::open(path)).await;
            let mut alive = opened.unwrap().unwrap();
            let err = read.await.unwrap().unwrap_err();
            assert_eq!(err.kind(), QuotaFailureKind::Timeout, "{driver:?}");
            // Its process group was killed with the read: nothing holds the FIFO open any more.
            let since = std::time::Instant::now();
            let closed = tokio::task::spawn_blocking(move || alive.read_to_end(&mut Vec::new()));
            assert_eq!(closed.await.unwrap().unwrap(), 0);
            assert!(
                since.elapsed() < Duration::from_secs(60),
                "{driver:?}: the CLI outlived its read"
            );
        }
        let _ = std::fs::remove_file(&fifo);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn rpc_sources_speak_their_protocol_and_skip_notifications() {
        // A scripted `codex app-server` that interleaves notifications with its answers.
        let codex = r#"read -r a; echo '{"method":"remoteControl/status/changed","params":{}}'; echo '{"id":1,"result":{}}'; read -r b; read -r c; echo '{"method":"account/updated","params":{}}'; echo '{"id":2,"result":{"account":{"type":"chatgpt","planType":"plus"},"requiresOpenaiAuth":true}}'; read -r d; echo '{"id":3,"result":{"rateLimits":{"primary":{"usedPercent":40,"windowDurationMins":300}}}}'; sleep 5"#;
        let snap = read_quota(&CodexRateLimits, &probe("/bin/sh", &["-c", codex]))
            .await
            .unwrap();
        assert_eq!(snap.plan.as_deref(), Some("plus"));
        assert!((snap.groups[0].meters[0].remaining.unwrap().get() - 0.6).abs() < 1e-9);
    }

    /// A stand-in `grok`/`codex` that answers each subcommand with a canned script.
    #[cfg(unix)]
    fn fake_cli(name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!(
            "liftgate-quota-fake-{}-{}",
            std::process::id(),
            name
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_isolated_agy_reads_its_quota_in_its_own_home() {
        let home_dir =
            std::env::temp_dir().join(format!("liftgate-quota-agy-home-{}", std::process::id()));
        let usage = r#"{"status":"SUCCESS","command":{"data":{"groups":[{"name":"G","buckets":[{"id":"w","window":"weekly","remaining_fraction":0.5}]}]}}}"#;
        // Answers only as `agy usage --json`, in the instance's home, without the user's XDG
        // directories.
        let agy = fake_cli(
            "agy-home",
            &format!(
                r#"[ "$*" = "usage --json" ] || exit 2
[ "$HOME" = "{}" ] || exit 3
[ -z "$XDG_CONFIG_HOME" ] || exit 4
echo '{usage}'"#,
                home_dir.display()
            ),
        );
        let mut p = probe(agy.to_str().unwrap(), &[]);
        p.args = AgyUsage.default_args(&agy);
        p.env = vec![("XDG_CONFIG_HOME".to_owned(), "/users/own/config".to_owned())];
        p.home = Some(AgyHome::new(&home_dir));
        let snap = read_quota(&AgyUsage, &p).await.unwrap();
        assert_eq!(snap.groups[0].meters[0].id, "w");
        // The home was made ready first: owner-only, with its own keychain on macOS.
        #[cfg(target_os = "macos")]
        assert!(home_dir.join(liftgate_agy_home::KEYCHAIN).is_file());
        let _ = std::fs::remove_dir_all(&home_dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn grok_reads_usage_and_tells_a_sign_out_from_other_failures() {
        let usage = r#"{"status":"ok","plan":"Ultra","period":"monthly","usedPercent":40,"resetsAt":"2026-12-16T17:58:29Z"}"#;
        let ok = fake_cli(
            "grok-ok",
            &format!("[ \"$1\" = usage ] && echo '{usage}' && exit 0; exit 9"),
        );
        let mut p = probe(ok.to_str().unwrap(), &[]);
        p.args = GrokUsage.default_args(&ok);
        let snap = read_quota(&GrokUsage, &p).await.unwrap();
        assert_eq!(snap.plan.as_deref(), Some("Ultra"));
        assert!((snap.groups[0].meters[0].remaining.unwrap().get() - 0.6).abs() < 1e-9);

        // `grok usage` fails in words; `grok whoami` says whether that was a sign-out.
        let signed_out = fake_cli(
            "grok-out",
            r#"case "$1" in usage) echo 'Error: Not signed in (token sk-1)' >&2; exit 1;; whoami) echo '{"status":"unauthenticated","isAuthenticated":false}';; esac"#,
        );
        p.program = signed_out;
        let err = read_quota(&GrokUsage, &p).await.unwrap_err();
        assert_eq!(err.kind(), QuotaFailureKind::SignedOut);
        assert_eq!(
            check_sign_in(QuotaDriver::Grok(GrokUsage), &p)
                .await
                .map(Result::ok),
            Some(Some(false))
        );

        let broken = fake_cli(
            "grok-broken",
            r#"case "$1" in usage) exit 3;; whoami) echo '{"isAuthenticated":true,"userInfo":{"email":"a@example.com"}}';; esac"#,
        );
        p.program = broken;
        let failure = read_quota(&GrokUsage, &p).await.unwrap_err().to_failure();
        assert_eq!(failure.kind, QuotaFailureKind::Upstream);
        assert!(
            failure.message.ends_with("exited with status 3"),
            "{}",
            failure.message
        );
        assert_eq!(
            check_sign_in(QuotaDriver::Grok(GrokUsage), &p)
                .await
                .map(Result::ok),
            Some(Some(true))
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn sign_in_checks_use_the_cli_status_command_and_never_an_api_key() {
        let codex = fake_cli(
            "codex",
            r#"[ "$1 $2" = "login status" ] && [ "$CODEX_HOME" = /signed-in ] && exit 0; exit 1"#,
        );
        let mut p = probe(codex.to_str().unwrap(), &["app-server"]);
        p.env = vec![("CODEX_HOME".to_owned(), "/signed-in".to_owned())];
        let driver = QuotaDriver::Codex(CodexRateLimits);
        assert_eq!(
            check_sign_in(driver, &p).await.map(Result::ok),
            Some(Some(true))
        );
        p.env = vec![("CODEX_HOME".to_owned(), "/elsewhere".to_owned())];
        assert_eq!(
            check_sign_in(driver, &p).await.map(Result::ok),
            Some(Some(false))
        );
        assert!(
            check_sign_in(QuotaDriver::Agy(AgyUsage), &p)
                .await
                .is_none()
        );
        p.login = ProbeLogin::ApiKey;
        assert!(check_sign_in(driver, &p).await.is_none());

        // A script that runs Codex keeps its place in front of the status command.
        let node = fake_cli(
            "node",
            r#"[ "$1 $2 $3" = "/opt/codex.js login status" ] && exit 0; exit 1"#,
        );
        let mut p = probe(node.to_str().unwrap(), &["/opt/codex.js", "app-server"]);
        p.login = ProbeLogin::Cli;
        assert_eq!(
            check_sign_in(driver, &p).await.map(Result::ok),
            Some(Some(true))
        );
    }

    #[tokio::test]
    async fn a_read_past_its_deadline_starts_nothing() {
        let p = probe("/definitely/not/a/liftgate-cli", &[]);
        let err = read_quota_until(&AgyUsage, &p, Instant::now(), &mut LoginSeen::default())
            .await
            .unwrap_err();
        // Spawning would have failed with "not installed" instead.
        assert_eq!(err.kind(), QuotaFailureKind::Timeout);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn codex_marks_its_login_seen_once_account_read_answers() {
        // Signed in, then the rate-limit read fails: the answer cannot be pinned to a workspace.
        let codex = r#"read -r a; echo '{"id":1,"result":{}}'; read -r b; read -r c; echo '{"id":2,"result":{"account":{"type":"chatgpt","email":"a@example.com","planType":"pro"},"requiresOpenaiAuth":true}}'; read -r d; echo '{"id":3,"error":{"code":-32603,"message":"backend unavailable"}}'; sleep 5"#;
        let p = probe("/bin/sh", &["-c", codex]);
        let deadline = Instant::now() + p.limits.timeout;
        let mut login = LoginSeen::default();
        let err = read_quota_until(&CodexRateLimits, &p, deadline, &mut login)
            .await
            .unwrap_err();
        assert_eq!(err.kind(), QuotaFailureKind::Upstream);
        assert_eq!(login, LoginSeen::Unconfirmed);

        // An API key or a sign-out is an answer about the login too.
        for account in [
            r#"{"account":{"type":"apiKey"},"requiresOpenaiAuth":true}"#,
            r#"{"account":null,"requiresOpenaiAuth":true}"#,
        ] {
            let script = format!(
                r#"read -r a; echo '{{"id":1,"result":{{}}}}'; read -r b; read -r c; echo '{{"id":2,"result":{account}}}'; sleep 5"#
            );
            let p = probe("/bin/sh", &["-c", &script]);
            let deadline = Instant::now() + p.limits.timeout;
            let mut login = LoginSeen::default();
            let err = read_quota_until(&CodexRateLimits, &p, deadline, &mut login)
                .await
                .unwrap_err();
            assert!(
                matches!(
                    err.kind(),
                    QuotaFailureKind::Unsupported | QuotaFailureKind::SignedOut
                ),
                "{account}: {err:?}"
            );
            assert_eq!(login, LoginSeen::Unconfirmed, "{account}");
        }

        // Failing before `account/read` answers leaves the login unseen.
        let early =
            r#"read -r a; echo '{"id":1,"error":{"code":-32603,"message":"boom"}}'; sleep 5"#;
        let p = probe("/bin/sh", &["-c", early]);
        let mut login = LoginSeen::default();
        let deadline = Instant::now() + p.limits.timeout;
        assert!(
            read_quota_until(&CodexRateLimits, &p, deadline, &mut login)
                .await
                .is_err()
        );
        assert_eq!(login, LoginSeen::Unseen);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_rpc_cli_that_exits_after_its_handshake_fails_fast() {
        // Answers `initialize`, then exits before the account request arrives.
        let p = probe(
            "/bin/sh",
            &["-c", r#"read -r a; echo '{"id":1,"result":{}}'"#],
        );
        let started = std::time::Instant::now();
        let err = read_quota(&CodexRateLimits, &p).await.unwrap_err();
        assert!(matches!(err, QuotaError::ChannelClosed), "{err:?}");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "waited for the deadline"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn rpc_output_is_capped_in_total_not_per_line() {
        // Every notification line is small; together they pass the cap before any answer.
        let flood = r#"read -r a; while :; do echo '{"method":"noise","params":{"pad":"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"}}'; done"#;
        let mut p = probe("/bin/sh", &["-c", flood]);
        p.limits.max_output_bytes = 64 * 1024;
        let err = read_quota(&CodexRateLimits, &p).await.unwrap_err();
        assert!(
            matches!(err, QuotaError::OutputTooLarge { limit } if limit == 64 * 1024),
            "{err:?}"
        );
    }
}
