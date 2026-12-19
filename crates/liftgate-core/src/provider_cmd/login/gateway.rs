//! The dashboard's sign-ins, which the gateway runs itself: headless, with the CLI's prompts and
//! OAuth links on the page and no terminal window on the gateway's host.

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
    /// The runtime sign-ins run on (the launcher is called off its workers).
    pub runtime: tokio::runtime::Handle,
}

impl<B: AcpBackend> Clone for GatewaySignIns<B> {
    fn clone(&self) -> Self {
        Self {
            state_paths: self.state_paths.clone(),
            app: self.app.clone(),
            agy_bin: self.agy_bin.clone(),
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

    async fn prepare_agy_login(
        &self,
        guard: &liftgate_resource_budget::Permit,
    ) -> Result<(), CliError> {
        if self.app.prepare_agy_login(guard).await {
            Ok(())
        } else {
            Err(CliError::AgyMemoryBusy)
        }
    }

    async fn sync(&self, id: &ProviderId) -> GatewaySync {
        // The registry is already up to date. Independent accounts keep running.
        self.app.refresh_signed_in(id).await;
        GatewaySync::Reloaded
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
    /// Starts the sign-in `launch` asks for, headless in this gateway. Whether it started.
    pub(crate) fn start(&self, launch: LoginLaunch, controller: &ActiveLoginController) -> bool {
        let Some(driver) = self.driver_of(&launch) else {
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
        let pi_family = matches!(
            driver,
            ProviderDriverKind::PiRpc | ProviderDriverKind::OmpRpc
        );
        let request = SignInRequest {
            id: launch.provider_id.clone(),
            new_driver: launch.new_driver,
            want: want_of(&launch, driver),
            options: CliOptions {
                no_browser: launch.method == Some(LoginMethodKind::CliDeviceCode),
                pi_provider: pi_family
                    .then(|| launch.upstream_provider.clone())
                    .flatten(),
                pi_api_key: pi_family && launch.method == Some(LoginMethodKind::ApiKey),
                grok_account: (driver == ProviderDriverKind::GrokAcp)
                    .then(|| launch.upstream_provider.clone())
                    .flatten(),
                codebuddy_method: (driver == ProviderDriverKind::CodeBuddyAcp)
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
        let local = launch.local_account.is_some();
        let result = match launch.local_account {
            Some(login) => sign_in_local(&host, &session, &request, login, &mut surface)
                .await
                .map(drop),
            None => sign_in(&host, &session, request, &mut surface)
                .await
                .map(drop),
        };
        if let Err(err) = result {
            session.conclude_failure(&err, local);
        }
    }
}

/// What the page asked for: the CLI's own sign-in unless it chose a key or a variable (a key for
/// an API provider; Pi and Oh My Pi keep a key through their own sign-in). The gateway refuses a
/// variable method without a name.
fn want_of(launch: &LoginLaunch, driver: ProviderDriverKind) -> Want {
    match launch.method {
        Some(LoginMethodKind::EnvVar) => launch.env_var.clone().map_or(Want::Key, Want::Env),
        Some(LoginMethodKind::ApiKey)
            if !matches!(
                driver,
                ProviderDriverKind::PiRpc | ProviderDriverKind::OmpRpc
            ) =>
        {
            Want::Key
        }
        _ if driver.family() == liftgate_types::provider::ProviderFamily::StatelessHttp => {
            Want::Default
        }
        _ => Want::Cli,
    }
}
