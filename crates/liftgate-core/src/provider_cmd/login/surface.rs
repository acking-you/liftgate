//! Where the person takes part in a sign-in: the terminal `lg provider login` runs in, or the
//! dashboard page, which shows what the CLI asks and sends the answers back.

use liftgate_headless_pty::HeadlessPtyConfig;
use liftgate_login_runner::{
    ActiveLoginSessionGuard, DEFAULT_LOGIN_SESSION_TIMEOUT, HeadlessLoginError, Presets,
    ask_secret, run_headless_cli_login,
};
use tokio::task::JoinSet;

use super::cli::CliLogin;
use super::*;

pub(crate) enum Surface<'a> {
    /// The terminal `lg provider login` runs in: the CLI's sign-in runs in it, and a key comes
    /// from the hidden prompt or standard input.
    Terminal {
        secret: Option<SecretInput>,
        on_browser_login: Option<&'a BrowserLoginHook<'a>>,
    },
    /// The dashboard page: the CLI runs headless, its prompts and links go to the page, and a
    /// key comes with the request or from a prompt on the page.
    Dashboard {
        guard: ActiveLoginSessionGuard,
        key: Option<String>,
    },
}

impl Surface<'_> {
    pub(super) const fn is_terminal(&self) -> bool {
        matches!(self, Self::Terminal { .. })
    }

    /// Whether a key came with the request (piped to `lg provider login`, or sent by the page).
    pub(super) fn key_given(&self) -> bool {
        match self {
            Self::Terminal { secret, .. } => matches!(secret, Some(SecretInput::Provided(_))),
            Self::Dashboard { key, .. } => key.is_some(),
        }
    }

    /// Runs the CLI's own sign-in to its exit: in the terminal, or headless with its prompts on
    /// the page. A non-zero exit, a cancel or a timeout is an error.
    pub(super) async fn run_cli(
        &mut self,
        session: &Session,
        id: &str,
        login: CliLogin,
    ) -> Result<(), CliError> {
        match self {
            Self::Terminal { .. } => run_in_terminal(session, id, login).await,
            Self::Dashboard { guard, key } => {
                let (session_id, mut status) = session.record_of()?;
                let presets = Presets {
                    select: login.select,
                    secret: if login.takes_key { key.take() } else { None },
                };
                let mut cfg = HeadlessPtyConfig::new(
                    login.program,
                    login.args,
                    login.cwd.unwrap_or_else(crate::agy_manager::session_cwd),
                );
                cfg.inherit_env = login.inherit_env;
                cfg.env_set = login.env_set;
                cfg.env_remove = login.env_remove;
                let ran = run_headless_cli_login(
                    &session.root,
                    &session_id,
                    &mut status,
                    cfg,
                    presets,
                    guard,
                    DEFAULT_LOGIN_SESSION_TIMEOUT,
                )
                .await;
                session.put(status);
                ran.map_err(|source| match source {
                    HeadlessLoginError::Cancelled => CliError::LoginCancelled { id: id.to_owned() },
                    source => CliError::HeadlessLogin {
                        id: id.to_owned(),
                        source,
                    },
                })
            }
        }
    }

    /// Shows the person the page a browser sign-in waits on.
    pub(super) fn show_browser_login(&mut self, session: &Session, id: &str, url: &str) {
        self.show_browser_login_with_policy(session, id, url, true, 0);
    }

    /// Shows the person the page a browser sign-in waits on, optionally suppressing a local
    /// browser launch (`--no-browser`) and recording how long challenge setup took.
    pub(super) fn show_browser_login_with_policy(
        &mut self,
        session: &Session,
        id: &str,
        url: &str,
        allow_open_browser: bool,
        challenge_ms: u64,
    ) {
        match self {
            Self::Terminal {
                on_browser_login, ..
            } => {
                let browser_opened =
                    allow_open_browser && !cfg!(test) && crate::daemon::open_browser(url).is_ok();
                if let Some(hook) = on_browser_login {
                    hook(&BrowserLoginPrompt {
                        provider_id: id,
                        login_url: url,
                        browser_opened,
                    });
                }
            }
            Self::Dashboard { .. } => session.update(|status| {
                status.auth_url = Some(url.to_owned());
                status.metrics.auth_url_emitted = true;
                status.metrics.phases.challenge_ready_ms = Some(challenge_ms);
            }),
        }
    }

    /// The key to store for `profile`: from the request, or asked for.
    pub(super) async fn read_key(
        &mut self,
        session: &Session,
        profile: &ProviderProfileConfig,
    ) -> Result<String, CliError> {
        let id = profile.id.as_str();
        match self {
            Self::Terminal { secret, .. } => {
                read_secret(secret.take().ok_or(CliError::EmptyApiKey)?)
            }
            Self::Dashboard { guard, key } => {
                if let Some(key) = key.take().filter(|k| !k.trim().is_empty()) {
                    session.update(|status| {
                        status.metrics.inputs_submitted = 1;
                        status.metrics.phases.challenge_ready_ms = Some(0);
                    });
                    return Ok(key.trim().to_owned());
                }
                let (session_id, mut status) = session.record_of()?;
                let asked = ask_secret(
                    &session.root,
                    &session_id,
                    &mut status,
                    format!("{} for `{id}`", profile.driver.credential_name()),
                    None,
                    guard,
                    DEFAULT_LOGIN_SESSION_TIMEOUT,
                )
                .await;
                session.put(status);
                asked.map_err(|source| match source {
                    HeadlessLoginError::Cancelled => CliError::LoginCancelled { id: id.to_owned() },
                    source => CliError::HeadlessLogin {
                        id: id.to_owned(),
                        source,
                    },
                })
            }
        }
    }
}

/// Runs the CLI in this terminal until it exits, or kills it once the session is cancelled.
async fn run_in_terminal(session: &Session, id: &str, login: CliLogin) -> Result<(), CliError> {
    let mut cmd = tokio::process::Command::new(&login.program);
    cmd.args(&login.args).kill_on_drop(true);
    if !login.inherit_env {
        cmd.env_clear();
    }
    if let Some(cwd) = &login.cwd {
        cmd.current_dir(cwd);
    }
    for key in &login.env_remove {
        cmd.env_remove(key);
    }
    for (key, value) in &login.env_set {
        cmd.env(key, value);
    }
    let spawn_failed = |source| CliError::HarnessSpawn {
        tool: login.tool,
        path: login.program.clone(),
        source,
    };
    let mut child = cmd.spawn().map_err(spawn_failed)?;
    // A CLI that handles Ctrl-C itself (agy cancels its sign-in) gets it alone.
    let mut swallow = JoinSet::new();
    if login.owns_ctrl_c {
        swallow.spawn(async { while tokio::signal::ctrl_c().await.is_ok() {} });
    }
    let status = crate::agy_manager::wait_or_stop(&mut child, || session.cancelled())
        .await
        .map_err(spawn_failed)?;
    match status {
        None => Err(CliError::LoginCancelled { id: id.to_owned() }),
        Some(status) if status.success() => Ok(()),
        Some(status) => Err(CliError::ProviderCliLoginFailed {
            id: id.to_owned(),
            exit_code: status.code().unwrap_or(1),
        }),
    }
}
