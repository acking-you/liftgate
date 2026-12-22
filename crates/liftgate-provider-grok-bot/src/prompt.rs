//! What Grok Bot's messages add to the shared chat rendering.

use liftgate_chat_tools::{ToolBridge, prompt};
use liftgate_grok_bot_proto::desktop_mcp::MCP_SERVER_ID;

/// Tools past this much XML catalog are listed by name only.
const MAX_XML_CATALOG_BYTES: usize = 64 * 1024;

/// The desktop client's message limit, in UTF-16 units.
pub(crate) const MAX_MESSAGE: usize = 200_000;

/// Describes `tools` and how to call them as XML, for bots without the desktop MCP plugin.
pub(crate) fn xml_catalog(tools: &ToolBridge, session_id: &str) -> String {
    prompt::xml_catalog(
        tools,
        &prompt::xml_nonce(session_id),
        "Do NOT call cloud sandbox, shell, file, status or plugin-catalog tools instead.",
        MAX_XML_CATALOG_BYTES,
    )
}

/// The note that the desktop MCP tool list changed.
pub(crate) fn desktop_tools_changed() -> String {
    format!(
        "<client_tools_update>\nThe available `{MCP_SERVER_ID}` desktop MCP tools changed for this turn.\n</client_tools_update>"
    )
}
