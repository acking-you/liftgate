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

/// The desktop client's message limit. Count UTF-8 bytes conservatively
/// when budgeting a spill, then check the finished text before every send.
pub(crate) const MAX_MESSAGE: usize = 200_000;

/// Keep the system contract, catalog and pending local results out of the
/// archived conversation and reserve their actual wire cost first.
pub(crate) async fn prepare(
    mut prefix: String,
    messages: &[CanonicalMessage],
    start: usize,
    history: Option<&liftgate_spill::HistorySpill>,
) -> Result<(String, Vec<Image>), crate::GrokBotRuntimeError> {
    let (mut body, images, ends) = render(messages);
    if let Some(history) = history {
        let scope = if start == 0 {
            liftgate_spill::HistoryScope::ColdReplay
        } else {
            liftgate_spill::HistoryScope::WarmDelta
        };
        body = history
            .fit(
                body,
                ends,
                start,
                MAX_MESSAGE.saturating_sub(prefix.encode_utf16().count() + 2),
                scope,
            )
            .await?;
    }
    if prefix.is_empty() {
        return Ok((body, images));
    }
    if !body.trim().is_empty() {
        prefix.push_str("\n\n");
        prefix.push_str(&body);
    }
    Ok((prefix, images))
}

/// Renders `messages`. A lone plain user message is sent as is; anything else is tagged by role.
fn render(messages: &[CanonicalMessage]) -> (String, Vec<Image>, Vec<liftgate_spill::MessageEnd>) {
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
        let body = texts.join("\n\n");
        let end = liftgate_spill::MessageEnd {
            end: body.len(),
            role: single.role,
        };
        return (body, images, vec![end]);
    }
    let mut buf = String::new();
    let mut ends = Vec::with_capacity(messages.len());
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
        ends.push(liftgate_spill::MessageEnd {
            end: buf.len(),
            role: message.role,
        });
    }
    (buf, images, ends)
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
    literal_forms(&mut out, tools, nonce);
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

fn literal_forms(out: &mut String, tools: &crate::tools::ToolBridge, nonce: &str) {
    if tools.has_custom("apply_patch") {
        let _ = writeln!(
            out,
            "For apply_patch use a literal V4A patch. No JSON, escaping or Markdown fences. Replace the placeholder with the complete file changes:\n<agy_tool_call_{nonce}>\napply_patch\n*** Begin Patch\n...\n*** End Patch\n</agy_tool_call_{nonce}>\n"
        );
    }
    if tools.has_custom("exec") {
        let _ = writeln!(
            out,
            "For Code Mode exec prefer this literal form. Put exec alone on the first line, then raw JavaScript without JSON escaping or Markdown fences:\n<agy_tool_call_{nonce}>\nexec\ntext(ALL_TOOLS.length)\n</agy_tool_call_{nonce}>\nDo not include the framing tags in the script.\n"
        );
    }
}

/// A new message on this same bot, only after a settled, wholly undispatched batch.
pub(crate) fn repair_calls(
    session_id: &str,
    tools: &crate::tools::ToolBridge,
    reason: &str,
) -> String {
    if tools.is_empty() {
        return "<client_tool_error>No client tools are available and no calls ran. Answer in plain text without tool calls.</client_tool_error>".to_owned();
    }
    let nonce = xml_nonce(session_id);
    let mut text = format!(
        "<client_tool_error>The host received {reason}. No client calls in that reply ran. Retry one smaller call in a complete <agy_tool_call_{nonce}> block with a matching </agy_tool_call_{nonce}>, or give the final answer as plain text. Use strict JSON except for the literal forms below. Do not repeat earlier successful operations.\n"
    );
    literal_forms(&mut text, tools, &nonce);
    text.push_str("\n</client_tool_error>");
    text
}
