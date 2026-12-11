//! Structured login metrics, failure taxonomy, secret redaction, and persistent bounded ledger.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use liftgate_provider_registry::persist::{PersistError, write_json_private};
use liftgate_types::provider::ProviderDriverKind;
use serde::{Deserialize, Serialize};

use crate::{DIR, LoginMethodKind, LoginSessionId, LoginState, LoginStatus, now_unix_ms};

const METRICS_FILE: &str = "metrics.json";

/// Why an attempt was not recorded.
#[derive(Debug, thiserror::Error)]
pub enum MetricsError {
    /// The ledger exists but cannot be read; it is left as it is.
    #[error("the sign-in metrics ledger cannot be read")]
    Read(#[from] liftgate_state_file::StateFileError),
    #[error("the sign-in metrics ledger cannot be written")]
    Write(#[from] PersistError),
}
static METRICS_WRITE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
const MAX_METRICS_FILE_BYTES: u64 = 1024 * 1024;
/// Maximum number of recent sign-in attempt records retained in `metrics.json`.
pub const MAX_RECENT_LOGIN_RECORDS: usize = 200;

/// Step at which an unsuccessful sign-in attempt stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoginFailureStage {
    /// Failed before spawning any login child (ID conflict, missing binary, isolation unavailable).
    Preflight,
    /// Failed while allocating the headless pseudo-terminal or spawning the CLI child.
    Spawn,
    /// CLI exited or timed out before producing an OAuth URL, device code, or interactive prompt.
    Challenge,
    /// User cancelled, denied consent, pasted a mismatched OAuth state/code, or timed out on input.
    UserAuth,
    /// Upstream token endpoint or OAuth token exchange failed (HTTP 4xx/5xx, DPoP, plan scope, TLS/proxy).
    TokenExchange,
    /// CLI finished, but the official post-login status probe reported signed-out or leaked isolation.
    SignInVerify,
    /// Signed in, but the live connectivity / model catalog probe failed (instance disabled or reported).
    ConnectivityProbe,
    #[serde(other)]
    Unknown,
}

impl LoginFailureStage {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Preflight => "preflight",
            Self::Spawn => "spawn",
            Self::Challenge => "challenge",
            Self::UserAuth => "user_auth",
            Self::TokenExchange => "token_exchange",
            Self::SignInVerify => "sign_in_verify",
            Self::ConnectivityProbe => "connectivity_probe",
            Self::Unknown => "unknown",
        }
    }
}

/// Machine-readable root-cause classification for a failed or degraded sign-in attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoginFailureKind {
    BinaryNotFound,
    ProviderExists,
    IsolationUnavailable,
    SpawnFailed,
    CliExitedNonzero,
    OauthStateMismatch,
    OauthAccessDenied,
    /// Account authenticated, but lacks the required subscription entitlement (e.g. Google AI Ultra).
    PlanNotEntitled,
    InvalidCredentials,
    NetworkOrProxyError,
    TimedOut,
    Cancelled,
    NotSignedInAfterCli,
    ProbeFailed,
    InternalError,
    #[serde(other)]
    Unknown,
}

impl LoginFailureKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BinaryNotFound => "binary_not_found",
            Self::ProviderExists => "provider_exists",
            Self::IsolationUnavailable => "isolation_unavailable",
            Self::SpawnFailed => "spawn_failed",
            Self::CliExitedNonzero => "cli_exited_nonzero",
            Self::OauthStateMismatch => "oauth_state_mismatch",
            Self::OauthAccessDenied => "oauth_access_denied",
            Self::PlanNotEntitled => "plan_not_entitled",
            Self::InvalidCredentials => "invalid_credentials",
            Self::NetworkOrProxyError => "network_or_proxy_error",
            Self::TimedOut => "timed_out",
            Self::Cancelled => "cancelled",
            Self::NotSignedInAfterCli => "not_signed_in_after_cli",
            Self::ProbeFailed => "probe_failed",
            Self::InternalError => "internal_error",
            Self::Unknown => "unknown",
        }
    }
}

/// Per-stage latency breakdown in milliseconds for one sign-in attempt.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginPhaseTimings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spawn_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub challenge_ready_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_interaction_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_exchange_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification_ms: Option<u64>,
}

/// Telemetry and diagnostics captured on a single sign-in session.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginAttemptMetrics {
    #[serde(default)]
    pub started_at_unix_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at_unix_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_duration_ms: Option<u64>,
    #[serde(default)]
    pub phases: LoginPhaseTimings,
    #[serde(default)]
    pub prompts_shown: u32,
    #[serde(default)]
    pub inputs_submitted: u32,
    #[serde(default)]
    pub auth_url_emitted: bool,
    #[serde(default)]
    pub device_code_emitted: bool,
    #[serde(default)]
    pub proxy_used: bool,
    #[serde(default)]
    pub isolated_state_dir: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models_discovered: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_stage: Option<LoginFailureStage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_kind: Option<LoginFailureKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostic: Option<String>,
}

impl LoginAttemptMetrics {
    #[must_use]
    pub fn started_now() -> Self {
        Self {
            started_at_unix_ms: now_unix_ms(),
            ..Self::default()
        }
    }

    pub fn mark_finished(&mut self) {
        let now = now_unix_ms();
        self.finished_at_unix_ms = Some(now);
        if self.started_at_unix_ms > 0 {
            self.total_duration_ms = Some(now.saturating_sub(self.started_at_unix_ms));
        }
    }

    pub fn set_failure(
        &mut self,
        stage: LoginFailureStage,
        kind: LoginFailureKind,
        raw_diagnostic: impl AsRef<str>,
    ) {
        self.failure_stage = Some(stage);
        self.failure_kind = Some(kind);
        let clean = sanitize_diagnostic(raw_diagnostic.as_ref());
        if !clean.is_empty() {
            self.diagnostic = Some(clean);
        }
    }
}

/// Completed or cancelled attempt persisted in `logins/metrics.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginAttemptRecord {
    pub session_id: String,
    pub provider_id: String,
    pub driver: ProviderDriverKind,
    pub new_instance: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<LoginMethodKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_provider: Option<String>,
    pub outcome: LoginState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    pub metrics: LoginAttemptMetrics,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct PersistedMetricsFile {
    #[serde(default)]
    total_attempts: u64,
    #[serde(default)]
    ready_count: u64,
    #[serde(default)]
    disabled_count: u64,
    #[serde(default)]
    failed_count: u64,
    #[serde(default)]
    cancelled_count: u64,
    #[serde(default)]
    recent: Vec<LoginAttemptRecord>,
    #[serde(flatten)]
    extra: BTreeMap<String, serde_json::Value>,
}

/// Driver-level rollup in [`LoginMetricsReport`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginDriverBreakdown {
    pub driver: ProviderDriverKind,
    pub total: u64,
    pub ready: u64,
    pub disabled: u64,
    pub failed: u64,
    pub cancelled: u64,
}

/// Upstream-provider rollup (for example `google-ai-ultra`, `openai-codex`, `grok`, `cursor`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginUpstreamBreakdown {
    pub upstream_provider: String,
    pub total: u64,
    pub ready: u64,
    pub failed: u64,
}

/// Failure frequency bucket in [`LoginMetricsReport`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginFailureBucket {
    pub key: String,
    pub count: u64,
}

/// Aggregated sign-in observability snapshot returned by `GET /api/telemetry/providers/login-metrics`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginMetricsReport {
    pub total_attempts: u64,
    pub ready_count: u64,
    pub disabled_count: u64,
    pub failed_count: u64,
    pub cancelled_count: u64,
    /// Basis points (`0..=10_000`) of non-cancelled attempts that reached `ready`.
    pub success_rate_bps: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub median_duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p95_duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_challenge_ready_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_verification_ms: Option<u64>,
    pub by_driver: Vec<LoginDriverBreakdown>,
    pub by_upstream_provider: Vec<LoginUpstreamBreakdown>,
    pub by_failure_stage: Vec<LoginFailureBucket>,
    pub by_failure_kind: Vec<LoginFailureBucket>,
    pub recent: Vec<LoginAttemptRecord>,
}

fn metrics_path(state_root: &Path) -> PathBuf {
    state_root.join(DIR).join(METRICS_FILE)
}

/// The ledger: empty when there is none yet. One that cannot be read (damaged, or larger than any
/// the gateway writes) is an error, so a new record never replaces the history it holds.
fn read_metrics_file(state_root: &Path) -> Result<PersistedMetricsFile, MetricsError> {
    Ok(
        liftgate_state_file::read_json_bounded(&metrics_path(state_root), MAX_METRICS_FILE_BYTES)?
            .unwrap_or_default(),
    )
}

fn bump_outcome(file: &mut PersistedMetricsFile, state: LoginState, delta: i64) {
    let apply = |slot: &mut u64| {
        if delta >= 0 {
            *slot = slot.saturating_add(u64::try_from(delta).unwrap_or(0));
        } else {
            *slot = slot.saturating_sub(u64::try_from(-delta).unwrap_or(0));
        }
    };
    match state {
        LoginState::Ready | LoginState::SavedUnverified => apply(&mut file.ready_count),
        LoginState::Disabled => apply(&mut file.disabled_count),
        LoginState::Failed => apply(&mut file.failed_count),
        LoginState::Cancelled => apply(&mut file.cancelled_count),
        LoginState::Waiting | LoginState::SigningIn | LoginState::Testing => {}
    }
}

/// Records or updates a terminal sign-in attempt in `<state_root>/logins/metrics.json`.
///
/// Deduplicated by `session_id` so concurrent cancel + exit notifications never double-count.
pub fn record_attempt(
    state_root: &Path,
    id: &LoginSessionId,
    status: &LoginStatus,
) -> Result<(), MetricsError> {
    if !status.state.is_final() {
        return Ok(());
    }
    let _guard = METRICS_WRITE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut file = read_metrics_file(state_root)?;
    let mut metrics = status.metrics.clone();
    if metrics.finished_at_unix_ms.is_none() {
        metrics.mark_finished();
    }
    if let Some(ref mut diag) = metrics.diagnostic {
        *diag = sanitize_diagnostic(diag);
    }
    let record = LoginAttemptRecord {
        session_id: id.as_str().to_owned(),
        provider_id: status.provider_id.clone(),
        driver: status.driver,
        new_instance: status.new_instance,
        method: status.method,
        upstream_provider: status.upstream_provider.clone(),
        outcome: status.state,
        message: status.message.as_deref().map(sanitize_diagnostic),
        metrics,
    };

    if let Some(existing) = file
        .recent
        .iter_mut()
        .find(|r| r.session_id == record.session_id)
    {
        let prev = existing.outcome;
        let next = record.outcome;
        *existing = record;
        bump_outcome(&mut file, prev, -1);
        bump_outcome(&mut file, next, 1);
    } else {
        file.total_attempts = file.total_attempts.saturating_add(1);
        bump_outcome(&mut file, record.outcome, 1);
        file.recent.insert(0, record);
        if file.recent.len() > MAX_RECENT_LOGIN_RECORDS {
            file.recent.truncate(MAX_RECENT_LOGIN_RECORDS);
        }
    }

    write_json_private(&metrics_path(state_root), &file)?;
    Ok(())
}

/// Reads and summarizes `<state_root>/logins/metrics.json` for dashboard & diagnostic queries.
#[must_use]
pub fn metrics_report(state_root: &Path) -> LoginMetricsReport {
    let file = read_metrics_file(state_root).unwrap_or_default();
    let non_cancelled = file
        .ready_count
        .saturating_add(file.disabled_count)
        .saturating_add(file.failed_count);
    let success_rate_bps = if non_cancelled == 0 {
        0
    } else {
        u32::try_from(
            file.ready_count
                .saturating_mul(10_000)
                .checked_div(non_cancelled)
                .unwrap_or(0),
        )
        .unwrap_or(0)
        .min(10_000)
    };

    let mut durations: Vec<u64> = file
        .recent
        .iter()
        .filter(|r| r.outcome != LoginState::Cancelled)
        .filter_map(|r| r.metrics.total_duration_ms)
        .collect();
    durations.sort_unstable();
    let median_duration_ms = percentile(&durations, 50);
    let p95_duration_ms = percentile(&durations, 95);

    let avg_of = |pick: fn(&LoginAttemptRecord) -> Option<u64>| -> Option<u64> {
        let mut sum = 0u128;
        let mut count = 0u128;
        for rec in &file.recent {
            if let Some(v) = pick(rec) {
                sum += u128::from(v);
                count += 1;
            }
        }
        (count > 0).then(|| u64::try_from(sum / count).unwrap_or(u64::MAX))
    };

    let mut by_driver_map: BTreeMap<&'static str, LoginDriverBreakdown> = BTreeMap::new();
    let mut by_upstream_map: BTreeMap<String, LoginUpstreamBreakdown> = BTreeMap::new();
    let mut by_stage_map: BTreeMap<&'static str, u64> = BTreeMap::new();
    let mut by_kind_map: BTreeMap<&'static str, u64> = BTreeMap::new();

    for rec in &file.recent {
        let d_entry =
            by_driver_map
                .entry(rec.driver.as_str())
                .or_insert_with(|| LoginDriverBreakdown {
                    driver: rec.driver,
                    ..LoginDriverBreakdown::default()
                });
        d_entry.total = d_entry.total.saturating_add(1);
        match rec.outcome {
            LoginState::Ready | LoginState::SavedUnverified => {
                d_entry.ready = d_entry.ready.saturating_add(1);
            }
            LoginState::Disabled => d_entry.disabled = d_entry.disabled.saturating_add(1),
            LoginState::Failed => d_entry.failed = d_entry.failed.saturating_add(1),
            LoginState::Cancelled => d_entry.cancelled = d_entry.cancelled.saturating_add(1),
            LoginState::Waiting | LoginState::SigningIn | LoginState::Testing => {}
        }

        if let Some(ref up) = rec.upstream_provider {
            let u_entry =
                by_upstream_map
                    .entry(up.clone())
                    .or_insert_with(|| LoginUpstreamBreakdown {
                        upstream_provider: up.clone(),
                        ..LoginUpstreamBreakdown::default()
                    });
            u_entry.total = u_entry.total.saturating_add(1);
            if rec.outcome == LoginState::Ready {
                u_entry.ready = u_entry.ready.saturating_add(1);
            } else if matches!(rec.outcome, LoginState::Failed | LoginState::Disabled) {
                u_entry.failed = u_entry.failed.saturating_add(1);
            }
        }

        if let Some(stage) = rec.metrics.failure_stage {
            let slot = by_stage_map.entry(stage.as_str()).or_insert(0);
            *slot = slot.saturating_add(1);
        }
        if let Some(kind) = rec.metrics.failure_kind {
            let slot = by_kind_map.entry(kind.as_str()).or_insert(0);
            *slot = slot.saturating_add(1);
        }
    }

    let mut by_failure_stage: Vec<LoginFailureBucket> = by_stage_map
        .into_iter()
        .map(|(k, count)| LoginFailureBucket {
            key: k.to_owned(),
            count,
        })
        .collect();
    by_failure_stage.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.key.cmp(&b.key)));

    let mut by_failure_kind: Vec<LoginFailureBucket> = by_kind_map
        .into_iter()
        .map(|(k, count)| LoginFailureBucket {
            key: k.to_owned(),
            count,
        })
        .collect();
    by_failure_kind.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.key.cmp(&b.key)));

    let mut by_upstream_provider: Vec<LoginUpstreamBreakdown> =
        by_upstream_map.into_values().collect();
    by_upstream_provider.sort_by(|a, b| {
        b.total
            .cmp(&a.total)
            .then_with(|| a.upstream_provider.cmp(&b.upstream_provider))
    });

    LoginMetricsReport {
        total_attempts: file.total_attempts,
        ready_count: file.ready_count,
        disabled_count: file.disabled_count,
        failed_count: file.failed_count,
        cancelled_count: file.cancelled_count,
        success_rate_bps,
        median_duration_ms,
        p95_duration_ms,
        avg_challenge_ready_ms: avg_of(|r| r.metrics.phases.challenge_ready_ms),
        avg_verification_ms: avg_of(|r| r.metrics.phases.verification_ms),
        by_driver: by_driver_map.into_values().collect(),
        by_upstream_provider,
        by_failure_stage,
        by_failure_kind,
        recent: file.recent,
    }
}

fn percentile(sorted: &[u64], pct: usize) -> Option<u64> {
    if sorted.is_empty() {
        return None;
    }
    let idx = ((sorted.len() - 1) * pct) / 100;
    sorted.get(idx).copied()
}

/// Classifier mapping sanitized CLI / upstream failure text into `(LoginFailureStage, LoginFailureKind)`.
#[must_use]
pub fn classify_cli_failure_text(
    text: &str,
    had_challenge: bool,
    had_user_input: bool,
) -> (LoginFailureStage, LoginFailureKind) {
    let lower = text.to_ascii_lowercase();
    if lower.contains("did not grant access to the google ai ultra plan")
        || lower.contains("generative-language.peruserquota")
        || lower.contains("did not include chatgpt.tokens.use.direct")
    {
        return (
            LoginFailureStage::TokenExchange,
            LoginFailureKind::PlanNotEntitled,
        );
    }
    if lower.contains("state mismatch") {
        return (
            LoginFailureStage::UserAuth,
            LoginFailureKind::OauthStateMismatch,
        );
    }
    if lower.contains("access_denied")
        || lower.contains("was canceled")
        || lower.contains("authorization failed")
    {
        return (
            LoginFailureStage::UserAuth,
            LoginFailureKind::OauthAccessDenied,
        );
    }
    if lower.contains("timed out") || lower.contains("timeout") {
        let stage = if had_challenge {
            LoginFailureStage::UserAuth
        } else {
            LoginFailureStage::Challenge
        };
        return (stage, LoginFailureKind::TimedOut);
    }
    if lower.contains("econnrefused")
        || lower.contains("enotfound")
        || lower.contains("network")
        || lower.contains("certificate")
        || lower.contains("proxy")
        || lower.contains("fetch failed")
    {
        let stage = if had_user_input || had_challenge {
            LoginFailureStage::TokenExchange
        } else {
            LoginFailureStage::Challenge
        };
        return (stage, LoginFailureKind::NetworkOrProxyError);
    }
    if lower.contains("401")
        || lower.contains("403")
        || lower.contains("invalid_grant")
        || lower.contains("invalid api key")
        || lower.contains("missing authorization code")
    {
        let stage = if had_user_input {
            LoginFailureStage::TokenExchange
        } else {
            LoginFailureStage::UserAuth
        };
        return (stage, LoginFailureKind::InvalidCredentials);
    }
    let stage = if had_user_input {
        LoginFailureStage::TokenExchange
    } else if had_challenge {
        LoginFailureStage::UserAuth
    } else {
        LoginFailureStage::Challenge
    };
    (stage, LoginFailureKind::CliExitedNonzero)
}

/// Validates that a URL emitted by a CLI login helper is safe to open in a browser (`https://` or
/// loopback `http://127.0.0.1` / `http://localhost` / `http://[::1]`).
#[must_use]
pub fn sanitize_login_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches([')', ']', '>', ',', ';']);
    let parsed = url::Url::parse(trimmed).ok()?;
    match parsed.scheme() {
        "https" => Some(parsed.into()),
        "http" => {
            let host = parsed.host_str()?;
            let loopback = host.eq_ignore_ascii_case("localhost")
                || host == "127.0.0.1"
                || host == "[::1]"
                || host == "::1";
            loopback.then(|| parsed.into())
        }
        _ => None,
    }
}

/// Redacts bearer tokens, API keys (`sk-...`, `tp-...`, `ttp-...`, `ghu_...`), and sensitive OAuth
/// query parameters (`code=`, `access_token=`, `refresh_token=`, `client_secret=`) from diagnostic strings.
#[must_use]
pub fn sanitize_diagnostic(raw: &str) -> String {
    const MAX_DIAG_CHARS: usize = 480;
    let mut out = String::with_capacity(raw.len().min(MAX_DIAG_CHARS));
    for token in raw.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        let redacted = redact_token(token);
        if out.chars().count() + redacted.chars().count() > MAX_DIAG_CHARS {
            out.push('…');
            break;
        }
        out.push_str(&redacted);
    }
    out
}

fn redact_token(token: &str) -> String {
    let clean = token.trim_matches(['"', '\'', ',', ';', '(', ')', '[', ']']);
    let lower = clean.to_ascii_lowercase();
    for prefix in [
        "sk-",
        "tp-",
        "ttp-",
        "gho_",
        "ghu_",
        "ghp_",
        "ghs_",
        "github_pat_",
        "xai-",
        "aiza",
        "akia",
        "eyj",
        "ya29.",
        "1//",
    ] {
        if lower.starts_with(prefix) && clean.len() > prefix.len() + 3 {
            return format!("{prefix}<redacted>");
        }
    }
    for param in [
        "code=",
        "access_token=",
        "refresh_token=",
        "client_secret=",
        "id_token=",
        "api_key=",
        "token=",
        "secret=",
        "password=",
    ] {
        if lower.contains(param) {
            if let Ok(mut parsed) = url::Url::parse(clean) {
                let pairs: Vec<(String, String)> = parsed
                    .query_pairs()
                    .map(|(k, v)| {
                        let kl = k.to_ascii_lowercase();
                        let secret = matches!(
                            kl.as_str(),
                            "code"
                                | "access_token"
                                | "refresh_token"
                                | "client_secret"
                                | "id_token"
                                | "api_key"
                                | "token"
                                | "secret"
                                | "password"
                        );
                        let v = if secret {
                            "<redacted>".to_owned()
                        } else {
                            v.into_owned()
                        };
                        (k.into_owned(), v)
                    })
                    .collect();
                parsed.query_pairs_mut().clear().extend_pairs(pairs);
                return parsed.into();
            }
            return "<redacted-param>".to_owned();
        }
    }
    if looks_like_credential(clean) {
        return "<redacted>".to_owned();
    }
    token.to_owned()
}

/// A long run of key characters with both letters and digits: an API key or token of a shape the
/// prefixes above do not know.
fn looks_like_credential(word: &str) -> bool {
    word.len() >= 32
        && word
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        && word.bytes().any(|b| b.is_ascii_digit())
        && word.bytes().any(|b| b.is_ascii_alphabetic())
}
