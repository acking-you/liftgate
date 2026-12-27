//! The [`QuotaSource`] contract, its zero-sized implementations, and [`QuotaDriver`], the
//! closed set of sources a provider driver maps to.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::Duration;

use liftgate_agy_home::{AgyHome, AgySessionFolder};
use liftgate_provider_stateful::adapters::StatefulDialect;
use liftgate_types::{provider::ProviderDriverKind, quota::QuotaSnapshot};
use serde_json::{Value, json};
use tokio::time::{Instant, timeout_at};

use crate::{
    agy::{AGY_USAGE_ARGS, parse_agy_usage},
    codex::{parse_codex_account, parse_codex_rate_limits},
    error::QuotaError,
    grok::{GROK_USAGE_ARGS, GROK_WHOAMI_ARGS, parse_grok_usage, parse_grok_whoami},
    omp::{OMP_MODELS_ARGS, OMP_USAGE_ARGS, parse_omp_signed_in, parse_omp_usage},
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
    /// The files its installers put a bare `program` at, looked at when the child's `PATH` has
    /// it nowhere (a gateway started before the CLI was installed, or with a minimal `PATH`).
    pub installed_at: Vec<PathBuf>,
    pub args: Vec<String>,
    /// Working directory: the gateway's isolated empty session directory.
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    /// Variables removed from the inherited environment before `env` is applied.
    pub env_remove: Vec<String>,
    /// The home an isolated agy instance runs in: made ready (its keychain unlocked) before the
    /// CLI starts with it as `HOME`.
    pub home: Option<AgyHome>,
    /// The folder that keeps agy from starting the user's own MCP servers for each read.
    pub folder: Option<AgySessionFolder>,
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
        // Even a single signed-in usage command starts another Go process.
        if !liftgate_resource_budget::limits().agy_usage {
            return Err(QuotaError::Unsupported {
                reason: "Antigravity quota probing is disabled by the gateway resource settings",
            });
        }
        let _slot = liftgate_resource_budget::WorkerPermit::acquire().map_err(QuotaError::Io)?;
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
        // Grok starts a multithreaded background service even for usage.
        // A cgroup refusal can surface as a plain exit 1. Do not start
        // another process for whoami when the service just ran out of tasks.
        let before = liftgate_resource_budget::task_limit_hits();
        let result = run_one_shot(probe, deadline).await;
        if !result.as_ref().is_ok_and(|out| out.status.success())
            && let Some(before) = before
            && liftgate_resource_budget::task_limit_hits().is_some_and(|now| now > before)
        {
            return Err(QuotaError::TaskLimit);
        }
        let out = result?;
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

/// `omp usage --json --redact --no-extensions`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct OmpUsage;

impl QuotaSource for OmpUsage {
    fn default_args(&self, _program: &Path) -> Vec<String> {
        OMP_USAGE_ARGS.map(str::to_owned).to_vec()
    }

    /// Profile args configure `omp --mode rpc`, not `omp usage`.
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
        let failure = if out.status.success() {
            match parse_omp_usage(&String::from_utf8_lossy(&out.stdout)) {
                Err(QuotaError::SignedOut) => None,
                read => return read,
            }
        } else {
            Some(out.exit_error(probe))
        };
        // No account reports usage, or the read failed: as for Grok, the CLI's own sign-in state
        // (the models it lists) tells a sign-out from everything else.
        match (omp_signed_in(probe, deadline).await, failure) {
            (Ok(false), _) => Err(QuotaError::SignedOut),
            (_, Some(failure)) => Err(failure),
            (Ok(true), None) => Err(QuotaError::Unsupported {
                reason: "the providers Oh My Pi is signed in to report no plan usage",
            }),
            (Err(err), None) => Err(err),
        }
    }
}

/// `omp models --json --no-extensions`: whether it lists a model of any provider it signed in to.
async fn omp_signed_in(probe: &QuotaProbe, deadline: Instant) -> Result<bool, QuotaError> {
    let models = with_args(probe, &OMP_MODELS_ARGS);
    let out = run_one_shot(&models, deadline).await?;
    if !out.status.success() {
        return Err(out.exit_error(&models));
    }
    parse_omp_signed_in(&String::from_utf8_lossy(&out.stdout))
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
        QuotaDriver::Omp(_) => Some(omp_signed_in(probe, deadline).await),
    }
}

/// The quota source of each stateful provider driver.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum QuotaDriver {
    Agy(AgyUsage),
    Codex(CodexRateLimits),
    Grok(GrokUsage),
    Omp(OmpUsage),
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
            ProviderDriverKind::OmpRpc => Some(Self::Omp(OmpUsage)),
            ProviderDriverKind::GrokBot
            | ProviderDriverKind::GeminiApp
            | ProviderDriverKind::PiRpc
            | ProviderDriverKind::OpenAiResponses
            | ProviderDriverKind::AnthropicMessages
            | ProviderDriverKind::GoogleGemini
            | ProviderDriverKind::ClaudeCode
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
            Self::Omp(s) => s.default_args(program),
        }
    }

    fn accepts_profile_args(&self) -> bool {
        match self {
            Self::Agy(s) => s.accepts_profile_args(),
            Self::Codex(s) => s.accepts_profile_args(),
            Self::Grok(s) => s.accepts_profile_args(),
            Self::Omp(s) => s.accepts_profile_args(),
        }
    }

    fn env_api_keys(&self) -> &'static [&'static str] {
        match self {
            Self::Agy(s) => s.env_api_keys(),
            Self::Codex(s) => s.env_api_keys(),
            Self::Grok(s) => s.env_api_keys(),
            Self::Omp(s) => s.env_api_keys(),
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
            Self::Omp(s) => s.read(probe, deadline, login).await,
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn probe(program: &str, args: &[&str]) -> QuotaProbe {
        QuotaProbe {
            program: PathBuf::from(program),
            installed_at: Vec::new(),
            args: args.iter().map(|a| (*a).to_owned()).collect(),
            cwd: std::env::temp_dir(),
            env: Vec::new(),
            env_remove: Vec::new(),
            home: None,
            folder: None,
            login: ProbeLogin::Cli,
            limits: QuotaLimits::default(),
        }
    }

    /// A stand-in `grok`/`codex` that answers each subcommand with a canned script.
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
}
