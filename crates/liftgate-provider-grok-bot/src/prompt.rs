//! Canonical history rendered as the text (and images) of one Grok Bot user message.

use std::fmt::Write as _;

use liftgate_grok_bot_proto::desktop_mcp::MCP_SERVER_ID;
use liftgate_types::canonical::{CanonicalMessage, CanonicalPart, CanonicalRole};

/// A base64 image to attach to a message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Image {
    pub(crate) media_type: String,
    pub(crate) data_base64: String,
}

/// The XML client-tool catalog stays below this size.
const MAX_XML_CATALOG_BYTES: usize = 64 * 1024;

/// The first message of a session: instructions, then the whole history.
pub(crate) fn cold(system: Option<&str>, messages: &[CanonicalMessage]) -> (String, Vec<Image>) {
    let (body, images) = render(messages);
    let mut text = String::new();
    if let Some(sys) = system.map(str::trim).filter(|s| !s.is_empty()) {
        let _ = write!(
            text,
            "<developer_instructions>\n{sys}\n</developer_instructions>"
        );
    }
    if !body.trim().is_empty() {
        if !text.is_empty() {
            text.push_str("\n\n");
        }
        text.push_str(&body);
    }
    (text, images)
}

/// Renders `messages`. A lone plain user message is sent as is; anything else is tagged by role.
pub(crate) fn render(messages: &[CanonicalMessage]) -> (String, Vec<Image>) {
    let mut images = Vec::new();
    if let [single] = messages
        && single.role == CanonicalRole::User
        && single.parts.iter().all(|p| {
            matches!(
                p,
                CanonicalPart::Text(_) | CanonicalPart::ImageBase64 { .. }
            )
        })
    {
        let mut texts = Vec::new();
        for part in &single.parts {
            match part {
                CanonicalPart::Text(t) if !t.is_empty() => texts.push(t.as_str()),
                CanonicalPart::ImageBase64 {
                    media_type, data, ..
                } => images.push(Image {
                    media_type: media_type.clone(),
                    data_base64: data.clone(),
                }),
                _ => {}
            }
        }
        return (texts.join("\n\n"), images);
    }
    let mut buf = String::new();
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
                    "<user>\n{}</user>",
                    tool_result(call_id, *is_error, output)
                ),
                CanonicalPart::ImageBase64 {
                    media_type, data, ..
                } => {
                    images.push(Image {
                        media_type: media_type.clone(),
                        data_base64: data.clone(),
                    });
                    writeln!(
                        buf,
                        "<{tag}>[image #{}: {media_type}]</{tag}>",
                        images.len()
                    )
                }
            };
        }
    }
    (buf, images)
}

/// One `<tool_result>` element.
pub(crate) fn tool_result(call_id: &str, is_error: bool, output: &str) -> String {
    format!(
        "<tool_result call_id=\"{call_id}\" is_error=\"{is_error}\">\n{output}\n</tool_result>\n"
    )
}

/// Answers to tool calls served here (`call_id`, output, error), as the user turns the bot
/// reads them in.
pub(crate) fn local_answers(answers: &[(String, String, bool)]) -> String {
    answers
        .iter()
        .map(|(call_id, output, is_error)| {
            format!(
                "<user>\n{}</user>\n",
                tool_result(call_id, *is_error, output)
            )
        })
        .collect()
}

/// The note that the tool list changed, with the new list when tools travel as XML.
pub(crate) fn tools_changed(xml_catalog: Option<&str>) -> String {
    match xml_catalog {
        Some(catalog) => format!(
            "<client_tools_update>\nThe available client tools changed for this turn.\n{catalog}\n</client_tools_update>"
        ),
        None => format!(
            "<client_tools_update>\nThe available `{MCP_SERVER_ID}` desktop MCP tools changed for this turn.\n</client_tools_update>"
        ),
    }
}

/// The tag of XML tool calls for a session; [`liftgate_tool_parser`] parses it back.
pub(crate) fn xml_nonce(session_id: &str) -> String {
    let nonce: String = session_id
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .take(8)
        .collect();
    if nonce.is_empty() {
        "lg000001".to_owned()
    } else {
        nonce
    }
}

/// Describes `tools` and how to call them as XML, for bots without the desktop MCP plugin.
pub(crate) fn xml_catalog(tools: &crate::tools::ToolBridge, nonce: &str) -> String {
    let mut out = format!(
        "<client_tools>\nCall client tools by emitting one or more blocks exactly like\n<agy_tool_call_{nonce}>\n{{\"name\":\"<tool_name>\",\"arguments\":{{...}}}}\n</agy_tool_call_{nonce}>\nUse strict JSON. Escape all newlines, double quotes and backslashes inside strings, including JavaScript code. Keep prose outside the blocks and stop after the last closing tag. The host answers with <tool_result>. Do NOT call cloud sandbox, shell, file, status or plugin-catalog tools instead.\n\n"
    );
    if tools.code_mode_exec() {
        let _ = writeln!(
            out,
            "For Code Mode exec prefer this literal form. Put exec alone on the first line, then raw JavaScript without JSON escaping or Markdown fences:\n<agy_tool_call_{nonce}>\nexec\ntext(ALL_TOOLS.length)\n</agy_tool_call_{nonce}>\nDo not include the framing tags in the script.\n"
        );
    }
    out.push_str("Tools:\n");
    for tool in &tools.listed {
        let mut line = format!("- {}", tool.name);
        if let Some(desc) = &tool.description {
            let _ = write!(line, ": {desc}");
        }
        let _ = writeln!(line, " | parameters: {}", tool.input_schema_json);
        if out.len().saturating_add(line.len()) > MAX_XML_CATALOG_BYTES {
            break;
        }
        out.push_str(&line);
    }
    out.push_str("</client_tools>");
    out
}

/// A new message on this same bot, only after a settled, wholly undispatched batch.
pub(crate) fn repair_calls(session_id: &str, exec: bool) -> String {
    let nonce = xml_nonce(session_id);
    let mut text = format!(
        "<client_tool_error>Malformed or incomplete tool block. No client calls in that reply ran. Send the intended calls again as complete <agy_tool_call_{nonce}> blocks with strict JSON and a matching </agy_tool_call_{nonce}>, or give the final answer as plain text. Do not repeat earlier successful operations."
    );
    if exec {
        let _ = write!(
            text,
            " For exec use literal JavaScript instead of a JSON string:\n<agy_tool_call_{nonce}>\nexec\nYOUR_JAVASCRIPT_HERE\n</agy_tool_call_{nonce}>"
        );
    }
    text.push_str("\n</client_tool_error>");
    text
}
