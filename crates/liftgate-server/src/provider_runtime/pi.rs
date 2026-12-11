//! Pi (`pi --mode rpc`) as the gateway runs it: the bridge extension its sessions load, the
//! models an instance's sign-ins serve, and signing one of them out.

use liftgate_pi_catalog::{
    LIFTGATE_PI_RPC_BRIDGE_MJS, PiRpcModelDescriptor, is_valid_pi_provider_slug,
    recommend_default_and_fast_models, routable_models,
};
use liftgate_provider_stateful::stdio_rpc::RpcFraming;

use super::*;

/// How long listing an instance's models may take: a `pi --mode rpc` start and one command.
const PI_LIST_TIMEOUT: Duration = Duration::from_secs(20);
/// How long `pi auth logout` may take.
const PI_LOGOUT_TIMEOUT: Duration = Duration::from_secs(15);
/// The largest line a model listing may be (an instance signed in to OpenRouter lists hundreds).
const PI_LIST_MAX_LINE_BYTES: usize = 8 * 1024 * 1024;

/// `-e <bridge>`: the bridge extension, written owner-only under the state root
/// (`pi/liftgate-bridge.mjs`) when it is missing or out of date. Without a state root, or when it
/// cannot be written, nothing: the session then fails as it opens, saying the bridge is missing.
pub(super) fn bridge_args(state_root: Option<&Path>) -> Vec<String> {
    let Some(root) = state_root else {
        tracing::warn!("no state directory to write the Pi bridge extension in");
        return Vec::new();
    };
    let path = root.join("pi").join("liftgate-bridge.mjs");
    let bytes = LIFTGATE_PI_RPC_BRIDGE_MJS.as_bytes();
    let current = std::fs::read(&path).is_ok_and(|on_disk| on_disk == bytes);
    let written = || {
        liftgate_state_file::create_private_dir_all(&root.join("pi"))?;
        liftgate_state_file::write_private(&path, bytes)
    };
    if !current && let Err(err) = written() {
        tracing::warn!(path = %path.display(), error = ?err, "failed to write the Pi bridge extension");
        return Vec::new();
    }
    vec!["-e".to_owned(), path.display().to_string()]
}

/// The directory provider CLIs run in outside a turn, as in one.
fn session_cwd() -> PathBuf {
    crate::platform::prepare_isolated_session_cwd(None)
        .map_or_else(|_| std::env::temp_dir(), |(_, canonical)| canonical)
}

/// Catalog entries for `models`, ranked by [`routable_models`]: the first provider serving a
/// model id lists it under the bare id, the others as `<provider>/<id>`.
fn pi_models_to_entries(models: &[PiRpcModelDescriptor]) -> Vec<ProviderModelEntry> {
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
            context_limits_for_driver(&model.id, ProviderDriverKind::PiRpc).0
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
            supports_vision: model.supports_images(),
            harness_context_window_tokens: None,
            harness_auto_compact_token_limit: None,
        });
    }
    entries
}

/// The providers `models` come from, sorted, each once.
fn signed_in_providers(models: &[PiRpcModelDescriptor]) -> Vec<String> {
    let mut providers: Vec<String> = models.iter().map(|m| m.provider.clone()).collect();
    providers.sort();
    providers.dedup();
    providers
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
        let command_override = profile.command.clone();
        let pid_for_diag = provider_id();
        let (program_opt, hint) = tokio::task::spawn_blocking(move || {
            let diag = liftgate_executable_path::PiOmpRuntimeDiagnostics::detect(
                command_override.as_deref(),
                None,
            );
            if diag.pi_usable() {
                (diag.pi_binary, String::new())
            } else {
                (None, diag.format_missing_pi_guidance("lg", &pid_for_diag))
            }
        })
        .await
        .unwrap_or((None, String::new()));
        let Some(program) = program_opt else {
            return Err(ProviderProbeError::BinaryNotFoundWithHint {
                provider_id: provider_id(),
                binary: profile
                    .command
                    .as_ref()
                    .map_or_else(|| "pi".to_owned(), |p| p.display().to_string()),
                hint,
            });
        };
        let data_dir = self.core.resolved_data_dir(profile);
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
        let peer = StdioRpcPeer::spawn(&spawn).map_err(pi_error)?;
        let listed = tokio::time::timeout(
            PI_LIST_TIMEOUT,
            peer.pi_command("get_available_models", &json!({})),
        )
        .await
        .map_err(|_| {
            pi_error(StatefulRpcError::Timeout {
                elapsed_ms: u64::try_from(PI_LIST_TIMEOUT.as_millis()).unwrap_or(u64::MAX),
            })
        })?
        .map_err(pi_error)?;
        let models = listed
            .get("models")
            .cloned()
            .map(serde_json::from_value::<Vec<PiRpcModelDescriptor>>)
            .transpose()
            .map_err(|err| pi_error(StatefulRpcError::Json(err)))?
            .unwrap_or_default();
        Ok((program, routable_models(models)))
    }

    /// The Pi probe: the instance's models become its catalog, and an instance that still has the
    /// driver's default models takes the best ones its sign-ins serve.
    pub(super) async fn probe_pi(
        &self,
        profile: &ProviderProfileConfig,
        api_key: Option<&str>,
        proxy: Option<&ProxyUrl>,
        report: &mut ProviderProbeReport,
    ) -> Result<(), ProviderProbeError> {
        let (program, models) = self.list_pi_models(profile, api_key, proxy).await?;
        if models.is_empty() {
            return Err(ProviderProbeError::PiSignedOut {
                provider_id: profile.id.as_str().to_owned(),
            });
        }
        let entries = pi_models_to_entries(&models);
        report.binary = Some(program.display().to_string());
        report.models_discovered = Some(entries.len());
        let serves_default = entries
            .iter()
            .any(|e| e.id.eq_ignore_ascii_case(profile.default_model.as_str()));
        self.core.set_discovered_models(&profile.id, entries);
        if !serves_default
            && let Some((primary, fast)) = recommend_default_and_fast_models(&models)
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
        if !is_valid_pi_provider_slug(pi_provider) {
            return Err(ProviderProbeError::InvalidPiProvider { provider_id: id() });
        }
        let command_override = profile.command.clone();
        let pid_for_diag = id();
        let (program_opt, hint) = tokio::task::spawn_blocking(move || {
            let diag = liftgate_executable_path::PiOmpRuntimeDiagnostics::detect(
                command_override.as_deref(),
                None,
            );
            if diag.pi_usable() {
                (diag.pi_binary, String::new())
            } else {
                (None, diag.format_missing_pi_guidance("lg", &pid_for_diag))
            }
        })
        .await
        .unwrap_or((None, String::new()));
        let Some(program) = program_opt else {
            return Err(ProviderProbeError::BinaryNotFoundWithHint {
                provider_id: id(),
                binary: "pi".to_owned(),
                hint,
            });
        };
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
        let mut child = cmd.spawn().map_err(logout_error)?;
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
        self.evict_stateful_provider(provider_id.as_str());
        let (_, models) = self
            .list_pi_models(&profile, api_key.as_deref(), proxy.as_ref())
            .await?;
        self.core
            .set_discovered_models(&profile.id, pi_models_to_entries(&models));
        Ok(signed_in_providers(&models))
    }
}
