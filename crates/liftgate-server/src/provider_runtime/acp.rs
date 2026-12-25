//! Catalog discovery through ACP session/new. Never send a prompt, register
//! tools or change the CLI's selected model during a probe.
use liftgate_acp_catalog::Model;
use liftgate_provider_stateful::adapters::start_dialect_session;
use liftgate_provider_stateful::stdio_rpc::RpcFraming;
use liftgate_types::provider::{CODEBUDDY_DEFAULT_MODEL, ModelContextLimits};

use super::pi::session_cwd;
use super::*;

/// How long opening an ACP session to read its models may take.
const ACP_PROBE_TIMEOUT: Duration = Duration::from_secs(20);
/// The largest line the session may answer with (its model list rides in one).
const ACP_PROBE_MAX_LINE_BYTES: usize = 4 * 1024 * 1024;

/// Use the account's actual input limit and any smaller harness default.
/// CodeBuddy also needs a stand-in for its CLI's selected model.
fn entries(
    driver: ProviderDriverKind,
    models: &[Model],
    cli_model: Option<&str>,
) -> Vec<ProviderModelEntry> {
    let mut entries: Vec<ProviderModelEntry> = Vec::with_capacity(models.len().saturating_add(1));
    for model in models {
        if (driver == ProviderDriverKind::GrokAcp && model.id == "default")
            || entries.iter().any(|e| e.id.eq_ignore_ascii_case(&model.id))
        {
            continue;
        }
        let known = ModelContextLimits::for_model(&model.id, driver, &[]);
        let window = model.max_input_tokens.unwrap_or(known.context_window);
        let harness_window = model.default_context_window.filter(|&w| w < window);
        entries.push(ProviderModelEntry {
            id: model.id.clone(),
            display_name: model
                .display_name
                .clone()
                .unwrap_or_else(|| model.id.clone()),
            context_window_tokens: window,
            auto_compact_token_limit: window.saturating_mul(85) / 100,
            max_output_tokens: known.max_output_tokens,
            supports_reasoning: model.supports_reasoning.unwrap_or(true),
            native_efforts: model.efforts.clone(),
            supports_vision: model.supports_images.unwrap_or(true),
            harness_context_window_tokens: harness_window,
            harness_auto_compact_token_limit: harness_window.map(|w| w.saturating_mul(85) / 100),
        });
    }
    let is = |entry: &ProviderModelEntry, id: &str| entry.id.eq_ignore_ascii_case(id);
    let selected = cli_model.and_then(|cli| entries.iter().find(|e| is(e, cli.trim())));
    if driver == ProviderDriverKind::CodeBuddyAcp
        && let Some(selected) = selected
        && !entries.iter().any(|e| is(e, CODEBUDDY_DEFAULT_MODEL))
    {
        let stand_in = ProviderModelEntry {
            id: CODEBUDDY_DEFAULT_MODEL.to_owned(),
            display_name: format!("CodeBuddy default ({})", selected.id),
            ..selected.clone()
        };
        entries.insert(0, stand_in);
    }
    entries
}

/// A fresh session can refresh the picker as well as a standalone probe.
/// A slow session from a replaced account must not publish into its replacement.
pub(super) fn publish(
    registry: &liftgate_provider_registry::ProviderRegistry,
    profile: &ProviderProfileConfig,
    generation: u64,
    models: &[Model],
    current: Option<&str>,
) -> usize {
    let rows = entries(profile.driver, models, current);
    let count = rows.len();
    if count != 0 && registry.publish_catalog(&profile.id, generation, rows) {
        count
    } else {
        0
    }
}

impl ProviderRuntimeRegistry {
    pub(super) async fn probe_acp(
        &self,
        profile: &ProviderProfileConfig,
        generation: u64,
        api_key: Option<&str>,
        proxy: Option<&ProxyUrl>,
        report: &mut ProviderProbeReport,
    ) -> Result<(), ProviderProbeError> {
        let provider_id = || profile.id.as_str().to_owned();
        if api_key.is_none() && !matches!(profile.auth, ApiKeySource::None) {
            return Err(ProviderProbeError::MissingCredentials {
                provider_id: provider_id(),
                source_label: profile.auth.summary_label(),
            });
        }
        let grok = profile.driver == ProviderDriverKind::GrokAcp;
        let dialect = if grok {
            StatefulDialect::GrokAcp
        } else {
            StatefulDialect::CodeBuddyAcp
        };
        let binary = profile.command.as_ref().map_or_else(
            || {
                profile
                    .driver
                    .default_binary_name()
                    .unwrap_or_default()
                    .to_owned()
            },
            |p| p.display().to_string(),
        );
        let program = which_in_path(&binary).ok_or_else(|| ProviderProbeError::BinaryNotFound {
            provider_id: provider_id(),
            binary,
        })?;
        let data_dir = self.core.checked_data_dir(profile)?;
        let spawn = StdioSpawnConfig {
            program: program.clone(),
            args: if profile.command_args.is_empty() {
                dialect.default_args_for_program(&program, false)
            } else {
                profile.command_args.clone()
            },
            cwd: session_cwd(),
            env: stateful_child_env(profile, api_key, proxy, data_dir.as_deref()),
            env_remove: dispatch::inherited_key_envs(profile, api_key, data_dir.as_deref()),
            max_line_bytes: ACP_PROBE_MAX_LINE_BYTES,
            framing: RpcFraming::JsonRpc,
        };
        let failed = |source| match source {
            StatefulRpcError::Upstream {
                kind: UpstreamFailure::AuthRequired,
                ..
            } if grok => ProviderProbeError::AcpSignedOut {
                provider_id: provider_id(),
            },
            StatefulRpcError::Upstream {
                kind: UpstreamFailure::AuthRequired,
                ..
            } => ProviderProbeError::CodeBuddySignedOut {
                provider_id: provider_id(),
            },
            source if grok => ProviderProbeError::Acp {
                provider_id: provider_id(),
                source,
            },
            source => ProviderProbeError::CodeBuddy {
                provider_id: provider_id(),
                source,
            },
        };
        let is_grok_native = grok && is_grok_cli_program(&program);
        let mut cwd = spawn.cwd.clone();
        // Here too, Grok would start the MCP servers that the user set up.
        if let Some(root) = self.core.state_root().filter(|_| is_grok_native)
            && let Ok(folder) =
                super::grok::session_folder(&root, profile.id.as_str(), false, false)
        {
            super::grok::hide_own_servers(&spawn, &folder, false, false).await;
            cwd = folder;
        }
        let peer = StdioRpcPeer::spawn(&spawn).map_err(failed)?;
        let input = StatefulTurnInput {
            dialect,
            model: String::new(),
            effort: None,
            system_instructions: None,
            prompt_text: String::new(),
            images: Vec::new(),
            cwd,
            mcp_servers: Vec::new(),
            dynamic_tools: Vec::new(),
            base_url: None,
        };
        let opened = start_dialect_session(&peer, &input, false, is_grok_native);
        let session = tokio::time::timeout(ACP_PROBE_TIMEOUT, opened)
            .await
            .map_err(|_| StatefulRpcError::Timeout {
                elapsed_ms: u64::try_from(ACP_PROBE_TIMEOUT.as_millis()).unwrap_or(u64::MAX),
            })
            .flatten()
            .map_err(failed)?;

        let (models, cli_model) = session.acp_catalog();
        report.binary = Some(program.display().to_string());
        report.models_discovered =
            Some(publish(&self.core, profile, generation, models, cli_model));
        Ok(())
    }
}
