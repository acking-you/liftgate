//! Oh My Pi (`omp --mode rpc`) as the gateway runs it: the files its sessions start with, the
//! models an instance's sign-ins serve, and signing one of them out. What it shares with Pi is in
//! [`super::pi`].

use tokio::io::AsyncReadExt;

use liftgate_omp_catalog::{
    LIFTGATE_OMP_RPC_BRIDGE_MJS, LIFTGATE_OMP_RPC_CONFIG_YML, routable_models,
};
use liftgate_pi_catalog::{PiRpcModelDescriptor, is_valid_pi_provider_slug};
use liftgate_pi_setup::PiCli;
use liftgate_provider_stateful::stdio_rpc::RpcFraming;

use super::pi::{
    listed_models, models_to_entries, require_cli, session_cwd, session_file, signed_in_providers,
};
use super::*;

/// How long `omp models --json` may take.
const OMP_LIST_TIMEOUT: Duration = Duration::from_secs(20);
/// How long signing a provider's accounts out over `omp --mode rpc` may take.
const OMP_LOGOUT_TIMEOUT: Duration = Duration::from_secs(15);
/// The most `omp models --json` may print (an instance signed in to OpenRouter lists hundreds).
const OMP_LIST_MAX_BYTES: u64 = 8 * 1024 * 1024;
/// The largest line `omp --mode rpc` may answer a logout with.
const OMP_LOGOUT_MAX_LINE_BYTES: usize = 2 * 1024 * 1024;

/// `-e <bridge> --config <settings>`: the bridge extension and the settings a gateway session
/// overrides, both under `<state root>/omp/`. Custom arguments get them too: without the bridge
/// the caller's system prompt never reaches the model.
pub(super) fn session_args(state_root: Option<&Path>) -> Vec<String> {
    let file = |flag: &str, name, content| {
        session_file(state_root, "omp", name, content)
            .map_or_else(Vec::new, |path| vec![flag.to_owned(), path])
    };
    let mut args = file("-e", "liftgate-bridge.mjs", LIFTGATE_OMP_RPC_BRIDGE_MJS);
    args.extend(file(
        "--config",
        "liftgate-config.yml",
        LIFTGATE_OMP_RPC_CONFIG_YML,
    ));
    args
}

impl ProviderRuntimeRegistry {
    /// `omp`, started as a turn starts it (program, environment, directory), with `args`.
    async fn omp_command(
        &self,
        profile: &ProviderProfileConfig,
        api_key: Option<&str>,
        proxy: Option<&ProxyUrl>,
        args: Vec<String>,
    ) -> Result<StdioSpawnConfig, ProviderProbeError> {
        let data_dir = self.core.checked_data_dir(profile)?;
        Ok(StdioSpawnConfig {
            program: require_cli(PiCli::Omp, profile).await?,
            args,
            cwd: session_cwd(),
            env: stateful_child_env(profile, api_key, proxy, data_dir.as_deref()),
            env_remove: dispatch::inherited_key_envs(profile, api_key, data_dir.as_deref()),
            max_line_bytes: OMP_LOGOUT_MAX_LINE_BYTES,
            framing: RpcFraming::PiJsonl,
        })
    }

    /// `omp --mode rpc` with the files that a turn starts it with, so that it loads no more.
    async fn omp_rpc_command(
        &self,
        profile: &ProviderProfileConfig,
        api_key: Option<&str>,
        proxy: Option<&ProxyUrl>,
    ) -> Result<StdioSpawnConfig, ProviderProbeError> {
        let mut args = StatefulDialect::OmpRpc.default_args();
        args.extend(session_args(self.core.state_root().as_deref()));
        self.omp_command(profile, api_key, proxy, args).await
    }

    /// The chat models an Oh My Pi instance's sign-ins serve (Liftgate's own left out), as
    /// `omp models --json --no-extensions` lists them. A signed-out `omp --mode rpc` exits as it
    /// starts, so the listing is not asked of it.
    async fn list_omp_models(
        &self,
        profile: &ProviderProfileConfig,
        api_key: Option<&str>,
        proxy: Option<&ProxyUrl>,
    ) -> Result<(PathBuf, Vec<PiRpcModelDescriptor>), ProviderProbeError> {
        let args = ["models", "--json", "--no-extensions"].map(str::to_owned);
        let spawn = self
            .omp_command(profile, api_key, proxy, args.to_vec())
            .await?;
        let omp_error = |source| ProviderProbeError::Omp {
            provider_id: profile.id.as_str().to_owned(),
            source,
        };
        let spawn_error = |source| StatefulRpcError::Spawn {
            program: spawn.program.display().to_string(),
            source,
        };
        let mut cmd = tokio::process::Command::new(&spawn.program);
        cmd.args(&spawn.args)
            .current_dir(&spawn.cwd)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .envs(spawn.env.iter().map(|(key, value)| (key, value)));
        for key in &spawn.env_remove {
            cmd.env_remove(key);
        }
        liftgate_provider_stateful::job::configure_command_group(&mut cmd);
        let mut child = crate::job::spawn_group(cmd).map_err(|err| omp_error(spawn_error(err)))?;
        let _group = liftgate_provider_stateful::job::ProcessGroupGuard::attach(&child).ok();
        let stdout = child.stdout.take();
        let listing = async {
            let mut printed = Vec::new();
            if let Some(stdout) = stdout {
                // One byte over tells a longer listing from one that just fits. Returning drops
                // the pipe and `_group`, so nothing is left writing.
                stdout
                    .take(OMP_LIST_MAX_BYTES.saturating_add(1))
                    .read_to_end(&mut printed)
                    .await
                    .map_err(spawn_error)?;
            }
            let limit = usize::try_from(OMP_LIST_MAX_BYTES).unwrap_or(usize::MAX);
            if printed.len() > limit {
                return Err(StatefulRpcError::OutputTooLarge { limit });
            }
            if !child.wait().await.map_err(spawn_error)?.success() {
                return Err(StatefulRpcError::ChannelClosed);
            }
            listed_models(&serde_json::from_slice(&printed)?)
        };
        let models = tokio::time::timeout(OMP_LIST_TIMEOUT, listing)
            .await
            .map_err(|_| StatefulRpcError::Timeout {
                elapsed_ms: u64::try_from(OMP_LIST_TIMEOUT.as_millis()).unwrap_or(u64::MAX),
            })
            .flatten()
            .map_err(omp_error)?;
        Ok((spawn.program, routable_models(models)))
    }

    /// The Oh My Pi probe, as [`Self::probe_pi`] is Pi's.
    pub(super) async fn probe_omp(
        &self,
        profile: &ProviderProfileConfig,
        generation: u64,
        api_key: Option<&str>,
        proxy: Option<&ProxyUrl>,
        report: &mut ProviderProbeReport,
    ) -> Result<(), ProviderProbeError> {
        // The RPC catalog also carries defaultLevel. A signed-out or old
        // CLI can close its RPC pipe on startup, so retain the list fallback.
        let mut spawn = self.omp_rpc_command(profile, api_key, proxy).await?;
        spawn.max_line_bytes = usize::try_from(OMP_LIST_MAX_BYTES).unwrap_or(usize::MAX);
        let (program, models) = match super::pi::rpc_models(&spawn).await {
            Ok(models) => (spawn.program, routable_models(models)),
            Err(StatefulRpcError::ChannelClosed | StatefulRpcError::Rpc { .. }) => {
                self.list_omp_models(profile, api_key, proxy).await?
            }
            Err(source) => {
                return Err(ProviderProbeError::Omp {
                    provider_id: profile.id.as_str().to_owned(),
                    source,
                });
            }
        };
        if models.is_empty() {
            self.core
                .publish_catalog(&profile.id, generation, Vec::new());
            return Err(ProviderProbeError::OmpSignedOut {
                provider_id: profile.id.as_str().to_owned(),
            });
        }
        self.adopt_listed_models(profile, generation, &program, &models, report)
    }

    /// The providers an Oh My Pi instance is signed in to, as the models it lists say.
    pub async fn omp_signed_in_providers(
        &self,
        provider_id: &ProviderId,
    ) -> Result<Vec<String>, ProviderProbeError> {
        let (profile, api_key, proxy) = self.core.probe_target(provider_id)?;
        if profile.driver != ProviderDriverKind::OmpRpc {
            return Ok(Vec::new());
        }
        let (_, models) = self
            .list_omp_models(&profile, api_key.as_deref(), proxy.as_ref())
            .await?;
        Ok(signed_in_providers(&models))
    }

    /// Signs an Oh My Pi instance out of every account of `omp_provider` (`get_logout_accounts`
    /// and `logout` over `omp --mode rpc`, in the instance's own agent directory; `omp` has no
    /// logout command), closes its sessions and refreshes its catalog: the providers it is still
    /// signed in to.
    pub async fn logout_omp_provider(
        &self,
        provider_id: &ProviderId,
        omp_provider: &str,
    ) -> Result<Vec<String>, ProviderProbeError> {
        let (profile, api_key, proxy) = self.core.probe_target(provider_id)?;
        let id = || provider_id.as_str().to_owned();
        if profile.driver != ProviderDriverKind::OmpRpc {
            return Err(ProviderProbeError::NotOmp { provider_id: id() });
        }
        if profile.local_account.is_some() {
            return Err(ProviderProbeError::Registry(
                liftgate_provider_registry::ProviderRegistryError::LocalAccountBinding,
            ));
        }
        if !is_valid_pi_provider_slug(omp_provider) {
            return Err(ProviderProbeError::InvalidOmpProvider { provider_id: id() });
        }
        let spawn = self
            .omp_rpc_command(&profile, api_key.as_deref(), proxy.as_ref())
            .await?;
        let omp_error = |source| ProviderProbeError::Omp {
            provider_id: id(),
            source,
        };
        let peer = StdioRpcPeer::spawn(&spawn).map_err(omp_error)?;
        let sign_out = async {
            let listed = peer
                .pi_command(
                    "get_logout_accounts",
                    &json!({ "providerId": omp_provider }),
                )
                .await?;
            let accounts = listed.get("accounts").and_then(Value::as_array);
            let mut signed_out = 0_usize;
            for credential in accounts
                .into_iter()
                .flatten()
                .filter_map(|account| account.get("credentialId")?.as_u64())
            {
                let fields = json!({ "providerId": omp_provider, "credentialId": credential });
                peer.pi_command("logout", &fields).await?;
                signed_out = signed_out.saturating_add(1);
            }
            Ok(signed_out)
        };
        let signed_out = tokio::time::timeout(OMP_LOGOUT_TIMEOUT, sign_out)
            .await
            .map_err(|_| StatefulRpcError::Timeout {
                elapsed_ms: u64::try_from(OMP_LOGOUT_TIMEOUT.as_millis()).unwrap_or(u64::MAX),
            })
            .flatten()
            .map_err(omp_error)?;
        drop(peer);
        // Nothing stored under that name: a provider it reaches through a key of its
        // environment or configuration, which no sign-out removes.
        if signed_out == 0 {
            return Err(ProviderProbeError::OmpNoStoredSignIn {
                provider_id: id(),
                upstream: omp_provider.to_owned(),
            });
        }

        self.invalidate_catalog(provider_id);
        let generation = self.catalog_generation(provider_id);
        self.evict_stateful_provider(provider_id.as_str());
        let (_, models) = self
            .list_omp_models(&profile, api_key.as_deref(), proxy.as_ref())
            .await?;
        self.core.publish_catalog(
            &profile.id,
            generation,
            models_to_entries(&models, profile.driver),
        );
        Ok(signed_in_providers(&models))
    }
}
