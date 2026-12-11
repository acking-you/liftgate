//! Headless Web UI sign-in sessions, interactive prompts, cancel marks, and persistent login
//! observability metrics under `<state root>/logins/`.
//!
//! No session file or metric record ever stores a credential, token, or unredacted query secret.

pub mod metrics;

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use liftgate_provider_registry::persist::{PersistError, write_json_private};
use liftgate_types::provider::{ProviderDriverKind, ProviderId};
use serde::{Deserialize, Serialize};

pub use metrics::{
    LoginAttemptMetrics, LoginAttemptRecord, LoginDriverBreakdown, LoginFailureBucket,
    LoginFailureKind, LoginFailureStage, LoginMetricsReport, LoginPhaseTimings,
    LoginUpstreamBreakdown, MAX_RECENT_LOGIN_RECORDS, classify_cli_failure_text, metrics_report,
    record_attempt, sanitize_diagnostic, sanitize_login_url,
};

/// The directory of session files and `metrics.json`, under the state root.
pub(crate) const DIR: &str = "logins";
/// Maximum byte length of a single session JSON file (`64 KiB`).
const MAX_FILE_BYTES: u64 = 64 * 1024;
/// Maximum number of informational notices retained on a session status.
pub const MAX_LOGIN_NOTICES: usize = 8;
/// Session files older than this are removed when a new session starts (`metrics.json` is kept).
const KEEP: Duration = Duration::from_secs(24 * 60 * 60);
/// The longest answer or key a page may send to a sign-in (`16 KiB`), as much as a terminal
/// sign-in reads.
pub const MAX_LOGIN_ANSWER_BYTES: usize = 16 * 1024;
/// The message of a session cancelled from the dashboard.
const CANCELLED: &str = "cancelled from the dashboard";
/// Longer than any test after a sign-in takes: a session still testing after this lost the
/// process that ran it (the gateway restarted), and its saved instance was never tested.
const TEST_ABANDONED_MS: u64 = 10 * 60 * 1000;
/// The message of such a session.
const TEST_UNFINISHED: &str = "signed in and saved, but the test after it did not finish";

/// Random identifier of one sign-in session: 32 lowercase hex digits.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LoginSessionId(String);

impl LoginSessionId {
    #[must_use]
    pub fn new() -> Self {
        Self(uuid::Uuid::new_v4().simple().to_string())
    }

    /// Accepts only the shape [`Self::new`] makes, so an ID never names anything but its file.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let valid = raw.len() == 32
            && raw
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        valid.then(|| Self(raw.to_owned()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for LoginSessionId {
    fn default() -> Self {
        Self::new()
    }
}

/// High-level sign-in mechanism selected for a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoginMethodKind {
    /// Browser OAuth authorization URL (loopback callback and/or pasted authorization code).
    CliOauth,
    /// Headless device-code or copy-code authorization flow.
    CliDeviceCode,
    /// Stored API key written directly to `credentials.json` or `pi`'s `auth.json`.
    ApiKey,
    /// Environment variable binding (`ApiKeySource::Env`).
    EnvVar,
    #[serde(other)]
    Unknown,
}

/// Interactive input widget requested from the Web UI during an active sign-in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoginPromptKind {
    /// Paste an OAuth redirect URL or authorization code after browser sign-in.
    AuthCode,
    /// Plain-text configuration prompt (e.g. GitHub Enterprise domain, AWS profile, Account ID).
    Text,
    /// Write-only masked credential input (API key or bearer token).
    Secret,
    /// Single-choice selection from [`LoginPrompt::options`].
    Select,
    #[serde(other)]
    Unknown,
}

/// One selectable option inside a [`LoginPromptKind::Select`] prompt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginPromptOption {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Active prompt awaiting user response via `POST /api/telemetry/providers/login/{session}/input`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginPrompt {
    /// Monotonic prompt sequence number (`>= 1`) used to reject duplicate/stale submissions.
    pub seq: u32,
    pub kind: LoginPromptKind,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    #[serde(default)]
    pub allow_empty: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<LoginPromptOption>,
}

/// Informational notice or terms link surfaced during sign-in (e.g. Google AI Ultra terms).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginNotice {
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link_url: Option<String>,
}

/// Where a sign-in session stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoginState {
    /// Background sign-in job queued; preparing isolated home / CLI environment.
    Waiting,
    /// Headless sign-in is active in the Web UI (OAuth URL, device code, or prompt).
    SigningIn,
    /// Signed in, and a new instance created; running live connectivity & catalog probe.
    Testing,
    /// Signed in, tested, and enabled.
    Ready,
    /// Signed in and saved, but stopped before its test finished.
    SavedUnverified,
    /// Signed in, but the live connectivity test failed, so the instance was disabled.
    Disabled,
    /// The sign-in did not finish, or left the instance unusable; a new instance was not created.
    Failed,
    /// Cancelled (from the dashboard, or with Ctrl-C) before the sign-in was saved; a new
    /// instance was not created.
    Cancelled,
}

impl LoginState {
    /// Nothing follows these.
    #[must_use]
    pub const fn is_final(self) -> bool {
        matches!(
            self,
            Self::Ready | Self::SavedUnverified | Self::Disabled | Self::Failed | Self::Cancelled
        )
    }
}

/// One session's live & persisted record (`GET /api/telemetry/providers/login/{session}`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginStatus {
    pub provider_id: String,
    pub driver: ProviderDriverKind,
    /// A new instance, created only once its sign-in succeeds.
    pub new_instance: bool,
    /// The claim on the new instance's directory its sign-in made: only while the directory
    /// still carries it may a cancel remove it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_dir_claim: Option<String>,
    pub state: LoginState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    pub updated_at_unix_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<LoginMethodKind>,
    /// Sub-provider identifier when signing in via a multi-provider runtime (`pi` `google-ai-ultra`, `grok` vs `cursor`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_provider: Option<String>,
    /// Validated OAuth / verification URL for the Web UI to open in a browser tab.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_url: Option<String>,
    /// One-time device verification code for the user to copy and paste on the provider page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_code: Option<String>,
    /// Active interactive prompt awaiting user input from the Web UI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<LoginPrompt>,
    /// Sanitized notices/links emitted by the sign-in flow.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<LoginNotice>,
    /// Per-phase latency and diagnostic metrics for this attempt.
    #[serde(default)]
    pub metrics: LoginAttemptMetrics,
}

impl LoginStatus {
    /// Initial waiting record for a newly created sign-in session.
    #[must_use]
    pub fn waiting(
        provider_id: &ProviderId,
        driver: ProviderDriverKind,
        new_instance: bool,
    ) -> Self {
        let now = now_unix_ms();
        Self {
            provider_id: provider_id.as_str().to_owned(),
            driver,
            new_instance,
            instance_dir_claim: None,
            state: LoginState::Waiting,
            message: None,
            updated_at_unix_ms: now,
            method: None,
            upstream_provider: None,
            auth_url: None,
            device_code: None,
            prompt: None,
            notices: Vec::new(),
            metrics: LoginAttemptMetrics {
                started_at_unix_ms: now,
                ..LoginAttemptMetrics::default()
            },
        }
    }

    /// Builder attaching initial `method` and `upstream_provider`.
    #[must_use]
    pub fn with_context(
        mut self,
        method: Option<LoginMethodKind>,
        upstream_provider: Option<String>,
    ) -> Self {
        self.method = method;
        self.upstream_provider = upstream_provider;
        self
    }

    /// Transitions the session to `state`, clearing any active prompt once leaving `SigningIn`.
    #[must_use]
    pub fn at(mut self, state: LoginState, message: Option<String>) -> Self {
        self.state = state;
        self.message = message.map(|m| sanitize_diagnostic(&m));
        self.updated_at_unix_ms = now_unix_ms();
        if state != LoginState::SigningIn {
            self.prompt = None;
        }
        if state.is_final() {
            self.metrics.mark_finished();
        }
        self
    }

    /// Appends a sanitized informational notice if not already present (bounded to [`MAX_LOGIN_NOTICES`]).
    pub fn push_notice(
        &mut self,
        message: impl AsRef<str>,
        link_label: Option<String>,
        link_url: Option<&str>,
    ) {
        let clean = sanitize_diagnostic(message.as_ref());
        if clean.is_empty() || self.notices.iter().any(|n| n.message == clean) {
            return;
        }
        if self.notices.len() >= MAX_LOGIN_NOTICES {
            return;
        }
        let safe_url = link_url.and_then(sanitize_login_url);
        self.notices.push(LoginNotice {
            message: clean,
            link_label: safe_url.as_ref().and(link_label),
            link_url: safe_url,
        });
        self.updated_at_unix_ms = now_unix_ms();
    }
}

pub(crate) fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn path_of(state_root: &Path, id: &LoginSessionId) -> PathBuf {
    state_root.join(DIR).join(format!("{}.json", id.as_str()))
}

/// Saves `status` as session `id` (owner-only, replaced atomically) and updates `metrics.json`
/// whenever `status.state` is final.
pub fn save(
    state_root: &Path,
    id: &LoginSessionId,
    status: &LoginStatus,
) -> Result<(), PersistError> {
    write_json_private(&path_of(state_root, id), status)?;
    if status.state.is_final() {
        let _ = record_attempt(state_root, id, status);
    }
    Ok(())
}

/// The record of session `id`; `None` when there is none, or the file is not one.
#[must_use]
pub fn load(state_root: &Path, id: &LoginSessionId) -> Option<LoginStatus> {
    let path = path_of(state_root, id);
    if std::fs::metadata(&path).ok()?.len() > MAX_FILE_BYTES {
        return None;
    }
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

fn cancel_path(state_root: &Path, id: &LoginSessionId) -> PathBuf {
    state_root
        .join(DIR)
        .join(format!("{}.cancelled", id.as_str()))
}

/// Marks session `id` cancelled and records the cancelled outcome in `metrics.json` if stoppable.
pub fn cancel(state_root: &Path, id: &LoginSessionId) -> std::io::Result<()> {
    let path = cancel_path(state_root, id);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, b"")?;
    if let Some(current) = status(state_root, id)
        && current.state == LoginState::Cancelled
    {
        let _ = record_attempt(state_root, id, &current);
    }
    Ok(())
}

/// Whether session `id` has been marked cancelled.
#[must_use]
pub fn is_cancelled(state_root: &Path, id: &LoginSessionId) -> bool {
    cancel_path(state_root, id).exists()
}

/// Session `id` as the page sees it: its record, and cancelled once marked so, unless the
/// sign-in had already created its instance. A session whose test outlived any test (its run
/// ended with the gateway) reads as saved but unverified, which is what it is.
#[must_use]
pub fn status(state_root: &Path, id: &LoginSessionId) -> Option<LoginStatus> {
    let mut current = load(state_root, id)?;
    let stoppable = matches!(current.state, LoginState::Waiting | LoginState::SigningIn);
    if stoppable && is_cancelled(state_root, id) {
        current.state = LoginState::Cancelled;
        current.prompt = None;
        current.message = Some(CANCELLED.to_owned());
        current.metrics.mark_finished();
        current.metrics.set_failure(
            LoginFailureStage::UserAuth,
            LoginFailureKind::Cancelled,
            CANCELLED,
        );
    } else if current.state == LoginState::Testing
        && now_unix_ms().saturating_sub(current.updated_at_unix_ms) > TEST_ABANDONED_MS
    {
        current.state = LoginState::SavedUnverified;
        current.message = Some(TEST_UNFINISHED.to_owned());
    }
    Some(current)
}

/// Removes stale per-session `.json` and `.cancelled` files last written more than a day ago,
/// preserving the persistent `metrics.json` ledger.
pub fn sweep(state_root: &Path) {
    let Ok(entries) = std::fs::read_dir(state_root.join(DIR)) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_name().to_str() == Some("metrics.json") {
            continue;
        }
        let stale = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|written| written.elapsed().ok())
            .is_some_and(|age| age > KEEP);
        if stale {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}
