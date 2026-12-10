//! `lg provider login`: signs an instance in, through its CLI's own login or with a key, then
//! tests it and keeps it enabled only when the test passes. A new instance (`--driver`) is
//! created only once its sign-in has completed. Started from the dashboard (`--session`), the
//! run records each step under `<state root>/logins/` for the page to follow.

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
    probe_verdict: std::sync::Mutex<Option<(LoginState, Option<String>)>>,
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
            probe_verdict: std::sync::Mutex::new(None),
        }
    }

    /// Records `state`; a cancelled sign-in reports nothing but that.
    fn record(&self, state: LoginState, message: Option<String>) {
        let Some((id, base)) = &self.opened else {
            return;
        };
        if state == LoginState::Cancelled || !self.cancelled() {
            let _ = login::save(&self.root, id, &base.clone().at(state, message));
        }
    }

    fn record_error(&self, err: &CliError) {
        let state = match err {
            CliError::LoginCancelled { .. } => LoginState::Cancelled,
            CliError::LoginChecksInterrupted { .. } => LoginState::SavedUnverified,
            CliError::LoginReloadInterrupted { .. } => {
                if let Some((verdict, reason)) = self.probe_verdict().take() {
                    let state = if verdict == LoginState::Ready {
                        LoginState::VerifiedReloadUnconfirmed
                    } else {
                        verdict
                    };
                    let message = match reason {
                        Some(reason) => format!("{reason}; {err}"),
                        None => err.to_string(),
                    };
                    self.record(state, Some(message));
                }
                return;
            }
            _ => LoginState::Failed,
        };
        self.record(state, Some(err.to_string()));
    }

    fn probe_verdict(&self) -> std::sync::MutexGuard<'_, Option<(LoginState, Option<String>)>> {
        self.probe_verdict
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Whether the dashboard has cancelled the sign-in while it can still stop.
    fn cancelled(&self) -> bool {
        !self.committed.load(std::sync::atomic::Ordering::Relaxed)
            && self
                .opened
                .as_ref()
                .is_some_and(|(id, _)| login::is_cancelled(&self.root, id))
    }

    /// Returns the `(state_root, session_id)` pair to poll while an interactive sign-in runs.
    fn cancel_watch_target(&self) -> Option<(std::path::PathBuf, LoginSessionId)> {
        if self.committed.load(std::sync::atomic::Ordering::Relaxed) {
            return None;
        }
        self.opened
            .as_ref()
            .map(|(id, _)| (self.root.clone(), id.clone()))
    }

    /// The instance exists, signed in: a cancel no longer undoes that.
    fn commit(&self) {
        self.committed
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// How an instance authenticates during `lg provider login`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LoginMode {
    /// Local CLI interactive login (`agy acp --login`, `codex login`, `grok login`).
    Cli,
    /// Official Cursor browser OAuth PKCE sign-in (`/loginDeepControl` + `/auth/poll`).
    GrokBotPkce,
    /// Environment variable binding (`--env VAR`) or stored secret / token.
    Credential,
}

fn should_open_browser() -> bool {
    if cfg!(test) {
        return false;
    }
    !std::env::var(NO_BROWSER_ENV).ok().is_some_and(|raw| {
        let v = raw.trim();
        !v.is_empty()
            && !matches!(
                v.to_ascii_lowercase().as_str(),
                "0" | "false" | "no" | "off"
            )
    })
}

fn grok_bot_api_url(profile: &ProviderProfileConfig) -> String {
    profile
        .endpoint
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(
            ProviderDriverKind::GrokBot
                .default_endpoint()
                .unwrap_or(liftgate_grok_bot_auth::DEFAULT_CURSOR_API_URL),
        )
        .to_owned()
}

fn grok_bot_website_url(profile: &ProviderProfileConfig, api_url: &str) -> String {
    let default_api = ProviderDriverKind::GrokBot
        .default_endpoint()
        .unwrap_or(liftgate_grok_bot_auth::DEFAULT_CURSOR_API_URL);
    let custom_endpoint = profile
        .endpoint
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_some_and(|ep| ep.trim_end_matches('/') != default_api.trim_end_matches('/'));
    if custom_endpoint {
        return api_url.to_owned();
    }
    std::env::var("CURSOR_WEBSITE_URL")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| liftgate_grok_bot_auth::DEFAULT_CURSOR_WEBSITE_URL.to_owned())
}

pub(super) async fn login_provider(
    state_paths: &StatePaths,
    link: &GatewayLink,
    args: ProviderLoginArgs,
    secret: SecretInput,
    on_browser_login: Option<&BrowserLoginHook<'_>>,
) -> Result<ProviderLoginReport, CliError> {
    let session = Session::open(state_paths, args.session.as_deref());
    let outcome = sign_in(state_paths, link, &args, secret, &session, on_browser_login).await;
    if let Err(err) = &outcome {
        session.record_error(err);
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
        open_browser: should_open_browser(),
        pkce_poll_options: liftgate_grok_bot_auth::PkcePollOptions::default(),
        cancel_poll_interval: Duration::from_millis(200),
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
    open_browser: bool,
    pkce_poll_options: liftgate_grok_bot_auth::PkcePollOptions,
    cancel_poll_interval: Duration,
}

impl LoginRun<'_> {
    async fn run(
        &self,
        profile: ProviderProfileConfig,
        secret: SecretInput,
    ) -> Result<ProviderLoginReport, CliError> {
        self.run_with_interrupt(profile, secret, async {
            if tokio::signal::ctrl_c().await.is_err() {
                std::future::pending::<()>().await;
            }
        })
        .await
    }

    async fn run_with_interrupt(
        &self,
        profile: ProviderProfileConfig,
        secret: SecretInput,
        interrupt: impl std::future::Future<Output = ()> + Send,
    ) -> Result<ProviderLoginReport, CliError> {
        // Cancelled before its terminal ran it: nothing has started yet.
        if self.session.cancelled() {
            return Err(CliError::LoginCancelled {
                id: profile.id.to_string(),
            });
        }
        if self.new_instance && !self.reg.can_create(&profile).map_err(registry_error)? {
            return Err(CliError::ProviderExists {
                id: profile.id.to_string(),
            });
        }
        let mode = self.login_mode(&profile, &secret)?;
        if mode != LoginMode::GrokBotPkce {
            return self.run_inner(profile, secret, mode).await;
        }
        let id = profile.id.to_string();
        // Install the listener only for browser login, but keep it alive across
        // PKCE, persistence, reload, and optional verification. Registry writes
        // are synchronous; cancellation drops waits without rolling back saves.
        tokio::select! {
            biased;
            () = interrupt => Err(if self.session.probe_verdict().is_some() {
                CliError::LoginReloadInterrupted { id }
            } else if self.session.committed.load(std::sync::atomic::Ordering::Relaxed) {
                CliError::LoginChecksInterrupted { id }
            } else {
                CliError::LoginCancelled { id }
            }),
            result = self.run_inner(profile, secret, mode) => result,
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
                    ProviderDriverKind::CodexAppServer | ProviderDriverKind::GrokAcp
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
            LoginMode::GrokBotPkce => {
                let (vault_json, label) = self.grok_bot_pkce_sign_in(&profile).await?;
                profile.auth = ApiKeySource::Stored;
                secret_to_store = Some(vault_json);
                label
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
                        let raw_secret = read_secret(secret)?;
                        let validated = if profile.driver == ProviderDriverKind::GrokBot {
                            normalize_grok_bot_secret(&id, &raw_secret)?
                        } else {
                            raw_secret
                        };
                        profile.auth = ApiKeySource::Stored;
                        secret_to_store = Some(validated);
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
            self.reg
                .upsert_provider(profile.clone(), secret_to_store)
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
            if mode == LoginMode::GrokBotPkce {
                *self.session.probe_verdict() = Some((state, message.clone()));
            }
            sync = self.link.sync_local_change().await;
            self.session.record(state, message);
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

    /// agy always signs in through its CLI; Codex and Grok do with `--cli` and, as new instances,
    /// unless a key variable is named; Grok Bot defaults to browser PKCE unless `--env` or an
    /// explicit credential was provided; API providers take a key.
    fn login_mode(
        &self,
        profile: &ProviderProfileConfig,
        secret: &SecretInput,
    ) -> Result<LoginMode, CliError> {
        let has_env = self
            .args
            .env
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        match profile.driver {
            ProviderDriverKind::AgyAcp => Ok(LoginMode::Cli),
            ProviderDriverKind::CodexAppServer | ProviderDriverKind::GrokAcp => {
                if self.args.cli || (self.new_instance && !has_env) {
                    Ok(LoginMode::Cli)
                } else {
                    Ok(LoginMode::Credential)
                }
            }
            ProviderDriverKind::GrokBot => {
                if !self.args.cli && (has_env || matches!(secret, SecretInput::Provided(_))) {
                    Ok(LoginMode::Credential)
                } else {
                    Ok(LoginMode::GrokBotPkce)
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

    /// Runs official Cursor browser OAuth PKCE sign-in (`/loginDeepControl` + `GET /auth/poll`),
    /// The outer run observes Ctrl-C; dashboard sign-in can also cancel via `<id>.cancelled`.
    async fn grok_bot_pkce_sign_in(
        &self,
        profile: &ProviderProfileConfig,
    ) -> Result<(String, String), CliError> {
        let id = profile.id.as_str().to_owned();
        let api_url = grok_bot_api_url(profile);
        let website_url = grok_bot_website_url(profile, &api_url);
        let pkce =
            liftgate_grok_bot_auth::try_prepare_pkce_login(&website_url).map_err(|source| {
                CliError::GrokBotAuth {
                    id: id.clone(),
                    source,
                }
            })?;

        let browser_opened = if self.open_browser {
            crate::daemon::open_browser(&pkce.login_url).is_ok()
        } else {
            false
        };
        if let Some(hook) = self.on_browser_login {
            hook(&BrowserLoginPrompt {
                provider_id: &id,
                login_url: &pkce.login_url,
                browser_opened,
            });
        }

        let cancel = tokio_util::sync::CancellationToken::new();
        let _cancel_guard = cancel.clone().drop_guard();
        if self.session.cancelled() {
            return Err(CliError::LoginCancelled { id });
        }

        let mut watchers = tokio::task::JoinSet::new();
        if let Some((root, session_id)) = self.session.cancel_watch_target() {
            let session_cancel = cancel.clone();
            let poll_interval = self.cancel_poll_interval;
            watchers.spawn(async move {
                let mut ticker = tokio::time::interval(poll_interval);
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                loop {
                    tokio::select! {
                        biased;
                        () = session_cancel.cancelled() => break,
                        _ = ticker.tick() => {
                            if login::is_cancelled(&root, &session_id) {
                                session_cancel.cancel();
                                break;
                            }
                        }
                    }
                }
            });
        }

        let poll_opts = liftgate_grok_bot_auth::PkcePollOptions {
            proxy: self.reg.effective_proxy_for(profile),
            force_direct_proxy: profile.force_direct_proxy,
            ..self.pkce_poll_options.clone()
        };
        let transport = liftgate_http_transport::transport::DefaultHttpTransport;
        let tokens = liftgate_grok_bot_auth::poll_pkce_login(
            &transport, &api_url, &pkce, &poll_opts, &cancel,
        )
        .await
        .map_err(|source| match source {
            liftgate_grok_bot_auth::GrokBotAuthError::PkceCancelled => {
                CliError::LoginCancelled { id: id.clone() }
            }
            other => CliError::GrokBotAuth {
                id: id.clone(),
                source: other,
            },
        })?;

        let email = tokens.email.clone();
        let stored = tokens.into_stored_credentials(None);
        let vault_json = stored
            .to_vault_json()
            .map_err(|source| CliError::GrokBotAuth {
                id: id.clone(),
                source,
            })?;
        let auth_label = match email.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(email) => format!("Cursor browser PKCE ({email})"),
            None => "Cursor browser PKCE (stored)".to_owned(),
        };
        Ok((vault_json, auth_label))
    }

    /// Runs the CLI's own sign-in in this terminal, then asks the CLI whether it is signed in:
    /// `codex login status`, `grok whoami`, or for agy, which has no such command, `agy usage`.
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
            open_browser: false,
            pkce_poll_options: liftgate_grok_bot_auth::PkcePollOptions::default(),
            cancel_poll_interval: Duration::from_millis(20),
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
            open_browser: false,
            pkce_poll_options: liftgate_grok_bot_auth::PkcePollOptions::default(),
            cancel_poll_interval: Duration::from_millis(20),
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

    fn make_test_jwt(email: &str) -> String {
        use base64::Engine as _;
        use base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"HS256","typ":"JWT"}"#);
        let payload = URL_SAFE_NO_PAD.encode(
            serde_json::json!({
                "sub": format!("user|{email}"),
                "email": email,
                "exp": 4_102_444_800u64,
            })
            .to_string()
            .as_bytes(),
        );
        format!("{header}.{payload}.sig")
    }

    fn fast_pkce_opts() -> liftgate_grok_bot_auth::PkcePollOptions {
        liftgate_grok_bot_auth::PkcePollOptions {
            request_timeout: Duration::from_secs(2),
            total_timeout: Duration::from_secs(5),
            initial_backoff: Duration::from_millis(15),
            max_backoff: Duration::from_millis(40),
            max_attempts: 100,
            max_consecutive_failures: 3,
            ..liftgate_grok_bot_auth::PkcePollOptions::default()
        }
    }

    #[derive(Clone)]
    enum MockGrokBotBehavior {
        DeliverAfterOne404 {
            probe_ok: bool,
        },
        HoldPostLoginProbe {
            started: Arc<tokio::sync::Notify>,
        },
        HoldSecondGatewayReload {
            started: Arc<tokio::sync::Notify>,
            probe_ok: bool,
        },
        AlwaysPending404,
    }

    async fn spawn_mock_grok_bot_server(
        jwt: String,
        behavior: MockGrokBotBehavior,
    ) -> (String, tokio::task::JoinHandle<()>) {
        use liftgate_grok_bot_proto::messages::{
            AvailableModel, AvailableModelsResponse, GetGrokBotRuntimeCapabilitiesResponse,
            GetSandAccessStatusResponse, GrokBotRuntimeCapabilities, RPC_AVAILABLE_MODELS,
            RPC_GET_GROK_BOT_RUNTIME_CAPABILITIES, RPC_GET_SAND_ACCESS_STATUS,
            SandAccessBlockReason, SandAccessState, SandBillingBrand, SandPurchaseChannel,
        };
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let polls = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let reloads = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let jwt = jwt.clone();
                let polls = Arc::clone(&polls);
                let reloads = Arc::clone(&reloads);
                let behavior = behavior.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let header_end = loop {
                        let Ok(n) = socket.read(&mut chunk).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos + 4;
                        }
                    };
                    let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
                    let first_line = head.lines().next().unwrap_or("");
                    let mut parts = first_line.split_whitespace();
                    let _method = parts.next().unwrap_or("");
                    let path_and_query = parts.next().unwrap_or("");
                    let path = path_and_query.split('?').next().unwrap_or(path_and_query);
                    let content_len: usize = head
                        .lines()
                        .find_map(|line| {
                            let (k, v) = line.split_once(':')?;
                            k.eq_ignore_ascii_case("content-length")
                                .then(|| v.trim().parse().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    while buf.len() < header_end + content_len {
                        let Ok(n) = socket.read(&mut chunk).await else {
                            return;
                        };
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                    }
                    let auth_ok = head.lines().any(|line| {
                        line.split_once(':').is_some_and(|(k, v)| {
                            k.eq_ignore_ascii_case("authorization")
                                && v.trim() == format!("Bearer {jwt}")
                        })
                    });

                    let (status, content_type, body): (&str, &str, Vec<u8>) = if path
                        == "/api/admin/providers/reload"
                    {
                        if let MockGrokBotBehavior::HoldSecondGatewayReload { started, .. } =
                            &behavior
                            && reloads.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1
                        {
                            started.notify_one();
                            let _ = tokio::time::timeout(
                                Duration::from_secs(2),
                                socket.read(&mut chunk),
                            )
                            .await;
                            return;
                        }
                        ("200 OK", "application/json", b"{}".to_vec())
                    } else if path == "/api/telemetry/providers/test" {
                        if matches!(
                            behavior,
                            MockGrokBotBehavior::HoldSecondGatewayReload { probe_ok: true, .. }
                        ) {
                            ("200 OK", "application/json",
                                br#"{"ok":true,"provider_id":"grok-bot-2","driver":"grok_bot","latency_ms":0}"#.to_vec())
                        } else {
                            ("502 Bad Gateway", "application/json",
                                br#"{"kind":"synthetic_probe","error":"synthetic verification failed"}"#.to_vec())
                        }
                    } else if path == "/auth/poll" {
                        match behavior {
                            MockGrokBotBehavior::AlwaysPending404 => {
                                ("404 Not Found", "application/json", b"{}".to_vec())
                            }
                            MockGrokBotBehavior::DeliverAfterOne404 { .. }
                            | MockGrokBotBehavior::HoldPostLoginProbe { .. }
                            | MockGrokBotBehavior::HoldSecondGatewayReload { .. } => {
                                let n = polls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                if n == 0 {
                                    ("404 Not Found", "application/json", b"{}".to_vec())
                                } else {
                                    (
                                        "200 OK",
                                        "application/json",
                                        serde_json::json!({
                                            "accessToken": jwt,
                                            "refreshToken": "rt_mock_pkce_1",
                                            "selectedTeamId": 42,
                                        })
                                        .to_string()
                                        .into_bytes(),
                                    )
                                }
                            }
                        }
                    } else if path == RPC_GET_SAND_ACCESS_STATUS {
                        if let MockGrokBotBehavior::HoldPostLoginProbe { started } = &behavior {
                            assert!(auth_ok, "post-login probe uses the saved synthetic login");
                            started.notify_one();
                            let _ = tokio::time::timeout(
                                Duration::from_secs(2),
                                socket.read(&mut chunk),
                            )
                            .await;
                            return;
                        }
                        let probe_ok = matches!(
                            behavior,
                            MockGrokBotBehavior::DeliverAfterOne404 { probe_ok: true }
                        );
                        if !auth_ok || !probe_ok {
                            (
                                "401 Unauthorized",
                                "application/json",
                                br#"{"code":"unauthenticated","message":"invalid token"}"#.to_vec(),
                            )
                        } else {
                            let resp = GetSandAccessStatusResponse {
                                state: SandAccessState::Granted,
                                purchase_channel: SandPurchaseChannel::ManageOnWeb,
                                block_reason: SandAccessBlockReason::None,
                                can_skip_onboarding: true,
                                is_unified: true,
                                billing_brand: SandBillingBrand::Grok,
                                ..GetSandAccessStatusResponse::default()
                            };
                            ("200 OK", "application/proto", resp.encode())
                        }
                    } else if path == RPC_GET_GROK_BOT_RUNTIME_CAPABILITIES {
                        let probe_ok = matches!(
                            behavior,
                            MockGrokBotBehavior::DeliverAfterOne404 { probe_ok: true }
                        );
                        if !auth_ok || !probe_ok {
                            (
                                "401 Unauthorized",
                                "application/json",
                                br#"{"code":"unauthenticated","message":"invalid token"}"#.to_vec(),
                            )
                        } else {
                            let resp = GetGrokBotRuntimeCapabilitiesResponse {
                                capabilities: Some(GrokBotRuntimeCapabilities {
                                    durable_identity_enabled: true,
                                    temporal_creation_enabled: true,
                                    ..GrokBotRuntimeCapabilities::default()
                                }),
                            };
                            ("200 OK", "application/proto", resp.encode())
                        }
                    } else if path == RPC_AVAILABLE_MODELS {
                        let resp = AvailableModelsResponse {
                            model_names: vec!["grok-4.5".to_owned()],
                            models: vec![AvailableModel {
                                name: "grok-4.5".to_owned(),
                                default_on: true,
                                supports_agent: Some(true),
                                context_token_limit: Some(256_000),
                                client_display_name: Some("Grok 4.5".to_owned()),
                                ..AvailableModel::default()
                            }],
                            ..AvailableModelsResponse::default()
                        };
                        ("200 OK", "application/proto", resp.encode())
                    } else {
                        ("404 Not Found", "application/json", b"{}".to_vec())
                    };

                    let response_head = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(response_head.as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        (format!("http://{addr}"), handle)
    }

    #[tokio::test]
    async fn grok_bot_pkce_interrupt_during_probe_keeps_the_saved_login() {
        assert_post_login_interrupt(None).await;
    }

    #[tokio::test]
    async fn grok_bot_pkce_interrupt_during_final_reload_preserves_disabled_verdict() {
        assert_post_login_interrupt(Some(false)).await;
    }

    #[tokio::test]
    async fn grok_bot_pkce_interrupt_during_final_reload_preserves_successful_verdict() {
        assert_post_login_interrupt(Some(true)).await;
    }

    async fn assert_post_login_interrupt(verdict: Option<bool>) {
        let paths = state("grok-bot-pkce-post-login-cancel");
        let started = Arc::new(tokio::sync::Notify::new());
        let (endpoint, server) = spawn_mock_grok_bot_server(
            make_test_jwt("synthetic@example.com"),
            if let Some(probe_ok) = verdict {
                MockGrokBotBehavior::HoldSecondGatewayReload {
                    started: Arc::clone(&started),
                    probe_ok,
                }
            } else {
                MockGrokBotBehavior::HoldPostLoginProbe {
                    started: Arc::clone(&started),
                }
            },
        )
        .await;
        let registry = load_local_registry(&paths).unwrap();
        let id = ProviderId::try_new("grok-bot-2").unwrap();
        let mut profile =
            liftgate_provider_instances::new_instance(id.clone(), ProviderDriverKind::GrokBot);
        let link = if verdict.is_some() {
            let addr = endpoint.strip_prefix("http://").unwrap().parse().unwrap();
            GatewayLink::Local(crate::client::GatewayClient::new(addr, None))
        } else {
            GatewayLink::Offline
        };
        profile.endpoint = Some(endpoint);
        let mut login_args = args("grok-bot-2", Some("grok_bot"));
        login_args.no_test = false;
        let session_id = LoginSessionId::new();
        let opened = LoginStatus::waiting(&id, ProviderDriverKind::GrokBot, true);
        login::save(paths.root(), &session_id, &opened).unwrap();
        let session = Session::open(&paths, Some(session_id.as_str()));
        let run = LoginRun {
            state_paths: &paths,
            link: &link,
            reg: &registry,
            args: &login_args,
            session: &session,
            new_instance: true,
            on_browser_login: None,
            open_browser: false,
            pkce_poll_options: fast_pkce_opts(),
            cancel_poll_interval: Duration::from_millis(20),
        };
        let interrupt = async {
            started.notified().await;
            assert_eq!(
                login::load(paths.root(), &session_id).unwrap().state,
                LoginState::Testing,
                "the dashboard must not get a terminal status during reload or probe",
            );
        };
        let result = tokio::time::timeout(
            Duration::from_secs(1),
            run.run_with_interrupt(profile, SecretInput::Stdin, interrupt),
        )
        .await
        .expect("must not wait for the unfinished probe");
        let err = result.expect_err("post-login validation was interrupted");
        session.record_error(&err);
        let status = login::load(paths.root(), &session_id).unwrap();
        let message = status.message.unwrap();
        if let Some(probe_ok) = verdict {
            assert!(matches!(err, CliError::LoginReloadInterrupted { .. }));
            if probe_ok {
                assert_eq!(status.state, LoginState::VerifiedReloadUnconfirmed);
                assert!(status.state.is_final());
            } else {
                assert_eq!(status.state, LoginState::Disabled);
                assert!(message.contains("synthetic verification failed"));
            }
            assert!(message.contains("final gateway reload"));
            assert!(err.to_string().contains("final gateway reload"));
        } else {
            assert!(matches!(err, CliError::LoginChecksInterrupted { .. }));
            assert_eq!(status.state, LoginState::SavedUnverified);
            assert!(message.contains("saved locally"));
            assert!(message.contains("not confirmed"));
        }
        let reloaded = load_local_registry(&paths).unwrap();
        let saved = reloaded
            .profile(&id)
            .expect("completed login is still persisted");
        assert_eq!(saved.auth, ApiKeySource::Stored);
        assert_eq!(saved.enabled, verdict != Some(false));
        assert!(saved.verified_ms.is_none());
        assert!(reloaded.has_stored_key(&id));
        server.abort();
    }

    #[tokio::test]
    async fn grok_bot_pkce_login_creates_instance_stores_vault_and_verifies_via_probe() {
        let paths = state("grok-bot-pkce-ok");
        let jwt = make_test_jwt("alice@example.com");
        let (endpoint, server) = spawn_mock_grok_bot_server(
            jwt.clone(),
            MockGrokBotBehavior::DeliverAfterOne404 { probe_ok: true },
        )
        .await;

        let reg = load_local_registry(&paths).unwrap();
        let id = ProviderId::try_new("grok-bot-2").unwrap();
        let mut profile =
            liftgate_provider_instances::new_instance(id.clone(), ProviderDriverKind::GrokBot);
        profile.endpoint = Some(endpoint.clone());

        let mut login_args = args("grok-bot-2", Some("grok_bot"));
        login_args.no_test = false;
        let session = Session::open(&paths, None);
        let seen_prompt = std::sync::Mutex::new(None::<(String, String, bool)>);
        let hook = |prompt: &BrowserLoginPrompt<'_>| {
            *seen_prompt.lock().unwrap() = Some((
                prompt.provider_id.to_owned(),
                prompt.login_url.to_owned(),
                prompt.browser_opened,
            ));
        };

        let report = LoginRun {
            state_paths: &paths,
            link: &GatewayLink::Offline,
            reg: &reg,
            args: &login_args,
            session: &session,
            new_instance: true,
            on_browser_login: Some(&hook),
            open_browser: false,
            pkce_poll_options: fast_pkce_opts(),
            cancel_poll_interval: Duration::from_millis(20),
        }
        .run(profile, SecretInput::Stdin)
        .await
        .unwrap();

        assert!(report.created);
        assert!(report.enabled);
        assert!(report.auth_source.contains("alice@example.com"));
        let test_row = report.test.as_ref().expect("post-login probe ran");
        assert!(test_row.ok, "probe failed: {test_row:?}");

        let (seen_id, seen_url, opened) = seen_prompt.lock().unwrap().clone().expect("hook called");
        assert_eq!(seen_id, "grok-bot-2");
        assert!(!opened);
        assert!(seen_url.starts_with(&format!("{endpoint}/loginDeepControl?")));
        assert!(seen_url.contains("challenge="));
        assert!(seen_url.contains("redirectTarget=sand"));

        let reloaded = load_local_registry(&paths).unwrap();
        let saved = reloaded.profile(&id).expect("grok-bot-2 persisted");
        assert_eq!(saved.auth, ApiKeySource::Stored);
        assert!(saved.enabled);
        assert!(saved.verified_ms.is_some());

        let resolved = reloaded
            .resolve_instance(
                &id,
                liftgate_types::provider::ProviderRouteSource::Path,
                None,
                None,
            )
            .unwrap();
        let raw_vault = resolved.api_key.as_deref().expect("vault json stored");
        let parsed =
            liftgate_grok_bot_auth::StoredGrokBotCredentials::parse_vault_value(raw_vault).unwrap();
        assert_eq!(parsed.access_token, jwt);
        assert_eq!(parsed.refresh_token.as_deref(), Some("rt_mock_pkce_1"));
        assert_eq!(parsed.team_id, Some(42));
        assert_eq!(parsed.email.as_deref(), Some("alice@example.com"));

        // Offline `lg provider test grok-bot-2` succeeds against the mock endpoint as well.
        let test_report = test_providers(&paths, &GatewayLink::Offline, Some("grok-bot-2"), false)
            .await
            .unwrap();
        assert_eq!(test_report.results.len(), 1);
        assert!(test_report.results[0].ok);

        server.abort();
        let _ = std::fs::remove_dir_all(paths.root());
    }

    #[tokio::test]
    async fn grok_bot_pkce_login_switches_builtin_to_stored_and_disables_failing_new_instance() {
        let paths = state("grok-bot-pkce-builtin");
        let jwt = make_test_jwt("bob@example.com");
        let (ok_endpoint, ok_server) = spawn_mock_grok_bot_server(
            jwt.clone(),
            MockGrokBotBehavior::DeliverAfterOne404 { probe_ok: true },
        )
        .await;
        let (fail_endpoint, fail_server) = spawn_mock_grok_bot_server(
            jwt,
            MockGrokBotBehavior::DeliverAfterOne404 { probe_ok: false },
        )
        .await;

        // Point built-in `grok-bot` at the mock endpoint (initially ApiKeySource::None).
        let reg = load_local_registry(&paths).unwrap();
        let mut builtin = reg.profile(&ProviderId::grok_bot()).unwrap();
        assert_eq!(builtin.auth, ApiKeySource::None);
        builtin.endpoint = Some(ok_endpoint);
        reg.upsert_provider(builtin, None).unwrap();

        let mut login_args = args("grok-bot", None);
        login_args.no_test = false;
        let report = login_provider(
            &paths,
            &GatewayLink::Offline,
            login_args,
            SecretInput::Stdin,
            None,
        )
        .await
        .unwrap();
        assert!(!report.created);
        assert!(report.enabled);
        assert!(report.test.as_ref().is_some_and(|row| row.ok));
        let after_builtin = load_local_registry(&paths)
            .unwrap()
            .profile(&ProviderId::grok_bot())
            .unwrap();
        assert_eq!(after_builtin.auth, ApiKeySource::Stored);
        assert!(after_builtin.verified_ms.is_some());

        // A new non-default instance whose post-login probe fails is disabled by `settle`.
        let reg2 = load_local_registry(&paths).unwrap();
        let fail_id = ProviderId::try_new("grok-bot-fail").unwrap();
        let mut fail_prof =
            liftgate_provider_instances::new_instance(fail_id.clone(), ProviderDriverKind::GrokBot);
        fail_prof.endpoint = Some(fail_endpoint);
        let mut fail_args = args("grok-bot-fail", Some("grok_bot"));
        fail_args.no_test = false;
        let session = Session::open(&paths, None);
        let fail_report = LoginRun {
            state_paths: &paths,
            link: &GatewayLink::Offline,
            reg: &reg2,
            args: &fail_args,
            session: &session,
            new_instance: true,
            on_browser_login: None,
            open_browser: false,
            pkce_poll_options: fast_pkce_opts(),
            cancel_poll_interval: Duration::from_millis(20),
        }
        .run(fail_prof, SecretInput::Stdin)
        .await
        .unwrap();
        assert!(fail_report.created);
        assert!(!fail_report.enabled);
        assert!(fail_report.test.as_ref().is_some_and(|row| !row.ok));
        assert!(
            !load_local_registry(&paths)
                .unwrap()
                .profile(&fail_id)
                .unwrap()
                .enabled
        );

        ok_server.abort();
        fail_server.abort();
        let _ = std::fs::remove_dir_all(paths.root());
    }

    #[tokio::test]
    async fn grok_bot_pkce_login_cancels_cleanly_from_dashboard_session_without_creating_instance()
    {
        let paths = state("grok-bot-pkce-cancel");
        let jwt = make_test_jwt("cancel@example.com");
        let (endpoint, server) =
            spawn_mock_grok_bot_server(jwt, MockGrokBotBehavior::AlwaysPending404).await;

        let sid = LoginSessionId::new();
        let id = ProviderId::try_new("grok-bot-cancel").unwrap();
        login::save(
            paths.root(),
            &sid,
            &LoginStatus::waiting(&id, ProviderDriverKind::GrokBot, true),
        )
        .unwrap();

        let cancel_root = paths.root().to_path_buf();
        let cancel_sid = sid.clone();
        let canceller = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(40)).await;
            login::cancel(&cancel_root, &cancel_sid).unwrap();
        });

        let reg = load_local_registry(&paths).unwrap();
        let mut profile =
            liftgate_provider_instances::new_instance(id.clone(), ProviderDriverKind::GrokBot);
        profile.endpoint = Some(endpoint);
        let mut login_args = args("grok-bot-cancel", Some("grok_bot"));
        login_args.cli = true;
        login_args.session = Some(sid.as_str().to_owned());
        let session = Session::open(&paths, login_args.session.as_deref());

        let outcome = LoginRun {
            state_paths: &paths,
            link: &GatewayLink::Offline,
            reg: &reg,
            args: &login_args,
            session: &session,
            new_instance: true,
            on_browser_login: None,
            open_browser: false,
            pkce_poll_options: fast_pkce_opts(),
            cancel_poll_interval: Duration::from_millis(15),
        }
        .run(profile, SecretInput::Stdin)
        .await;

        let err = outcome.unwrap_err();
        assert!(matches!(err, CliError::LoginCancelled { .. }), "{err:?}");
        session.record(LoginState::Cancelled, Some(err.to_string()));
        let recorded = login::load(paths.root(), &sid).unwrap();
        assert_eq!(recorded.state, LoginState::Cancelled);

        // Instance was never created in providers.json or credentials.json.
        let reloaded = load_local_registry(&paths).unwrap();
        assert!(reloaded.profile(&id).is_none());
        assert!(!reloaded.has_stored_key(&id));

        let _ = canceller.await;
        server.abort();
        let _ = std::fs::remove_dir_all(paths.root());
    }

    #[tokio::test]
    async fn grok_bot_login_supports_env_and_validated_stored_token_and_rejects_malformed() {
        let paths = state("grok-bot-env-and-token");
        let jwt = make_test_jwt("token@example.com");

        // 1. `--env VAR` binds ApiKeySource::Env without triggering PKCE.
        let mut env_args = args("grok-bot-env", Some("grok_bot"));
        env_args.env = Some("MY_GROK_BOT_TOKEN".to_owned());
        let env_report = login_provider(
            &paths,
            &GatewayLink::Offline,
            env_args,
            SecretInput::Stdin,
            None,
        )
        .await
        .unwrap();
        assert!(env_report.created);
        let env_id = ProviderId::try_new("grok-bot-env").unwrap();
        assert_eq!(
            load_local_registry(&paths)
                .unwrap()
                .profile(&env_id)
                .unwrap()
                .auth,
            ApiKeySource::Env {
                var: "MY_GROK_BOT_TOKEN".to_owned()
            }
        );

        // 2. Explicit SecretInput::Provided accepts raw Bearer JWT and normalizes to vault JSON.
        let tok_report = login_provider(
            &paths,
            &GatewayLink::Offline,
            args("grok-bot-tok", Some("grok_bot")),
            SecretInput::Provided(format!("Bearer {jwt}")),
            None,
        )
        .await
        .unwrap();
        assert!(tok_report.created);
        let tok_id = ProviderId::try_new("grok-bot-tok").unwrap();
        let resolved = load_local_registry(&paths)
            .unwrap()
            .resolve_instance(
                &tok_id,
                liftgate_types::provider::ProviderRouteSource::Path,
                None,
                None,
            )
            .unwrap();
        let stored = liftgate_grok_bot_auth::StoredGrokBotCredentials::parse_vault_value(
            resolved.api_key.as_deref().unwrap(),
        )
        .unwrap();
        assert_eq!(stored.access_token, jwt);
        assert_eq!(stored.email.as_deref(), Some("token@example.com"));

        // 3. Malformed credential JSON is rejected cleanly without creating the instance.
        let bad_err = login_provider(
            &paths,
            &GatewayLink::Offline,
            args("grok-bot-bad", Some("grok_bot")),
            SecretInput::Provided("{not-valid-json".to_owned()),
            None,
        )
        .await
        .unwrap_err();
        assert!(
            matches!(
                bad_err,
                CliError::GrokBotAuth {
                    source: liftgate_grok_bot_auth::GrokBotAuthError::VaultMalformed { .. },
                    ..
                }
            ),
            "{bad_err:?}"
        );
        assert!(
            load_local_registry(&paths)
                .unwrap()
                .profile(&ProviderId::try_new("grok-bot-bad").unwrap())
                .is_none()
        );

        let _ = std::fs::remove_dir_all(paths.root());
    }
}
