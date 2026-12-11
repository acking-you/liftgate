//! A CLI's own sign-in run headless for the dashboard: the CLI runs on a pseudo-terminal no window
//! shows (`liftgate-headless-pty`), what it asks (an OAuth link, a device code, a prompt) goes to
//! the sign-in session the page follows (`liftgate-login-sessions`), and the person's answers come
//! back in memory, never through a file.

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

/// How long a dashboard sign-in may take in all (`15 minutes`).
pub const DEFAULT_LOGIN_SESSION_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// How often a running sign-in looks for a cancel mark another process wrote.
const CANCEL_POLL: Duration = Duration::from_millis(250);
/// How long the terminal is still read after the CLI exits, for what it printed last.
const EXIT_DRAIN: Duration = Duration::from_millis(500);

/// An answer the page sent for a session's open prompt. Held in memory only.
#[derive(Clone)]
pub struct LoginUserSubmission {
    /// The prompt it answers; an answer to an earlier prompt is dropped.
    pub prompt_seq: Option<u32>,
    pub value: String,
}

impl std::fmt::Debug for LoginUserSubmission {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoginUserSubmission")
            .field("prompt_seq", &self.prompt_seq)
            .finish_non_exhaustive()
    }
}

/// Why an answer was not delivered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum LoginInputError {
    #[error("the sign-in session is not running")]
    SessionInactive,
    #[error("the sign-in session has too many answers waiting")]
    QueueFull,
}

struct ActiveSlot {
    input_tx: mpsc::Sender<LoginUserSubmission>,
    cancel_tx: watch::Sender<bool>,
}

type Slots = Arc<Mutex<HashMap<String, ActiveSlot>>>;

/// The running dashboard sign-ins of this gateway, by session: where the page's answers and
/// cancels reach them.
#[derive(Clone, Default)]
pub struct ActiveLoginController {
    slots: Slots,
    on_session_end: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl std::fmt::Debug for ActiveLoginController {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let running = self
            .slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len();
        f.debug_struct("ActiveLoginController")
            .field("running", &running)
            .finish()
    }
}

/// A running sign-in's place in the [`ActiveLoginController`]; dropping it ends the session there.
pub struct ActiveLoginSessionGuard {
    key: String,
    slots: Slots,
    on_end: Option<Arc<dyn Fn() + Send + Sync>>,
    pub input_rx: mpsc::Receiver<LoginUserSubmission>,
    pub cancel_rx: watch::Receiver<bool>,
}

impl ActiveLoginSessionGuard {
    /// Whether the page cancelled, or another process marked the session cancelled.
    #[must_use]
    pub fn cancelled(&self, state_root: &Path, session: &LoginSessionId) -> bool {
        *self.cancel_rx.borrow() || login::is_cancelled(state_root, session)
    }

    /// Resolves once the session is cancelled. Cancel-safe.
    pub async fn wait_cancelled(&mut self, state_root: &Path, session: &LoginSessionId) {
        let mut poll = tokio::time::interval(CANCEL_POLL);
        poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            if self.cancelled(state_root, session) {
                return;
            }
            tokio::select! {
                biased;
                changed = self.cancel_rx.changed() => {
                    if changed.is_err() {
                        // The controller is gone: only a cancel mark can still say so.
                        poll.tick().await;
                    }
                }
                _ = poll.tick() => {}
            }
        }
    }
}

impl Drop for ActiveLoginSessionGuard {
    fn drop(&mut self) {
        self.slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.key);
        if let Some(on_end) = &self.on_end {
            on_end();
        }
    }
}

impl ActiveLoginController {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Calls `on_end` whenever a running sign-in ends.
    #[must_use]
    pub fn with_on_session_end(mut self, on_end: impl Fn() + Send + Sync + 'static) -> Self {
        self.on_session_end = Some(Arc::new(on_end));
        self
    }

    /// Registers a starting sign-in.
    #[must_use]
    pub fn register(&self, id: &LoginSessionId) -> ActiveLoginSessionGuard {
        let (input_tx, input_rx) = mpsc::channel(16);
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let key = id.as_str().to_owned();
        self.slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                key.clone(),
                ActiveSlot {
                    input_tx,
                    cancel_tx,
                },
            );
        ActiveLoginSessionGuard {
            key,
            slots: Arc::clone(&self.slots),
            on_end: self.on_session_end.clone(),
            input_rx,
            cancel_rx,
        }
    }

    /// Hands the page's answer to a running sign-in.
    pub fn submit_input(
        &self,
        id: &LoginSessionId,
        submission: LoginUserSubmission,
    ) -> Result<(), LoginInputError> {
        let tx = self
            .slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id.as_str())
            .map(|slot| slot.input_tx.clone())
            .ok_or(LoginInputError::SessionInactive)?;
        tx.try_send(submission).map_err(|err| match err {
            mpsc::error::TrySendError::Full(_) => LoginInputError::QueueFull,
            mpsc::error::TrySendError::Closed(_) => LoginInputError::SessionInactive,
        })
    }

    /// Whether sign-in `id` runs in this process: until it has stopped and cleaned up after
    /// itself.
    #[must_use]
    pub fn is_active(&self, id: &LoginSessionId) -> bool {
        self.slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(id.as_str())
    }

    /// Cancels a running sign-in at once.
    pub fn signal_cancel(&self, id: &LoginSessionId) {
        let tx = self
            .slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id.as_str())
            .map(|slot| slot.cancel_tx.clone());
        if let Some(tx) = tx {
            tx.send_replace(true);
        }
    }
}

/// Why a headless sign-in did not finish.
#[derive(Debug, Error)]
pub enum HeadlessLoginError {
    #[error("the sign-in was cancelled")]
    Cancelled,
    #[error("the sign-in timed out after {} seconds", after.as_secs())]
    TimedOut { after: Duration },
    #[error("the CLI's sign-in could not start")]
    Spawn(#[source] HeadlessPtyError),
    #[error("the CLI printed more than {limit} bytes")]
    OutputTooLarge { limit: usize },
    #[error("the CLI's sign-in could not be waited for")]
    Wait(#[source] std::io::Error),
    #[error(
        "the CLI's sign-in exited with status {code}{}",
        diagnostic_suffix(diagnostic)
    )]
    Exited { code: i32, diagnostic: String },
}

fn diagnostic_suffix(diagnostic: &str) -> String {
    if diagnostic.is_empty() {
        String::new()
    } else {
        format!(": {diagnostic}")
    }
}

/// What a headless sign-in answers for the person.
#[derive(Clone, Debug, Default)]
pub struct Presets {
    /// The option of a menu to choose, by a word of its label (Grok's "Cursor" or "Grok").
    pub select: Option<String>,
    /// The key the page sent with the request: the answer to the first secret prompt, held until
    /// the CLI asks it.
    pub secret: Option<String>,
}

impl Presets {
    fn take_answer(&mut self, prompt: &LoginPrompt) -> Option<String> {
        match prompt.kind {
            LoginPromptKind::Secret => self.secret.take(),
            LoginPromptKind::Select => {
                // A menu drawn in parts may not list the option yet: the preset waits for it.
                let word = self.select.as_deref()?.to_ascii_lowercase();
                let id = prompt
                    .options
                    .iter()
                    .find(|o| o.label.to_ascii_lowercase().contains(&word))
                    .map(|o| o.id.clone())?;
                self.select = None;
                Some(id)
            }
            LoginPromptKind::AuthCode | LoginPromptKind::Text | LoginPromptKind::Unknown => None,
        }
    }
}

/// A directory of `BROWSER`, `xdg-open` and `open` stand-ins, first on `PATH`: a CLI that opens
/// a browser prints `[LIFTGATE_AUTH_URL] <url>` instead, for the page to show, and no browser
/// opens on the gateway's host. Removed when dropped.
pub struct BrowserShim {
    dir: PathBuf,
    browser: PathBuf,
}

impl BrowserShim {
    /// Makes the stand-ins under `<state root>/logins/<name>.browser`.
    #[must_use]
    pub fn create(state_root: &Path, name: &str) -> Option<Self> {
        let dir = state_root.join("logins").join(format!("{name}.browser"));
        liftgate_state_file::create_private_dir_all(&dir).ok()?;
        #[cfg(unix)]
        let browser = {
            use std::os::unix::fs::PermissionsExt;
            let script = "#!/bin/sh\nprintf '[LIFTGATE_AUTH_URL] %s\\n' \"$1\"\n";
            for name in ["lg-browser", "xdg-open", "open"] {
                let path = dir.join(name);
                std::fs::write(&path, script).ok()?;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).ok()?;
            }
            dir.join("lg-browser")
        };
        #[cfg(windows)]
        let browser = {
            let path = dir.join("lg-browser.cmd");
            std::fs::write(&path, "@echo [LIFTGATE_AUTH_URL] %~1\r\n").ok()?;
            path
        };
        Some(Self { dir, browser })
    }

    /// Puts the stand-ins first in the environment a CLI is started with.
    pub fn apply(&self, env_set: &mut Vec<(String, String)>) {
        let separator = if cfg!(windows) { ";" } else { ":" };
        let path = env_set
            .iter()
            .rev()
            .find(|(k, _)| k.eq_ignore_ascii_case("PATH"))
            .map(|(_, v)| v.clone())
            .or_else(|| std::env::var("PATH").ok())
            .unwrap_or_default();
        let path = if path.is_empty() {
            self.dir.display().to_string()
        } else {
            format!("{}{separator}{path}", self.dir.display())
        };
        env_set
            .retain(|(k, _)| !k.eq_ignore_ascii_case("PATH") && !k.eq_ignore_ascii_case("BROWSER"));
        env_set.push(("PATH".to_owned(), path));
        env_set.push(("BROWSER".to_owned(), self.browser.display().to_string()));
    }
}

impl Drop for BrowserShim {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn elapsed_ms(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Runs a CLI's sign-in headless: what it shows goes to `status` (saved for the page), the page's
/// answers and `presets` go to its terminal, and the run ends when it exits, is cancelled, or
/// `timeout` passes. Records the attempt's phases and, on failure, its stage and kind.
pub async fn run_headless_cli_login(
    state_root: &Path,
    session: &LoginSessionId,
    status: &mut LoginStatus,
    mut cfg: HeadlessPtyConfig,
    mut presets: Presets,
    guard: &mut ActiveLoginSessionGuard,
    timeout: Duration,
) -> Result<(), HeadlessLoginError> {
    let started = Instant::now();
    let shim = BrowserShim::create(state_root, session.as_str());
    if let Some(shim) = &shim {
        shim.apply(&mut cfg.env_set);
    }
    let mut pty = match HeadlessPtySession::spawn(&cfg) {
        Ok(pty) => pty,
        Err(err) => {
            let kind = match &err {
                HeadlessPtyError::Spawn { source, .. }
                    if source.kind() == std::io::ErrorKind::NotFound =>
                {
                    LoginFailureKind::BinaryNotFound
                }
                _ => LoginFailureKind::SpawnFailed,
            };
            status
                .metrics
                .set_failure(LoginFailureStage::Spawn, kind, err.to_string());
            return Err(HeadlessLoginError::Spawn(err));
        }
    };
    status.metrics.phases.spawn_ms = Some(elapsed_ms(started));
    let _ = login::save(state_root, session, status);

    let mut parser = LoginStreamParser::new();
    let mut challenge_at: Option<Instant> = None;
    let mut prompt_at: Option<Instant> = None;
    let mut answered_at: Option<Instant> = None;
    let deadline = tokio::time::Instant::now() + timeout;
    let mut cancel = guard.cancel_rx.clone();
    let cancelled = async move {
        while !*cancel.borrow() {
            if cancel.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    };
    tokio::pin!(cancelled);
    let mut poll = tokio::time::interval(CANCEL_POLL);
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let timed_out = |status: &mut LoginStatus, challenge_at: Option<Instant>| {
        let stage = if challenge_at.is_some() {
            LoginFailureStage::UserAuth
        } else {
            LoginFailureStage::Challenge
        };
        let err = HeadlessLoginError::TimedOut { after: timeout };
        status
            .metrics
            .set_failure(stage, LoginFailureKind::TimedOut, err.to_string());
        err
    };

    // The terminal, until it closes or a moment after the CLI exits: a process the CLI left
    // behind (or a descriptor another process inherited) can keep it open long after.
    let mut exit = pty.take_exit();
    let mut exited = None;
    let mut drain_until = None;
    loop {
        tokio::select! {
            biased;
            () = &mut cancelled => return Err(HeadlessLoginError::Cancelled),
            _ = poll.tick() => {
                if login::is_cancelled(state_root, session) {
                    return Err(HeadlessLoginError::Cancelled);
                }
            }
            () = tokio::time::sleep_until(drain_until.unwrap_or(deadline)) => {
                if drain_until.is_some() {
                    break;
                }
                return Err(timed_out(status, challenge_at));
            }
            code = exit.code(), if exited.is_none() => {
                exited = Some(code);
                drain_until = Some((tokio::time::Instant::now() + EXIT_DRAIN).min(deadline));
            }
            answer = guard.input_rx.recv() => {
                let (Some(answer), Some(open)) = (answer, status.prompt.clone()) else {
                    continue;
                };
                if answer.prompt_seq.is_some_and(|seq| seq != open.seq)
                    || (answer.value.trim().is_empty() && !open.allow_empty)
                {
                    continue;
                }
                if type_answer(&pty, &open, &answer.value).is_ok() {
                    if matches!(open.kind, LoginPromptKind::Secret | LoginPromptKind::AuthCode) {
                        parser.hide(&answer.value);
                    }
                    if let Some(opened) = prompt_at.take() {
                        let waited = elapsed_ms(opened);
                        let phases = &mut status.metrics.phases;
                        phases.user_interaction_ms =
                            Some(phases.user_interaction_ms.unwrap_or(0).saturating_add(waited));
                    }
                    answered_at = Some(Instant::now());
                    status.metrics.inputs_submitted =
                        status.metrics.inputs_submitted.saturating_add(1);
                    status.prompt = None;
                    parser.answered(&open);
                    let _ = login::save(state_root, session, status);
                }
            }
            event = pty.next_event() => {
                let chunk = match event {
                    None => break,
                    Some(PtyEvent::OutputOverflow { limit }) => {
                        let err = HeadlessLoginError::OutputTooLarge { limit };
                        status.metrics.set_failure(
                            LoginFailureStage::Challenge,
                            LoginFailureKind::CliExitedNonzero,
                            err.to_string(),
                        );
                        return Err(err);
                    }
                    Some(PtyEvent::Output(chunk)) => chunk,
                };
                let found = parser.feed(&chunk);
                let mut changed = false;
                if found.menu_closed
                    && status.prompt.as_ref().is_some_and(|p| p.kind == LoginPromptKind::Select)
                {
                    status.prompt = None;
                    changed = true;
                }
                if let Some(url) = found.auth_url {
                    status.auth_url = Some(url);
                    status.metrics.auth_url_emitted = true;
                    changed = true;
                }
                if let Some(code) = found.device_code {
                    status.device_code = Some(code);
                    status.metrics.device_code_emitted = true;
                    changed = true;
                }
                for notice in found.notices {
                    status.push_notice(&notice.message, notice.link_label, notice.link_url.as_deref());
                    changed = true;
                }
                if let Some(prompt) = found.prompt {
                    // An answer the request already gave goes straight to the terminal.
                    let preset = presets
                        .take_answer(&prompt)
                        .filter(|value| type_answer(&pty, &prompt, value).is_ok());
                    if let Some(value) = &preset {
                        if prompt.kind == LoginPromptKind::Secret {
                            parser.hide(value);
                        }
                        parser.answered(&prompt);
                        if prompt.kind == LoginPromptKind::Secret {
                            status.metrics.inputs_submitted =
                                status.metrics.inputs_submitted.saturating_add(1);
                            answered_at = Some(Instant::now());
                        }
                    } else {
                        status.metrics.prompts_shown = status.metrics.prompts_shown.saturating_add(1);
                        prompt_at = Some(Instant::now());
                        status.prompt = Some(prompt);
                        changed = true;
                    }
                }
                if challenge_at.is_none()
                    && (status.auth_url.is_some() || status.device_code.is_some() || status.prompt.is_some())
                {
                    challenge_at = Some(Instant::now());
                    status.metrics.phases.challenge_ready_ms = Some(elapsed_ms(started));
                    changed = true;
                }
                if changed {
                    let _ = login::save(state_root, session, status);
                }
            }
        }
    }

    // The terminal closed; the CLI may still run (it can detach from its terminal), so cancel and
    // the deadline still apply while it exits.
    let exited = match exited {
        Some(exited) => exited,
        None => loop {
            tokio::select! {
                biased;
                () = &mut cancelled => return Err(HeadlessLoginError::Cancelled),
                _ = poll.tick() => {
                    if login::is_cancelled(state_root, session) {
                        return Err(HeadlessLoginError::Cancelled);
                    }
                }
                () = tokio::time::sleep_until(deadline) => return Err(timed_out(status, challenge_at)),
                exited = exit.code() => break exited,
            }
        },
    };
    let code = match exited {
        Ok(code) => code,
        Err(source) => {
            let err = HeadlessLoginError::Wait(source);
            status.metrics.set_failure(
                LoginFailureStage::TokenExchange,
                LoginFailureKind::InternalError,
                err.to_string(),
            );
            return Err(err);
        }
    };
    status.metrics.cli_exit_code = Some(code);
    status.prompt = None;
    match (answered_at, challenge_at) {
        (Some(answered), _) => status.metrics.phases.token_exchange_ms = Some(elapsed_ms(answered)),
        // A loopback OAuth or device code: the person's part and the exchange are one span.
        (None, Some(challenge)) => {
            status.metrics.phases.user_interaction_ms = Some(elapsed_ms(challenge));
        }
        (None, None) => {}
    }
    if code == 0 {
        return Ok(());
    }
    let diagnostic = parser.tail_diagnostic();
    let (stage, kind) =
        classify_cli_failure_text(&diagnostic, challenge_at.is_some(), answered_at.is_some());
    let err = HeadlessLoginError::Exited { code, diagnostic };
    status.metrics.set_failure(stage, kind, err.to_string());
    Err(err)
}

/// Types `value` as the answer to `prompt`: a numbered or arrow-key menu choice (`tui:<n>`
/// moves down `n` rows), or a line.
fn type_answer(
    pty: &HeadlessPtySession,
    prompt: &LoginPrompt,
    value: &str,
) -> Result<(), HeadlessPtyError> {
    if prompt.kind == LoginPromptKind::Select
        && let Some(rows) = value
            .trim()
            .strip_prefix("tui:")
            .and_then(|n| n.parse::<usize>().ok())
    {
        let mut keys = b"\x1b[B".repeat(rows.min(32));
        keys.push(b'\r');
        return pty.write_bytes(&keys);
    }
    let line: String = value
        .chars()
        .filter(|c| !matches!(c, '\r' | '\n'))
        .collect();
    pty.send_line(line.trim())
}

/// Asks the page for a key (shown as a secret prompt) and answers with it, in memory only.
pub async fn ask_secret(
    state_root: &Path,
    session: &LoginSessionId,
    status: &mut LoginStatus,
    message: String,
    placeholder: Option<String>,
    guard: &mut ActiveLoginSessionGuard,
    timeout: Duration,
) -> Result<String, HeadlessLoginError> {
    let asked = Instant::now();
    status.prompt = Some(LoginPrompt {
        seq: 1,
        kind: LoginPromptKind::Secret,
        message,
        placeholder,
        allow_empty: false,
        options: Vec::new(),
    });
    status.metrics.prompts_shown = status.metrics.prompts_shown.saturating_add(1);
    status.metrics.phases.challenge_ready_ms = Some(0);
    let _ = login::save(state_root, session, status);

    let deadline = tokio::time::Instant::now() + timeout;
    let mut poll = tokio::time::interval(CANCEL_POLL);
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        if guard.cancelled(state_root, session) {
            return Err(HeadlessLoginError::Cancelled);
        }
        tokio::select! {
            biased;
            _ = guard.cancel_rx.changed() => {}
            _ = poll.tick() => {}
            () = tokio::time::sleep_until(deadline) => {
                let err = HeadlessLoginError::TimedOut { after: timeout };
                status.metrics.set_failure(
                    LoginFailureStage::UserAuth,
                    LoginFailureKind::TimedOut,
                    err.to_string(),
                );
                return Err(err);
            }
            answer = guard.input_rx.recv() => {
                let Some(answer) = answer else {
                    return Err(HeadlessLoginError::Cancelled);
                };
                let key = answer.value.trim();
                if answer.prompt_seq.is_some_and(|seq| seq != 1) || key.is_empty() {
                    continue;
                }
                status.prompt = None;
                status.metrics.inputs_submitted = status.metrics.inputs_submitted.saturating_add(1);
                status.metrics.phases.user_interaction_ms = Some(elapsed_ms(asked));
                let _ = login::save(state_root, session, status);
                return Ok(key.to_owned());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use liftgate_login_sessions::LoginState;
    use liftgate_types::provider::{ProviderDriverKind, ProviderId};

    use super::*;

    /// A stand-in CLI: records its arguments, asks for a key, records what it read, then rejects
    /// it, printing it back.
    fn fake_cli(dir: &Path) -> HeadlessPtyConfig {
        #[cfg(unix)]
        let (program, args) = {
            use std::os::unix::fs::PermissionsExt;
            let script = dir.join("fake-cli");
            std::fs::write(
                &script,
                "#!/bin/sh\nprintf '%s\\n' \"$*\" > \"$LG_ARGV\"\nprintf 'Enter API key: '\nIFS= read -r key\nprintf '%s' \"$key\" > \"$LG_OUT\"\nprintf 'rejected: %s\\n' \"$key\"\nexit 1\n",
            )
            .unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
            (
                script,
                vec![
                    "auth".to_owned(),
                    "login".to_owned(),
                    "--api-key".to_owned(),
                ],
            )
        };
        #[cfg(windows)]
        let (program, args) = {
            let script = dir.join("fake-cli.cmd");
            std::fs::write(
                &script,
                "@echo off\r\nsetlocal EnableDelayedExpansion\r\n>\"%LG_ARGV%\" echo %*\r\n<nul set /p \"=Enter API key: \"\r\nset /p KEY=\r\n>\"%LG_OUT%\" <nul set /p \"=!KEY!\"\r\necho rejected: !KEY!\r\nexit /b 1\r\n",
            )
            .unwrap();
            (
                script,
                vec![
                    "auth".to_owned(),
                    "login".to_owned(),
                    "--api-key".to_owned(),
                ],
            )
        };
        let mut cfg = HeadlessPtyConfig::new(program, args, dir.to_path_buf());
        cfg.env_set = vec![
            (
                "LG_ARGV".to_owned(),
                dir.join("argv.txt").display().to_string(),
            ),
            (
                "LG_OUT".to_owned(),
                dir.join("received.txt").display().to_string(),
            ),
        ];
        cfg
    }

    fn files_under(dir: &Path) -> Vec<PathBuf> {
        let mut files = Vec::new();
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                files.extend(files_under(&path));
            } else {
                files.push(path);
            }
        }
        files
    }

    /// The key the page sent reaches the CLI on its terminal once the CLI asks for it, and is
    /// never on its command line, in the failure the CLI's echo would carry, in the session's
    /// file or in the sign-in metrics.
    #[tokio::test]
    async fn a_dashboard_key_reaches_the_cli_terminal_and_nothing_else() {
        const KEY: &str = "pi-test-key-42";
        let root =
            std::env::temp_dir().join(format!("lg-runner-{}", LoginSessionId::new().as_str()));
        let cli_dir = root.join("cli");
        std::fs::create_dir_all(&cli_dir).unwrap();
        let session = LoginSessionId::new();
        let provider = ProviderId::try_new("pi-key").unwrap();
        let mut status = LoginStatus::waiting(&provider, ProviderDriverKind::PiRpc, true)
            .at(LoginState::SigningIn, None);
        login::save(&root, &session, &status).unwrap();
        let controller = ActiveLoginController::new();
        let mut guard = controller.register(&session);
        let presets = Presets {
            select: None,
            secret: Some(KEY.to_owned()),
        };

        let ran = run_headless_cli_login(
            &root,
            &session,
            &mut status,
            fake_cli(&cli_dir),
            presets,
            &mut guard,
            Duration::from_secs(60),
        )
        .await;
        let Err(HeadlessLoginError::Exited {
            code: 1,
            diagnostic,
        }) = ran
        else {
            panic!("the stand-in CLI rejects every key: {ran:?}");
        };
        assert!(!diagnostic.contains(KEY), "{diagnostic}");
        let failed = status.at(LoginState::Failed, Some(diagnostic));
        login::save(&root, &session, &failed).unwrap();

        let read = |path: &Path| std::fs::read_to_string(path).unwrap_or_default();
        assert_eq!(read(&cli_dir.join("received.txt")).trim(), KEY);
        let argv = read(&cli_dir.join("argv.txt"));
        assert!(argv.contains("--api-key") && !argv.contains(KEY), "{argv}");
        let logins = files_under(&root.join("logins"));
        assert!(
            logins.iter().any(|f| f.ends_with("metrics.json")),
            "{logins:?}"
        );
        for file in logins {
            assert!(!read(&file).contains(KEY), "{}", file.display());
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
