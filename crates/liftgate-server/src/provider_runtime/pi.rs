//! Pi (`pi --mode rpc`) as the gateway runs it: the bridge extension its sessions load, the
//! models an instance's sign-ins serve, and signing one of them out.

use liftgate_pi_catalog::{
    LIFTGATE_PI_RPC_BRIDGE_MJS, PiRpcModelDescriptor, is_valid_pi_provider_slug,
    recommend_default_and_fast_models, routable_models,
};
use liftgate_pi_setup::PiCli;
use liftgate_provider_stateful::stdio_rpc::RpcFraming;

use super::*;

/// How long listing an instance's models may take: a `pi --mode rpc` start and one command.
const PI_LIST_TIMEOUT: Duration = Duration::from_secs(20);
/// How long `pi auth logout` may take.
const PI_LOGOUT_TIMEOUT: Duration = Duration::from_secs(15);
/// The largest line a model listing may be (an instance signed in to OpenRouter lists hundreds).
const PI_LIST_MAX_LINE_BYTES: usize = 8 * 1024 * 1024;

/// Writes `content` owner-only to `<state root>/<dir>/<name>` when it is missing or out of date,
/// and gives its path: a file a CLI session is started with. `None` without a state root or when
/// it cannot be written; the session then fails as it opens, saying what it misses.
pub(super) fn session_file(
    state_root: Option<&Path>,
    dir: &str,
    name: &str,
    content: &str,
) -> Option<String> {
    let Some(root) = state_root else {
        tracing::warn!(dir, name, "no state directory to write the session file in");
        return None;
    };
    match write_session_file(&root.join(dir), name, content) {
        Ok(path) => Some(path.display().to_string()),
        Err(err) => {
            tracing::warn!(dir, name, error = ?err, "failed to write the session file");
            None
        }
    }
}

/// Writes `content` owner-only to `<dir>/<name>` when it is missing or out of date.
pub(super) fn write_session_file(
    dir: &Path,
    name: &str,
    content: &str,
) -> Result<PathBuf, liftgate_state_file::StateFileError> {
    let path = dir.join(name);
    if !std::fs::read(&path).is_ok_and(|on_disk| on_disk == content.as_bytes()) {
        liftgate_state_file::create_private_dir_all(dir)?;
        liftgate_state_file::write_private(&path, content.as_bytes())?;
    }
    Ok(path)
}

/// `-e <bridge>`: the bridge extension (`<state root>/pi/liftgate-bridge.mjs`).
pub(super) fn bridge_args(state_root: Option<&Path>) -> Vec<String> {
    session_file(
        state_root,
        "pi",
        "liftgate-bridge.mjs",
        LIFTGATE_PI_RPC_BRIDGE_MJS,
    )
    .map_or_else(Vec::new, |bridge| vec!["-e".to_owned(), bridge])
}

/// The directory provider CLIs run in outside a turn, as in one.
pub(super) fn session_cwd() -> PathBuf {
    crate::platform::prepare_isolated_session_cwd(None)
        .map_or_else(|_| std::env::temp_dir(), |(_, canonical)| canonical)
}

/// The instance's `pi` or `omp`, or what the host has when it cannot run (off the async
/// workers: it may ask the CLI for its version).
pub(super) async fn require_cli(
    cli: PiCli,
    profile: &ProviderProfileConfig,
) -> Result<PathBuf, ProviderProbeError> {
    let provider_id = || profile.id.as_str().to_owned();
    let command = profile.command.clone();
    let found = tokio::task::spawn_blocking(move || {
        liftgate_pi_setup::require_cli(cli, command.as_deref())
    });
    match found.await {
        Ok(Ok(program)) => Ok(program),
        Ok(Err(setup)) => Err(ProviderProbeError::CliUnusable {
            provider_id: provider_id(),
            cli,
            setup,
        }),
        Err(_) => Err(ProviderProbeError::BinaryNotFound {
            provider_id: provider_id(),
            binary: profile
                .driver
                .default_binary_name()
                .unwrap_or("pi")
                .to_owned(),
        }),
    }
}

/// The models a `get_available_models` answer or `omp models --json` lists.
pub(super) fn listed_models(listed: &Value) -> Result<Vec<PiRpcModelDescriptor>, StatefulRpcError> {
    let models = listed.get("models").cloned().map(serde_json::from_value);
    Ok(models.transpose()?.unwrap_or_default())
}

/// Catalog entries for `models`, ranked by the driver's `routable_models`: the first provider
/// serving a model id lists it under the bare id, the others as `<provider>/<id>`.
pub(super) fn models_to_entries(
    models: &[PiRpcModelDescriptor],
    driver: ProviderDriverKind,
) -> Vec<ProviderModelEntry> {
    let mut entries: Vec<ProviderModelEntry> = Vec::with_capacity(models.len());
    for model in models {
        let bare_taken = entries.iter().any(|e| e.id.eq_ignore_ascii_case(&model.id));
        let id = if bare_taken {
            model.qualified_id()
        } else {
            model.id.clone()
        };
        if entries.iter().any(|e| e.id.eq_ignore_ascii_case(&id)) {
            continue;
        }
        let window = if model.context_window > 0 {
            model.context_window
        } else {
            context_limits_for_driver(&model.id, driver).0
        };
        let name = model.name.trim();
        let name = if name.is_empty() { &model.id } else { name };
        entries.push(ProviderModelEntry {
            id,
            display_name: format!("{name} ({})", model.provider),
            context_window_tokens: window,
            auto_compact_token_limit: window.saturating_mul(85) / 100,
            max_output_tokens: if model.max_tokens > 0 {
                model.max_tokens
            } else {
                32_768
            },
            supports_reasoning: model.reasoning,
            native_efforts: (driver == ProviderDriverKind::PiRpc || model.thinking.is_some()).then(
                || {
                    let mut levels = Vec::new();
                    let fallback = [
                        "high",
                        "medium",
                        "low",
                        "minimal",
                        "off",
                        "xhigh",
                        "max",
                        "ultra",
                        "persistent",
                    ];
                    for level in model.default_level().into_iter().chain(fallback) {
                        if model.supports_level(level)
                            && let Some(value) =
                                ReasoningEffort::from_effort_str(if level == "off" {
                                    "none"
                                } else {
                                    level
                                })
                            && !levels.contains(&value)
                        {
                            levels.push(value);
                        }
                    }
                    levels
                },
            ),
            supports_vision: model.supports_images(),
            harness_context_window_tokens: None,
            harness_auto_compact_token_limit: None,
        });
    }
    entries
}

/// The providers `models` come from, sorted, each once.
pub(super) fn signed_in_providers(models: &[PiRpcModelDescriptor]) -> Vec<String> {
    let mut providers: Vec<String> = models.iter().map(|m| m.provider.clone()).collect();
    providers.sort();
    providers.dedup();
    providers
}

pub(super) async fn rpc_models(
    spawn: &StdioSpawnConfig,
) -> Result<Vec<PiRpcModelDescriptor>, StatefulRpcError> {
    let peer = StdioRpcPeer::spawn(spawn)?;
    let listed = tokio::time::timeout(
        PI_LIST_TIMEOUT,
        peer.pi_command("get_available_models", &json!({})),
    )
    .await
    .map_err(|_| StatefulRpcError::Timeout {
        elapsed_ms: u64::try_from(PI_LIST_TIMEOUT.as_millis()).unwrap_or(u64::MAX),
    })??;
    listed_models(&listed)
}

impl ProviderRuntimeRegistry {
    /// The models a Pi instance's sign-ins serve (Liftgate's own left out), as `pi --mode rpc`
    /// lists them when started exactly as a turn starts it, offline (no update check).
    async fn list_pi_models(
        &self,
        profile: &ProviderProfileConfig,
        api_key: Option<&str>,
        proxy: Option<&ProxyUrl>,
    ) -> Result<(PathBuf, Vec<PiRpcModelDescriptor>), ProviderProbeError> {
        let provider_id = || profile.id.as_str().to_owned();
        let program = require_cli(PiCli::Pi, profile).await?;
        let data_dir = self.core.checked_data_dir(profile)?;
        let mut args = StatefulDialect::PiRpc.default_args();
        args.push("--offline".to_owned());
        let spawn = StdioSpawnConfig {
            program: program.clone(),
            args,
            cwd: session_cwd(),
            env: stateful_child_env(profile, api_key, proxy, data_dir.as_deref()),
            env_remove: dispatch::inherited_key_envs(profile, api_key, data_dir.as_deref()),
            max_line_bytes: PI_LIST_MAX_LINE_BYTES,
            framing: RpcFraming::PiJsonl,
        };
        let pi_error = |source| ProviderProbeError::Pi {
            provider_id: provider_id(),
            source,
        };
        let models = rpc_models(&spawn).await.map_err(pi_error)?;
        Ok((program, routable_models(models)))
    }

    /// The Pi probe: the instance's models become its catalog, and an instance that still has the
    /// driver's default models takes the best ones its sign-ins serve.
    pub(super) async fn probe_pi(
        &self,
        profile: &ProviderProfileConfig,
        generation: u64,
        api_key: Option<&str>,
        proxy: Option<&ProxyUrl>,
        report: &mut ProviderProbeReport,
    ) -> Result<(), ProviderProbeError> {
        let (program, models) = self.list_pi_models(profile, api_key, proxy).await?;
        if models.is_empty() {
            self.core
                .publish_catalog(&profile.id, generation, Vec::new());
            return Err(ProviderProbeError::PiSignedOut {
                provider_id: profile.id.as_str().to_owned(),
            });
        }
        self.adopt_listed_models(profile, generation, &program, &models, report)
    }

    /// Makes `models` (what a Pi or Oh My Pi instance's sign-ins serve) the instance's catalog,
    /// and its default models when it still has the driver's and they are not served.
    pub(super) fn adopt_listed_models(
        &self,
        profile: &ProviderProfileConfig,
        generation: u64,
        program: &Path,
        models: &[PiRpcModelDescriptor],
        report: &mut ProviderProbeReport,
    ) -> Result<(), ProviderProbeError> {
        let entries = models_to_entries(models, profile.driver);
        report.binary = Some(program.display().to_string());
        report.models_discovered = Some(entries.len());
        let serves_default = entries
            .iter()
            .any(|e| e.id.eq_ignore_ascii_case(profile.default_model.as_str()));
        if !self.core.publish_catalog(&profile.id, generation, entries) {
            report.models_discovered = None;
            return Ok(());
        }
        if !serves_default
            && let Some((primary, fast)) = recommend_default_and_fast_models(models)
            && let (Ok(primary), Ok(fast)) =
                (ModelId::try_new(&primary.id), ModelId::try_new(&fast.id))
        {
            self.core
                .adopt_default_models(&profile.id, primary, fast)
                .map_err(ProviderProbeError::Registry)?;
        }
        Ok(())
    }

    /// The providers a Pi instance is signed in to, as the models it lists say.
    pub async fn pi_signed_in_providers(
        &self,
        provider_id: &ProviderId,
    ) -> Result<Vec<String>, ProviderProbeError> {
        let (profile, api_key, proxy) = self.core.probe_target(provider_id)?;
        if profile.driver != ProviderDriverKind::PiRpc {
            return Ok(Vec::new());
        }
        let (_, models) = self
            .list_pi_models(&profile, api_key.as_deref(), proxy.as_ref())
            .await?;
        Ok(signed_in_providers(&models))
    }

    /// Signs a Pi instance out of `pi_provider` (`pi auth logout`, in the instance's own agent
    /// directory), closes its sessions and refreshes its catalog: the providers it is still
    /// signed in to.
    pub async fn logout_pi_provider(
        &self,
        provider_id: &ProviderId,
        pi_provider: &str,
    ) -> Result<Vec<String>, ProviderProbeError> {
        let (profile, api_key, proxy) = self.core.probe_target(provider_id)?;
        let id = || provider_id.as_str().to_owned();
        if profile.driver != ProviderDriverKind::PiRpc {
            return Err(ProviderProbeError::NotPi { provider_id: id() });
        }
        if profile.local_account.is_some() {
            return Err(ProviderProbeError::Registry(
                liftgate_provider_registry::ProviderRegistryError::LocalAccountBinding,
            ));
        }
        if !is_valid_pi_provider_slug(pi_provider) {
            return Err(ProviderProbeError::InvalidPiProvider { provider_id: id() });
        }
        let program = require_cli(PiCli::Pi, &profile).await?;
        let data_dir = self.core.resolved_data_dir(&profile);
        let mut cmd = tokio::process::Command::new(&program);
        cmd.args(["auth", "logout", pi_provider])
            .current_dir(session_cwd())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        for key in dispatch::inherited_key_envs(&profile, api_key.as_deref(), data_dir.as_deref()) {
            cmd.env_remove(key);
        }
        for (key, value) in stateful_child_env(
            &profile,
            api_key.as_deref(),
            proxy.as_ref(),
            data_dir.as_deref(),
        ) {
            cmd.env(key, value);
        }
        liftgate_provider_stateful::job::configure_command_group(&mut cmd);
        let logout_error = |source| ProviderProbeError::PiLogout {
            provider_id: id(),
            source,
        };
        let mut child = crate::job::spawn_group(cmd).map_err(logout_error)?;
        let _group = liftgate_provider_stateful::job::ProcessGroupGuard::attach(&child).ok();
        let status = tokio::time::timeout(PI_LOGOUT_TIMEOUT, child.wait())
            .await
            .map_err(|_| logout_error(std::io::ErrorKind::TimedOut.into()))?
            .map_err(logout_error)?;
        if !status.success() {
            return Err(ProviderProbeError::PiLogoutFailed {
                provider_id: id(),
                exit_code: status.code(),
            });
        }
        self.invalidate_catalog(provider_id);
        let generation = self.catalog_generation(provider_id);
        self.evict_stateful_provider(provider_id.as_str());
        let (_, models) = self
            .list_pi_models(&profile, api_key.as_deref(), proxy.as_ref())
            .await?;
        self.core.publish_catalog(
            &profile.id,
            generation,
            models_to_entries(&models, profile.driver),
        );
        Ok(signed_in_providers(&models))
    }
}
