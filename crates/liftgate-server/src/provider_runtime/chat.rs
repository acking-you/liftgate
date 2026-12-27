//! Turns on the providers reached through a chat, Grok Bot and Gemini App.
//!
//! Every such turn goes the same way, [`execute_chat_turn`]: the harness's tools and history become
//! one chat turn, and its events the client's. A [`ChatProvider`] is what differs between the two.

use std::future::Future;

use liftgate_provider_chat::{
    ChatError, ChatStartError, ChatTurnRequest, ChatTurnStream, ToolBridge,
};

use super::*;
use crate::telemetry::ActiveTaskGuard;

mod gemini_app;
mod grok_bot;
mod tools;
mod turn;

pub(super) use gemini_app::GeminiApp;
pub(super) use grok_bot::GrokBot;
use tools::ToolPlan;
use turn::ChatTurn;

/// One instance of a chat provider, set up for one turn.
pub(super) trait ChatProvider: Sized {
    type Error: ChatError;

    /// What its sessions are called in telemetry.
    const LABEL: &'static str;
    /// How much its model is told about tools before they are folded into fewer.
    const TOOL_BUDGET: VirtualizerBudget;
    /// Whether a long history is cut to an excerpt and archived for the model to look up. That is
    /// for a chat which is sent all of it only once.
    const ARCHIVES_HISTORY: bool;

    fn set_up(
        registry: &ProviderRuntimeRegistry,
        resolved: &ResolvedRequestProvider,
        protocol: TaskProtocol,
        model: &ModelId,
        effort: Option<ReasoningEffort>,
    ) -> Result<Self, Self::Error>;

    /// Whether the person chats with the provider itself: without the harness's tools and
    /// instructions, or rules from here.
    fn is_plain_chat(&self) -> bool {
        false
    }

    /// The gateway's rules for a model that works for a harness.
    fn bridge_rules(&self, tools: &ToolBridge, auxiliary: bool) -> Option<String>;

    fn start(
        self,
        registry: &ProviderRuntimeRegistry,
        request: ChatTurnRequest,
    ) -> impl Future<Output = Result<ChatTurnStream<Self::Error>, ChatStartError<Self::Error>>> + Send;
}

/// Runs a turn on the instance `resolved` names.
pub(super) async fn execute_chat_turn<P: ChatProvider>(
    telemetry: &Arc<TelemetryHub>,
    cfg: &GatewayRuntimeConfig,
    resolved: ResolvedRequestProvider,
    protocol: TaskProtocol,
    mut req: NormalizedTurnRequest,
    response_id: String,
) -> Result<ActiveTurnStream, GatewayError> {
    prepare_driver_request(
        telemetry,
        &resolved,
        protocol,
        &mut req,
        &response_id,
        &HistoryScope::Shared,
    )?;

    let registry = telemetry.provider_registry();
    let (model, effort) = resolve_non_agy_model_and_effort(
        &resolved.profile,
        registry.catalog_for(&resolved.profile.id).as_deref(),
        &req,
    );
    let timeout = Duration::from_secs(cfg.limits.turn_timeout_secs().get());
    let provider = P::set_up(&registry, &resolved, protocol, &model, effort).map_err(|err| {
        let err = GatewayError::Acp {
            source: acp_error(&err, &model, timeout),
        };
        reject_before_task(telemetry, &resolved, protocol, &req, &response_id, err)
    })?;

    let task = begin_task(telemetry, &resolved, protocol, &req, &response_id, &model);
    let label = format!("{}:{}", P::LABEL, resolved.profile.id.as_str());
    task.bind_session(&format!("{label}:{model}"), false, model.as_str());
    let budget = (!provider.is_plain_chat()).then_some(P::TOOL_BUDGET);
    let tools = ToolPlan::new(
        &task,
        cfg,
        &resolved,
        protocol,
        &req,
        budget,
        P::ARCHIVES_HISTORY,
    );
    tools.attribute(&task, 1);
    let prompt = Prompt::new(&provider, &resolved, &req, &tools.bridge);
    tools.capture(&task, &resolved, &req, prompt.injected());

    let request = ChatTurnRequest {
        system_instructions: (!prompt.system.is_empty()).then(|| prompt.system.join("\n\n")),
        messages: prompt.messages,
        tools: Arc::clone(&tools.bridge),
        ephemeral: req.auxiliary_task.is_some(),
        dispensable: matches!(
            req.auxiliary_task,
            Some(AuxiliaryTaskKind::SessionTitleOrTopic | AuxiliaryTaskKind::AwayRecapOrSuggestion)
        ),
        timeout,
    };
    let turn = ChatTurn {
        telemetry: Arc::clone(telemetry),
        task,
        label,
        req,
        response_id,
        model,
        timeout,
        tools,
        indices: prompt.indices,
    };
    match provider.start(&registry, request).await {
        Ok(stream) => Ok(turn.run(stream, cfg.limits.channel_capacity().get())),
        Err(failed) => Err(turn.not_started(failed)),
    }
}

fn begin_task(
    telemetry: &Arc<TelemetryHub>,
    resolved: &ResolvedRequestProvider,
    protocol: TaskProtocol,
    req: &NormalizedTurnRequest,
    response_id: &str,
    model: &ModelId,
) -> ActiveTaskGuard {
    let task = telemetry.begin_task(
        response_id.to_owned(),
        protocol,
        req.stream,
        req.requested_model
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| model.as_str().to_owned()),
        req.auxiliary_task,
        &req.messages,
    );
    task.set_provider_and_optimization(
        resolved.profile.id.as_str(),
        resolved.route,
        resolved.optimization.mode(),
    );
    task
}

/// The request as the chat gets it.
struct Prompt {
    /// The harness's system blocks, then the gateway's.
    system: Vec<String>,
    from_harness: usize,
    messages: Vec<CanonicalMessage>,
    /// Where the messages stand in the request.
    indices: ConversationIndices,
}

impl Prompt {
    fn new(
        provider: &impl ChatProvider,
        resolved: &ResolvedRequestProvider,
        req: &NormalizedTurnRequest,
        tools: &ToolBridge,
    ) -> Self {
        let plain_chat = provider.is_plain_chat();
        let rendered = if plain_chat {
            std::borrow::Cow::Borrowed(req.messages.as_slice())
        } else {
            req.render_messages_for_outbound(0, None)
        };
        let (mut system, messages, indices) = split_system_and_conversation_messages(
            &rendered,
            resolved.optimization.strip_billing_noise,
        );
        let from_harness = system.len();
        if !plain_chat && resolved.optimization.mode() != OptimizationMode::Passthrough {
            system.extend(provider.bridge_rules(tools, req.auxiliary_task.is_some()));
            if (req.gateway_web_search_injected || req.gateway_web_fetch_injected)
                && resolved.capabilities.supports_native_web_search
                && (req.enable_native_web_search || req.enable_native_web_fetch)
            {
                system.push(HOSTED_WEB_NOTE.to_owned());
            }
        }
        Self {
            system,
            from_harness,
            messages,
            indices,
        }
    }

    /// The system blocks the gateway added.
    fn injected(&self) -> &[String] {
        self.system.get(self.from_harness..).unwrap_or_default()
    }
}

/// A chat runtime's failure as the ACP-shaped error the turn pipeline reports.
fn acp_error(err: &impl ChatError, model: &ModelId, turn_timeout: Duration) -> AcpError {
    if err.is_turn_timeout() {
        return AcpError::TurnTimeout {
            seconds: turn_timeout.as_secs(),
        };
    }
    let detail = liftgate_types::error::format_error_chain(err);
    let model = model.as_str().to_owned();
    match err.error_class() {
        ErrorClass::QuotaExhausted => AcpError::UpstreamQuotaExhausted {
            model,
            detail,
            model_only: err.is_model_only(),
            retry_after_ms: None,
        },
        ErrorClass::RateLimited => AcpError::UpstreamRateLimited {
            model,
            detail,
            retry_after_ms: err.retry_after_ms(),
            model_only: false,
        },
        ErrorClass::ContextOverflow => AcpError::ContextLengthExceeded { model, detail },
        class => AcpError::UpstreamFailed { class, detail },
    }
}
