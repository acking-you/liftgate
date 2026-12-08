//! Connectivity probe (`DashboardService/GetSandAccessStatus` + `GrokBotService/GetGrokBotRuntimeCapabilities`)
//! and live model discovery (`AiService/AvailableModels`) for Grok Bot instances.

use std::time::Instant;

use liftgate_grok_bot_proto::{
    ConnectErrorCode, DEFAULT_GROK_BOT_MODEL_ID,
    messages::{
        AvailableModel, AvailableModelsRequest, AvailableModelsResponse, AvailableModelsScope,
        CloudAgentPersonalScope, CloudAgentRequestScope, CloudAgentScopeTarget,
        GetGrokBotAgentPreferenceRequest, GetGrokBotAgentPreferenceResponse,
        GetGrokBotRuntimeCapabilitiesRequest, GetGrokBotRuntimeCapabilitiesResponse,
        GetSandAccessStatusRequest, GetSandAccessStatusResponse, GrokBotRuntimeCapabilities,
        ListGrokBotAgentsRequest, ListGrokBotAgentsResponse, ModelDegradationStatus,
        RPC_AVAILABLE_MODELS, RPC_GET_GROK_BOT_AGENT_PREFERENCE,
        RPC_GET_GROK_BOT_RUNTIME_CAPABILITIES, RPC_GET_SAND_ACCESS_STATUS,
        RPC_LIST_GROK_BOT_AGENTS, SandAccessBlockReason, SandAccessState,
    },
};
use liftgate_http_transport::{HttpBinaryTransport, HttpSseTransport};
use liftgate_types::provider::{
    ProviderDriverKind, ProviderModelEntry, builtin_models_for_driver, context_limits_for_driver,
};

use crate::{
    client::{GrokBotInstanceConfig, GrokBotRpcClient, UnaryCallOptions},
    error::GrokBotRuntimeError,
};

const DEFAULT_GROK_BOT_MAX_OUTPUT_TOKENS: u64 = 65_536;

/// Summary returned by [`probe_instance`] (`lg provider test` / dashboard "Test").
#[derive(Clone, Debug, PartialEq)]
pub struct GrokBotProbeReport {
    pub instance_id: String,
    pub endpoint: String,
    pub latency_ms: u64,
    pub access_status: GetSandAccessStatusResponse,
    pub runtime_capabilities: Option<GrokBotRuntimeCapabilities>,
    pub models: Vec<ProviderModelEntry>,
    pub account_email: Option<String>,
    pub team_id: Option<i64>,
}

/// Validates a `GetSandAccessStatusResponse`, rejecting `PaymentRequired`, `Unavailable`, or
/// explicit account/team block reasons with an actionable [`GrokBotRuntimeError::AccessDenied`].
pub fn validate_sand_access_status(
    access: &GetSandAccessStatusResponse,
) -> Result<(), GrokBotRuntimeError> {
    let has_block_reason = !matches!(
        access.block_reason,
        SandAccessBlockReason::Unspecified | SandAccessBlockReason::None
    );
    let denied = matches!(
        access.state,
        SandAccessState::PaymentRequired | SandAccessState::Unavailable
    ) || (matches!(access.state, SandAccessState::Unspecified) && has_block_reason);

    if !denied {
        return Ok(());
    }

    let paywall_hint = access.unified_access_paywall.as_ref().and_then(|pw| {
        let title = pw.title.trim();
        let body = pw.body.trim();
        if !title.is_empty() && !body.is_empty() {
            Some(format!("{title}: {body}"))
        } else if !body.is_empty() {
            Some(body.to_owned())
        } else if !title.is_empty() {
            Some(title.to_owned())
        } else {
            None
        }
    });

    let detail = paywall_hint
        .unwrap_or_else(|| describe_access_denial(access.state, access.block_reason).to_owned());

    Err(GrokBotRuntimeError::AccessDenied {
        state: access.state,
        block_reason: access.block_reason,
        detail,
    })
}

const fn describe_access_denial(
    state: SandAccessState,
    reason: SandAccessBlockReason,
) -> &'static str {
    match reason {
        SandAccessBlockReason::TeamPrivacyMode => {
            "team privacy mode policy blocks Grok Bot cloud agents"
        }
        SandAccessBlockReason::TeamSetupRequired => {
            "team setup is required before Grok Bot can be used"
        }
        SandAccessBlockReason::TeamAccessRequired => {
            "team administrator has not granted Grok Bot access"
        }
        SandAccessBlockReason::NotOffered => "Grok Bot is not offered for this account or region",
        SandAccessBlockReason::FreeTrialAvailable => {
            "activate your Grok Bot trial in Grok Bot.app or cursor.com first"
        }
        SandAccessBlockReason::PaywallIndividual
        | SandAccessBlockReason::PaywallTeamMember
        | SandAccessBlockReason::PaywallTeamAdmin => {
            "an active Cursor Pro / SuperGrok plan or usage credit is required"
        }
        SandAccessBlockReason::UnderMinimumAge => {
            "account does not meet the minimum age requirement for Grok Bot"
        }
        SandAccessBlockReason::FreeTierTrainingRequired => {
            "free-tier usage requires accepting data-sharing terms in Grok Bot settings"
        }
        SandAccessBlockReason::Unspecified
        | SandAccessBlockReason::None
        | SandAccessBlockReason::Unknown(_) => match state {
            SandAccessState::PaymentRequired => {
                "payment or plan upgrade is required to use Grok Bot"
            }
            SandAccessState::Unavailable
            | SandAccessState::Granted
            | SandAccessState::Unspecified
            | SandAccessState::Unknown(_) => "Grok Bot access is unavailable for this account",
        },
    }
}

/// Maps an `AvailableModelsResponse` from `AiService/AvailableModels` into normalized
/// [`ProviderModelEntry`] items suitable for `ProviderProfileConfig::merged_models`.
#[must_use]
pub fn map_available_models_response(resp: &AvailableModelsResponse) -> Vec<ProviderModelEntry> {
    let curated = builtin_models_for_driver(ProviderDriverKind::GrokBot);
    let experimental_id = resp
        .experimental_model_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut out: Vec<ProviderModelEntry> = Vec::new();
    let push_unique = |entry: ProviderModelEntry, list: &mut Vec<ProviderModelEntry>| {
        if !list
            .iter()
            .any(|existing| existing.id.eq_ignore_ascii_case(&entry.id))
        {
            list.push(entry);
        }
    };

    for m in &resp.models {
        let Some(entry) = map_single_available_model(m, &curated, experimental_id) else {
            continue;
        };
        push_unique(entry, &mut out);
    }

    if out.is_empty() {
        for raw_name in &resp.model_names {
            let id = raw_name.trim();
            if id.is_empty() {
                continue;
            }
            push_unique(fallback_model_entry(id, &curated), &mut out);
        }
    }

    if let Some(exp_id) = experimental_id {
        push_unique(fallback_model_entry(exp_id, &curated), &mut out);
    }

    if out.is_empty() {
        return curated;
    }

    out
}

fn map_single_available_model(
    model: &AvailableModel,
    curated: &[ProviderModelEntry],
    experimental_id: Option<&str>,
) -> Option<ProviderModelEntry> {
    let id = model.name.trim();
    if id.is_empty() {
        return None;
    }
    if model.degradation_status == Some(ModelDegradationStatus::Disabled) {
        return None;
    }
    if model.only_supports_cmd_k == Some(true) || model.supports_agent == Some(false) {
        return None;
    }

    let is_primary_or_experimental = id.eq_ignore_ascii_case(DEFAULT_GROK_BOT_MODEL_ID)
        || experimental_id.is_some_and(|exp| id.eq_ignore_ascii_case(exp))
        || curated.iter().any(|c| c.id.eq_ignore_ascii_case(id));
    if model.is_hidden == Some(true) && !is_primary_or_experimental {
        return None;
    }

    let curated_match = curated.iter().find(|c| c.id.eq_ignore_ascii_case(id));
    let (default_win, default_compact) = context_limits_for_driver(id, ProviderDriverKind::GrokBot);

    let window = model
        .context_token_limit_for_max_mode
        .or(model.context_token_limit)
        .and_then(|n| u64::try_from(n).ok())
        .filter(|&n| n > 0)
        .or_else(|| curated_match.map(|c| c.context_window_tokens))
        .unwrap_or(default_win);

    let compact = model
        .auto_context_extended_max_tokens
        .or(model.auto_context_max_tokens)
        .and_then(|n| u64::try_from(n).ok())
        .filter(|&n| n > 0 && n < window)
        .or_else(|| {
            curated_match
                .map(|c| c.auto_compact_token_limit)
                .filter(|&c| c > 0 && c <= window)
        })
        .unwrap_or_else(|| {
            if window == default_win {
                default_compact
            } else {
                window.saturating_mul(85) / 100
            }
        });

    let display_name = model
        .client_display_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| curated_match.map(|c| c.display_name.clone()))
        .unwrap_or_else(|| id.to_owned());

    let max_output_tokens =
        curated_match.map_or(DEFAULT_GROK_BOT_MAX_OUTPUT_TOKENS, |c| c.max_output_tokens);

    Some(ProviderModelEntry {
        id: id.to_owned(),
        display_name,
        context_window_tokens: window,
        auto_compact_token_limit: compact,
        max_output_tokens,
        supports_reasoning: model.supports_thinking.unwrap_or(true),
        supports_vision: model.supports_images.unwrap_or(true),
        harness_context_window_tokens: None,
        harness_auto_compact_token_limit: None,
    })
}

fn fallback_model_entry(id: &str, curated: &[ProviderModelEntry]) -> ProviderModelEntry {
    if let Some(known) = curated.iter().find(|c| c.id.eq_ignore_ascii_case(id)) {
        return known.clone();
    }
    let (window, compact) = context_limits_for_driver(id, ProviderDriverKind::GrokBot);
    ProviderModelEntry {
        id: id.to_owned(),
        display_name: id.to_owned(),
        context_window_tokens: window,
        auto_compact_token_limit: compact,
        max_output_tokens: DEFAULT_GROK_BOT_MAX_OUTPUT_TOKENS,
        supports_reasoning: true,
        supports_vision: true,
        harness_context_window_tokens: None,
        harness_auto_compact_token_limit: None,
    }
}

/// Result of probing `GrokBotService/GetGrokBotAgentPreference`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ModelPreferenceAccess {
    /// Upstream locks model selection (`enabled == false`, `PermissionDenied`, or `Unimplemented`);
    /// advertise only the curated synthetic entries (`grok-bot-auto` and `grok-bot-chat`).
    Locked,
    /// Upstream exposes selectable models (`enabled == true` or non-lock error); prepend
    /// `grok-bot-auto` and `grok-bot-chat` ahead of the discovered selectable entries.
    Selectable,
}

/// Probes `GrokBotService/GetGrokBotAgentPreference` to determine whether upstream locks
/// model selection to server-side auto routing (`enabled == false`, `PermissionDenied`, or
/// `Unimplemented`).
async fn probe_model_preference_access<T: HttpBinaryTransport + HttpSseTransport + Clone>(
    client: &GrokBotRpcClient<T>,
    config: &GrokBotInstanceConfig,
) -> ModelPreferenceAccess {
    let agent_id = client
        .call_unary::<_, ListGrokBotAgentsResponse>(
            config,
            RPC_LIST_GROK_BOT_AGENTS,
            &ListGrokBotAgentsRequest::default(),
        )
        .await
        .ok()
        .and_then(|listed| {
            listed.agents.into_iter().find_map(|a| {
                let id = if !a.agent_id.trim().is_empty() {
                    a.agent_id
                } else {
                    a.id
                };
                let trimmed = id.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            })
        })
        .unwrap_or_default();

    match client
        .call_unary::<_, GetGrokBotAgentPreferenceResponse>(
            config,
            RPC_GET_GROK_BOT_AGENT_PREFERENCE,
            &GetGrokBotAgentPreferenceRequest { agent_id },
        )
        .await
    {
        Ok(pref) if !pref.enabled => ModelPreferenceAccess::Locked,
        Err(GrokBotRuntimeError::ConnectRpc { error, .. })
            if matches!(
                error.code,
                ConnectErrorCode::PermissionDenied | ConnectErrorCode::Unimplemented
            ) =>
        {
            ModelPreferenceAccess::Locked
        }
        Ok(_) | Err(_) => ModelPreferenceAccess::Selectable,
    }
}

/// Queries `AiService/AvailableModels` (and checks `GetGrokBotAgentPreference`) for `config`
/// and normalizes the result into [`ProviderModelEntry`] items.
///
/// When `GrokBotService` locks model selection (`GetGrokBotAgentPreference.enabled == false`,
/// `PermissionDenied`, or `Unimplemented`), returns only the synthetic `grok-bot-auto`
/// (`"Grok Bot Auto"`) and `grok-bot-chat` (`"Grok Bot Chat"`) entries instead of exposing
/// unrelated Cursor IDE models. When selection is enabled (`enabled == true`), always includes
/// `grok-bot-auto` and `grok-bot-chat` first followed by discovered selectable models.
pub async fn discover_models<T: HttpBinaryTransport + HttpSseTransport + Clone>(
    client: &GrokBotRpcClient<T>,
    config: &GrokBotInstanceConfig,
) -> Result<Vec<ProviderModelEntry>, GrokBotRuntimeError> {
    let session = client.auth_cache().resolve(&config.auth_request()).await?;
    let curated = builtin_models_for_driver(ProviderDriverKind::GrokBot);
    if probe_model_preference_access(client, config).await == ModelPreferenceAccess::Locked {
        return Ok(curated);
    }
    let scope_target = match session
        .team_id
        .and_then(|id| i32::try_from(id).ok())
        .filter(|&id| id > 0)
    {
        Some(team_id) => CloudAgentScopeTarget::TeamId(team_id),
        None => CloudAgentScopeTarget::Personal(CloudAgentPersonalScope),
    };

    let req = AvailableModelsRequest {
        include_long_context_models: true,
        use_model_parameters: Some(true),
        scope: Some(AvailableModelsScope::UserAvailable),
        use_cloud_agent_effort_modes: Some(true),
        expected_scope: Some(CloudAgentRequestScope {
            scope: Some(scope_target),
        }),
        include_cloud_agent_default_model: Some(true),
        ..AvailableModelsRequest::default()
    };

    let resp: AvailableModelsResponse = client
        .call_unary(config, RPC_AVAILABLE_MODELS, &req)
        .await?;
    let mapped = map_available_models_response(&resp);
    let mut out = curated;
    for entry in mapped {
        if !out
            .iter()
            .any(|existing| existing.id.eq_ignore_ascii_case(&entry.id))
        {
            out.push(entry);
        }
    }
    Ok(out)
}

/// Verifies Grok Bot connectivity, account access entitlement (`DashboardService/GetSandAccessStatus`),
/// optional `GrokBotService/GetGrokBotRuntimeCapabilities`, and model catalog (`AiService/AvailableModels`).
pub async fn probe_instance<T: HttpBinaryTransport + HttpSseTransport + Clone>(
    client: &GrokBotRpcClient<T>,
    config: &GrokBotInstanceConfig,
) -> Result<GrokBotProbeReport, GrokBotRuntimeError> {
    let started = Instant::now();

    let (access_status, session) = client
        .call_unary_with_session::<_, GetSandAccessStatusResponse>(
            config,
            RPC_GET_SAND_ACCESS_STATUS,
            &GetSandAccessStatusRequest,
            UnaryCallOptions::default(),
        )
        .await?;
    validate_sand_access_status(&access_status)?;

    let runtime_capabilities = match client
        .call_unary::<_, GetGrokBotRuntimeCapabilitiesResponse>(
            config,
            RPC_GET_GROK_BOT_RUNTIME_CAPABILITIES,
            &GetGrokBotRuntimeCapabilitiesRequest,
        )
        .await
    {
        Ok(resp) => resp.capabilities,
        Err(GrokBotRuntimeError::ConnectRpc { error, .. })
            if error.code == ConnectErrorCode::Unimplemented =>
        {
            None
        }
        Err(other) => return Err(other),
    };

    let models = match discover_models(client, config).await {
        Ok(discovered) => discovered,
        Err(GrokBotRuntimeError::ConnectRpc { error, .. })
            if error.code == ConnectErrorCode::Unimplemented =>
        {
            builtin_models_for_driver(ProviderDriverKind::GrokBot)
        }
        Err(other) => return Err(other),
    };

    let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    Ok(GrokBotProbeReport {
        instance_id: config.instance_id.as_str().to_owned(),
        endpoint: config.endpoint.clone(),
        latency_ms,
        access_status,
        runtime_capabilities,
        models,
        account_email: session.email,
        team_id: session.team_id,
    })
}
