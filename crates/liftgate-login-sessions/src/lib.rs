//! Sign-in sessions the dashboard starts. The gateway opens a terminal that runs
//! `lg provider login … --session <id>`; that run records how the sign-in goes in a small file
//! under `<state root>/logins/`, and the gateway reads it back for the page. A file holds the
//! instance, the step reached and a short message, never a credential.
//!
//! A cancel is a mark of its own (`<id>.cancelled`), so that the sign-in's next update never
//! writes over it. It stops the sign-in until the sign-in has created its instance; from
//! [`LoginState::Testing`] on, the instance exists whatever the page asks.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use liftgate_provider_registry::persist::{PersistError, write_json_private};
use liftgate_types::provider::{ProviderDriverKind, ProviderId};
use serde::{Deserialize, Serialize};

/// The directory of session files, under the state root.
const DIR: &str = "logins";
/// A session file is tiny; a larger one is not ours.
const MAX_FILE_BYTES: u64 = 16 * 1024;
/// Session files older than this are removed when a new session starts.
const KEEP: Duration = Duration::from_secs(24 * 60 * 60);
/// The message of a session cancelled from the dashboard.
const CANCELLED: &str = "cancelled from the dashboard";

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

/// Where a sign-in session stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoginState {
    /// The terminal was asked to open; the sign-in has not started yet.
    Waiting,
    /// The CLI's own sign-in (or the key prompt) runs in the terminal.
    SigningIn,
    /// Signed in, and a new instance created; it is being tested. Too late to cancel.
    Testing,
    /// Signed in, tested and enabled.
    Ready,
    /// Sign-in saved locally; the gateway or verification could not be confirmed.
    SavedUnverified,
    /// Verification passed, but applying the result to the gateway was not confirmed.
    VerifiedReloadUnconfirmed,
    /// Signed in, but the test failed, so the instance was disabled.
    Disabled,
    /// The sign-in did not finish, or left the instance unusable; a new instance was not created.
    Failed,
    /// Cancelled from the dashboard; a new instance was not created.
    Cancelled,
}

impl LoginState {
    /// Nothing follows these.
    #[must_use]
    pub const fn is_final(self) -> bool {
        matches!(
            self,
            Self::Ready
                | Self::SavedUnverified
                | Self::VerifiedReloadUnconfirmed
                | Self::Disabled
                | Self::Failed
                | Self::Cancelled
        )
    }
}

/// One session's record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginStatus {
    pub provider_id: String,
    pub driver: ProviderDriverKind,
    /// A new instance, created only once its sign-in succeeds.
    pub new_instance: bool,
    pub state: LoginState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    pub updated_at_unix_ms: u64,
}

impl LoginStatus {
    /// A session that is about to open its terminal.
    #[must_use]
    pub fn waiting(
        provider_id: &ProviderId,
        driver: ProviderDriverKind,
        new_instance: bool,
    ) -> Self {
        Self {
            provider_id: provider_id.as_str().to_owned(),
            driver,
            new_instance,
            state: LoginState::Waiting,
            message: None,
            updated_at_unix_ms: now_unix_ms(),
        }
    }

    /// The same session at `state`, explained by `message`.
    #[must_use]
    pub fn at(mut self, state: LoginState, message: Option<String>) -> Self {
        self.state = state;
        self.message = message;
        self.updated_at_unix_ms = now_unix_ms();
        self
    }
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn path_of(state_root: &Path, id: &LoginSessionId) -> PathBuf {
    state_root.join(DIR).join(format!("{}.json", id.as_str()))
}

/// Saves `status` as session `id` (owner-only, replaced atomically).
pub fn save(
    state_root: &Path,
    id: &LoginSessionId,
    status: &LoginStatus,
) -> Result<(), PersistError> {
    write_json_private(&path_of(state_root, id), status)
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

/// Marks session `id` cancelled.
pub fn cancel(state_root: &Path, id: &LoginSessionId) -> std::io::Result<()> {
    let path = cancel_path(state_root, id);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, b"")
}

/// Whether session `id` has been marked cancelled.
#[must_use]
pub fn is_cancelled(state_root: &Path, id: &LoginSessionId) -> bool {
    cancel_path(state_root, id).exists()
}

/// Session `id` as the page sees it: its record, and cancelled once marked so, unless the
/// sign-in had already created its instance.
#[must_use]
pub fn status(state_root: &Path, id: &LoginSessionId) -> Option<LoginStatus> {
    let status = load(state_root, id)?;
    let stoppable = matches!(status.state, LoginState::Waiting | LoginState::SigningIn);
    Some(if stoppable && is_cancelled(state_root, id) {
        LoginStatus {
            state: LoginState::Cancelled,
            message: Some(CANCELLED.to_owned()),
            ..status
        }
    } else {
        status
    })
}

/// Removes session files and marks last written more than a day ago.
pub fn sweep(state_root: &Path) {
    let Ok(entries) = std::fs::read_dir(state_root.join(DIR)) else {
        return;
    };
    for entry in entries.flatten() {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_round_trip_and_ids_name_only_their_file() {
        let root = std::env::temp_dir().join(format!("lg-login-{}", uuid::Uuid::new_v4()));
        let id = LoginSessionId::new();
        assert_eq!(LoginSessionId::parse(id.as_str()), Some(id.clone()));
        for bad in ["../x", "", "ABCDEF0123456789abcdef0123456789", "0123"] {
            assert_eq!(LoginSessionId::parse(bad), None, "{bad}");
        }
        assert_eq!(load(&root, &id), None);
        let agy = ProviderId::try_new("agy-4").unwrap();
        let waiting = LoginStatus::waiting(&agy, ProviderDriverKind::AgyAcp, true);
        save(&root, &id, &waiting).unwrap();
        assert_eq!(load(&root, &id), Some(waiting.clone()));
        let failed = waiting.at(
            LoginState::Failed,
            Some("the sign-in exited with status 1".into()),
        );
        save(&root, &id, &failed).unwrap();
        let loaded = load(&root, &id).unwrap();
        assert!(loaded.state.is_final() && loaded.message == failed.message);
        sweep(&root);
        assert!(
            load(&root, &id).is_some(),
            "a fresh session survives a sweep"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_cancel_stops_a_sign_in_until_its_instance_exists() {
        let root = std::env::temp_dir().join(format!("lg-login-{}", uuid::Uuid::new_v4()));
        let id = LoginSessionId::new();
        let agy = ProviderId::try_new("agy-5").unwrap();
        let waiting = LoginStatus::waiting(&agy, ProviderDriverKind::AgyAcp, true);
        save(&root, &id, &waiting).unwrap();
        assert!(!is_cancelled(&root, &id));
        cancel(&root, &id).unwrap();
        assert!(is_cancelled(&root, &id));
        assert_eq!(status(&root, &id).unwrap().state, LoginState::Cancelled);
        // The sign-in's next update does not undo it...
        save(&root, &id, &waiting.clone().at(LoginState::SigningIn, None)).unwrap();
        assert_eq!(status(&root, &id).unwrap().state, LoginState::Cancelled);
        // ...but once its instance exists, the page sees what became of it.
        save(&root, &id, &waiting.at(LoginState::Testing, None)).unwrap();
        assert_eq!(status(&root, &id).unwrap().state, LoginState::Testing);
        std::fs::remove_dir_all(root).unwrap();
    }
}
