//! `lg provider login`: signs an instance in, through its CLI's own login, Cursor's browser
//! sign-in (Grok Bot) or with a key, then tests it and keeps it enabled only when the test
//! passes. A new instance (`--driver`) is created only once its sign-in has completed. Started
//! from the dashboard (`--session`), the run records each step under `<state root>/logins/` for
//! the page to follow.

use std::path::Path;

use liftgate_provider_instances::AgySignIn;
use liftgate_provider_quota::{
    CodexRateLimits, GrokUsage, ProbeLogin, QuotaDriver, QuotaLimits, QuotaProbe,
};
use liftgate_server::provider_runtime::login::{self, LoginSessionId, LoginState, LoginStatus};

use super::*;

/// The dashboard session a run reports to, as the gateway opened it; reporting is best effort
/// and never fails the run.
struct Session {
    root: std::path::PathBuf,
    opened: Option<(LoginSessionId, LoginStatus)>,
    /// Set once the instance exists: from then on a cancel no longer stops the sign-in.
    committed: std::sync::atomic::AtomicBool,
    /// Set once the run recorded how it ended; an interrupt after that changes nothing.
    concluded: std::sync::atomic::AtomicBool,
}

impl Session {
    fn open(state_paths: &StatePaths, raw: Option<&str>) -> Self {
        let root = state_paths.root().to_path_buf();
        let opened = raw
            .and_then(LoginSessionId::parse)
            .and_then(|id| login::load(&root, &id).map(|status| (id, status)));
        Self {
            root,
            opened,
            committed: std::sync::atomic::AtomicBool::new(false),
            concluded: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// Records `state`; a cancelled sign-in reports nothing but that.
    fn record(&self, state: LoginState, message: Option<String>) {
        if state.is_final() {
            self.concluded
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        let Some((id, base)) = &self.opened else {
            return;
        };
        if state == LoginState::Cancelled || !self.cancelled() {
            let _ = login::save(&self.root, id, &base.clone().at(state, message));
        }
    }

    fn concluded(&self) -> bool {
        self.concluded.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Whether the dashboard has cancelled the sign-in while it can still stop.
    fn cancelled(&self) -> bool {
        !self.committed.load(std::sync::atomic::Ordering::Relaxed)
            && self
                .opened
                .as_ref()
                .is_some_and(|(id, _)| login::is_cancelled(&self.root, id))
    }

    /// The instance exists, signed in: a cancel no longer undoes that.
    fn commit(&self) {
        self.committed
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    fn is_committed(&self) -> bool {
        self.committed.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// How `lg provider login` signs an instance in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LoginMode {
    /// The CLI's own sign-in (`agy acp --login`, `codex login`, `grok login`).
    Cli,
    /// Cursor's browser sign-in (Grok Bot).
    Browser,
    /// An environment variable (`--env`) or a stored key or token.
    Credential,
}

/// How often a browser sign-in checks for a cancel from the dashboard.
const CANCEL_POLL: Duration = Duration::from_millis(500);

pub(super) async fn login_provider(
    state_paths: &StatePaths,
    link: &GatewayLink,
    args: ProviderLoginArgs,
    secret: SecretInput,
    on_browser_login: Option<&BrowserLoginHook<'_>>,
) -> Result<ProviderLoginReport, CliError> {
    let session = Session::open(state_paths, args.session.as_deref());
    let outcome = sign_in(state_paths, link, &args, secret, &session, on_browser_login).await;
    if let Err(err) = &outcome
        && !session.concluded()
    {
        let state = match err {
            CliError::LoginCancelled { .. } => LoginState::Cancelled,
            CliError::LoginNotVerified { .. } => LoginState::SavedUnverified,
            _ => LoginState::Failed,
        };
        session.record(state, Some(err.display_chain()));
    }
    outcome
}

async fn sign_in(
    state_paths: &StatePaths,
    link: &GatewayLink,
    args: &ProviderLoginArgs,
    secret: SecretInput,
    session: &Session,
    on_browser_login: Option<&BrowserLoginHook<'_>>,
) -> Result<ProviderLoginReport, CliError> {
    link.require_local()?;
    let id = parse_provider_id(&args.id)?;
    // A dashboard sign-in runs with the proxy the gateway runs its instances with.
    let reg = load_registry_with_proxy(
        state_paths,
        &ModelId::fallback_primary(),
        args.gateway_proxy.as_deref(),
    )?;
    let wanted = args
        .driver
        .as_deref()
        .map(|raw| {
            ProviderDriverKind::from_slug(raw.trim()).ok_or_else(|| {
                CliError::UnknownProviderDriver {
                    raw: raw.to_owned(),
                }
            })
        })
        .transpose()?;
    let existing = reg.profile(&id);
    let new_instance = existing.is_none();
    let profile = match (existing, wanted) {
        // `--driver` signs in a new instance, never over an existing one.
        (Some(_), Some(_)) => return Err(CliError::ProviderExists { id: id.to_string() }),
        (Some(profile), None) => profile,
        (None, Some(driver)) => liftgate_provider_instances::new_instance(id.clone(), driver),
        (None, None) => return Err(unknown_provider(&id)),
    };
    LoginRun {
        state_paths,
        link,
        reg: &reg,
        args,
        session,
        new_instance,
        on_browser_login,
    }
    .run(profile, secret)
    .await
}

struct LoginRun<'a> {
    state_paths: &'a StatePaths,
    link: &'a GatewayLink,
    reg: &'a liftgate_server::provider_runtime::ProviderRuntimeRegistry,
    args: &'a ProviderLoginArgs,
    session: &'a Session,
    new_instance: bool,
    on_browser_login: Option<&'a BrowserLoginHook<'a>>,
}

impl LoginRun<'_> {
    async fn run(
        &self,
        profile: ProviderProfileConfig,
        secret: SecretInput,
    ) -> Result<ProviderLoginReport, CliError> {
        let id = profile.id.to_string();
        // Cancelled before its terminal ran it: nothing has started yet.
        if self.session.cancelled() {
            return Err(CliError::LoginCancelled { id });
        }
        if self.new_instance && !self.reg.can_create(&profile).map_err(registry_error)? {
            return Err(CliError::ProviderExists { id });
        }
        let mode = self.login_mode(&profile, &secret)?;
        if mode != LoginMode::Browser {
            return self.run_inner(profile, secret, mode).await;
        }
        // No CLI runs in the terminal to take Ctrl-C: it stops the sign-in here, as a cancel
        // until the sign-in is saved and as an unverified sign-in after.
        let interrupted = async {
            if tokio::signal::ctrl_c().await.is_err() {
                std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            biased;
            () = interrupted => Err(if self.session.is_committed() {
                CliError::LoginNotVerified { id }
            } else {
                CliError::LoginCancelled { id }
            }),
            outcome = self.run_inner(profile, secret, mode) => outcome,
        }
    }

    async fn run_inner(
        &self,
        mut profile: ProviderProfileConfig,
        secret: SecretInput,
        mode: LoginMode,
    ) -> Result<ProviderLoginReport, CliError> {
        let id = profile.id.clone();
        let dir = self.reg.resolved_data_dir(&profile);
        if mode == LoginMode::Cli
            && let Some(dir) = &dir
        {
            // A new instance's directory is made by its own sign-in: one already there is
            // another sign-in's, of the same ID, that got there first.
            let made = if self.new_instance {
                liftgate_provider_instances::claim_instance_dir(dir)
            } else {
                liftgate_provider_instances::ensure_instance_dir(dir)
            };
            made.map_err(|source| {
                if source.kind() == std::io::ErrorKind::AlreadyExists {
                    CliError::ProviderExists { id: id.to_string() }
                } else {
                    CliError::StateIo {
                        path: dir.clone(),
                        source,
                    }
                }
            })?;
        }
        // From here on the directory is this sign-in's to fill, or to remove when cancelled.
        self.session.record(LoginState::SigningIn, None);
        let mut secret_to_store = None;
        let auth_source = match mode {
            LoginMode::Cli => {
                match self.cli_sign_in(&profile, dir.as_deref()).await {
                    Ok(true) => {}
                    Ok(false) => {
                        self.discard(&profile, dir.as_deref());
                        return Err(CliError::ProviderNotSignedIn { id: id.to_string() });
                    }
                    Err(err) => {
                        self.discard(&profile, dir.as_deref());
                        return Err(err);
                    }
                }
                if matches!(
                    profile.driver,
                    ProviderDriverKind::CodexAppServer
                        | ProviderDriverKind::GrokAcp
                        | ProviderDriverKind::CodeBuddyAcp
                ) && !self.new_instance
                {
                    select_cli_auth(self.reg, profile.clone())?;
                }
                format!(
                    "{}{} login",
                    if dir.is_some() { "isolated " } else { "" },
                    profile.driver.default_binary_name().unwrap_or("CLI")
                )
            }
            LoginMode::Browser => {
                secret_to_store = Some(self.browser_sign_in(&profile).await?);
                profile.auth = ApiKeySource::Stored;
                "Cursor browser sign-in".to_owned()
            }
            LoginMode::Credential => {
                match self
                    .args
                    .env
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    Some(var) => {
                        profile.auth = ApiKeySource::Env {
                            var: var.to_owned(),
                        };
                    }
                    None => {
                        profile.auth = ApiKeySource::Stored;
                        secret_to_store = Some(stored_secret(&profile, read_secret(secret)?)?);
                    }
                }
                profile.auth.summary_label()
            }
        };
        if self.session.cancelled() {
            self.discard(&profile, dir.as_deref());
            return Err(CliError::LoginCancelled { id: id.to_string() });
        }
        if self.new_instance {
            let created = self
                .reg
                .create_signed_in(profile.clone(), secret_to_store)
                .inspect_err(|_| self.discard(&profile, dir.as_deref()))
                .map_err(registry_error)?;
            if !created {
                self.discard(&profile, dir.as_deref());
                return Err(CliError::ProviderExists { id: id.to_string() });
            }
            // A cancel that lands while the instance is saved takes it out again: the gateway
            // removes only a directory no saved profile names.
            if self.session.cancelled() {
                let _ = self.reg.remove_provider(&id);
                self.discard(&profile, dir.as_deref());
                let _ = self.link.sync_local_change().await;
                return Err(CliError::LoginCancelled { id: id.to_string() });
            }
        } else if mode != LoginMode::Cli {
            // Only the sign-in changes: edits made while it ran stay, and an instance removed
            // meanwhile stays removed.
            self.reg
                .set_sign_in(&id, profile.auth.clone(), secret_to_store)
                .map_err(registry_error)?;
        }
        let _ = liftgate_resumable_sessions::forget_provider_in_file(
            &self.state_paths.resumable_sessions_file(),
            id.as_str(),
        );
        self.session.commit();
        let mut sync = self.link.sync_local_change().await;
        let mut note = None;
        let test = if self.args.no_test {
            self.session
                .record(LoginState::Ready, Some("not tested".to_owned()));
            None
        } else {
            self.session.record(LoginState::Testing, None);
            let row = probe_one(self.link, Some(self.reg), self.state_paths, &id).await;
            let (state, message) = self.settle(&id, &row)?;
            if state == LoginState::Failed {
                note.clone_from(&message);
            }
            // The verdict stands even if the reload below is interrupted.
            self.session.record(state, message);
            sync = self.link.sync_local_change().await;
            Some(row)
        };
        Ok(ProviderLoginReport {
            provider_id: id.as_str().to_owned(),
            auth_source,
            sync,
            test,
            created: self.new_instance,
            enabled: self.reg.profile(&id).is_some_and(|p| p.enabled),
            note,
        })
    }

    /// agy always signs in through its CLI; Codex, Grok and CodeBuddy do with `--cli` and, as new instances,
    /// unless a key variable is named; Grok Bot in the browser, unless a variable or a token is
    /// given without `--cli`; API providers take a key.
    fn login_mode(
        &self,
        profile: &ProviderProfileConfig,
        secret: &SecretInput,
    ) -> Result<LoginMode, CliError> {
        match profile.driver {
            ProviderDriverKind::AgyAcp => Ok(LoginMode::Cli),
            ProviderDriverKind::CodexAppServer
            | ProviderDriverKind::GrokAcp
            | ProviderDriverKind::CodeBuddyAcp => {
                if self.args.cli || (self.new_instance && self.args.env.is_none()) {
                    Ok(LoginMode::Cli)
                } else {
                    Ok(LoginMode::Credential)
                }
            }
            ProviderDriverKind::GrokBot => {
                let given = self.args.env.is_some() || matches!(secret, SecretInput::Provided(_));
                if given && !self.args.cli {
                    Ok(LoginMode::Credential)
                } else {
                    Ok(LoginMode::Browser)
                }
            }
            ProviderDriverKind::OpenAiResponses
            | ProviderDriverKind::AnthropicMessages
            | ProviderDriverKind::GoogleGemini => {
                if self.args.cli {
                    return Err(CliError::ProviderCliLoginUnsupported {
                        id: profile.id.as_str().to_owned(),
                        driver: profile.driver.as_str(),
                    });
                }
                Ok(LoginMode::Credential)
            }
        }
    }

    /// Cursor's browser sign-in: opens (or shows) the sign-in page, then waits for it on the
    /// instance's endpoint. The vault value it signed in with.
    async fn browser_sign_in(&self, profile: &ProviderProfileConfig) -> Result<String, CliError> {
        let id = profile.id.as_str();
        // Checked before the browser opens: the sign-in could not finish anyway.
        let api_url = profile.effective_endpoint().unwrap_or_default().trim();
        if !(api_url.starts_with("https://") || api_url.starts_with("http://")) {
            return Err(CliError::GrokBotAuth {
                id: id.to_owned(),
                source: liftgate_grok_bot_auth::GrokBotAuthError::InvalidEndpoint,
            });
        }
        let login = liftgate_grok_bot_auth::prepare_pkce_login();
        let browser_opened = !cfg!(test) && crate::daemon::open_browser(&login.login_url).is_ok();
        if let Some(hook) = self.on_browser_login {
            hook(&BrowserLoginPrompt {
                provider_id: id,
                login_url: &login.login_url,
                browser_opened,
            });
        }
        let options = liftgate_grok_bot_auth::PkcePollOptions {
            proxy: self.reg.effective_proxy_for(profile),
            force_direct_proxy: profile.force_direct_proxy,
            ..liftgate_grok_bot_auth::PkcePollOptions::default()
        };
        let poll = liftgate_grok_bot_auth::poll_pkce_login(api_url, &login, &options);
        tokio::pin!(poll);
        loop {
            tokio::select! {
                biased;
                polled = &mut poll => {
                    return polled
                        .map(|creds| creds.to_vault_json())
                        .map_err(|source| CliError::GrokBotAuth { id: id.to_owned(), source });
                }
                () = tokio::time::sleep(CANCEL_POLL) => {
                    if self.session.cancelled() {
                        return Err(CliError::LoginCancelled { id: id.to_owned() });
                    }
                }
            }
        }
    }

    /// Runs the CLI's own sign-in in this terminal, then asks the CLI whether it is signed in:
    /// `codex login status`, `grok whoami`, or for agy, which has no such command, `agy usage`.
    /// CodeBuddy Code has neither a `login` subcommand nor a status command: it opens its own
    /// interactive session, where the user signs in with `/login` and quits, and the test that
    /// follows (an ACP session) is what confirms the sign-in.
    async fn cli_sign_in(
        &self,
        profile: &ProviderProfileConfig,
        dir: Option<&Path>,
    ) -> Result<bool, CliError> {
        let id = profile.id.as_str().to_owned();
        let proxy = self.reg.effective_proxy_for(profile);
        let failed = |exit_code: i32| CliError::ProviderCliLoginFailed {
            id: id.clone(),
            exit_code,
        };
        match profile.driver {
            ProviderDriverKind::AgyAcp => {
                let settings = self.state_paths.read_settings()?;
                // As the gateway runs it: the profile's binary, else the gateway's own.
                let agy_bin = profile
                    .command
                    .iter()
                    .chain(&self.args.agy_bin)
                    .find_map(|p| resolve_effective_agy_bin(Some(p.clone()), &settings))
                    .or_else(|| resolve_effective_agy_bin(None, &settings))
                    .ok_or(CliError::AgyBinaryNotFound)?;
                // An instance signs in in a home of its own, never where the user's `agy`
                // keeps its sign-in.
                let root = Some(self.state_paths.root());
                let home = match liftgate_provider_instances::agy_sign_in(profile, dir, root) {
                    AgySignIn::Shared => None,
                    AgySignIn::Own(home) => Some(home),
                    AgySignIn::Unavailable => return Err(CliError::AgySignInUnavailable { id }),
                };
                // A new, empty home must start signed out: proof that agy keeps a sign-in in
                // the home it runs in here, so this one cannot reach the user's own.
                let shared = || {
                    crate::agy_manager::a_new_agy_home_is_signed_in(
                        self.state_paths,
                        &agy_bin,
                        proxy.as_ref(),
                    )
                };
                if home.is_some() && shared().await? {
                    return Err(CliError::AgySignInShared { id });
                }
                let mut argv = vec![
                    std::ffi::OsString::from("acp"),
                    std::ffi::OsString::from("--login"),
                ];
                argv.extend(
                    liftgate_provider_instances::build_agy_extra_args(profile, dir, root)
                        .into_iter()
                        .map(std::ffi::OsString::from),
                );
                let code = crate::agy_manager::run_interactive_agy(
                    &agy_bin,
                    &argv,
                    proxy.as_ref(),
                    home.as_ref(),
                    Some(&|| self.session.cancelled()),
                )
                .await?;
                let Some(code) = code else {
                    return Err(CliError::LoginCancelled { id });
                };
                if code != 0 {
                    return Err(failed(code));
                }
                // An empty home still signed out (the new sign-in stayed in its own home), and the
                // instance's home signed in: both asked at once.
                let signed_in =
                    crate::agy_manager::agy_usage_answers(&agy_bin, proxy.as_ref(), home.as_ref());
                let (leaked, signed_in) = if home.is_some() {
                    let (leaked, signed_in) = tokio::join!(shared(), signed_in);
                    (leaked?, signed_in)
                } else {
                    (false, signed_in.await)
                };
                if leaked {
                    return Err(CliError::AgySignInLeaked { id });
                }
                signed_in
            }
            ProviderDriverKind::CodexAppServer | ProviderDriverKind::GrokAcp => {
                let codex = profile.driver == ProviderDriverKind::CodexAppServer;
                let (tool, program, lead) = if codex {
                    let codex = crate::harness::resolve_codex_command(profile.command.as_deref())?;
                    ("codex", codex.program, codex.prefix_args)
                } else {
                    let grok = profile.command.clone();
                    ("grok", grok.unwrap_or_else(|| "grok".into()), Vec::new())
                };
                let env = CliEnv::of(profile, dir, proxy.as_ref());
                let spawn_failed = |source| CliError::HarnessSpawn {
                    tool,
                    path: program.clone(),
                    source,
                };
                let mut login = tokio::process::Command::new(&program);
                login.args(&lead).arg("login").kill_on_drop(true);
                env.apply(&mut login);
                let mut child = login.spawn().map_err(spawn_failed)?;
                let stopped = || self.session.cancelled();
                let status = crate::agy_manager::wait_or_stop(&mut child, stopped)
                    .await
                    .map_err(spawn_failed)?;
                let Some(status) = status else {
                    return Err(CliError::LoginCancelled { id });
                };
                if !status.success() {
                    return Err(failed(status.code().unwrap_or(1)));
                }
                // Confirmed as the gateway's **Test** confirms it: `codex login status` (after
                // what leads the turn's `app-server`) or `grok whoami`.
                let (driver, turn) = if codex {
                    (QuotaDriver::Codex(CodexRateLimits), Some("app-server"))
                } else {
                    (QuotaDriver::Grok(GrokUsage), None)
                };
                let probe = QuotaProbe {
                    args: lead
                        .iter()
                        .map(|arg| arg.to_string_lossy().into_owned())
                        .chain(turn.map(str::to_owned))
                        .collect(),
                    program,
                    cwd: crate::agy_manager::session_cwd(),
                    env: env.set,
                    env_remove: env.remove,
                    home: None,
                    login: ProbeLogin::Cli,
                    limits: QuotaLimits::default(),
                };
                let checked = liftgate_provider_quota::check_sign_in(driver, &probe).await;
                Ok(matches!(checked, Some(Ok(true))))
            }
            ProviderDriverKind::CodeBuddyAcp => {
                let program = profile
                    .command
                    .clone()
                    .unwrap_or_else(|| "codebuddy".into());
                let env = CliEnv::of(profile, dir, proxy.as_ref());
                let spawn_failed = |source| CliError::HarnessSpawn {
                    tool: "codebuddy",
                    path: program.clone(),
                    source,
                };
                // CodeBuddy Code has no sign-in command of its own to run, so the terminal and the
                // dashboard both say what to do in the session that opens.
                let hint = "Sign in with /login in the CodeBuddy session that opens, then quit it with /exit.";
                eprintln!("{hint}");
                self.session
                    .record(LoginState::SigningIn, Some(hint.to_owned()));
                let mut login = tokio::process::Command::new(&program);
                // In a scratch directory, so the session that signs in sees no project of the
                // user's.
                login
                    .current_dir(crate::agy_manager::session_cwd())
                    .kill_on_drop(true);
                env.apply(&mut login);
                let mut child = login.spawn().map_err(spawn_failed)?;
                let stopped = || self.session.cancelled();
                let status = crate::agy_manager::wait_or_stop(&mut child, stopped)
                    .await
                    .map_err(spawn_failed)?;
                let Some(status) = status else {
                    return Err(CliError::LoginCancelled { id });
                };
                if !status.success() {
                    return Err(failed(status.code().unwrap_or(1)));
                }
                Ok(true)
            }
            ProviderDriverKind::GrokBot
            | ProviderDriverKind::OpenAiResponses
            | ProviderDriverKind::AnthropicMessages
            | ProviderDriverKind::GoogleGemini => Err(CliError::ProviderCliLoginUnsupported {
                id,
                driver: profile.driver.as_str(),
            }),
        }
    }

    /// A passing test enables the instance; a failing one disables it, except the default
    /// provider, which cannot be disabled and is reported instead.
    fn settle(
        &self,
        id: &ProviderId,
        row: &ProviderTestRow,
    ) -> Result<(LoginState, Option<String>), CliError> {
        if row.ok {
            if self.reg.profile(id).is_some_and(|p| !p.enabled) {
                self.reg
                    .set_provider_enabled(id, true)
                    .map_err(registry_error)?;
            }
            return Ok((LoginState::Ready, None));
        }
        let why = row
            .error
            .clone()
            .unwrap_or_else(|| "the test failed".to_owned());
        match self.reg.set_provider_enabled(id, false) {
            Ok(()) => Ok((LoginState::Disabled, Some(why))),
            Err(ProviderRegistryError::ActiveProviderCannotBeDisabled { .. }) => Ok((
                LoginState::Failed,
                Some(format!(
                    "{why}; it stays enabled because it is the default provider"
                )),
            )),
            Err(err) => Err(registry_error(err)),
        }
    }

    /// A new instance whose sign-in did not complete leaves nothing behind: no profile and no
    /// login directory that a later instance could adopt.
    fn discard(&self, profile: &ProviderProfileConfig, dir: Option<&Path>) {
        if self.new_instance
            && profile.uses_default_isolated_dir()
            && self.reg.profile(&profile.id).is_none()
            && let Some(dir) = dir
        {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// The environment a CLI runs with for an instance: its state directory and its proxy.
struct CliEnv {
    set: Vec<(String, String)>,
    remove: Vec<String>,
}

impl CliEnv {
    fn of(profile: &ProviderProfileConfig, dir: Option<&Path>, proxy: Option<&ProxyUrl>) -> Self {
        let mut set = Vec::new();
        let mut remove = Vec::new();
        if let Some(dir) = dir {
            for var in liftgate_provider_instances::state_dir_vars(profile.driver) {
                set.push(((*var).to_owned(), dir.display().to_string()));
            }
        }
        for &key in liftgate_proxy_env::OUTBOUND_PROXY_ENV_KEYS {
            if let Some(proxy) = proxy {
                set.push((key.to_owned(), proxy.as_str().to_owned()));
            } else if profile.force_direct_proxy {
                remove.push(key.to_owned());
            }
        }
        Self { set, remove }
    }

    fn apply(&self, cmd: &mut tokio::process::Command) {
        for key in &self.remove {
            cmd.env_remove(key);
        }
        for (key, value) in &self.set {
            cmd.env(key, value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(id: &str, driver: Option<&str>) -> ProviderLoginArgs {
        ProviderLoginArgs {
            id: id.to_owned(),
            driver: driver.map(str::to_owned),
            env: None,
            cli: false,
            no_test: true,
            session: None,
            agy_bin: None,
            gateway_proxy: None,
        }
    }

    fn state(label: &str) -> StatePaths {
        let root = std::env::temp_dir().join(format!("lg-login-{label}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        StatePaths::resolve(Some(root)).unwrap()
    }

    #[tokio::test]
    async fn a_key_sign_in_creates_a_new_instance_only_with_its_key() {
        let paths = state("key");
        let report = login_provider(
            &paths,
            &GatewayLink::Offline,
            args("openai-9", Some("openai")),
            SecretInput::Provided("test-only".into()),
            None,
        )
        .await
        .unwrap();
        assert!(report.created && report.enabled);
        let reg = load_local_registry(&paths).unwrap();
        let id = ProviderId::try_new("openai-9").unwrap();
        assert!(reg.has_stored_key(&id));
        assert_eq!(reg.profile(&id).unwrap().auth, ApiKeySource::Stored);
        // An ID another driver uses is refused; one nobody uses needs a driver.
        for (id, driver) in [("openai-9", Some("anthropic")), ("nobody", None)] {
            let err = login_provider(
                &paths,
                &GatewayLink::Offline,
                args(id, driver),
                SecretInput::Provided("test-only".into()),
                None,
            )
            .await
            .unwrap_err();
            assert!(
                matches!(
                    err,
                    CliError::ProviderExists { .. }
                        | CliError::ProviderRegistry {
                            source: ProviderRegistryError::UnknownProvider { .. }
                        }
                ),
                "{err:?}"
            );
        }
        let _ = std::fs::remove_dir_all(paths.root());
    }

    #[tokio::test]
    async fn a_failing_test_disables_the_instance_except_the_default() {
        let paths = state("settle");
        let reg = load_local_registry(&paths).unwrap();
        let work = ProviderId::try_new("agy-2").unwrap();
        reg.upsert_provider(
            liftgate_provider_instances::new_instance(work.clone(), ProviderDriverKind::AgyAcp),
            None,
        )
        .unwrap();
        let login_args = args("agy-2", None);
        let session = Session::open(&paths, None);
        let run = LoginRun {
            state_paths: &paths,
            link: &GatewayLink::Offline,
            reg: &reg,
            args: &login_args,
            session: &session,
            new_instance: false,
            on_browser_login: None,
        };
        let row = |ok: bool| ProviderTestRow {
            provider_id: "x".into(),
            ok,
            report: None,
            error_kind: (!ok).then(|| "session_failed".into()),
            error: (!ok).then(|| "no session".into()),
        };
        assert_eq!(
            run.settle(&work, &row(false)).unwrap().0,
            LoginState::Disabled
        );
        assert!(!reg.profile(&work).unwrap().enabled);
        assert_eq!(run.settle(&work, &row(true)).unwrap().0, LoginState::Ready);
        assert!(reg.profile(&work).unwrap().enabled);
        let (state, note) = run.settle(&reg.active_provider(), &row(false)).unwrap();
        assert_eq!(state, LoginState::Failed);
        assert!(note.unwrap().contains("default provider"));
        assert!(reg.profile(&reg.active_provider()).unwrap().enabled);
        let _ = std::fs::remove_dir_all(paths.root());
    }

    /// A stand-in `agy`: `acp --login` runs `login` (and refuses `--gemini-dir`), and `usage
    /// --json` answers only while `signed_in` holds.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn fake_agy(dir: &Path, name: &str, login: &str, signed_in: &str) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(
            &path,
            format!(
                r#"#!/bin/sh
case "$1 $2" in
  "acp --login")
    for arg in "$@"; do [ "$arg" = --gemini-dir ] && exit 8; done
    {login}
    exit 0 ;;
  "usage --json")
    {signed_in} || exit 1
    echo '{{"status":"SUCCESS","command":{{"data":{{"groups":[{{"name":"G","buckets":[{{"id":"w","window":"weekly","remaining_fraction":1}}]}}]}}}}}}'
    exit 0 ;;
esac
exit 7
"#
            ),
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    async fn agy_login(
        paths: &StatePaths,
        id: &str,
        agy: std::path::PathBuf,
    ) -> Result<ProviderLoginReport, CliError> {
        let reg = load_local_registry(paths).unwrap();
        let mut profile = liftgate_provider_instances::new_instance(
            ProviderId::try_new(id).unwrap(),
            ProviderDriverKind::AgyAcp,
        );
        profile.command = Some(agy);
        let login_args = args(id, Some("agy_acp"));
        let session = Session::open(paths, None);
        LoginRun {
            state_paths: paths,
            link: &GatewayLink::Offline,
            reg: &reg,
            args: &login_args,
            session: &session,
            new_instance: true,
            on_browser_login: None,
        }
        .run(profile, SecretInput::Stdin)
        .await
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn an_agy_instance_signs_in_only_in_a_home_of_its_own() {
        let paths = state("agy-home");
        let bin = paths.root().join("bin");
        let shared = paths.root().join("shared");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&shared).unwrap();
        let own = r#"[ -f "$HOME/.signed-in" ]"#;
        let instance_dir = |id: &str| paths.root().join("providers").join(id);
        let gone = |id: &str| {
            let reg = load_local_registry(&paths).unwrap();
            reg.profile(&ProviderId::try_new(id).unwrap()).is_none() && !instance_dir(id).exists()
        };

        // agy keeps the sign-in in the home it runs in: the instance is created, signed in there.
        let private = fake_agy(&bin, "private", r#"touch "$HOME/.signed-in""#, own);
        let report = agy_login(&paths, "agy-2", private).await.unwrap();
        assert!(report.created && report.enabled);
        assert!(instance_dir("agy-2").join(".signed-in").is_file());
        #[cfg(target_os = "macos")]
        assert!(
            instance_dir("agy-2")
                .join(liftgate_provider_instances::KEYCHAIN_PATH)
                .is_file()
        );

        // A new, empty home that is already signed in shows agy shares one sign-in here:
        // nothing signs in and nothing is created.
        let everywhere = fake_agy(&bin, "shared", "exit 9", "true");
        let err = agy_login(&paths, "agy-3", everywhere).await.unwrap_err();
        assert!(matches!(err, CliError::AgySignInShared { .. }), "{err:?}");
        assert!(gone("agy-3"));

        // A sign-in saved outside the home is caught afterwards.
        let leaky = fake_agy(
            &bin,
            "leaky",
            &format!(r#"touch "{}/marker""#, shared.display()),
            &format!(r#"{{ {own} || [ -f "{}/marker" ]; }}"#, shared.display()),
        );
        let err = agy_login(&paths, "agy-4", leaky).await.unwrap_err();
        assert!(matches!(err, CliError::AgySignInLeaked { .. }), "{err:?}");
        assert!(gone("agy-4"));

        // A sign-in `agy usage` cannot confirm creates nothing either.
        let unconfirmed = fake_agy(&bin, "unconfirmed", ":", own);
        let err = agy_login(&paths, "agy-5", unconfirmed).await.unwrap_err();
        assert!(
            matches!(err, CliError::ProviderNotSignedIn { .. }),
            "{err:?}"
        );
        assert!(gone("agy-5"));

        // The empty homes of the checks are gone too.
        let leftovers = std::fs::read_dir(paths.root().join("tmp"))
            .map(|dir| dir.count())
            .unwrap_or(0);
        assert_eq!(leftovers, 0);
        let _ = std::fs::remove_dir_all(paths.root());
    }

    #[tokio::test]
    async fn a_dashboard_session_learns_why_a_sign_in_failed() {
        let paths = state("session");
        let id = LoginSessionId::new();
        let opened = LoginStatus::waiting(
            &ProviderId::try_new("grok-9").unwrap(),
            ProviderDriverKind::GrokAcp,
            true,
        );
        login::save(paths.root(), &id, &opened).unwrap();
        let mut login_args = args("grok-9", Some("not-a-driver"));
        login_args.session = Some(id.as_str().to_owned());
        let err = login_provider(
            &paths,
            &GatewayLink::Offline,
            login_args,
            SecretInput::Stdin,
            None,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, CliError::UnknownProviderDriver { .. }));
        let recorded = login::load(paths.root(), &id).unwrap();
        assert_eq!(recorded.state, LoginState::Failed);
        assert!(recorded.message.unwrap().contains("not-a-driver"));
        let _ = std::fs::remove_dir_all(paths.root());
    }

    #[tokio::test]
    async fn a_grok_bot_browser_sign_in_creates_the_instance_with_its_stored_sign_in() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let paths = state("grok-bot-browser");
        // Cursor's `/auth/poll`, answering that the browser has signed in.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let cursor = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                head.push(socket.read_u8().await.unwrap());
            }
            let body = r#"{"accessToken":"at-1","refreshToken":"rt-1","selectedTeamId":3}"#;
            let reply = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(reply.as_bytes()).await.unwrap();
            String::from_utf8(head).unwrap()
        });
        let reg = load_local_registry(&paths).unwrap();
        let id = ProviderId::try_new("grok-bot-2").unwrap();
        let mut profile =
            liftgate_provider_instances::new_instance(id.clone(), ProviderDriverKind::GrokBot);
        profile.endpoint = Some(endpoint);
        let login_args = args("grok-bot-2", Some("grok_bot"));
        let session = Session::open(&paths, None);
        let shown = std::sync::Mutex::new(None);
        let hook = |prompt: &BrowserLoginPrompt<'_>| {
            *shown.lock().unwrap() = Some(prompt.login_url.to_owned());
        };
        let report = LoginRun {
            state_paths: &paths,
            link: &GatewayLink::Offline,
            reg: &reg,
            args: &login_args,
            session: &session,
            new_instance: true,
            on_browser_login: Some(&hook),
        }
        .run(profile, SecretInput::Stdin)
        .await
        .unwrap();
        assert!(report.created && report.enabled);

        // The page shown and the poll belong to one sign-in.
        let url = shown.lock().unwrap().clone().unwrap();
        assert!(url.starts_with("https://cursor.com/loginDeepControl?challenge="));
        let uuid = url
            .split("uuid=")
            .nth(1)
            .unwrap()
            .split('&')
            .next()
            .unwrap();
        let request = cursor.await.unwrap();
        assert!(request.starts_with(&format!("GET /auth/poll?uuid={uuid}&verifier=")));

        let reloaded = load_local_registry(&paths).unwrap();
        assert_eq!(reloaded.profile(&id).unwrap().auth, ApiKeySource::Stored);
        let (_, secret, _) = reloaded.probe_target(&id).unwrap();
        let stored =
            liftgate_grok_bot_auth::StoredGrokBotCredentials::parse_vault_value(&secret.unwrap())
                .unwrap();
        assert_eq!(stored.access_token, "at-1");
        assert_eq!(stored.refresh_token.as_deref(), Some("rt-1"));
        assert_eq!(stored.team_id, Some(3));
        let _ = std::fs::remove_dir_all(paths.root());
    }
}
