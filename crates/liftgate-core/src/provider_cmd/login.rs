//! Signing an instance in: `lg provider login`, and the dashboard's sign-ins, which the gateway
//! runs itself. Both take the same steps: the CLI's own sign-in (`agy`, Codex, Grok, CodeBuddy,
//! Pi), Cursor's browser sign-in (Grok Bot) or a key; a new instance is created only once that
//! succeeded; then the instance is tested and stays enabled only when the test passes.
//!
//! They differ in where the person takes part ([`Surface`]: the terminal `lg provider login`
//! runs in, or the dashboard page, which answers the CLI's prompts) and in what follows a change
//! ([`SignInHost`]: telling a running gateway, or being it). A run with a dashboard session
//! records each step under `<state root>/logins/` for the page to follow.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use liftgate_server::error::AcpError;
use liftgate_server::provider_runtime::login::{
    self, LoginFailureKind, LoginFailureStage, LoginSessionId, LoginState, LoginStatus,
};
use tokio::sync::watch;

use super::*;

mod cli;
mod gateway;
mod surface;

pub(crate) use gateway::GatewaySignIns;
use liftgate_local_accounts::{Account, Client as NativeClient, Login as NativeLogin, Pending};
use surface::Surface;

/// How the person wants an instance signed in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Want {
    /// The driver's usual way: the CLI's own sign-in for a new CLI instance, else a key.
    Default,
    /// The CLI's own sign-in (`--cli`).
    Cli,
    /// A key to store.
    Key,
    /// A key read from this environment variable (`--env`).
    Env(String),
}

/// What the CLI's own sign-in is asked to do.
#[derive(Clone, Debug, Default)]
pub(crate) struct CliOptions {
    /// Sign in without a browser on this computer: a device code (`codex` / `grok login
    /// --device-auth`), or Pi's `--no-browser` flow.
    pub no_browser: bool,
    /// Pi and Oh My Pi: the provider they sign in to (`pi auth login <provider>`,
    /// `omp login <provider>`).
    pub pi_provider: Option<String>,
    /// Pi and Oh My Pi: save an API key at the CLI's own key prompt.
    pub pi_api_key: bool,
    /// Grok: the account chosen on the page (`cursor` or `grok`), picked in its menu.
    pub grok_account: Option<String>,
    /// CodeBuddy: the site it signs in to (`internal`, `external`, `iOA`, `selfhosted`).
    pub codebuddy_method: Option<String>,
    /// The `agy` binary the gateway runs instances with.
    pub agy_bin: Option<PathBuf>,
}

/// One sign-in to run.
pub(crate) struct SignInRequest {
    pub id: ProviderId,
    /// A new instance of this driver, created only once its sign-in succeeds.
    pub new_driver: Option<ProviderDriverKind>,
    pub want: Want,
    pub options: CliOptions,
    /// Test the instance once signed in (a failing test disables it).
    pub test: bool,
}

/// Where a sign-in runs.
pub(crate) trait SignInHost: Sync {
    fn state_paths(&self) -> &StatePaths;
    fn registry(&self) -> &liftgate_server::provider_runtime::ProviderRuntimeRegistry;
    /// While the turn permit is held, release an idle worker for a CLI sign-in.
    fn prepare_agy_login(
        &self,
        guard: &liftgate_resource_budget::Permit,
    ) -> impl Future<Output = Result<(), CliError>> + Send;
    /// After the sign-in saved a change to `id`: the running gateway applies it.
    fn sync(&self, id: &ProviderId) -> impl Future<Output = GatewaySync> + Send;
    /// The instance's test, as **Test** runs it.
    fn test(&self, id: &ProviderId) -> impl Future<Output = ProviderTestRow> + Send;
}

/// `lg provider login`: through a running gateway, or on its own.
struct CliHost<'a> {
    state_paths: &'a StatePaths,
    link: &'a GatewayLink,
    reg: liftgate_server::provider_runtime::ProviderRuntimeRegistry,
}

impl SignInHost for CliHost<'_> {
    fn state_paths(&self) -> &StatePaths {
        self.state_paths
    }

    fn registry(&self) -> &liftgate_server::provider_runtime::ProviderRuntimeRegistry {
        &self.reg
    }

    async fn prepare_agy_login(
        &self,
        _guard: &liftgate_resource_budget::Permit,
    ) -> Result<(), CliError> {
        crate::agy_manager::prepare_local_agy_login(self.state_paths).await
    }

    async fn sync(&self, id: &ProviderId) -> GatewaySync {
        if matches!(self.link, GatewayLink::Offline) {
            // No gateway forgets the previous account's used-up quota and models: the next one to
            // start must not take them back from the files.
            let routing = self.reg.routing();
            for instance in self.reg.signed_in_instances(id) {
                routing.signed_in(&instance);
                self.reg.invalidate_catalog(&instance);
            }
            let _ = routing.flush_quota_cooldowns(liftgate_server::telemetry::unix_timestamp_ms());
            let _ = self.reg.flush_agy_catalogs();
        }
        self.link.sync_providers(Some(id)).await
    }

    fn test(&self, id: &ProviderId) -> impl Future<Output = ProviderTestRow> + Send {
        probe_one(self.link, Some(&self.reg), self.state_paths, id)
    }
}

/// The dashboard session a sign-in reports to. Reporting is best effort and never fails the run.
pub(crate) struct Session {
    root: PathBuf,
    opened: Option<(LoginSessionId, Mutex<LoginStatus>)>,
    /// The page's cancel, for a sign-in the gateway runs.
    cancel: Option<watch::Receiver<bool>>,
    /// Set once the instance exists: from then on a cancel no longer stops the sign-in.
    committed: AtomicBool,
    /// Set once the run recorded how it ended; an interrupt after that changes nothing.
    concluded: AtomicBool,
}

impl Session {
    fn new(
        root: PathBuf,
        opened: Option<(LoginSessionId, LoginStatus)>,
        cancel: Option<watch::Receiver<bool>>,
    ) -> Self {
        Self {
            root,
            opened: opened.map(|(id, status)| (id, Mutex::new(status))),
            cancel,
            committed: AtomicBool::new(false),
            concluded: AtomicBool::new(false),
        }
    }

    /// The session and a copy of its record, for a step that updates the record itself (then
    /// [`Self::put`]). A dashboard sign-in always has both: the gateway opens its session first.
    fn record_of(&self) -> Result<(LoginSessionId, LoginStatus), CliError> {
        let (id, status) = self.opened.as_ref().ok_or_else(|| CliError::StateIo {
            path: self.root.join("logins"),
            source: std::io::ErrorKind::NotFound.into(),
        })?;
        let status = status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        Ok((id.clone(), status))
    }

    /// Takes back the record a step updated (and saved).
    fn put(&self, updated: LoginStatus) {
        if let Some((_, status)) = &self.opened {
            *status
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = updated;
        }
    }

    /// Changes the session's record, and saves it unless the sign-in was cancelled (a cancel is
    /// its own mark, which the record must not hide).
    fn update(&self, change: impl FnOnce(&mut LoginStatus)) {
        let Some((id, status)) = &self.opened else {
            return;
        };
        let cancelled = self.cancelled();
        let mut status = status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        change(&mut status);
        if status.state == LoginState::Cancelled || !cancelled {
            let _ = login::save(&self.root, id, &status);
        }
    }

    /// Records `state`, explained by `message`.
    fn record(&self, state: LoginState, message: Option<String>) {
        if state.is_final() {
            self.concluded.store(true, Ordering::Relaxed);
        }
        self.update(|status| *status = status.clone().at(state, message));
    }

    fn concluded(&self) -> bool {
        self.concluded.load(Ordering::Relaxed)
    }

    /// Whether the sign-in was cancelled while it can still stop.
    fn cancelled(&self) -> bool {
        if self.committed.load(Ordering::Relaxed) {
            return false;
        }
        self.cancel.as_ref().is_some_and(|rx| *rx.borrow())
            || self
                .opened
                .as_ref()
                .is_some_and(|(id, _)| login::is_cancelled(&self.root, id))
    }

    /// The instance exists, signed in: a cancel no longer undoes that.
    fn commit(&self) {
        self.committed.store(true, Ordering::Relaxed);
    }

    fn is_committed(&self) -> bool {
        self.committed.load(Ordering::Relaxed)
    }

    /// Records how a failed run ended, unless it already did.
    fn conclude_failure(&self, err: &CliError, local: bool) {
        if self.concluded() {
            return;
        }
        let state = match err {
            CliError::LoginCancelled { .. } => LoginState::Cancelled,
            CliError::LoginNotVerified { .. } => LoginState::SavedUnverified,
            _ => LoginState::Failed,
        };
        // The page has no hint line: what to install is part of what it shows.
        let message = match err {
            CliError::LocalAccount(error) => error.to_string(),
            _ if local => local_failure(err).to_owned(),
            CliError::ProviderCliUnusable { id, cli, setup } => {
                format!("{}. {}", err.display_chain(), setup.hint(*cli, "lg", id))
            }
            _ => err.display_chain(),
        };
        self.update(|status| {
            if status.metrics.failure_kind.is_none() {
                let (stage, kind) = failure_of(err);
                status.metrics.set_failure(stage, kind, &message);
            }
        });
        self.record(state, Some(message));
    }
}

/// Where an error stopped a sign-in, for the session's metrics (when the step that failed did
/// not record more precisely).
fn failure_of(err: &CliError) -> (LoginFailureStage, LoginFailureKind) {
    use LoginFailureKind as Kind;
    use LoginFailureStage as Stage;
    match err {
        CliError::LoginCancelled { .. } => (Stage::UserAuth, Kind::Cancelled),
        CliError::ProviderExists { .. } => (Stage::Preflight, Kind::ProviderExists),
        CliError::AgyBinaryNotFound
        | CliError::HarnessNotFound { .. }
        | CliError::ProviderCliUnusable { .. } => (Stage::Preflight, Kind::BinaryNotFound),
        CliError::HarnessSpawn { source, .. } if source.kind() == std::io::ErrorKind::NotFound => {
            (Stage::Spawn, Kind::BinaryNotFound)
        }
        CliError::HarnessSpawn { .. } => (Stage::Spawn, Kind::SpawnFailed),
        CliError::AgySignInUnavailable { .. }
        | CliError::AgySignInShared { .. }
        | CliError::AgyHome { .. }
        | CliError::AcpInit {
            source: AcpError::NotIsolated { .. },
        } => (Stage::Preflight, Kind::IsolationUnavailable),
        CliError::AgySignInLeaked { .. } => (Stage::SignInVerify, Kind::IsolationUnavailable),
        CliError::ProviderNotSignedIn { .. } | CliError::AgyUsageNoAnswer => {
            (Stage::SignInVerify, Kind::NotSignedInAfterCli)
        }
        CliError::SignInCheckTimedOut { .. } => (Stage::SignInVerify, Kind::TimedOut),
        CliError::ProviderCliLoginFailed { .. } | CliError::HeadlessLogin { .. } => {
            (Stage::TokenExchange, Kind::CliExitedNonzero)
        }
        CliError::GrokBotAuth { .. } | CliError::EmptyApiKey | CliError::ReadApiKey { .. } => {
            (Stage::UserAuth, Kind::InvalidCredentials)
        }
        _ => (Stage::Preflight, Kind::InternalError),
    }
}

/// How an instance signs in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LoginMode {
    /// The CLI's own sign-in.
    Cli,
    /// Cursor's browser sign-in (Grok Bot).
    Browser,
    /// As the account of a browser the dashboard has paired (Gemini App).
    Paired,
    /// An environment variable or a stored key.
    Credential,
}

/// How long a browser that was just paired has to call.
const PAIRED: Duration = Duration::from_secs(10);

/// How often a browser sign-in looks for a cancel.
const CANCEL_POLL: Duration = Duration::from_millis(500);

pub(super) async fn login_provider(
    state_paths: &StatePaths,
    link: &GatewayLink,
    args: ProviderLoginArgs,
    secret: SecretInput,
    on_browser_login: Option<&BrowserLoginHook<'_>>,
) -> Result<ProviderLoginReport, CliError> {
    // A sign-in from the terminal reports to no dashboard session.
    let session = Session::new(state_paths.root().to_path_buf(), None, None);
    let outcome = async {
        link.require_local()?;
        let reg = load_local_registry(state_paths)?;
        let host = CliHost {
            state_paths,
            link,
            reg,
        };
        let new_driver = args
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
        let env = args.env.as_deref().map(str::trim).filter(|v| !v.is_empty());
        let request = SignInRequest {
            id: parse_provider_id(&args.id)?,
            new_driver,
            want: match env {
                _ if args.cli => Want::Cli,
                Some(var) => Want::Env(var.to_owned()),
                None => Want::Default,
            },
            options: CliOptions {
                no_browser: args.no_browser,
                pi_provider: args.pi_provider.clone(),
                pi_api_key: args.pi_api_key,
                grok_account: None,
                codebuddy_method: args.codebuddy_site.clone(),
                agy_bin: std::env::var_os("AGY_BIN")
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from),
            },
            test: !args.no_test,
        };
        let mut surface = Surface::Terminal {
            secret: Some(secret),
            on_browser_login,
        };
        sign_in(&host, &session, request, &mut surface).await
    }
    .await;
    if let Err(err) = &outcome {
        session.conclude_failure(err, false);
    }
    outcome
}

/// Local logins use a temporary correlation ID. A retry must never direct
/// the user to sign into that non-existent provider or reveal the staging path.
fn local_failure(error: &CliError) -> &'static str {
    match error {
        CliError::LoginCancelled { .. } => "Sign-in was cancelled.",
        CliError::SignInCheckTimedOut { .. } => "The sign-in check timed out.",
        CliError::AgyBinaryNotFound
        | CliError::HarnessNotFound { .. }
        | CliError::HarnessSpawn { .. }
        | CliError::ProviderCliUnusable { .. } => {
            "Check that the official CLI is installed and up to date."
        }
        CliError::InvalidPiProvider { .. } | CliError::InvalidOmpProvider { .. } => {
            "Choose a supported provider with `--upstream`."
        }
        CliError::AgySignInUnavailable { .. } | CliError::AgySignInShared { .. } => {
            "Antigravity cannot keep sign-ins separate here. Sign-in stopped."
        }
        CliError::AgySignInLeaked { .. } => {
            "Antigravity shared this login with another home. Check your default Antigravity account."
        }
        _ => "The official client did not confirm sign-in. No login was saved.",
    }
}

/// Native account creation never loads a provider vault, prepares a remote
/// gateway, changes a route or tests a chat model.
pub async fn add_local_account(
    state_paths: &StatePaths,
    login: NativeLogin,
    no_browser: bool,
    upstream: Option<String>,
) -> Result<Account, CliError> {
    let profile = login.session_profile();
    let session = Session::new(state_paths.root().to_owned(), None, None);
    let host = CliHost {
        state_paths,
        link: &GatewayLink::Offline,
        reg: ProviderRuntimeRegistry::in_memory(
            Default::default(),
            state_paths.resolve_effective_default_proxy(None, &state_paths.read_settings()?)?,
        ),
    };
    let mut options = CliOptions {
        no_browser,
        agy_bin: std::env::var_os("AGY_BIN")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from),
        ..Default::default()
    };
    match login.client {
        NativeClient::Pi | NativeClient::Omp => options.pi_provider = upstream,
        NativeClient::CodeBuddy => options.codebuddy_method = upstream,
        _ if upstream.is_some() => {
            return Err(CliError::NativeLaunch(
                "--upstream is for Pi, Oh My Pi and CodeBuddy",
            ));
        }
        NativeClient::Codex
        | NativeClient::CodexApp
        | NativeClient::Agy
        | NativeClient::AgyApp
        | NativeClient::Grok => {}
    }
    let request = SignInRequest {
        id: profile.id,
        new_driver: Some(profile.driver),
        want: Want::Cli,
        options,
        test: false,
    };
    let mut surface = Surface::Terminal {
        secret: None,
        on_browser_login: None,
    };
    let client = login.client.slug();
    let name = login.name.as_str().to_owned();
    sign_in_local(&host, &session, &request, login, &mut surface)
        .await
        .map_err(|error| match error {
            CliError::LocalAccount(_) | CliError::AgyMemoryBusy | CliError::AgyUsageNoAnswer => {
                error
            }
            _ => CliError::LocalSignIn {
                client,
                name,
                reason: local_failure(&error),
            },
        })
}

/// Both UI surfaces run the existing CLI adapter and its own verification.
/// Only the account index is published, after verification and cancellation.
async fn sign_in_local<H: SignInHost>(
    host: &H,
    session: &Session,
    request: &SignInRequest,
    login: NativeLogin,
    surface: &mut Surface<'_>,
) -> Result<Account, CliError> {
    let id = &request.id;
    if session.cancelled() {
        return Err(CliError::LoginCancelled { id: id.to_string() });
    }
    let profile = liftgate_provider_instances::new_instance(id.clone(), login.client.driver());
    let root = host.state_paths().root().to_owned();
    let stage =
        tokio::task::spawn_blocking(move || Pending::begin(&root, login.client, login.name))
            .await
            .map_err(|_| CliError::NativeLaunch("could not prepare a local login"))??;
    let run = LoginRun {
        host,
        session,
        new_instance: true,
        request,
    };
    session.update(|s| s.metrics.isolated_state_dir = true);
    session.record(LoginState::SigningIn, None);
    let verified = cli::cli_sign_in(&run, surface, &profile, Some(stage.home())).await?;
    if !verified {
        return Err(CliError::ProviderNotSignedIn { id: id.to_string() });
    }
    session.record(LoginState::Testing, None);
    if session.cancelled() {
        return Err(CliError::LoginCancelled { id: id.to_string() });
    }
    let cancel = session.cancel.clone();
    let staged = tokio::task::spawn_blocking(move || {
        stage.publish(|| cancel.is_some_and(|signal| *signal.borrow()))
    })
    .await
    .map_err(|_| CliError::NativeLaunch("could not save the local login"))?;
    let account = staged.map_err(|error| match error {
        liftgate_local_accounts::Error::Cancelled => {
            CliError::LoginCancelled { id: id.to_string() }
        }
        other => other.into(),
    })?;
    session.commit();
    session.record(LoginState::Ready, None);
    Ok(account)
}

/// Runs `request` to its end on `host`, with the person at `surface`.
async fn sign_in<H: SignInHost>(
    host: &H,
    session: &Session,
    request: SignInRequest,
    surface: &mut Surface<'_>,
) -> Result<ProviderLoginReport, CliError> {
    let id = request.id.clone();
    let existing = host.registry().profile(&id);
    let new_instance = existing.is_none();
    let profile = match (existing, request.new_driver) {
        // A new instance is signed in, never one over an existing one.
        (Some(_), Some(_)) => return Err(CliError::ProviderExists { id: id.to_string() }),
        (Some(profile), None) if profile.local_account.is_some() => {
            return Err(super::registry_error(
                liftgate_server::provider_runtime::ProviderRegistryError::LocalAccountBinding,
            ));
        }
        (Some(profile), None) => profile,
        (None, Some(driver)) => liftgate_provider_instances::new_instance(id, driver),
        (None, None) => return Err(unknown_provider(&id)),
    };
    LoginRun {
        host,
        session,
        new_instance,
        request: &request,
    }
    .run(profile, surface)
    .await
}

/// A new instance's directory, made by its own sign-in (`claim`): removed again unless the
/// sign-in saved the instance, so nothing is left that a later instance could adopt, and only
/// while it is still this sign-in's (a cancel may have removed it, and a retry made it again).
struct NewInstanceDir<'a> {
    dir: Option<PathBuf>,
    claim: String,
    reg: &'a liftgate_server::provider_runtime::ProviderRuntimeRegistry,
    id: ProviderId,
}

impl NewInstanceDir<'_> {
    fn keep(&mut self) {
        if let Some(dir) = self.dir.take() {
            liftgate_provider_instances::release_instance_dir(&dir);
        }
    }
}

impl Drop for NewInstanceDir<'_> {
    fn drop(&mut self) {
        // Only a directory no saved profile names: the gateway may have saved it a moment ago.
        if let Some(dir) = self.dir.take()
            && self.reg.profile(&self.id).is_none()
        {
            liftgate_provider_instances::remove_claimed_instance_dir(&dir, &self.claim);
        }
    }
}

struct LoginRun<'a, H: SignInHost> {
    host: &'a H,
    session: &'a Session,
    new_instance: bool,
    request: &'a SignInRequest,
}

impl<H: SignInHost> LoginRun<'_, H> {
    async fn run(
        &self,
        profile: ProviderProfileConfig,
        surface: &mut Surface<'_>,
    ) -> Result<ProviderLoginReport, CliError> {
        let id = profile.id.to_string();
        // Cancelled before it started: nothing has started yet.
        if self.session.cancelled() {
            return Err(CliError::LoginCancelled { id });
        }
        let reg = self.host.registry();
        if self.new_instance && !reg.can_create(&profile).map_err(registry_error)? {
            return Err(CliError::ProviderExists { id });
        }
        let mode = self.login_mode(&profile, surface)?;
        // CodeBuddy's sign-in talks to its CLI over pipes, so that CLI takes no Ctrl-C either.
        let no_cli_in_terminal = mode == LoginMode::Browser
            || (mode == LoginMode::Cli && profile.driver == ProviderDriverKind::CodeBuddyAcp);
        if !no_cli_in_terminal || !surface.is_terminal() {
            return self.run_inner(profile, mode, surface).await;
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
            outcome = self.run_inner(profile, mode, surface) => outcome,
        }
    }

    async fn run_inner(
        &self,
        mut profile: ProviderProfileConfig,
        mode: LoginMode,
        surface: &mut Surface<'_>,
    ) -> Result<ProviderLoginReport, CliError> {
        let reg = self.host.registry();
        let id = profile.id.clone();
        let dir = if profile.driver == ProviderDriverKind::ClaudeCode {
            reg.checked_data_dir(&profile).map_err(registry_error)?
        } else {
            reg.resolved_data_dir(&profile)
        };
        let mut made_dir = NewInstanceDir {
            dir: None,
            claim: uuid::Uuid::new_v4().simple().to_string(),
            reg,
            id: id.clone(),
        };
        if mode == LoginMode::Cli
            && let Some(dir) = &dir
        {
            // A new instance's directory is made by its own sign-in: one already there is
            // another sign-in's, of the same ID, that got there first.
            // Only a directory the gateway chose is the sign-in's to remove, and so marked.
            let removable = profile.uses_default_isolated_dir();
            let made = if self.new_instance {
                liftgate_provider_instances::claim_instance_dir(
                    dir,
                    removable.then_some(made_dir.claim.as_str()),
                )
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
            if self.new_instance && removable {
                made_dir.dir = Some(dir.clone());
            }
        }
        let proxy = reg.effective_proxy_for(&profile);
        let claim = made_dir.dir.is_some().then(|| made_dir.claim.clone());
        self.session.update(|status| {
            status.metrics.proxy_used = proxy.is_some();
            status.metrics.isolated_state_dir = dir.is_some();
            status.instance_dir_claim = claim;
        });
        // From here on the directory is this sign-in's to fill, or to remove when it fails.
        self.session.record(LoginState::SigningIn, None);
        let mut secret_to_store = None;
        let auth_source = match mode {
            LoginMode::Cli => {
                if !cli::cli_sign_in(self, surface, &profile, dir.as_deref()).await? {
                    return Err(CliError::ProviderNotSignedIn { id: id.to_string() });
                }
                if matches!(
                    profile.driver,
                    ProviderDriverKind::CodexAppServer
                        | ProviderDriverKind::GrokAcp
                        | ProviderDriverKind::CodeBuddyAcp
                ) && !self.new_instance
                {
                    select_cli_auth(reg, profile.clone())?;
                }
                format!(
                    "{}{} login",
                    if dir.is_some() { "isolated " } else { "" },
                    profile.driver.default_binary_name().unwrap_or("CLI")
                )
            }
            LoginMode::Browser => {
                secret_to_store = Some(self.browser_sign_in(&profile, surface).await?);
                profile.auth = ApiKeySource::Stored;
                "Cursor browser sign-in".to_owned()
            }
            LoginMode::Paired => {
                let browser = self.host.registry();
                let browser = browser.browser();
                // The extension asks for its first job right after it was paired.
                let paired = async {
                    while browser.connected().is_none() {
                        tokio::time::sleep(CANCEL_POLL).await;
                    }
                };
                let _ = tokio::time::timeout(PAIRED, paired).await;
                profile.auth = ApiKeySource::None;
                "the browser".to_owned()
            }
            LoginMode::Credential => {
                if let Want::Env(var) = &self.request.want {
                    profile.auth = ApiKeySource::Env { var: var.clone() };
                } else {
                    let key = surface.read_key(self.session, &profile).await?;
                    profile.auth = ApiKeySource::Stored;
                    secret_to_store = Some(stored_secret(&profile, key)?);
                }
                profile.auth.summary_label()
            }
        };
        // `testing` is past cancelling: a cancel from now on is answered with it. Recorded before
        // the last check, so a cancel either lands before it (and nothing is kept) or is
        // answered `testing` (and the sign-in stands, unless the check below still catches it).
        if self.request.test {
            self.session.record(LoginState::Testing, None);
        }
        if self.session.cancelled() {
            return Err(CliError::LoginCancelled { id: id.to_string() });
        }
        if self.new_instance {
            let created = reg
                .create_signed_in(profile.clone(), secret_to_store)
                .map_err(registry_error)?;
            if !created {
                return Err(CliError::ProviderExists { id: id.to_string() });
            }
            // A cancel signalled while the instance was saved takes it out again.
            if self.session.cancelled() {
                let _ = reg.remove_provider(&id);
                let _ = self.host.sync(&id).await;
                return Err(CliError::LoginCancelled { id: id.to_string() });
            }
        } else if mode != LoginMode::Cli {
            // Only the sign-in changes: edits made while it ran stay, and an instance removed
            // meanwhile stays removed.
            reg.set_sign_in(&id, profile.auth.clone(), secret_to_store)
                .map_err(registry_error)?;
        }
        made_dir.keep();
        let _ = liftgate_resumable_sessions::forget_provider_in_file(
            &self.host.state_paths().resumable_sessions_file(),
            id.as_str(),
        );
        self.session.commit();
        let mut sync = self.host.sync(&id).await;
        let mut note = None;
        let test = if self.request.test {
            let started = std::time::Instant::now();
            let row = self.host.test(&id).await;
            let models = row.report.as_ref().and_then(|r| r.models_discovered);
            self.session.update(|status| {
                status.metrics.phases.verification_ms =
                    Some(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX));
                status.metrics.models_discovered = models;
                if let Some(error) = row.error.as_deref().filter(|_| !row.ok) {
                    status.metrics.set_failure(
                        LoginFailureStage::ConnectivityProbe,
                        LoginFailureKind::ProbeFailed,
                        error,
                    );
                }
            });
            // The gateway probe already publishes a successful verification.
            // Only a changed enabled flag needs another sync. Otherwise a
            // second reset would discard the fresh catalog and warm worker.
            let sync_verdict = !row.ok
                || reg.profile(&id).is_some_and(|p| !p.enabled)
                || matches!(sync, GatewaySync::ReloadFailed);
            let (state, message) = self.settle(&id, &row)?;
            if state == LoginState::Failed {
                note.clone_from(&message);
            }
            // The verdict stands even if the reload below is interrupted.
            self.session.record(state, message);
            if sync_verdict {
                sync = self.host.sync(&id).await;
            }
            Some(row)
        } else {
            self.session
                .record(LoginState::Ready, Some("not tested".to_owned()));
            None
        };
        Ok(ProviderLoginReport {
            provider_id: id.as_str().to_owned(),
            auth_source,
            sync,
            test,
            created: self.new_instance,
            enabled: reg.profile(&id).is_some_and(|p| p.enabled),
            note,
        })
    }

    /// agy and Pi always sign in through their CLI; Codex, Grok and CodeBuddy do when asked
    /// and, as new instances, unless given a key or a variable; Grok Bot in the browser, unless
    /// given a key or a variable; API providers take a key. Gemini App works in a browser the
    /// dashboard has paired.
    fn login_mode(
        &self,
        profile: &ProviderProfileConfig,
        surface: &Surface<'_>,
    ) -> Result<LoginMode, CliError> {
        let want = &self.request.want;
        match profile.driver {
            ProviderDriverKind::ClaudeCode
                if matches!(want, Want::Key | Want::Env(_)) || surface.key_given() =>
            {
                Err(registry_error(ProviderRegistryError::ClaudeCodeIsolation))
            }
            ProviderDriverKind::ClaudeCode if !surface.is_terminal() => {
                Err(CliError::NativeLaunch(
                    "Complete Claude Code setup in the terminal on the gateway host",
                ))
            }
            ProviderDriverKind::ClaudeCode
            | ProviderDriverKind::AgyAcp
            | ProviderDriverKind::PiRpc
            | ProviderDriverKind::OmpRpc => Ok(LoginMode::Cli),
            ProviderDriverKind::CodexAppServer
                if *want == Want::Cli && profile.codex_base_url().is_some() =>
            {
                Err(CliError::AddressNeedsKey {
                    id: profile.id.as_str().to_owned(),
                })
            }
            ProviderDriverKind::CodexAppServer
            | ProviderDriverKind::GrokAcp
            | ProviderDriverKind::CodeBuddyAcp => Ok(match want {
                Want::Cli => LoginMode::Cli,
                Want::Default if self.new_instance => LoginMode::Cli,
                Want::Default | Want::Key | Want::Env(_) => LoginMode::Credential,
            }),
            ProviderDriverKind::GeminiApp if surface.is_terminal() => {
                Err(CliError::ConnectsInDashboard {
                    id: profile.id.as_str().to_owned(),
                })
            }
            ProviderDriverKind::GeminiApp => Ok(LoginMode::Paired),
            ProviderDriverKind::GrokBot => Ok(match want {
                Want::Key | Want::Env(_) => LoginMode::Credential,
                Want::Default if surface.key_given() => LoginMode::Credential,
                Want::Default | Want::Cli => LoginMode::Browser,
            }),
            ProviderDriverKind::OpenAiResponses
            | ProviderDriverKind::AnthropicMessages
            | ProviderDriverKind::GoogleGemini => match want {
                Want::Cli => Err(CliError::ProviderCliLoginUnsupported {
                    id: profile.id.as_str().to_owned(),
                    driver: profile.driver.as_str(),
                }),
                Want::Default | Want::Key | Want::Env(_) => Ok(LoginMode::Credential),
            },
        }
    }

    /// Cursor's browser sign-in: shows (or opens) the sign-in page, then waits for it on the
    /// instance's endpoint. The vault value it signed in with.
    async fn browser_sign_in(
        &self,
        profile: &ProviderProfileConfig,
        surface: &mut Surface<'_>,
    ) -> Result<String, CliError> {
        let id = profile.id.as_str();
        // Checked before the page opens: the sign-in could not finish anyway.
        let api_url = profile.effective_endpoint().unwrap_or_default().trim();
        if !(api_url.starts_with("https://") || api_url.starts_with("http://")) {
            return Err(CliError::GrokBotAuth {
                id: id.to_owned(),
                source: liftgate_grok_bot_auth::GrokBotAuthError::InvalidEndpoint,
            });
        }
        let pkce = liftgate_grok_bot_auth::prepare_pkce_login();
        surface.show_browser_login(self.session, id, &pkce.login_url);
        let shown = std::time::Instant::now();
        let options = liftgate_grok_bot_auth::PkcePollOptions {
            proxy: self.host.registry().effective_proxy_for(profile),
            force_direct_proxy: profile.force_direct_proxy,
            ..liftgate_grok_bot_auth::PkcePollOptions::default()
        };
        let poll = liftgate_grok_bot_auth::poll_pkce_login(api_url, &pkce, &options);
        tokio::pin!(poll);
        loop {
            tokio::select! {
                biased;
                polled = &mut poll => {
                    self.session.update(|status| {
                        status.metrics.phases.user_interaction_ms =
                            Some(u64::try_from(shown.elapsed().as_millis()).unwrap_or(u64::MAX));
                    });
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

    /// A passing test enables the instance; a failing one disables it, except the default
    /// provider, which cannot be disabled and is reported instead.
    fn settle(
        &self,
        id: &ProviderId,
        row: &ProviderTestRow,
    ) -> Result<(LoginState, Option<String>), CliError> {
        let reg = self.host.registry();
        if row.ok {
            if reg.profile(id).is_some_and(|p| !p.enabled) {
                reg.set_provider_enabled(id, true).map_err(registry_error)?;
            }
            return Ok((LoginState::Ready, None));
        }
        let why = row
            .error
            .clone()
            .unwrap_or_else(|| "the test failed".to_owned());
        match reg.set_provider_enabled(id, false) {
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
}

/// The environment a CLI runs with for an instance: its state directory and its proxy.
pub(super) struct CliEnv {
    pub(super) set: Vec<(String, String)>,
    pub(super) remove: Vec<String>,
}

impl CliEnv {
    pub(super) fn of(
        profile: &ProviderProfileConfig,
        dir: Option<&Path>,
        proxy: Option<&ProxyUrl>,
    ) -> Self {
        let mut set = Vec::new();
        let mut remove = Vec::new();
        if let Some(dir) = dir {
            for var in liftgate_provider_instances::state_dir_vars(profile.driver) {
                set.push(((*var).to_owned(), dir.display().to_string()));
            }
            remove.extend(
                liftgate_provider_instances::isolated_login_remove_vars(profile.driver)
                    .map(str::to_owned),
            );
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

    pub(super) fn apply(&self, cmd: &mut tokio::process::Command) {
        for key in &self.remove {
            cmd.env_remove(key);
        }
        for (key, value) in &self.set {
            cmd.env(key, value);
        }
    }
}
