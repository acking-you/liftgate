//! CodeBuddy (`codebuddy --acp`) model discovery and sign-in probing.

use liftgate_provider_stateful::codebuddy::{
    CodeBuddyModelDescriptor, codebuddy_default_args, extract_codebuddy_models,
    merge_codebuddy_models,
};
use liftgate_provider_stateful::stdio_rpc::{ACP_AUTH_REQUIRED, RpcFraming};
use liftgate_types::acp::ACP_PROTOCOL_VERSION;
use liftgate_types::provider::CODEBUDDY_DEFAULT_MODEL;

use super::*;

/// How long opening an ephemeral `codebuddy --acp` session to read its models may take.
const CODEBUDDY_PROBE_TIMEOUT: Duration = Duration::from_secs(20);
/// Maximum JSON-RPC line size for CodeBuddy's model catalog frames.
const CODEBUDDY_PROBE_MAX_LINE_BYTES: usize = 4 * 1024 * 1024;

fn session_cwd() -> PathBuf {
    crate::platform::prepare_isolated_session_cwd(None)
        .map_or_else(|_| std::env::temp_dir(), |(_, canonical)| canonical)
}

/// Converts CodeBuddy's ACP model descriptors into gateway catalog entries with authentic
/// `_meta.maxInputTokens`, `_meta.defaultContextWindow`, `_meta.supportsImages`, and
/// `_meta.supportsReasoning`, plus an updated `codebuddy-default` entry reflecting the CLI's
/// selected `current_model`.
#[must_use]
pub(super) fn codebuddy_models_to_entries(
    models: &[CodeBuddyModelDescriptor],
    current_model: Option<&str>,
) -> Vec<ProviderModelEntry> {
    let mut entries: Vec<ProviderModelEntry> = Vec::with_capacity(models.len().saturating_add(1));
    for model in models {
        if entries.iter().any(|e| e.id.eq_ignore_ascii_case(&model.id)) {
            continue;
        }
        let known = liftgate_types::provider::ModelContextLimits::for_model(
            &model.id,
            ProviderDriverKind::CodeBuddyAcp,
            &[],
        );
        let window = model
            .max_input_tokens
            .filter(|&w| w > 0)
            .unwrap_or(known.context_window);
        let max_out = known.max_output_tokens;
        let (harness_win, harness_compact) = match model
            .default_context_window
            .filter(|&d| d > 0 && d < window)
        {
            Some(def_win) => (Some(def_win), Some(def_win.saturating_mul(85) / 100)),
            None => (None, None),
        };
        let display_name = model
            .display_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&model.id)
            .to_owned();
        entries.push(ProviderModelEntry {
            id: model.id.clone(),
            display_name,
            context_window_tokens: window,
            auto_compact_token_limit: window.saturating_mul(85) / 100,
            max_output_tokens: max_out,
            supports_reasoning: model.supports_reasoning.unwrap_or(true),
            supports_vision: model.supports_images.unwrap_or(true),
            harness_context_window_tokens: harness_win,
            harness_auto_compact_token_limit: harness_compact,
        });
    }

    if !entries.is_empty()
        && !entries
            .iter()
            .any(|e| e.id.eq_ignore_ascii_case(CODEBUDDY_DEFAULT_MODEL))
    {
        let selected = current_model
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|cur| entries.iter().find(|e| e.id.eq_ignore_ascii_case(cur)));
        let stand_in = match selected {
            Some(sel) => ProviderModelEntry {
                id: CODEBUDDY_DEFAULT_MODEL.to_owned(),
                display_name: format!("CodeBuddy default ({})", sel.id),
                context_window_tokens: sel.context_window_tokens,
                auto_compact_token_limit: sel.auto_compact_token_limit,
                max_output_tokens: sel.max_output_tokens,
                supports_reasoning: sel.supports_reasoning,
                supports_vision: sel.supports_vision,
                harness_context_window_tokens: sel.harness_context_window_tokens,
                harness_auto_compact_token_limit: sel.harness_auto_compact_token_limit,
            },
            None => {
                let label = match current_model.map(str::trim).filter(|s| !s.is_empty()) {
                    Some(cur) => format!("CodeBuddy default ({cur})"),
                    None => "CodeBuddy default model (ACP)".to_owned(),
                };
                ProviderModelEntry {
                    id: CODEBUDDY_DEFAULT_MODEL.to_owned(),
                    display_name: label,
                    context_window_tokens: 200_000,
                    auto_compact_token_limit: 170_000,
                    max_output_tokens: 32_768,
                    supports_reasoning: true,
                    supports_vision: true,
                    harness_context_window_tokens: None,
                    harness_auto_compact_token_limit: None,
                }
            }
        };
        entries.insert(0, stand_in);
    }

    entries
}

/// Publishes rich CodeBuddy models discovered when opening a live ACP session.
pub(super) fn publish_codebuddy_models(
    telemetry: &TelemetryHub,
    provider_id: &str,
    models: &[CodeBuddyModelDescriptor],
    current_model: Option<&str>,
) {
    if models.is_empty() {
        return;
    }
    let Ok(id) = ProviderId::try_new(provider_id) else {
        return;
    };
    let entries = codebuddy_models_to_entries(models, current_model);
    if !entries.is_empty() {
        telemetry
            .provider_registry()
            .set_discovered_models(&id, entries);
    }
}

impl ProviderRuntimeRegistry {
    /// Probes a CodeBuddy instance via its official `codebuddy --acp` interface: `initialize` +
    /// `session/new` confirms the CLI is signed in (`-32000` when signed out) and populates the
    /// instance's full live model catalog with authentic context windows.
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
            .map(|p| p.display().to_string())
            .or_else(|| profile.driver.default_binary_name().map(str::to_owned))
            .unwrap_or_else(|| "codebuddy".to_owned());
        let program = which_in_path(&binary).ok_or_else(|| ProviderProbeError::BinaryNotFound {
            provider_id: provider_id(),
            binary: binary.clone(),
        })?;

        let data_dir = self.core.resolved_data_dir(profile);
        let args = if profile.command_args.is_empty() {
            codebuddy_default_args()
        } else {
            profile.command_args.clone()
        };
        let cwd = session_cwd();
        let spawn = StdioSpawnConfig {
            program: program.clone(),
            args,
            cwd: cwd.clone(),
            env: stateful_child_env(profile, api_key, proxy, data_dir.as_deref()),
            env_remove: dispatch::inherited_key_envs(profile, api_key, data_dir.as_deref()),
            max_line_bytes: CODEBUDDY_PROBE_MAX_LINE_BYTES,
            framing: RpcFraming::JsonRpc,
        };
        let cb_error = |source| match source {
            StatefulRpcError::Rpc { code, .. } if code == ACP_AUTH_REQUIRED => {
                ProviderProbeError::CodeBuddySignedOut {
                    provider_id: provider_id(),
                }
            }
            StatefulRpcError::Upstream {
                kind: UpstreamFailure::AuthRequired,
                ..
            } => ProviderProbeError::CodeBuddySignedOut {
                provider_id: provider_id(),
            },
            other => ProviderProbeError::CodeBuddy {
                provider_id: provider_id(),
                source: other,
            },
        };

        let peer = StdioRpcPeer::spawn(&spawn).map_err(cb_error)?;
        let handshake = async {
            let init_res: serde_json::Value = peer
                .request(
                    "initialize",
                    &serde_json::json!({
                        "protocolVersion": ACP_PROTOCOL_VERSION,
                        "clientCapabilities": {
                            "fs": { "readTextFile": false, "writeTextFile": false },
                            "terminal": false
                        },
                        "clientInfo": {
                            "name": "liftgate",
                            "version": env!("CARGO_PKG_VERSION")
                        }
                    }),
                )
                .await?;
            let new_res: serde_json::Value = peer
                .request(
                    "session/new",
                    &serde_json::json!({
                        "cwd": cwd.to_string_lossy(),
                        "mcpServers": [],
                    }),
                )
                .await?;
            let mut models = Vec::new();
            let mut current = None;
            merge_codebuddy_models(
                &mut models,
                &mut current,
                extract_codebuddy_models(&init_res),
            );
            while let Some(msg) = peer.try_next_inbound().await {
                if let Some(req_id) = msg.id {
                    let _ = peer
                        .respond(
                            req_id,
                            &serde_json::json!({ "outcome": { "outcome": "cancelled" } }),
                        )
                        .await;
                    continue;
                }
                merge_codebuddy_models(
                    &mut models,
                    &mut current,
                    extract_codebuddy_models(&msg.params),
                );
            }
            merge_codebuddy_models(
                &mut models,
                &mut current,
                extract_codebuddy_models(&new_res),
            );
            Ok::<_, StatefulRpcError>((models, current))
        };

        let (models, current) = tokio::time::timeout(CODEBUDDY_PROBE_TIMEOUT, handshake)
            .await
            .map_err(|_| {
                cb_error(StatefulRpcError::Timeout {
                    elapsed_ms: u64::try_from(CODEBUDDY_PROBE_TIMEOUT.as_millis())
                        .unwrap_or(u64::MAX),
                })
            })?
            .map_err(cb_error)?;

        let discovered_count = models.len();
        let entries = codebuddy_models_to_entries(&models, current.as_deref());
        report.binary = Some(program.display().to_string());
        report.models_discovered = Some(discovered_count);
        if !entries.is_empty() {
            self.core.set_discovered_models(&profile.id, entries);
        }
        Ok(())
    }
}
