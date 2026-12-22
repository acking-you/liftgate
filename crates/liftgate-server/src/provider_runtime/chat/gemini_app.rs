use liftgate_provider_gemini_app::{GeminiAppInstanceConfig, GeminiAppRuntimeError};

use super::*;

/// A turn on a Gemini App instance (the web chat of `gemini.google.com`).
pub(in crate::provider_runtime) struct GeminiApp(GeminiAppInstanceConfig);

impl ChatProvider for GeminiApp {
    type Error = GeminiAppRuntimeError;

    const LABEL: &'static str = "gemini-app";
    /// The tools are listed in a message, so they are held to the budget of a chat session rather
    /// than to that of an API's `tools` array.
    const TOOL_BUDGET: VirtualizerBudget = VirtualizerBudget::CODEX_AGY_ACP;

    fn set_up(
        _: &ProviderRuntimeRegistry,
        resolved: &ResolvedRequestProvider,
        _: TaskProtocol,
        _: &ModelId,
    ) -> Result<Self, GeminiAppRuntimeError> {
        GeminiAppInstanceConfig::from_profile(
            &resolved.profile,
            resolved.api_key.as_deref(),
            resolved.effective_proxy.clone(),
        )
        .map(Self)
    }

    fn bridge_rules(&self, tools: &ToolBridge, _: bool) -> Option<String> {
        let catalog = tools.catalog();
        (!tools.is_empty()).then(|| {
            build_gemini_app_bridge_rules(
                catalog.and_then(McpSessionCatalog::orchestrator_contract),
                catalog.map_or(&[], |c| c.virtualized_hubs.as_slice()),
                catalog.is_some_and(|c| c.has_virtualized_dispatch),
            )
        })
    }

    async fn start(
        self,
        registry: &ProviderRuntimeRegistry,
        request: ChatTurnRequest,
    ) -> Result<ChatTurnStream<GeminiAppRuntimeError>, ChatStartError<GeminiAppRuntimeError>> {
        Ok(registry.gemini_app_pool().execute_turn(&self.0, request))
    }
}
