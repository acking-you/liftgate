//! Oh My Pi (`omp --mode rpc`) as the gateway runs it: the bridge extension its sessions load, the
//! models an instance's sign-ins serve (`omp models --json --no-extensions`), and signing one of
//! its upstream providers out (`get_logout_accounts` + `logout` over `omp --mode rpc`).

use tokio::io::AsyncReadExt;

use liftgate_omp_catalog::{
    LIFTGATE_OMP_RPC_BRIDGE_MJS, OmpRpcModelDescriptor, is_valid_omp_provider_slug,
    recommend_default_and_fast_models, routable_models,
};
use liftgate_provider_stateful::stdio_rpc::RpcFraming;

use super::*;

/// How long `omp models --json --no-extensions` may take.
const OMP_LIST_TIMEOUT: Duration = Duration::from_secs(20);
/// How long `omp --mode rpc` `get_logout_accounts` + `logout` may take.
const OMP_LOGOUT_TIMEOUT: Duration = Duration::from_secs(15);
/// Maximum JSON payload read from `omp models --json --no-extensions` (`8 MiB`).
const OMP_LIST_MAX_OUTPUT_BYTES: usize = 8 * 1024 * 1024;
/// Maximum line size during `logout_omp_provider`.
const OMP_LOGOUT_MAX_LINE_BYTES: usize = 2 * 1024 * 1024;

/// `-e <bridge>`: the lightweight system-prompt bridge extension, written owner-only under
/// `<state root>/omp/liftgate-bridge.mjs` when missing or out of date.
pub(super) fn bridge_args(state_root: Option<&Path>) -> Vec<String> {
    let Some(root) = state_root else {
        return Vec::new();
    };
    let path = root.join("omp").join("liftgate-bridge.mjs");
    let bytes = LIFTGATE_OMP_RPC_BRIDGE_MJS.as_bytes();
    let current = std::fs::read(&path).is_ok_and(|on_disk| on_disk == bytes);
    let written = || {
        liftgate_state_file::create_private_dir_all(&root.join("omp"))?;
        liftgate_state_file::write_private(&path, bytes)
    };
    if !current && let Err(err) = written() {
        tracing::warn!(path = %path.display(), error = %err, "could not write omp bridge extension");
        return Vec::new();
    }
    vec!["-e".to_owned(), path.display().to_string()]
}

fn session_cwd() -> PathBuf {
    crate::platform::prepare_isolated_session_cwd(None)
        .map_or_else(|_| std::env::temp_dir(), |(_, canonical)| canonical)
}

fn omp_models_to_entries(models: &[OmpRpcModelDescriptor]) -> Vec<ProviderModelEntry> {
    let mut entries = Vec::with_capacity(models.len());
    let mut bare = std::collections::HashSet::new();
    for model in models {
        let id = if bare.insert(model.id.to_ascii_lowercase()) {
            model.id.clone()
        } else {
            model.qualified_id()
        };
        let display_name = if model.name.trim().is_empty() {
            format!("{} (OMP · {})", model.id, model.provider)
        } else {
            format!("{} (OMP · {})", model.name.trim(), model.provider)
        };
        let context_window_tokens = if model.context_window > 0 {
            model.context_window
        } else {
            context_limits_for_driver(&model.id, ProviderDriverKind::OmpRpc).0
        };
        let auto_compact_token_limit = context_window_tokens.saturating_mul(17) / 20;
        let max_output_tokens = if model.max_tokens > 0 {
            model.max_tokens
        } else {
            32_768
        };
        entries.push(ProviderModelEntry {
            id,
            display_name,
            context_window_tokens,
            auto_compact_token_limit,
            max_output_tokens,
            supports_reasoning: model.reasoning,
            supports_vision: model.supports_images(),
            harness_context_window_tokens: None,
            harness_auto_compact_token_limit: None,
        });
    }
    entries
}

fn signed_in_providers(models: &[OmpRpcModelDescriptor]) -> Vec<String> {
    let mut providers: Vec<String> = models.iter().map(|m| m.provider.clone()).collect();
    providers.sort();
    providers.dedup();
    providers
}

impl ProviderRuntimeRegistry {
    /// Lists the chat models an Oh My Pi instance's sign-ins serve (Liftgate's own left out),
    /// through `omp models --json --no-extensions` started with the instance's isolated env.
    async fn list_omp_models(
        &self,
        profile: &ProviderProfileConfig,
        api_key: Option<&str>,
        proxy: Option<&ProxyUrl>,
    ) -> Result<(PathBuf, Vec<OmpRpcModelDescriptor>), ProviderProbeError> {
        let provider_id = || profile.id.as_str().to_owned();
        let command_override = profile.command.clone();
        let program =
            match liftgate_executable_path::resolve_omp_binary(command_override.as_deref()) {
                Some(found) => found,
                None => {
                    let pid = provider_id();
                    let hint = tokio::task::spawn_blocking(move || {
                        let diag = liftgate_executable_path::PiOmpRuntimeDiagnostics::detect(
                            None,
                            command_override.as_deref(),
                        );
                        diag.format_missing_omp_guidance("lg", &pid)
                    })
                    .await
                    .unwrap_or_default();
                    return Err(ProviderProbeError::BinaryNotFoundWithHint {
                        provider_id: provider_id(),
                        binary: profile
                            .command
                            .as_ref()
                            .map_or_else(|| "omp".to_owned(), |p| p.display().to_string()),
                        hint,
                    });
                }
            };

        let data_dir = self.core.resolved_data_dir(profile);
        let mut cmd = tokio::process::Command::new(&program);
        cmd.args(["models", "--json", "--no-extensions"])
            .current_dir(session_cwd())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        for key in dispatch::inherited_key_envs(profile, api_key, data_dir.as_deref()) {
            cmd.env_remove(key);
        }
        for (key, value) in stateful_child_env(profile, api_key, proxy, data_dir.as_deref()) {
            cmd.env(key, value);
        }
        liftgate_provider_stateful::job::configure_command_group(&mut cmd);

        let omp_error = |source| ProviderProbeError::Omp {
            provider_id: provider_id(),
            source,
        };
        let program_label = program.display().to_string();
        let mut child = cmd.spawn().map_err(|source| {
            omp_error(StatefulRpcError::Spawn {
                program: program_label.clone(),
                source,
            })
        })?;
        let _group = liftgate_provider_stateful::job::ProcessGroupGuard::attach(&child).ok();
        let mut stdout_pipe = child.stdout.take();

        let (status, raw_bytes) = tokio::time::timeout(OMP_LIST_TIMEOUT, async {
            let mut buf = Vec::new();
            if let Some(pipe) = &mut stdout_pipe {
                let _ = pipe
                    .take(OMP_LIST_MAX_OUTPUT_BYTES as u64)
                    .read_to_end(&mut buf)
                    .await;
            }
            let status = child
                .wait()
                .await
                .map_err(|source| StatefulRpcError::Spawn {
                    program: program_label.clone(),
                    source,
                })?;
            Ok::<_, StatefulRpcError>((status, buf))
        })
        .await
        .map_err(|_| {
            omp_error(StatefulRpcError::Timeout {
                elapsed_ms: u64::try_from(OMP_LIST_TIMEOUT.as_millis()).unwrap_or(u64::MAX),
            })
        })?
        .map_err(omp_error)?;

        if !status.success() {
            return Err(omp_error(StatefulRpcError::ChannelClosed));
        }

        let listed: Value = serde_json::from_slice(&raw_bytes)
            .map_err(|err| omp_error(StatefulRpcError::Json(err)))?;
        let models = listed
            .get("models")
            .cloned()
            .map(serde_json::from_value::<Vec<OmpRpcModelDescriptor>>)
            .transpose()
            .map_err(|err| omp_error(StatefulRpcError::Json(err)))?
            .unwrap_or_default();
        Ok((program, routable_models(models)))
    }

    /// Probes an Oh My Pi instance: refreshes its discovered model catalog and adopts its highest-
    /// ranked default and fast models when the built-in defaults are not served.
    pub(super) async fn probe_omp(
        &self,
        profile: &ProviderProfileConfig,
        api_key: Option<&str>,
        proxy: Option<&ProxyUrl>,
        report: &mut ProviderProbeReport,
    ) -> Result<(), ProviderProbeError> {
        let (program, models) = self.list_omp_models(profile, api_key, proxy).await?;
        if models.is_empty() {
            return Err(ProviderProbeError::OmpSignedOut {
                provider_id: profile.id.as_str().to_owned(),
            });
        }
        let entries = omp_models_to_entries(&models);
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

    /// The upstream providers an Oh My Pi instance is signed in to.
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

    /// Signs an Oh My Pi instance out of `omp_provider` (`get_logout_accounts` + `logout` over
    /// `omp --mode rpc` in its own agent directory), evicts its pooled sessions, and refreshes its
    /// model catalog.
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
        if !is_valid_omp_provider_slug(omp_provider) {
            return Err(ProviderProbeError::InvalidOmpProvider { provider_id: id() });
        }
        let command_override = profile.command.clone();
        let program =
            match liftgate_executable_path::resolve_omp_binary(command_override.as_deref()) {
                Some(found) => found,
                None => {
                    let pid = id();
                    let hint = tokio::task::spawn_blocking(move || {
                        let diag = liftgate_executable_path::PiOmpRuntimeDiagnostics::detect(
                            None,
                            command_override.as_deref(),
                        );
                        diag.format_missing_omp_guidance("lg", &pid)
                    })
                    .await
                    .unwrap_or_default();
                    return Err(ProviderProbeError::BinaryNotFoundWithHint {
                        provider_id: id(),
                        binary: "omp".to_owned(),
                        hint,
                    });
                }
            };

        let data_dir = self.core.resolved_data_dir(&profile);
        let spawn = StdioSpawnConfig {
            program,
            args: StatefulDialect::OmpRpc.default_args(),
            cwd: session_cwd(),
            env: stateful_child_env(
                &profile,
                api_key.as_deref(),
                proxy.as_ref(),
                data_dir.as_deref(),
            ),
            env_remove: dispatch::inherited_key_envs(
                &profile,
                api_key.as_deref(),
                data_dir.as_deref(),
            ),
            max_line_bytes: OMP_LOGOUT_MAX_LINE_BYTES,
            framing: RpcFraming::PiJsonl,
        };
        let omp_error = |source| ProviderProbeError::Omp {
            provider_id: id(),
            source,
        };
        let peer = StdioRpcPeer::spawn(&spawn).map_err(omp_error)?;
        tokio::time::timeout(OMP_LOGOUT_TIMEOUT, async {
            let accounts_res = peer
                .pi_command(
                    "get_logout_accounts",
                    &json!({ "providerId": omp_provider }),
                )
                .await?;
            if let Some(accounts) = accounts_res.get("accounts").and_then(Value::as_array) {
                for account in accounts {
                    if let Some(cred_id) = account.get("credentialId").and_then(Value::as_u64) {
                        peer.pi_command(
                            "logout",
                            &json!({
                                "providerId": omp_provider,
                                "credentialId": cred_id,
                            }),
                        )
                        .await?;
                    }
                }
            }
            Ok::<_, StatefulRpcError>(())
        })
        .await
        .map_err(|_| {
            omp_error(StatefulRpcError::Timeout {
                elapsed_ms: u64::try_from(OMP_LOGOUT_TIMEOUT.as_millis()).unwrap_or(u64::MAX),
            })
        })?
        .map_err(omp_error)?;

        drop(peer);
        self.evict_stateful_provider(provider_id.as_str());
        let (_, models) = self
            .list_omp_models(&profile, api_key.as_deref(), proxy.as_ref())
            .await?;
        self.core
            .set_discovered_models(&profile.id, omp_models_to_entries(&models));
        Ok(signed_in_providers(&models))
    }
}
