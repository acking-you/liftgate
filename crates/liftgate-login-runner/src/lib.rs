//! Headless interactive Web UI login runner and in-memory input/cancellation coordinator.
//!
//! Supervises CLI login helpers inside an invisible OS pseudo-terminal (`liftgate-headless-pty`),
//! streams OAuth URLs, device codes, and interactive prompts into `liftgate-login-sessions`,
//! delivers write-only user answers in memory, and records phase-level `LoginAttemptMetrics`.

pub mod parser;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use liftgate_headless_pty::{HeadlessPtyConfig, HeadlessPtyError, HeadlessPtySession, PtyEvent};
use liftgate_login_sessions::{
    self as login, LoginFailureKind, LoginFailureStage, LoginPrompt, LoginPromptKind,
    LoginSessionId, LoginStatus, classify_cli_failure_text,
};
use thiserror::Error;
use tokio::sync::{mpsc, watch};

use parser::LoginStreamParser;

/// Default overall wall-clock budget for an interactive login session (`15 minutes`).
pub const DEFAULT_LOGIN_SESSION_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// Write-only answer submitted by the Web UI for an active [`LoginPrompt`].
#[derive(Clone, Debug)]
pub struct LoginUserSubmission {
    pub prompt_seq: Option<u32>,
    pub value: String,
}

/// Errors returned when submitting interactive input to a sign-in session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum LoginInputError {
    #[error("sign-in session is not active or has already finished")]
    SessionInactive,
    #[error("sign-in session input queue is full")]
    QueueFull,
}

struct ActiveSlot {
    input_tx: mpsc::Sender<LoginUserSubmission>,
    cancel_tx: watch::Sender<bool>,
}

/// Process-wide in-memory registry connecting `POST/DELETE /api/telemetry/providers/login/{session}*`
/// to live headless sign-in tasks without ever writing user inputs to disk.
#[derive(Clone, Default)]
pub struct ActiveLoginController {
    slots: Arc<Mutex<HashMap<String, ActiveSlot>>>,
    on_session_end: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl std::fmt::Debug for ActiveLoginController {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let count = match self.slots.lock() {
            Ok(g) => g.len(),
            Err(p) => p.into_inner().len(),
        };
        f.debug_struct("ActiveLoginController")
            .field("active_sessions", &count)
            .finish()
    }
}

/// RAII handle owned by a running login task; dropping it removes the session from [`ActiveLoginController`].
pub struct ActiveLoginSessionGuard {
    key: String,
    slots: Arc<Mutex<HashMap<String, ActiveSlot>>>,
    on_end: Option<Arc<dyn Fn() + Send + Sync>>,
    pub input_rx: mpsc::Receiver<LoginUserSubmission>,
    pub cancel_rx: watch::Receiver<bool>,
}

impl Drop for ActiveLoginSessionGuard {
    fn drop(&mut self) {
        {
            let mut guard = match self.slots.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            guard.remove(&self.key);
        }
        if let Some(ref cb) = self.on_end {
            cb();
        }
    }
}

impl ActiveLoginController {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn with_on_session_end(mut self, cb: impl Fn() + Send + Sync + 'static) -> Self {
        self.on_session_end = Some(Arc::new(cb));
        self
    }

    /// Registers a live sign-in session and returns its input/cancellation receivers.
    #[must_use]
    pub fn register(&self, id: &LoginSessionId) -> ActiveLoginSessionGuard {
        let (input_tx, input_rx) = mpsc::channel(16);
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let key = id.as_str().to_owned();
        {
            let mut guard = match self.slots.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            guard.insert(
                key.clone(),
                ActiveSlot {
                    input_tx,
                    cancel_tx,
                },
            );
        }
        ActiveLoginSessionGuard {
            key,
            slots: Arc::clone(&self.slots),
            on_end: self.on_session_end.clone(),
            input_rx,
            cancel_rx,
        }
    }

    /// Delivers a write-only user response to an active sign-in session.
    pub fn submit_input(
        &self,
        id: &LoginSessionId,
        submission: LoginUserSubmission,
    ) -> Result<(), LoginInputError> {
        let tx = {
            let guard = match self.slots.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            guard
                .get(id.as_str())
                .map(|s| s.input_tx.clone())
                .ok_or(LoginInputError::SessionInactive)?
        };
        tx.try_send(submission).map_err(|err| match err {
            mpsc::error::TrySendError::Full(_) => LoginInputError::QueueFull,
            mpsc::error::TrySendError::Closed(_) => LoginInputError::SessionInactive,
        })
    }

    /// Signals immediate cancellation to an active sign-in session, if still running.
    pub fn signal_cancel(&self, id: &LoginSessionId) {
        let tx_opt = {
            let guard = match self.slots.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            guard.get(id.as_str()).map(|s| s.cancel_tx.clone())
        };
        if let Some(tx) = tx_opt {
            let _ = tx.send_replace(true);
        }
    }
}

/// Terminal outcome of a headless CLI sign-in child execution.
#[derive(Debug)]
pub enum HeadlessCliOutcome {
    /// Child exited with status `0`.
    Succeeded,
    /// Child exited with non-zero status or output overflow.
    Failed {
        stage: LoginFailureStage,
        kind: LoginFailureKind,
        message: String,
    },
    /// Session was cancelled by the user before completion.
    Cancelled,
}

/// Temporary directory containing no-op `BROWSER` / `xdg-open` / `open` helpers so headless CLI
/// logins print `[LIFTGATE_AUTH_URL] <url>` into the PTY instead of popping a desktop browser on
/// the server host.
struct BrowserInterceptorDir {
    dir: PathBuf,
    browser_bin: PathBuf,
}

impl BrowserInterceptorDir {
    fn create() -> Option<Self> {
        let dir = std::env::temp_dir().join(format!("lg-login-browser-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).ok()?;

        #[cfg(unix)]
        let browser_bin = {
            use std::os::unix::fs::PermissionsExt;
            let script = "#!/bin/sh\nprintf '[LIFTGATE_AUTH_URL] %s\\n' \"$1\"\n";
            let primary = dir.join("lg-browser");
            for name in ["lg-browser", "xdg-open", "open"] {
                let p = dir.join(name);
                std::fs::write(&p, script).ok()?;
                std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o700)).ok()?;
            }
            primary
        };

        #[cfg(windows)]
        let browser_bin = {
            let primary = dir.join("lg-browser.cmd");
            std::fs::write(&primary, "@echo [LIFTGATE_AUTH_URL] %~1\r\n").ok()?;
            let _ = std::fs::write(
                dir.join("rundll32.cmd"),
                "@echo [LIFTGATE_AUTH_URL] %~2\r\n",
            );
            primary
        };

        Some(Self { dir, browser_bin })
    }

    fn inject_into(&self, cfg: &mut HeadlessPtyConfig) {
        let sep = if cfg!(windows) { ";" } else { ":" };
        let base_path = cfg
            .env_set
            .iter()
            .rev()
            .find(|(k, _)| k.eq_ignore_ascii_case("PATH"))
            .map(|(_, v)| v.clone())
            .or_else(|| std::env::var("PATH").ok())
            .unwrap_or_default();
        let merged_path = if base_path.is_empty() {
            self.dir.display().to_string()
        } else {
            format!("{}{sep}{base_path}", self.dir.display())
        };
        cfg.env_set
            .retain(|(k, _)| !k.eq_ignore_ascii_case("PATH") && !k.eq_ignore_ascii_case("BROWSER"));
        cfg.env_set.push(("PATH".to_owned(), merged_path));
        cfg.env_set
            .push(("BROWSER".to_owned(), self.browser_bin.display().to_string()));
    }
}

impl Drop for BrowserInterceptorDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Runs a headless CLI login command inside an invisible PTY, streaming OAuth URLs, device codes,
/// notices, and prompts into `status` on disk while accepting Web UI inputs from `guard`.
pub async fn run_headless_cli_login(
    state_root: &Path,
    session_id: &LoginSessionId,
    status: &mut LoginStatus,
    mut pty_cfg: HeadlessPtyConfig,
    auto_tui_label_match: Option<&str>,
    guard: &mut ActiveLoginSessionGuard,
    timeout: Duration,
) -> HeadlessCliOutcome {
    let started = Instant::now();
    let interceptor = BrowserInterceptorDir::create();
    if let Some(ref shim) = interceptor {
        shim.inject_into(&mut pty_cfg);
    }

    let spawn_started = Instant::now();
    let mut pty = match HeadlessPtySession::spawn(&pty_cfg) {
        Ok(session) => session,
        Err(HeadlessPtyError::Spawn { program, source }) => {
            let kind = if source.kind() == std::io::ErrorKind::NotFound {
                LoginFailureKind::BinaryNotFound
            } else {
                LoginFailureKind::SpawnFailed
            };
            let msg = format!("failed to start `{program}`: {source}");
            status
                .metrics
                .set_failure(LoginFailureStage::Spawn, kind, &msg);
            return HeadlessCliOutcome::Failed {
                stage: LoginFailureStage::Spawn,
                kind,
                message: msg,
            };
        }
        Err(err) => {
            let msg = err.to_string();
            status.metrics.set_failure(
                LoginFailureStage::Spawn,
                LoginFailureKind::SpawnFailed,
                &msg,
            );
            return HeadlessCliOutcome::Failed {
                stage: LoginFailureStage::Spawn,
                kind: LoginFailureKind::SpawnFailed,
                message: msg,
            };
        }
    };
    status.metrics.phases.spawn_ms =
        Some(u64::try_from(spawn_started.elapsed().as_millis()).unwrap_or(u64::MAX));
    let _ = login::save(state_root, session_id, status);

    let mut parser = LoginStreamParser::new();
    let mut challenge_seen_at: Option<Instant> = None;
    let mut prompt_opened_at: Option<Instant> = None;
    let mut last_input_at: Option<Instant> = None;
    let mut overflow_limit: Option<usize> = None;
    let mut auto_tui_consumed = false;

    let deadline = tokio::time::Instant::now() + timeout;
    let timer = tokio::time::sleep_until(deadline);
    tokio::pin!(timer);

    let mut poll_cancel = tokio::time::interval(Duration::from_millis(250));
    poll_cancel.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        if *guard.cancel_rx.borrow() || login::is_cancelled(state_root, session_id) {
            pty.terminate();
            return HeadlessCliOutcome::Cancelled;
        }

        tokio::select! {
            biased;
            Ok(()) = guard.cancel_rx.changed() => {
                if *guard.cancel_rx.borrow() {
                    pty.terminate();
                    return HeadlessCliOutcome::Cancelled;
                }
            }
            _ = poll_cancel.tick() => {
                if login::is_cancelled(state_root, session_id) {
                    pty.terminate();
                    return HeadlessCliOutcome::Cancelled;
                }
            }
            () = &mut timer => {
                pty.terminate();
                let had_challenge = challenge_seen_at.is_some();
                let stage = if had_challenge {
                    LoginFailureStage::UserAuth
                } else {
                    LoginFailureStage::Challenge
                };
                let msg = format!("sign-in timed out after {} seconds", timeout.as_secs());
                status.metrics.set_failure(stage, LoginFailureKind::TimedOut, &msg);
                return HeadlessCliOutcome::Failed {
                    stage,
                    kind: LoginFailureKind::TimedOut,
                    message: msg,
                };
            }
            maybe_sub = guard.input_rx.recv() => {
                if let Some(sub) = maybe_sub
                    && let Some(active) = status.prompt.clone()
                {
                    if let Some(seq) = sub.prompt_seq
                        && seq != active.seq
                    {
                        continue;
                    }
                    let trimmed = sub.value.trim();
                    if trimmed.is_empty() && !active.allow_empty {
                        continue;
                    }
                    let write_res = dispatch_prompt_answer(&pty, &active, &sub.value);
                    if write_res.is_ok() {
                        if let Some(opened) = prompt_opened_at.take() {
                            let add_ms = u64::try_from(opened.elapsed().as_millis()).unwrap_or(0);
                            status.metrics.phases.user_interaction_ms = Some(
                                status
                                    .metrics
                                    .phases
                                    .user_interaction_ms
                                    .unwrap_or(0)
                                    .saturating_add(add_ms),
                            );
                        }
                        last_input_at = Some(Instant::now());
                        status.metrics.inputs_submitted =
                            status.metrics.inputs_submitted.saturating_add(1);
                        status.prompt = None;
                        status.updated_at_unix_ms = login::status(state_root, session_id)
                            .map_or(status.updated_at_unix_ms, |s| s.updated_at_unix_ms.max(status.updated_at_unix_ms));
                        parser.reset_active_prompt();
                        let _ = login::save(state_root, session_id, status);
                    }
                }
            }
            maybe_ev = pty.next_event() => {
                let Some(ev) = maybe_ev else {
                    break;
                };
                match ev {
                    PtyEvent::OutputOverflow { limit } => {
                        overflow_limit = Some(limit);
                        break;
                    }
                    PtyEvent::Output(chunk) => {
                        let diff = parser.feed(&chunk);
                        let mut changed = false;

                        if let Some(url) = diff.auth_url {
                            status.auth_url = Some(url);
                            status.metrics.auth_url_emitted = true;
                            changed = true;
                        }
                        if let Some(code) = diff.device_code {
                            status.device_code = Some(code);
                            status.metrics.device_code_emitted = true;
                            changed = true;
                        }
                        for notice in diff.notices {
                            status.push_notice(
                                &notice.message,
                                notice.link_label,
                                notice.link_url.as_deref(),
                            );
                            changed = true;
                        }
                        if let Some(prompt) = diff.prompt {
                            // Auto-select pre-chosen TUI option (e.g. Grok vs Cursor) without making the user click twice.
                            if !auto_tui_consumed
                                && prompt.kind == LoginPromptKind::Select
                                && let Some(target_kw) = auto_tui_label_match
                                && let Some(opt) = prompt.options.iter().find(|o| {
                                    o.label
                                        .to_ascii_lowercase()
                                        .contains(&target_kw.to_ascii_lowercase())
                                })
                            {
                                auto_tui_consumed = true;
                                if dispatch_prompt_answer(&pty, &prompt, &opt.id).is_ok() {
                                    parser.reset_active_prompt();
                                }
                            } else {
                                status.metrics.prompts_shown =
                                    status.metrics.prompts_shown.saturating_add(1);
                                prompt_opened_at = Some(Instant::now());
                                status.prompt = Some(prompt);
                                changed = true;
                            }
                        }

                        if challenge_seen_at.is_none()
                            && (status.auth_url.is_some()
                                || status.device_code.is_some()
                                || status.prompt.is_some())
                        {
                            challenge_seen_at = Some(Instant::now());
                            status.metrics.phases.challenge_ready_ms = Some(
                                u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                            );
                            changed = true;
                        }

                        if changed {
                            let _ = login::save(state_root, session_id, status);
                        }
                    }
                }
            }
        }
    }

    if *guard.cancel_rx.borrow() || login::is_cancelled(state_root, session_id) {
        pty.terminate();
        return HeadlessCliOutcome::Cancelled;
    }

    if let Some(limit) = overflow_limit {
        let msg = format!("CLI login output exceeded {limit} bytes");
        status.metrics.set_failure(
            LoginFailureStage::Challenge,
            LoginFailureKind::CliExitedNonzero,
            &msg,
        );
        return HeadlessCliOutcome::Failed {
            stage: LoginFailureStage::Challenge,
            kind: LoginFailureKind::CliExitedNonzero,
            message: msg,
        };
    }

    let exit_code = match pty.wait().await {
        Ok(code) => code,
        Err(err) => {
            let msg = format!("failed waiting for CLI sign-in process: {err}");
            status.metrics.set_failure(
                LoginFailureStage::TokenExchange,
                LoginFailureKind::InternalError,
                &msg,
            );
            return HeadlessCliOutcome::Failed {
                stage: LoginFailureStage::TokenExchange,
                kind: LoginFailureKind::InternalError,
                message: msg,
            };
        }
    };
    status.metrics.cli_exit_code = Some(exit_code);
    status.prompt = None;

    if let Some(input_at) = last_input_at {
        status.metrics.phases.token_exchange_ms =
            Some(u64::try_from(input_at.elapsed().as_millis()).unwrap_or(u64::MAX));
    } else if let Some(chal_at) = challenge_seen_at {
        // Loopback OAuth or device-code flows without manual text submission: interaction + exchange elapsed together.
        let elapsed = u64::try_from(chal_at.elapsed().as_millis()).unwrap_or(u64::MAX);
        status.metrics.phases.user_interaction_ms = Some(elapsed);
    }

    if exit_code == 0 {
        return HeadlessCliOutcome::Succeeded;
    }

    let tail = parser.tail_diagnostic();
    let (stage, kind) =
        classify_cli_failure_text(&tail, challenge_seen_at.is_some(), last_input_at.is_some());
    let message = if tail.is_empty() {
        format!("sign-in exited with status {exit_code}")
    } else {
        format!("sign-in exited with status {exit_code}: {tail}")
    };
    status.metrics.set_failure(stage, kind, &message);
    HeadlessCliOutcome::Failed {
        stage,
        kind,
        message,
    }
}

fn dispatch_prompt_answer(
    pty: &HeadlessPtySession,
    prompt: &LoginPrompt,
    raw_value: &str,
) -> Result<(), HeadlessPtyError> {
    if prompt.kind == LoginPromptKind::Select
        && let Some(idx_str) = raw_value.trim().strip_prefix("tui:")
        && let Ok(idx) = idx_str.parse::<usize>()
    {
        let mut seq = Vec::with_capacity(idx * 3 + 1);
        for _ in 0..idx.min(16) {
            seq.extend_from_slice(b"\x1b[B");
        }
        seq.push(b'\r');
        return pty.write_bytes(&seq);
    }
    let clean: String = raw_value
        .chars()
        .filter(|c| *c != '\r' && *c != '\n')
        .collect();
    pty.send_line(clean.trim())
}

/// Prompts the Web UI for a write-only API key (when not supplied in the initial login request)
/// and returns it purely in memory.
pub async fn await_web_secret_input(
    state_root: &Path,
    session_id: &LoginSessionId,
    status: &mut LoginStatus,
    prompt_message: String,
    placeholder: Option<String>,
    guard: &mut ActiveLoginSessionGuard,
    timeout: Duration,
) -> Result<String, HeadlessCliOutcome> {
    let started = Instant::now();
    status.prompt = Some(LoginPrompt {
        seq: 1,
        kind: LoginPromptKind::Secret,
        message: prompt_message,
        placeholder,
        allow_empty: false,
        options: Vec::new(),
    });
    status.metrics.prompts_shown = status.metrics.prompts_shown.saturating_add(1);
    status.metrics.phases.challenge_ready_ms = Some(0);
    let _ = login::save(state_root, session_id, status);

    let deadline = tokio::time::Instant::now() + timeout;
    let timer = tokio::time::sleep_until(deadline);
    tokio::pin!(timer);
    let mut poll_cancel = tokio::time::interval(Duration::from_millis(250));
    poll_cancel.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        if *guard.cancel_rx.borrow() || login::is_cancelled(state_root, session_id) {
            return Err(HeadlessCliOutcome::Cancelled);
        }
        tokio::select! {
            biased;
            Ok(()) = guard.cancel_rx.changed() => {
                if *guard.cancel_rx.borrow() {
                    return Err(HeadlessCliOutcome::Cancelled);
                }
            }
            _ = poll_cancel.tick() => {
                if login::is_cancelled(state_root, session_id) {
                    return Err(HeadlessCliOutcome::Cancelled);
                }
            }
            () = &mut timer => {
                let msg = "API key input timed out".to_owned();
                status.metrics.set_failure(
                    LoginFailureStage::UserAuth,
                    LoginFailureKind::TimedOut,
                    &msg,
                );
                return Err(HeadlessCliOutcome::Failed {
                    stage: LoginFailureStage::UserAuth,
                    kind: LoginFailureKind::TimedOut,
                    message: msg,
                });
            }
            maybe_sub = guard.input_rx.recv() => {
                let Some(sub) = maybe_sub else {
                    return Err(HeadlessCliOutcome::Cancelled);
                };
                if let Some(seq) = sub.prompt_seq
                    && seq != 1
                {
                    continue;
                }
                let trimmed = sub.value.trim();
                if trimmed.is_empty() {
                    continue;
                }
                status.prompt = None;
                status.metrics.inputs_submitted = status.metrics.inputs_submitted.saturating_add(1);
                status.metrics.phases.user_interaction_ms =
                    Some(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX));
                let _ = login::save(state_root, session_id, status);
                return Ok(trimmed.to_owned());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn active_login_controller_delivers_input_cancels_and_cleans_up_on_drop() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let ended = Arc::new(AtomicUsize::new(0));
        let ended_cb = Arc::clone(&ended);
        let controller = ActiveLoginController::new().with_on_session_end(move || {
            ended_cb.fetch_add(1, Ordering::SeqCst);
        });
        let sid = LoginSessionId::new();
        assert_eq!(
            controller.submit_input(
                &sid,
                LoginUserSubmission {
                    prompt_seq: None,
                    value: "noop".to_owned(),
                },
            ),
            Err(LoginInputError::SessionInactive)
        );

        let mut guard = controller.register(&sid);
        controller
            .submit_input(
                &sid,
                LoginUserSubmission {
                    prompt_seq: Some(1),
                    value: "code_abc".to_owned(),
                },
            )
            .unwrap();
        let got = guard.input_rx.recv().await.unwrap();
        assert_eq!(got.prompt_seq, Some(1));
        assert_eq!(got.value, "code_abc");

        controller.signal_cancel(&sid);
        guard.cancel_rx.changed().await.unwrap();
        assert!(*guard.cancel_rx.borrow());

        drop(guard);
        assert_eq!(ended.load(Ordering::SeqCst), 1);
        assert_eq!(
            controller.submit_input(
                &sid,
                LoginUserSubmission {
                    prompt_seq: None,
                    value: "noop".to_owned(),
                },
            ),
            Err(LoginInputError::SessionInactive)
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn headless_cli_driver_streams_url_accepts_web_input_and_records_metrics() {
        use liftgate_login_sessions::LoginState;
        use liftgate_types::provider::{ProviderDriverKind, ProviderId};
        let root = std::env::temp_dir().join(format!("lg-runner-test-{}", uuid::Uuid::new_v4()));
        let sid = LoginSessionId::new();
        let pid = ProviderId::try_new("pi-2").unwrap();
        let mut status = LoginStatus::waiting(&pid, ProviderDriverKind::PiRpc, true)
            .at(LoginState::SigningIn, None);
        login::save(&root, &sid, &status).unwrap();

        let controller = ActiveLoginController::new();
        let mut guard = controller.register(&sid);

        let script = r#"
printf 'Open this URL to sign in:\n  https://accounts.google.com/o/oauth2/v2/auth?client_id=123&state=ok\n'
printf 'Paste the authorization code (or full callback URL) and press Enter: '
IFS= read -r code
[ "$code" = "auth_code_ok" ] && exit 0
echo "Google did not grant access to the Google AI Ultra plan." >&2
exit 2
"#;
        let cfg = HeadlessPtyConfig::new(
            PathBuf::from("/bin/sh"),
            vec!["-c".to_owned(), script.to_owned()],
            std::env::temp_dir(),
        );

        let poll_root = root.clone();
        let poll_sid = sid.clone();
        let submit_ctrl = controller.clone();
        let feeder = tokio::spawn(async move {
            for _ in 0..80 {
                if let Some(st) = login::status(&poll_root, &poll_sid)
                    && st.auth_url.is_some()
                    && let Some(prompt) = st.prompt
                {
                    submit_ctrl
                        .submit_input(
                            &poll_sid,
                            LoginUserSubmission {
                                prompt_seq: Some(prompt.seq),
                                value: "auth_code_ok".to_owned(),
                            },
                        )
                        .unwrap();
                    return;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            panic!("prompt never appeared on disk");
        });

        let outcome = run_headless_cli_login(
            &root,
            &sid,
            &mut status,
            cfg,
            None,
            &mut guard,
            Duration::from_secs(10),
        )
        .await;
        feeder.await.unwrap();
        assert!(
            matches!(outcome, HeadlessCliOutcome::Succeeded),
            "{outcome:?}"
        );
        assert!(status.metrics.auth_url_emitted);
        assert_eq!(status.metrics.prompts_shown, 1);
        assert_eq!(status.metrics.inputs_submitted, 1);
        assert_eq!(status.metrics.cli_exit_code, Some(0));
        assert!(status.metrics.phases.spawn_ms.is_some());
        assert!(status.metrics.phases.challenge_ready_ms.is_some());
        std::fs::remove_dir_all(root).unwrap();
    }
}
