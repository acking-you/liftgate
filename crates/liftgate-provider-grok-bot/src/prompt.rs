//! What Grok Bot's messages add to the shared chat rendering.

use liftgate_grok_bot_proto::desktop_mcp::MCP_SERVER_ID;
use liftgate_provider_chat::{ToolBridge, XmlFraming};

/// Tools past this much of the XML list keep only their names.
const MAX_XML_LIST_BYTES: usize = 64 * 1024;

/// The desktop client's message limit, in UTF-16 units.
pub(crate) const MAX_MESSAGE: usize = 200_000;

/// Lists `tools` as XML, for a bot without the desktop MCP plugin.
pub(crate) fn xml_tool_list(tools: &ToolBridge, session_id: &str) -> String {
    XmlFraming::of_session(session_id).tool_list(
        tools,
        "Do NOT call cloud sandbox, shell, file, status or plugin-catalog tools instead.",
        MAX_XML_LIST_BYTES,
    )
}

/// The note that the desktop MCP tool list changed.
pub(crate) fn desktop_tools_changed() -> String {
    format!(
        "<client_tools_update>\nThe available `{MCP_SERVER_ID}` desktop MCP tools changed for this turn.\n</client_tools_update>"
    )
}
