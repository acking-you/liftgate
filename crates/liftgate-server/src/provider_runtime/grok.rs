//! Where Grok sessions run, and what has to fit into them.

use liftgate_provider_stateful::grok;

use super::pi::write_session_file;
use super::*;

/// The folder a session opens in, with the rules that keep Grok's own tools off this machine. They
/// depend on whether it may use the `web` and has the gateway's server `lg`. Grok reads them as a
/// session opens, so none may open without them.
pub(super) fn session_folder(root: &Path, web: bool, lg: bool) -> Result<PathBuf, AcpError> {
    let kind = match (lg, web) {
        (true, false) => "tools",
        (true, true) => "tools-web",
        (false, false) => "chat",
        (false, true) => "chat-web",
    };
    let folder = root.join("grok-sessions").join(kind);
    let folder = std::path::absolute(&folder).unwrap_or(folder);
    let rules = grok::session_rules(web, lg);
    write_session_file(&folder.join(".grok"), "config.toml", &rules).map_err(|err| {
        AcpError::UpstreamFailed {
            class: ErrorClass::UpstreamUnavailable,
            detail: format!(
                "the rules for Grok's own tools could not be saved: {}",
                liftgate_types::error::format_error_chain(&err)
            ),
        }
    })?;
    Ok(folder)
}

/// Whether a request is so long that it may have to be shortened, now or soon. Grok takes a prompt
/// of 100,000 bytes and puts the middle of a longer one into a file.
pub(super) fn is_long(req: &NormalizedTurnRequest) -> bool {
    /// A chat without tools changes sessions at this length. It still fits then as a whole.
    const LIMIT: usize = 64_000;
    /// The tags around a part, with the id and name of a tool.
    const TAGS: usize = 128;
    let bytes = req
        .messages
        .iter()
        .flat_map(|msg| &msg.parts)
        .map(|part| match part {
            CanonicalPart::Text(text)
            | CanonicalPart::Reasoning(text)
            | CanonicalPart::SignedThinking { thinking: text, .. }
            | CanonicalPart::ToolCall {
                arguments: text, ..
            }
            | CanonicalPart::ToolResult { output: text, .. } => text.len() + TAGS,
            CanonicalPart::RedactedThinking { .. } | CanonicalPart::ImageBase64 { .. } => TAGS,
        });
    bytes.sum::<usize>() > LIMIT
}

/// Shortens the texts of an answer that the gateway gives itself to what Grok takes.
pub(super) async fn fit_content(
    history: Option<&liftgate_spill::HistorySpill>,
    content: Vec<McpContentItem>,
) -> Vec<McpContentItem> {
    let mut fitted = Vec::with_capacity(content.len());
    for item in content {
        fitted.push(match item {
            McpContentItem::Text { text } => {
                let sent =
                    liftgate_spill::fit_reply(history, text, grok::MAX_RESULT_BYTES, "tool output");
                McpContentItem::Text {
                    text: sent.await.unwrap_or_else(|err| err.to_string()),
                }
            }
            image @ McpContentItem::Image { .. } => image,
        });
    }
    fitted
}
