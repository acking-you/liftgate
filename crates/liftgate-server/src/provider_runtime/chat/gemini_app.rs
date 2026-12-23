use liftgate_provider_gemini_app::{GeminiAppError, Level, Mode};
use liftgate_types::model::GEMINI_APP_MODEL_PREFIX;

use super::*;

/// A turn on a Gemini App instance (the web chat of `gemini.google.com`).
pub(in crate::provider_runtime) struct GeminiApp(Mode);

impl ChatProvider for GeminiApp {
    type Error = GeminiAppError;

    const LABEL: &'static str = "gemini-app";
    /// The tools are listed in a message, so they are held to the budget of a chat session rather
    /// than to that of an API's `tools` array.
    const TOOL_BUDGET: VirtualizerBudget = VirtualizerBudget::CODEX_AGY_ACP;
    const ARCHIVES_HISTORY: bool = false;

    fn set_up(
        _: &ProviderRuntimeRegistry,
        _: &ResolvedRequestProvider,
        _: TaskProtocol,
        model: &ModelId,
        effort: Option<ReasoningEffort>,
    ) -> Result<Self, GeminiAppError> {
        let name = model.as_str().to_ascii_lowercase();
        Ok(Self(Mode {
            model: name
                .strip_prefix(GEMINI_APP_MODEL_PREFIX)
                .unwrap_or(&name)
                .to_owned(),
            level: match effort {
                None
                | Some(ReasoningEffort::Off | ReasoningEffort::Minimal | ReasoningEffort::Low) => {
                    Level::Low
                }
                Some(ReasoningEffort::Medium) => Level::Medium,
                Some(_) => Level::High,
            },
        }))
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
    ) -> Result<ChatTurnStream<GeminiAppError>, ChatStartError<GeminiAppError>> {
        Ok(registry.gemini_app().execute_turn(self.0, request))
    }
}
