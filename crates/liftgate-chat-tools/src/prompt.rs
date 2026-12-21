//! Canonical history, system instructions and the tool catalog as the text of one message.

use std::fmt::Write as _;

use liftgate_spill::{HistoryError, HistoryScope, HistorySpill, MessageEnd};
use liftgate_types::canonical::{CanonicalMessage, CanonicalPart, CanonicalRole};

use crate::{LocalAnswer, ToolBridge};

/// A base64 image to attach to a message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub media_type: String,
    pub data_base64: String,
}

/// What the chat does with the images of a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageSupport {
    /// They are attached, in the order the text numbers them.
    Attached,
    /// The chat takes text only, so the text says that the model cannot see them.
    TextOnly,
}

/// The message text and the images to attach to it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Message {
    pub text: String,
    pub images: Vec<Image>,
}

/// `prefix` and then `messages`, the ones from index `start` on. The conversation is cut to an
/// excerpt with a reference to the rest when `history` can archive it and it does not fit in
/// `max_units` UTF-16 units; the system contract, the catalog and pending local results in
/// `prefix` never are.
pub async fn message(
    mut prefix: String,
    messages: &[CanonicalMessage],
    start: usize,
    images: ImageSupport,
    history: Option<&HistorySpill>,
    max_units: usize,
) -> Result<Message, HistoryError> {
    let (mut body, images, ends) = render(messages, images);
    if let Some(history) = history {
        let scope = if start == 0 {
            HistoryScope::ColdReplay
        } else {
            HistoryScope::WarmDelta
        };
        // Count UTF-8 bytes conservatively when budgeting the excerpt.
        let available = max_units.saturating_sub(prefix.encode_utf16().count() + 2);
        body = history.fit(body, ends, start, available, scope).await?;
    }
    let text = if prefix.is_empty() {
        body
    } else {
        if !body.trim().is_empty() {
            prefix.push_str("\n\n");
            prefix.push_str(&body);
        }
        prefix
    };
    Ok(Message { text, images })
}

/// Renders `messages`. A lone plain user message is sent as is; anything else is tagged by role.
fn render(
    messages: &[CanonicalMessage],
    support: ImageSupport,
) -> (String, Vec<Image>, Vec<MessageEnd>) {
    let mut images = Vec::new();
    if let [single] = messages
        && single.role == CanonicalRole::User
        && single.parts.iter().all(|part| match part {
            CanonicalPart::Text(_) => true,
            CanonicalPart::ImageBase64 { .. } => support == ImageSupport::Attached,
            _ => false,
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
        let end = MessageEnd {
            end: body.len(),
            role: single.role,
        };
        return (body, images, vec![end]);
    }
    let mut buf = String::new();
    let mut ends = Vec::with_capacity(messages.len());
    let mut image_count = 0usize;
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
                    image_count += 1;
                    match support {
                        ImageSupport::Attached => {
                            images.push(Image {
                                media_type: media_type.clone(),
                                data_base64: data.clone(),
                            });
                            writeln!(buf, "<{tag}>[image #{image_count}: {media_type}]</{tag}>")
                        }
                        ImageSupport::TextOnly => writeln!(
                            buf,
                            "<{tag}>[image #{image_count}: {media_type}, not visible to you: this chat takes text only]</{tag}>"
                        ),
                    }
                }
            };
        }
        ends.push(MessageEnd {
            end: buf.len(),
            role: message.role,
        });
    }
    (buf, images, ends)
}

/// One `<tool_result>` element.
fn tool_result(call_id: &str, is_error: bool, output: &str) -> String {
    format!(
        "<tool_result call_id=\"{call_id}\" is_error=\"{is_error}\">\n{output}\n</tool_result>\n"
    )
}

/// Answers to tool calls served here, as the user turns the model reads them in.
#[must_use]
pub fn local_answers(answers: &[LocalAnswer]) -> String {
    answers
        .iter()
        .map(|answer| {
            format!(
                "<user>\n{}</user>\n",
                tool_result(&answer.call_id, answer.is_error, &answer.output)
            )
        })
        .collect()
}

/// What a conversation starts with: the tool catalog, then the harness's system instructions.
#[must_use]
pub fn opening(catalog: Option<&str>, system_instructions: Option<&str>) -> String {
    let mut out = catalog.unwrap_or_default().to_owned();
    if let Some(sys) = system_instructions
        .map(str::trim)
        .filter(|sys| !sys.is_empty())
    {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        let _ = write!(
            out,
            "<developer_instructions>\n{sys}\n</developer_instructions>"
        );
    }
    out
}

/// The note that the tool list changed, with the new list, or that no tools are left.
#[must_use]
pub fn tools_changed(catalog: Option<&str>) -> String {
    match catalog {
        Some(catalog) => format!(
            "<client_tools_update>\nThe available client tools changed for this turn.\n{catalog}\n</client_tools_update>"
        ),
        None => "<client_tools_update>No client tools are available this turn. Answer in plain text without tool calls.</client_tools_update>".to_owned(),
    }
}

/// The nonce that frames tool calls in the session, for the shared XML parser.
#[must_use]
pub fn xml_nonce(session_id: &str) -> String {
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

/// Describes `tools` and how to call them as XML. `host_rule` keeps the model off the chat
/// host's own tools. Tools past `max_bytes` keep their names, so none disappears unsaid.
#[must_use]
pub fn xml_catalog(tools: &ToolBridge, nonce: &str, host_rule: &str, max_bytes: usize) -> String {
    let mut out = String::from("<client_tools>\n");
    liftgate_xml_tools::append_invocation_rules(&mut out, nonce, |name| tools.has_custom(name));
    let _ = writeln!(
        out,
        "The host answers with <tool_result>. {host_rule}\n\nTools:"
    );
    let mut listed = tools.listed().iter();
    let mut line = String::new();
    for tool in listed.by_ref() {
        line.clear();
        let _ = write!(line, "- {}", tool.name);
        if let Some(desc) = &tool.description {
            let _ = write!(line, ": {desc}");
        }
        let _ = writeln!(line, " | parameters: {}", tool.input_schema_json);
        if out.len().saturating_add(line.len()) > max_bytes {
            let _ = write!(out, "Named only, to save space: {}", tool.name);
            for tool in listed.by_ref() {
                let _ = write!(out, ", {}", tool.name);
            }
            out.push('\n');
            break;
        }
        out.push_str(&line);
    }
    out.push_str("</client_tools>");
    out
}
