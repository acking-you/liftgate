//! Canonical history and XML tool catalog rendered as Gemini App user message text.

use std::fmt::Write as _;

use liftgate_types::canonical::{
    CanonicalMessage, CanonicalPart, CanonicalRole, CanonicalToolKind, CanonicalToolSpec,
};

/// Maximum size of the `<client_tools>` catalog block.
const MAX_XML_CATALOG_BYTES: usize = 64 * 1024;

/// Derive an 8-char lowercase alphanumeric XML nonce from `session_id`, defaulting to `"lg000001"`.
#[must_use]
pub(crate) fn xml_nonce(session_id: &str) -> String {
    let nonce: String = session_id
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(8)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if nonce.is_empty() {
        "lg000001".to_owned()
    } else {
        nonce
    }
}

/// Render `messages` for Gemini App. A lone plain user text message is sent as-is;
/// anything else is tagged by role.
///
/// Note: image bytes themselves are NOT sent in this part; images are rendered as
/// `[image #{n}: {media_type}]` placeholders.
#[must_use]
pub(crate) fn render_messages(messages: &[CanonicalMessage]) -> String {
    if let [single] = messages
        && single.role == CanonicalRole::User
        && single
            .parts
            .iter()
            .all(|p| matches!(p, CanonicalPart::Text(_)))
    {
        let texts: Vec<&str> = single
            .parts
            .iter()
            .filter_map(|p| match p {
                CanonicalPart::Text(t) if !t.is_empty() => Some(t.as_str()),
                _ => None,
            })
            .collect();
        return texts.join("\n\n");
    }

    let mut buf = String::new();
    let mut image_idx = 0usize;
    for message in messages {
        let tag = match message.role {
            CanonicalRole::User => "user",
            CanonicalRole::Assistant => "assistant",
        };
        for part in &message.parts {
            let _ = match part {
                CanonicalPart::Text(t) => writeln!(buf, "<{tag}>\n{t}\n</{tag}>"),
                CanonicalPart::Reasoning(r) | CanonicalPart::SignedThinking { thinking: r, .. } => {
                    writeln!(buf, "<{tag}>\n<thinking>\n{r}\n</thinking>\n</{tag}>")
                }
                CanonicalPart::RedactedThinking { .. } => Ok(()),
                CanonicalPart::ToolCall {
                    call_id,
                    name,
                    arguments,
                    ..
                } => writeln!(
                    buf,
                    "<assistant>\n<tool_call id=\"{call_id}\" name=\"{name}\">\n{arguments}\n</tool_call>\n</assistant>"
                ),
                CanonicalPart::ToolResult {
                    call_id,
                    output,
                    is_error,
                } => writeln!(
                    buf,
                    "<user>\n<tool_result call_id=\"{call_id}\" is_error=\"{is_error}\">\n{output}\n</tool_result>\n</user>"
                ),
                CanonicalPart::ImageBase64 { media_type, .. } => {
                    image_idx += 1;
                    writeln!(buf, "<{tag}>[image #{image_idx}: {media_type}]</{tag}>")
                }
            };
        }
    }
    buf
}

/// Render the `<client_tools>` XML catalog for `tools`, capped at 64 KiB.
#[must_use]
pub(crate) fn xml_catalog(tools: &[CanonicalToolSpec], nonce: &str) -> String {
    let mut out = String::from("<client_tools>\n");
    liftgate_xml_tools::append_invocation_rules(&mut out, nonce, |name| {
        tools
            .iter()
            .find(|t| t.name == name)
            .is_some_and(|t| matches!(t.kind, CanonicalToolKind::Custom { .. }))
    });
    out.push_str(
        "The host answers with <tool_result>. Do NOT call cloud sandbox, shell, file, status or plugin-catalog tools instead.\n",
    );

    let closing = "</client_tools>";
    for tool in tools {
        let schema = match &tool.kind {
            CanonicalToolKind::Custom { .. } => {
                r#"{"type":"object","properties":{"input":{"type":"string","description":"Raw freeform tool input text."}},"required":["input"]}"#
            }
            CanonicalToolKind::Function { parameters_json } => parameters_json.as_str(),
        };
        let desc = tool.description.as_deref().unwrap_or("");
        let line = format!("- {}: {desc} | parameters: {schema}\n", tool.name);
        if out.len() + line.len() + closing.len() > MAX_XML_CATALOG_BYTES {
            break;
        }
        out.push_str(&line);
    }
    out.push_str(closing);
    out
}

/// Build the system instructions + XML tool catalog prefix.
#[must_use]
pub(crate) fn contract(system_instructions: Option<&str>, catalog: Option<&str>) -> String {
    let mut out = String::new();
    if let Some(instructions) = system_instructions
        && !instructions.trim().is_empty()
    {
        let _ = writeln!(out, "<system>\n{instructions}\n</system>");
        if catalog.is_some() {
            out.push('\n');
        }
    }
    if let Some(cat) = catalog {
        out.push_str(cat);
    }
    out
}

/// Render a new conversation turn, prepending `contract` when non-empty.
#[must_use]
pub(crate) fn render_new_turn(contract: &str, messages: &[CanonicalMessage]) -> String {
    let body = render_messages(messages);
    if contract.is_empty() {
        return body;
    }
    if body.trim().is_empty() {
        return contract.to_owned();
    }
    format!("{contract}\n\n{body}")
}

/// Render a warm-conversation delta turn.
#[must_use]
pub(crate) fn render_delta(messages: &[CanonicalMessage]) -> String {
    render_messages(messages)
}
