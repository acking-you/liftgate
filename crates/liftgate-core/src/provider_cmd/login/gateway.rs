//! The dashboard's sign-ins, which the gateway runs itself: headless, with the CLI's prompts on
//! the page and no window on the gateway's host. CodeBuddy's own sign-in is a session the person
//! drives (`/login`), so it alone opens in a terminal on the host, running this installation's
//! `lg provider login --session`, which reports to the same session.

use std::sync::Arc;

use liftgate_login_runner::{ActiveLoginController, ActiveLoginSessionGuard};
use liftgate_server::acp_client::AcpBackend;
use liftgate_server::provider_runtime::ProviderRuntimeRegistry;
use liftgate_server::provider_runtime::login::LoginMethodKind;
use liftgate_server::routes::{AppState, LoginLaunch};

use super::surface::Surface;
use super::*;

/// What the gateway's sign-ins need.
pub(crate) struct GatewaySignIns<B: AcpBackend> {
    pub state_paths: StatePaths,
    pub app: AppState<B>,
    /// The `agy` binary this gateway runs.
    pub agy_bin: Option<PathBuf>,
    /// This installation's `lg`, for the sign-in that needs a terminal.
    pub exe: Option<PathBuf>,
    /// The directory that terminal starts in.
    pub terminal_cwd: PathBuf,
    /// The runtime sign-ins run on (the launcher is called off its workers).
    pub runtime: tokio::runtime::Handle,
}

impl<B: AcpBackend> Clone for GatewaySignIns<B> {
    fn clone(&self) -> Self {
        Self {
            state_paths: self.state_paths.clone(),
            app: self.app.clone(),
            agy_bin: self.agy_bin.clone(),
            exe: self.exe.clone(),
            terminal_cwd: self.terminal_cwd.clone(),
            runtime: self.runtime.clone(),
        }
    }
}

/// The gateway itself: its registry, its reload and its **Test**.
struct GatewayHost<'a, B: AcpBackend> {
    state_paths: &'a StatePaths,
    app: &'a AppState<B>,
    registry: Arc<ProviderRuntimeRegistry>,
}

impl<B: AcpBackend> SignInHost for GatewayHost<'_, B> {
    fn state_paths(&self) -> &StatePaths {
        self.state_paths
    }

    fn registry(&self) -> &ProviderRuntimeRegistry {
        &self.registry
    }

    async fn sync(&self) -> GatewaySync {
        match self.app.reload_providers() {
            Ok(_) => GatewaySync::Reloaded,
            Err(err) => {
                tracing::warn!(error = ?err, "failed to reload providers after a sign-in");
                GatewaySync::ReloadFailed
            }
        }
    }

    async fn test(&self, id: &ProviderId) -> ProviderTestRow {
        match self.app.test_provider(id).await {
            Ok(report) => ProviderTestRow {
                provider_id: id.as_str().to_owned(),
                ok: true,
                report: Some(report),
                error_kind: None,
                error: None,
            },
            Err(failure) => ProviderTestRow {
                provider_id: id.as_str().to_owned(),
                ok: false,
                report: None,
                error_kind: Some(failure.kind.to_owned()),
                error: Some(failure.error),
            },
        }
    }
}

impl<B: AcpBackend + 'static> GatewaySignIns<B> {
    /// Starts the sign-in `launch` asks for: headless in this gateway, or for CodeBuddy's own
    /// sign-in in a terminal on its host. Whether it started.
    pub(crate) fn start(&self, launch: LoginLaunch, controller: &ActiveLoginController) -> bool {
        let driver = self.driver_of(&launch);
        if driver == Some(ProviderDriverKind::CodeBuddyAcp) && wants_cli(launch.method) {
            return self.open_terminal(&launch);
        }
        let Some(driver) = driver else {
            return false;
        };
        let guard = controller.register(&launch.session);
        let this = self.clone();
        self.runtime
            .spawn(async move { this.run(launch, driver, guard).await });
        true
    }

    fn driver_of(&self, launch: &LoginLaunch) -> Option<ProviderDriverKind> {
        launch.new_driver.or_else(|| {
            self.app
                .telemetry
                .provider_registry()
                .profile(&launch.provider_id)
                .map(|p| p.driver)
        })
    }

    async fn run(
        self,
        launch: LoginLaunch,
        driver: ProviderDriverKind,
        guard: ActiveLoginSessionGuard,
    ) {
        let root = self.state_paths.root().to_path_buf();
        let status = login::load(&root, &launch.session).unwrap_or_else(|| {
            LoginStatus::waiting(&launch.provider_id, driver, launch.new_driver.is_some())
                .with_context(launch.method, launch.upstream_provider.clone())
        });
        let session = Session::new(
            root,
            Some((launch.session.clone(), status)),
            Some(guard.cancel_rx.clone()),
        );
        let host = GatewayHost {
            state_paths: &self.state_paths,
            app: &self.app,
            registry: self.app.telemetry.provider_registry(),
        };
        let request = SignInRequest {
            id: launch.provider_id.clone(),
            new_driver: launch.new_driver,
            want: want_of(&launch, driver),
            options: CliOptions {
                no_browser: launch.method == Some(LoginMethodKind::CliDeviceCode),
                pi_provider: (driver == ProviderDriverKind::PiRpc)
                    .then(|| launch.upstream_provider.clone())
                    .flatten(),
                pi_api_key: driver == ProviderDriverKind::PiRpc
                    && launch.method == Some(LoginMethodKind::ApiKey),
                grok_account: (driver == ProviderDriverKind::GrokAcp)
                    .then(|| launch.upstream_provider.clone())
                    .flatten(),
                agy_bin: self.agy_bin.clone(),
            },
            test: true,
        };
        let mut surface = Surface::Dashboard {
            guard,
            key: launch.api_key,
        };
        if let Err(err) = sign_in(&host, &session, request, &mut surface).await {
            session.conclude_failure(&err);
        }
    }

    /// Opens this installation's `lg provider login --cli --session <id>` in a terminal on the
    /// gateway's host.
    fn open_terminal(&self, launch: &LoginLaunch) -> bool {
        let Some(exe) = self.exe.clone() else {
            return false;
        };
        // The sign-in reads the saved proxies itself; only a start-up override is handed over,
        // through the environment so it never shows in a process listing.
        let env_set = self
            .app
            .telemetry
            .provider_registry()
            .startup_proxy()
            .map(|proxy| {
                let value = proxy.map_or_else(|| "off".to_owned(), |p| p.as_str().to_owned());
                ("LIFTGATE_GATEWAY_PROXY".to_owned(), value)
            })
            .into_iter()
            .collect();
        let mut args: Vec<std::ffi::OsString> = vec![
            "--state-dir".into(),
            self.state_paths.root().as_os_str().to_owned(),
            "provider".into(),
            "login".into(),
            launch.provider_id.as_str().into(),
        ];
        if let Some(driver) = launch.new_driver {
            args.push("--driver".into());
            args.push(driver.as_str().into());
        }
        args.push("--cli".into());
        args.push("--session".into());
        args.push(launch.session.as_str().into());
        let spec = crate::terminal::TerminalLaunchSpec {
            title: format!("Liftgate · sign in {}", launch.provider_id),
            program: exe,
            args,
            cwd: Some(self.terminal_cwd.clone()),
            env_set,
            env_remove: Vec::new(),
            cleanup_files: Vec::new(),
            hold_open_on_exit: true,
        };
        crate::terminal::spawn_in_system_terminal(&self.state_paths, &spec).is_ok()
    }
}

/// Whether the page asked for the CLI's own sign-in (its default for a CLI instance).
const fn wants_cli(method: Option<LoginMethodKind>) -> bool {
    !matches!(
        method,
        Some(LoginMethodKind::ApiKey | LoginMethodKind::EnvVar)
    )
}

/// What the page asked for: the CLI's own sign-in unless it chose a key or a variable (a key for
/// an API provider; Pi keeps a key through its own sign-in).
fn want_of(launch: &LoginLaunch, driver: ProviderDriverKind) -> Want {
    match launch.method {
        Some(LoginMethodKind::EnvVar) => launch
            .env_var
            .clone()
            .or_else(|| driver.default_api_key_env().map(str::to_owned))
            .map_or(Want::Key, Want::Env),
        Some(LoginMethodKind::ApiKey) if driver != ProviderDriverKind::PiRpc => Want::Key,
        _ if driver.family() == liftgate_types::provider::ProviderFamily::StatelessHttp => {
            Want::Default
        }
        _ => Want::Cli,
    }
}
