//! CodeBuddy (`codebuddy --acp`) as the gateway reads its models: the catalog entries they
//! become, and the probe that opens a session to list them.

use liftgate_provider_stateful::adapters::start_dialect_session;
use liftgate_provider_stateful::codebuddy::{CodeBuddyModel, codebuddy_default_args};
use liftgate_provider_stateful::stdio_rpc::RpcFraming;
use liftgate_types::provider::{CODEBUDDY_DEFAULT_MODEL, ModelContextLimits};

use super::pi::session_cwd;
use super::*;

/// How long opening a `codebuddy --acp` session to read its models may take.
const CODEBUDDY_PROBE_TIMEOUT: Duration = Duration::from_secs(20);
/// The largest line the session may answer with (its model list rides in one).
const CODEBUDDY_PROBE_MAX_LINE_BYTES: usize = 4 * 1024 * 1024;

/// Catalog entries for the models CodeBuddy listed, with the limits it gave (its `maxInputTokens`
/// as the window, a smaller `defaultContextWindow` as what a harness is told), led by
/// `codebuddy-default` with the limits of `cli_model`, the model the CLI has selected.
fn codebuddy_models_to_entries(
    models: &[CodeBuddyModel],
    cli_model: Option<&str>,
) -> Vec<ProviderModelEntry> {
    let mut entries: Vec<ProviderModelEntry> = Vec::with_capacity(models.len().saturating_add(1));
    for model in models {
        if entries.iter().any(|e| e.id.eq_ignore_ascii_case(&model.id)) {
            continue;
        }
        let known = ModelContextLimits::for_model(&model.id, ProviderDriverKind::CodeBuddyAcp, &[]);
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
            native_efforts: None,
            supports_vision: model.supports_images.unwrap_or(true),
            harness_context_window_tokens: harness_window,
            harness_auto_compact_token_limit: harness_window.map(|w| w.saturating_mul(85) / 100),
        });
    }
    let is = |entry: &ProviderModelEntry, id: &str| entry.id.eq_ignore_ascii_case(id);
    let selected = cli_model.and_then(|cli| entries.iter().find(|e| is(e, cli.trim())));
    if let Some(selected) = selected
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

/// Makes the models a CodeBuddy session listed the instance's catalog; none listed keeps the
/// previous one.
pub(super) fn publish_codebuddy_models(
    telemetry: &TelemetryHub,
    provider_id: &str,
    models: &[CodeBuddyModel],
    cli_model: Option<&str>,
) {
    if let Ok(id) = ProviderId::try_new(provider_id)
        && !models.is_empty()
    {
        let entries = codebuddy_models_to_entries(models, cli_model);
        telemetry
            .provider_registry()
            .set_discovered_models(&id, entries);
    }
}

impl ProviderRuntimeRegistry {
    /// The CodeBuddy probe: a session opened as a turn opens it (`initialize`, `session/new`),
    /// which a signed-out CLI refuses, and whose model list becomes the instance's catalog.
    pub(super) async fn probe_codebuddy(
        &self,
        profile: &ProviderProfileConfig,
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
        let binary = profile
            .command
            .as_ref()
            .map_or_else(|| "codebuddy".to_owned(), |p| p.display().to_string());
        let program = which_in_path(&binary).ok_or_else(|| ProviderProbeError::BinaryNotFound {
            provider_id: provider_id(),
            binary,
        })?;
        let data_dir = self.core.resolved_data_dir(profile);
        let spawn = StdioSpawnConfig {
            program: program.clone(),
            args: if profile.command_args.is_empty() {
                codebuddy_default_args()
            } else {
                profile.command_args.clone()
            },
            cwd: session_cwd(),
            env: stateful_child_env(profile, api_key, proxy, data_dir.as_deref()),
            env_remove: dispatch::inherited_key_envs(profile, api_key, data_dir.as_deref()),
            max_line_bytes: CODEBUDDY_PROBE_MAX_LINE_BYTES,
            framing: RpcFraming::JsonRpc,
        };
        let failed = |source| match source {
            StatefulRpcError::Upstream {
                kind: UpstreamFailure::AuthRequired,
                ..
            } => ProviderProbeError::CodeBuddySignedOut {
                provider_id: provider_id(),
            },
            source => ProviderProbeError::CodeBuddy {
                provider_id: provider_id(),
                source,
            },
        };
        let peer = StdioRpcPeer::spawn(&spawn).map_err(failed)?;
        let input = StatefulTurnInput {
            dialect: StatefulDialect::CodeBuddyAcp,
            model: CODEBUDDY_DEFAULT_MODEL.to_owned(),
            effort: None,
            system_instructions: None,
            prompt_text: String::new(),
            images: Vec::new(),
            cwd: spawn.cwd.clone(),
            mcp_servers: Vec::new(),
            dynamic_tools: Vec::new(),
        };
        let opened = start_dialect_session(&peer, &input, false, false);
        let session = tokio::time::timeout(CODEBUDDY_PROBE_TIMEOUT, opened)
            .await
            .map_err(|_| StatefulRpcError::Timeout {
                elapsed_ms: u64::try_from(CODEBUDDY_PROBE_TIMEOUT.as_millis()).unwrap_or(u64::MAX),
            })
            .flatten()
            .map_err(failed)?;

        let (models, cli_model) = session.codebuddy_catalog();
        report.binary = Some(program.display().to_string());
        report.models_discovered = Some(models.len());
        if !models.is_empty() {
            let entries = codebuddy_models_to_entries(models, cli_model);
            self.core.set_discovered_models(&profile.id, entries);
        }
        Ok(())
    }
}
