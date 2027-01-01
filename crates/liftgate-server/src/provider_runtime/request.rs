use super::*;
use liftgate_codex_models::Effort;

/// The same capability drives the menu and the outgoing request. Prefer
/// explicit provider metadata over a generic model-name match.
pub(crate) fn codex_effort(
    profile: &ProviderProfileConfig,
    model: &str,
    entry: Option<&ProviderModelEntry>,
) -> Effort {
    if entry.is_some_and(|m| !m.supports_reasoning) {
        return Effort::Fixed;
    }
    // A CLI's list describes one account, so even two instances of the
    // same driver can advertise different choices for one model ID.
    let custom = profile.codex_efforts.get(model);
    let native = entry.and_then(|m| m.native_efforts.as_ref());
    let configured = |allowed: Option<&[&str]>| {
        custom.or(native).map(|levels| {
            Effort::custom(
                levels
                    .iter()
                    .copied()
                    .filter(|level| native.is_none_or(|opts| opts.contains(level)))
                    .map(ReasoningEffort::as_suffix)
                    .filter(|s| allowed.is_none_or(|opts| opts.contains(s))),
            )
        })
    };
    let codec = |levels: &'static [&'static str]| {
        configured(Some(levels)).unwrap_or_else(|| Effort::field(levels))
    };
    match profile.driver {
        ProviderDriverKind::AgyAcp => Effort::Variants,
        ProviderDriverKind::GrokBot => Effort::Fixed,
        // The thinking levels of the chat's menu.
        ProviderDriverKind::GeminiApp => {
            configured(None).unwrap_or_else(|| Effort::field(&["low", "medium", "high"]))
        }
        ProviderDriverKind::ClaudeCode | ProviderDriverKind::AnthropicMessages => codec(
            liftgate_provider_http::codecs::anthropic_reasoning_levels(model),
        ),
        ProviderDriverKind::GoogleGemini => codec(
            liftgate_provider_http::codecs::gemini_reasoning_levels(model),
        ),
        ProviderDriverKind::OpenAiResponses => {
            configured(None).unwrap_or_else(|| liftgate_codex_models::responses(model))
        }
        ProviderDriverKind::CodexAppServer => {
            configured(None).unwrap_or_else(|| liftgate_codex_models::app_server(model))
        }
        ProviderDriverKind::GrokAcp => configured(None).unwrap_or(Effort::Fixed),
        ProviderDriverKind::CodeBuddyAcp
        | ProviderDriverKind::PiRpc
        | ProviderDriverKind::OmpRpc => {
            configured(None).unwrap_or_else(|| Effort::field(&liftgate_codex_models::LEVELS))
        }
    }
}

pub(super) fn resolve_non_agy_model_and_effort(
    profile: &ProviderProfileConfig,
    live_catalog: Option<&[ProviderModelEntry]>,
    req: &NormalizedTurnRequest,
) -> (ModelId, Option<ReasoningEffort>) {
    let fallback;
    let models = match live_catalog {
        Some(models) => models,
        None => {
            fallback = profile.effective_models();
            &fallback
        }
    };
    let codex = matches!(
        req.detected_harness,
        Some(liftgate_types::harness_prompt::DetectedHarness::Codex)
    );
    let (model, effort) = select_driver_model(profile, models, req, codex);
    let model = claude_alias(profile, models, model.as_str()).unwrap_or(model);
    // Titles, fast paths, legacy aliases and fallback turns can all change
    // the target. Negotiate against the model that will actually run.
    let Some(requested) = effort.filter(|_| codex) else {
        return (model, effort);
    };
    let entry = models
        .iter()
        .find(|m| m.id.eq_ignore_ascii_case(model.as_str()));
    let supported = codex_effort(profile, model.as_str(), entry)
        .supported(requested.as_suffix())
        .and_then(ReasoningEffort::from_effort_str);
    (model, supported)
}

fn claude_alias(
    profile: &ProviderProfileConfig,
    models: &[ProviderModelEntry],
    raw: &str,
) -> Option<ModelId> {
    let current = match profile.driver {
        ProviderDriverKind::ClaudeCode => models.iter().any(|m| m.id == "claude-opus-5-6"),
        ProviderDriverKind::AnthropicMessages => true,
        _ => return None,
    };
    let canonical = liftgate_types::provider::claude_model_alias(raw, current)?;
    ModelId::try_new(canonical).ok()
}

fn select_driver_model(
    profile: &ProviderProfileConfig,
    models: &[ProviderModelEntry],
    req: &NormalizedTurnRequest,
    codex: bool,
) -> (ModelId, Option<ReasoningEffort>) {
    if let Some(aux) = req.auxiliary_task
        && aux != AuxiliaryTaskKind::CodexGuardian
    {
        if matches!(aux, AuxiliaryTaskKind::SessionTitleOrTopic)
            && let Some(ref tm) = profile.title_model
        {
            return (tm.clone(), req.reasoning_effort);
        }
        if let Some(ref fm) = profile.fast_model {
            return (fm.clone(), req.reasoning_effort);
        }
    }
    if let Some(raw_req) = req
        .requested_model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        // A field-based ID can itself end in "-high". Keep an exact hit
        // verbatim, even when an old thread requests a different effort.
        if codex
            && let Some(entry) = models.iter().find(|m| m.id.eq_ignore_ascii_case(raw_req))
            && let Ok(id) = ModelId::try_new(&entry.id)
        {
            return (id, req.reasoning_effort);
        }
        let (clean_base, suffix_effort) = strip_model_effort_and_window_tags(raw_req);
        let effective_effort = req.reasoning_effort.or(suffix_effort);
        if let Some(id) = claude_alias(profile, models, clean_base.as_ref()) {
            return (id, effective_effort);
        }
        if models.iter().any(|m| {
            m.id.eq_ignore_ascii_case(raw_req)
                || liftgate_types::model::strip_known_effort_suffix(&m.id)
                    .eq_ignore_ascii_case(clean_base.as_ref())
        }) {
            let catalog: Vec<AvailableModel> = models
                .iter()
                .map(|m| AvailableModel {
                    model_id: m.id.clone(),
                    name: m.display_name.clone(),
                })
                .collect();
            return (
                resolve_model_id(
                    Some(raw_req),
                    effective_effort.or(req.model_selection_effort()),
                    &catalog,
                    &profile.default_model,
                ),
                effective_effort,
            );
        }
        // When a harness built on another vendor sends a foreign default slug (e.g. `claude-sonnet-*`
        // sent to OpenAI, or `gpt-*` sent to Anthropic), map cleanly to this provider's default model;
        // otherwise honor custom same-family model IDs verbatim!
        let lower = clean_base.to_ascii_lowercase();
        let is_claude = lower.starts_with("claude-");
        let is_gemini = lower.starts_with("gemini-");
        let is_grok = lower.starts_with("grok-");
        let is_openai =
            lower.starts_with("gpt-") || lower.starts_with("o3") || lower.starts_with("o4");
        let foreign_slug = match profile.driver {
            ProviderDriverKind::OpenAiResponses | ProviderDriverKind::CodexAppServer => {
                is_claude || is_gemini || is_grok
            }
            ProviderDriverKind::AnthropicMessages => is_openai || is_gemini || is_grok,
            ProviderDriverKind::GoogleGemini => is_claude || is_openai || is_grok,
            ProviderDriverKind::GrokAcp | ProviderDriverKind::GrokBot => {
                is_claude || is_gemini || is_openai
            }
            // Any name in the chat's menu, listed here or not. The page says when it has none.
            ProviderDriverKind::GeminiApp => {
                !lower.starts_with(liftgate_types::model::GEMINI_APP_MODEL_PREFIX)
            }
            // CodeBuddy and Pi serve several vendors' models; an id their CLI does not list
            // falls back to the session's own model in the dialect.
            ProviderDriverKind::AgyAcp
            | ProviderDriverKind::ClaudeCode
            | ProviderDriverKind::CodeBuddyAcp
            | ProviderDriverKind::PiRpc
            | ProviderDriverKind::OmpRpc => false,
        };
        if foreign_slug {
            return (profile.default_model.clone(), effective_effort);
        }
        if !clean_base.is_empty()
            && let Ok(stripped_id) = ModelId::try_new(clean_base.as_ref())
        {
            return (stripped_id, effective_effort);
        }
        if let Ok(custom_id) = ModelId::try_new(raw_req) {
            return (custom_id, effective_effort);
        }
        return (profile.default_model.clone(), effective_effort);
    }
    if profile.driver == ProviderDriverKind::ClaudeCode
        && let Some(entry) = models.first()
        && let Ok(id) = ModelId::try_new(&entry.id)
    {
        return (id, req.reasoning_effort);
    }
    (profile.default_model.clone(), req.reasoning_effort)
}

pub(crate) fn estimate_raw_tool_bytes(tools: &[CanonicalToolSpec]) -> usize {
    tools.iter().fold(0usize, |acc, t| {
        let schema_len = match &t.kind {
            CanonicalToolKind::Function { parameters_json } => parameters_json.len(),
            CanonicalToolKind::Custom { format_json } => format_json.as_deref().map_or(0, str::len),
        };
        acc.saturating_add(t.name.len())
            .saturating_add(t.description.as_deref().map_or(0, str::len))
            .saturating_add(schema_len)
    })
}

/// Applies the policy's media retention to an outbound copy of the history and logs what it dropped.
///
/// Callers pass the copy they forward; session prefix hashes and stored history keep the original.
pub(crate) fn retain_outbound_media<'a>(
    messages: std::borrow::Cow<'a, [CanonicalMessage]>,
    policy: &liftgate_types::provider::OptimizationPolicy,
) -> std::borrow::Cow<'a, [CanonicalMessage]> {
    let (out, report) = liftgate_media_retention::apply_policy(messages, policy);
    if report.changed() {
        tracing::info!(
            input_media = report.input,
            omitted_media = report.removed,
            omitted_bytes = report.removed_bytes,
            "media retention omitted older attachments from the outbound prompt"
        );
    }
    out
}

pub(crate) fn find_tool_name_for_call_id<'a>(
    messages: &'a [CanonicalMessage],
    call_id: &str,
) -> Option<&'a str> {
    let target_suffix = liftgate_tool_virtualizer::strip_call_prefix(call_id);
    messages.iter().rev().find_map(|msg| {
        msg.parts.iter().find_map(|part| match part {
            CanonicalPart::ToolCall {
                call_id: id, name, ..
            } if id == call_id
                || (!target_suffix.is_empty()
                    && liftgate_tool_virtualizer::strip_call_prefix(id) == target_suffix) =>
            {
                Some(name.as_str())
            }
            _ => None,
        })
    })
}

/// Keep oversized tool output available to the local reader for this request only. The
/// content-addressed reference and excerpt are identical when a harness replays its history.
pub(super) fn compact_native_tool_results<'a>(
    messages: &mut [CanonicalMessage],
    limit: std::num::NonZeroUsize,
    lookup: impl Fn(
        &str,
    ) -> (
        &'a str,
        Option<&'a liftgate_types::canonical::CodexOutputLayout>,
    ),
    mut observe: impl FnMut(&str, &str, &str, &str, bool),
) -> HashMap<String, String> {
    use liftgate_types::session_key::{
        SpillReaderName, fit_codex_tool_result, format_content_addressed_spill_filename,
        truncate_head_tail_lines,
    };

    let mut outputs = HashMap::new();
    for msg in messages {
        for part in &mut msg.parts {
            if let CanonicalPart::ToolResult {
                call_id, output, ..
            } = part
                && output.len() > limit.get()
            {
                let reference = || format_content_addressed_spill_filename("tool output", output);
                let (name, layout) = lookup(call_id);
                let fitted = layout.and_then(|layout| {
                    fit_codex_tool_result(
                        output,
                        layout,
                        limit.get(),
                        SpillReaderName::Local,
                        || Some(reference()),
                    )
                });
                let (text, reference) = fitted.unwrap_or_else(|| {
                    let path = reference();
                    let notice = format!(
                        "\nUse read_context_spill with path `{path}` for the complete output."
                    );
                    let mut excerpt = truncate_head_tail_lines(
                        output,
                        limit.get().saturating_sub(notice.len()),
                        "tool output",
                    );
                    excerpt.push_str(&notice);
                    (excerpt, Some(path))
                });
                observe(call_id, name, output, &text, reference.is_some());
                let original = std::mem::replace(output, text);
                if let Some(path) = reference {
                    outputs.insert(path, original);
                }
            }
        }
    }
    outputs
}

/// The session pool indexes the rendered conversation. Diagnostics index the
/// original request, including standalone instructions and filtered messages.
pub(super) struct ConversationIndices {
    kept: Vec<usize>,
    original_len: usize,
}

impl ConversationIndices {
    pub(super) fn delta(&self, start: usize) -> usize {
        if start == 0 {
            0
        } else {
            self.kept.get(start).copied().unwrap_or(self.original_len)
        }
    }
}

pub(super) fn split_system_and_conversation_messages(
    rendered: &[CanonicalMessage],
    strip_billing: bool,
) -> (Vec<String>, Vec<CanonicalMessage>, ConversationIndices) {
    let mut kept = Vec::with_capacity(rendered.len());
    let mut sys_blocks: Vec<String> = Vec::new();
    let mut out_msgs: Vec<CanonicalMessage> = Vec::with_capacity(rendered.len());
    let mut call_args_by_id = HashMap::new();
    let mut previous_edit = None;

    for (msg_idx, msg) in rendered.iter().enumerate() {
        let mut kept_parts: Vec<CanonicalPart> = Vec::with_capacity(msg.parts.len());
        for part in &msg.parts {
            match part {
                CanonicalPart::ToolCall {
                    call_id,
                    name,
                    arguments,
                    ..
                } => {
                    call_args_by_id.insert(
                        call_id.as_str(),
                        (name == "apply_patch", arguments.as_str()),
                    );
                    kept_parts.push(part.clone());
                }
                CanonicalPart::Text(raw_text) => {
                    let cleaned = if strip_billing {
                        strip_billing_noise(raw_text)
                    } else {
                        raw_text.clone()
                    };
                    if msg_idx == 0
                        && msg.role == CanonicalRole::User
                        && let Some(inner) = extract_pure_developer_block(&cleaned)
                    {
                        if !inner.is_empty() {
                            sys_blocks.push(inner);
                        }
                    } else if !cleaned.trim().is_empty() {
                        kept_parts.push(CanonicalPart::Text(cleaned));
                    }
                }
                CanonicalPart::ToolResult {
                    call_id,
                    output,
                    is_error,
                } => {
                    let cleaned = if strip_billing {
                        let s = strip_billing_noise(output);
                        scrub_terminal_control_noise(&s).into_owned()
                    } else {
                        output.clone()
                    };
                    let patch_failed = crate::tool_calls::reports_apply_patch_failure(&cleaned);
                    let cmd_rejected =
                        crate::tool_calls::reports_command_launch_or_rejection(&cleaned);
                    let call = call_args_by_id.get(call_id.as_str()).copied();
                    let final_output = liftgate_v4a::diagnose_after_edit(
                        &cleaned,
                        call.map(|(_, args)| args),
                        previous_edit.filter(|_| matches!(call, Some((true, _)))),
                    )
                    .unwrap_or(cleaned);
                    if let Some((true, patch)) = call
                        && !*is_error
                        && !patch_failed
                        && final_output.starts_with("Exit code: 0\n")
                        && final_output
                            .contains("\nOutput:\nSuccess. Updated the following files:\n")
                    {
                        previous_edit = (patch.starts_with("*** Begin Patch\n")
                            && patch.len() <= crate::tool_calls::DEFAULT_MAX_TOOL_CALL_FIELD_BYTES)
                            .then_some(patch);
                    }
                    kept_parts.push(CanonicalPart::ToolResult {
                        call_id: call_id.clone(),
                        output: final_output,
                        is_error: *is_error || patch_failed || cmd_rejected.is_some(),
                    });
                }
                other => kept_parts.push(other.clone()),
            }
        }
        if !kept_parts.is_empty() {
            kept.push(msg_idx);
            out_msgs.push(CanonicalMessage {
                role: msg.role,
                parts: kept_parts,
            });
        }
    }

    if out_msgs.is_empty() {
        out_msgs.push(CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::Text(".".to_owned())],
        });
    }
    (
        sys_blocks,
        out_msgs,
        ConversationIndices {
            kept,
            original_len: rendered.len(),
        },
    )
}

pub(super) fn extract_pure_developer_block(text: &str) -> Option<String> {
    let trimmed = text.trim();
    let rest = trimmed.strip_prefix("<developer_instructions>")?;
    let inner = rest.strip_suffix("</developer_instructions>")?;
    if inner.contains("<developer_instructions>") {
        return None;
    }
    Some(inner.trim().to_owned())
}

/// Some compatible endpoints only describe prompt overflow in the invalid-request message.
fn recognize_context_overflow(err: PlatformApiError) -> PlatformApiError {
    match err {
        PlatformApiError::InvalidRequest { message, .. }
            if liftgate_acp_banners::classify_upstream_error_text(&message)
                == Some(liftgate_acp_banners::UpstreamBannerSignal::ContextLengthExceeded) =>
        {
            PlatformApiError::ContextLengthExceeded { message }
        }
        other => other,
    }
}

pub(super) fn map_platform_error_to_acp(err: PlatformApiError, model: &str) -> AcpError {
    match recognize_context_overflow(err) {
        PlatformApiError::RateLimited {
            message,
            retry_after_ms,
            ..
        } => AcpError::UpstreamRateLimited {
            model: model.to_owned(),
            detail: message,
            retry_after_ms,
            model_only: false,
        },
        PlatformApiError::QuotaExhausted { message, .. } => AcpError::UpstreamQuotaExhausted {
            model: model.to_owned(),
            detail: message,
            model_only: false,
            retry_after_ms: None,
        },
        PlatformApiError::Timeout { elapsed_ms } => AcpError::TurnTimeout {
            seconds: (elapsed_ms / 1_000).max(1),
        },
        PlatformApiError::ContextLengthExceeded { message } => AcpError::ContextLengthExceeded {
            model: model.to_owned(),
            detail: message,
        },
        other => AcpError::Rpc {
            method: "http_sse",
            code: -32000,
            message: other.to_string(),
        },
    }
}

pub(super) fn map_platform_error_to_gateway(err: PlatformApiError, model: &str) -> GatewayError {
    match recognize_context_overflow(err) {
        PlatformApiError::RateLimited {
            message,
            retry_after_ms,
            ..
        } => GatewayError::Acp {
            source: AcpError::UpstreamRateLimited {
                model: model.to_owned(),
                detail: message,
                retry_after_ms,
                model_only: false,
            },
        },
        PlatformApiError::QuotaExhausted { message, .. } => GatewayError::Acp {
            source: AcpError::UpstreamQuotaExhausted {
                model: model.to_owned(),
                detail: message,
                model_only: false,
                retry_after_ms: None,
            },
        },
        PlatformApiError::Timeout { elapsed_ms } => GatewayError::Acp {
            source: AcpError::TurnTimeout {
                seconds: (elapsed_ms / 1_000).max(1),
            },
        },
        PlatformApiError::AuthenticationFailed { status, message } => {
            let (http_status, oai_type, oai_code, anth_type) = if status == 403 {
                (
                    StatusCode::FORBIDDEN,
                    "permission_error",
                    "permission_denied",
                    "permission_error",
                )
            } else {
                (
                    StatusCode::UNAUTHORIZED,
                    "authentication_error",
                    "invalid_api_key",
                    "authentication_error",
                )
            };
            GatewayError::UpstreamProviderHttp {
                status: http_status,
                openai_type: oai_type,
                openai_code: oai_code,
                anthropic_type: anth_type,
                message,
            }
        }
        PlatformApiError::MissingCredentials { provider_id, hint } => {
            GatewayError::UpstreamProviderHttp {
                status: StatusCode::UNAUTHORIZED,
                openai_type: "authentication_error",
                openai_code: "missing_api_key",
                anthropic_type: "authentication_error",
                message: format!("missing credentials for provider `{provider_id}`: {hint}"),
            }
        }
        PlatformApiError::NotFound { message, .. } => GatewayError::UpstreamProviderHttp {
            status: StatusCode::NOT_FOUND,
            openai_type: "not_found_error",
            openai_code: "model_not_found",
            anthropic_type: "not_found_error",
            message,
        },
        PlatformApiError::InvalidUrl { url, reason } => GatewayError::UpstreamProviderHttp {
            status: StatusCode::BAD_REQUEST,
            openai_type: "invalid_request_error",
            openai_code: "invalid_url",
            anthropic_type: "invalid_request_error",
            message: format!("invalid upstream URL `{url}`: {reason}"),
        },
        PlatformApiError::ContextLengthExceeded { message } => GatewayError::Acp {
            source: AcpError::ContextLengthExceeded {
                model: model.to_owned(),
                detail: message,
            },
        },
        PlatformApiError::InvalidRequest { message, .. } => GatewayError::UpstreamProviderHttp {
            status: StatusCode::BAD_REQUEST,
            openai_type: "invalid_request_error",
            openai_code: "invalid_request",
            anthropic_type: "invalid_request_error",
            message,
        },
        PlatformApiError::UpstreamServer { status, message } => {
            GatewayError::UpstreamProviderHttp {
                status: if status == 503 {
                    StatusCode::SERVICE_UNAVAILABLE
                } else {
                    StatusCode::BAD_GATEWAY
                },
                openai_type: "api_error",
                openai_code: "upstream_error",
                anthropic_type: "api_error",
                message,
            }
        }
        PlatformApiError::Transport { message, .. } | PlatformApiError::Protocol { message } => {
            GatewayError::UpstreamProviderHttp {
                status: StatusCode::BAD_GATEWAY,
                openai_type: "api_error",
                openai_code: "upstream_transport_error",
                anthropic_type: "api_error",
                message,
            }
        }
    }
}

/// Enforce the selected provider's policy before recording affinity or starting a driver.
pub(super) fn apply_tool_policy(
    req: &mut NormalizedTurnRequest,
    resolved: &ResolvedRequestProvider,
) -> Result<(), ProtocolError> {
    let driver = resolved.profile.driver;
    if driver != ProviderDriverKind::OpenAiResponses
        && req
            .tool_constraints
            .as_ref()
            .is_some_and(|rules| rules.requires_strict_schema())
    {
        return Err(ProtocolError::UnsupportedStrictTools);
    }
    if !req.enable_native_web_fetch && !req.enable_native_web_search {
        return Ok(());
    }
    // Claude's dedicated WebSearch helper supplies this default even on dialects
    // without an iteration budget. Preserve explicit limits on ordinary turns and fetches.
    if driver != ProviderDriverKind::AnthropicMessages
        && req.auxiliary_task == Some(AuxiliaryTaskKind::WebSearchSubrequest)
        && req.hosted_web_policy.search.max_uses == Some(8)
    {
        req.hosted_web_policy.search.max_uses = None;
    }
    // Codex sends a cache-only web tool even for ordinary text turns.
    // Keep that restriction intact and explain how to omit the tool.
    if req.hosted_web_policy.offline_only
        && driver != ProviderDriverKind::OpenAiResponses
        && matches!(
            req.detected_harness,
            Some(liftgate_types::harness_prompt::DetectedHarness::Codex)
        )
    {
        return Err(ProtocolError::UnsupportedWebPolicy {
            reason: "this route cannot serve cached web search. Set web_search = \"disabled\" at the top of Codex config.toml or select a provider that supports cached search",
        });
    }
    req.hosted_web_policy.validate(driver)?;
    if !resolved.capabilities.supports_native_web_search {
        if req.force_native_web_search || req.force_native_web_fetch {
            return Err(ProtocolError::UnsupportedWebPolicy {
                reason: "hosted web tools are disabled",
            });
        }
        req.enable_native_web_search = false;
        req.enable_native_web_fetch = false;
    } else if matches!(driver, ProviderDriverKind::GoogleGemini)
        && (req.force_native_web_fetch
            || (req.force_native_web_search
                && req.auxiliary_task != Some(AuxiliaryTaskKind::WebSearchSubrequest)))
    {
        return Err(ProtocolError::UnsupportedWebPolicy {
            reason: "this Gemini dialect cannot require a specific hosted tool",
        });
    }
    Ok(())
}

/// Records a turn the driver rejects before `begin_task` so failure capture keeps its request,
/// then hands the error back for the HTTP response.
pub(super) fn reject_before_task(
    telemetry: &Arc<TelemetryHub>,
    resolved: &ResolvedRequestProvider,
    protocol: TaskProtocol,
    req: &NormalizedTurnRequest,
    response_id: &str,
    err: GatewayError,
) -> GatewayError {
    telemetry.record_rejected_turn(
        response_id.to_owned(),
        protocol,
        Some(resolved.profile.id.as_str()),
        Some(resolved.route),
        Some(resolved.optimization.mode()),
        req,
        liftgate_types::error::format_error_chain(&err),
    );
    err
}

/// HTTP and CLI drivers use the same auxiliary-tool policy and continuation history.
pub(super) fn prepare_driver_request(
    telemetry: &Arc<TelemetryHub>,
    resolved: &ResolvedRequestProvider,
    protocol: TaskProtocol,
    req: &mut NormalizedTurnRequest,
    response_id: &str,
    scope: &HistoryScope,
) -> Result<(), GatewayError> {
    if req
        .referenced_scope
        .as_ref()
        .is_some_and(|owner| owner != scope)
    {
        return Err(GatewayError::PreviousResponseNotFound {
            response_id: "item_reference".into(),
        });
    }
    if let Some(aux_kind) = req.auxiliary_task {
        req.client_tools.clear();
        if !matches!(aux_kind, AuxiliaryTaskKind::WebSearchSubrequest) {
            req.enable_native_web_search = false;
            req.enable_native_web_fetch = false;
        }
    }
    let restored = telemetry
        .provider_registry()
        .responses()
        .restore_for(req, scope)
        .map_err(|err| {
            reject_before_task(telemetry, resolved, protocol, req, response_id, err.into())
        })?;
    if req.client_tools.is_empty() && req.auxiliary_task.is_none() {
        req.client_tools = restored.client_tools;
    }
    req.materialize_system_instructions();
    Ok(())
}
