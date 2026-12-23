//! Where Grok sessions run, and what has to fit into them.

use liftgate_provider_stateful::grok;

use super::pi::write_session_file;
use super::*;

/// The folder a session opens in, with the rules that keep Grok's own tools off this machine.
/// Grok reads them as a session opens, so none may open without them.
pub(super) fn session_folder(root: &Path, web_search: bool) -> Result<PathBuf, AcpError> {
    let kind = if web_search { "web" } else { "offline" };
    let folder = root.join("grok-sessions").join(kind);
    let folder = std::path::absolute(&folder).unwrap_or(folder);
    let rules = grok::session_rules(web_search);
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
