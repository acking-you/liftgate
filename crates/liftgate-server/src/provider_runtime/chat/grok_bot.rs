use liftgate_provider_grok_bot::{
    GrokBotInstanceConfig, GrokBotRuntimeError, GrokBotTurnRequest, MCP_SERVER_ID,
};

use super::*;

/// A turn on a Grok Bot instance (`aiserver.v1.GrokBotService` over Connect RPC).
pub(in crate::provider_runtime) struct GrokBot {
    instance: GrokBotInstanceConfig,
    model: String,
    native_chat: bool,
    protocol: TaskProtocol,
    optimization: OptimizationPolicy,
}

impl ChatProvider for GrokBot {
    type Error = GrokBotRuntimeError;

    const LABEL: &'static str = "grok-bot";
    const TOOL_BUDGET: VirtualizerBudget = VirtualizerBudget::NATIVE_PLATFORM_API;
    const ARCHIVES_HISTORY: bool = true;

    fn set_up(
        registry: &ProviderRuntimeRegistry,
        resolved: &ResolvedRequestProvider,
        protocol: TaskProtocol,
        model: &ModelId,
        _: Option<ReasoningEffort>,
    ) -> Result<Self, GrokBotRuntimeError> {
        let model = model.as_str().to_owned();
        Ok(Self {
            instance: registry.grok_bot_instance_config(
                &resolved.profile,
                resolved.api_key.as_deref(),
                resolved.effective_proxy.clone(),
            )?,
            native_chat: liftgate_types::provider::is_grok_bot_native_chat_mode(
                &resolved.profile,
                &model,
            ),
            model,
            protocol,
            optimization: resolved.optimization.clone(),
        })
    }

    /// Native chat keeps Grok Bot's own tools and none of the harness's.
    fn is_plain_chat(&self) -> bool {
        self.native_chat
    }

    fn bridge_rules(&self, tools: &ToolBridge, auxiliary: bool) -> Option<String> {
        if auxiliary {
            return None;
        }
        let catalog = tools.catalog();
        let rules = build_grok_bot_bridge_rules(
            MCP_SERVER_ID,
            catalog.and_then(McpSessionCatalog::orchestrator_contract),
            catalog.map_or(&[], |c| c.virtualized_hubs.as_slice()),
            catalog.is_some_and(|c| c.has_virtualized_dispatch),
        );
        Some(rules).filter(|rules| !rules.trim().is_empty())
    }

    async fn start(
        self,
        registry: &ProviderRuntimeRegistry,
        request: ChatTurnRequest,
    ) -> Result<ChatTurnStream<GrokBotRuntimeError>, ChatStartError<GrokBotRuntimeError>> {
        // Media retention trims only the copy sent, so the history that decides bot reuse
        // stays the same when an eleventh image arrives.
        let outbound_messages = match retain_outbound_media(
            std::borrow::Cow::Borrowed(&request.messages),
            &self.optimization,
        ) {
            std::borrow::Cow::Owned(retained) => Some(retained),
            std::borrow::Cow::Borrowed(_) => None,
        };
        let turn = GrokBotTurnRequest {
            chat: request,
            model: self.model,
            outbound_messages,
            anthropic_tool_ids: matches!(self.protocol, TaskProtocol::AnthropicMessages),
            native_chat: self.native_chat,
        };
        registry
            .grok_bot_pool()
            .execute_turn(&self.instance, turn)
            .await
    }
}
