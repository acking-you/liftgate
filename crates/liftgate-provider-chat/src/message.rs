//! What the harness sends, as the text of one chat message.

use std::fmt::Write as _;

use liftgate_spill::{HistoryError, HistoryScope, HistorySpill, MessageEnd};
use liftgate_types::canonical::{CanonicalMessage, CanonicalPart, CanonicalRole};

use crate::LocalAnswer;

/// A base64 image to attach to a message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub media_type: String,
    pub data_base64: String,
}

/// The text of a message and the images to attach to it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatMessage {
    pub text: String,
    pub images: Vec<Image>,
}

/// What the chat does with images.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageSupport {
    /// They are attached, in the order the text numbers them.
    Attached,
    /// The chat takes text only, so the text says that the model cannot see them.
    TextOnly,
}

/// The harness's messages from `start` on, on their way to the chat.
pub struct Outgoing<'a> {
    /// What goes ahead of them: instructions, the tool list, answers from here. It is never cut.
    pub preamble: String,
    pub messages: &'a [CanonicalMessage],
    /// Where they start in the whole history.
    pub start: usize,
    pub images: ImageSupport,
    /// The longest message the chat takes, in UTF-16 units.
    pub max_units: usize,
}

impl Outgoing<'_> {
    /// The message. When it would not fit and `history` can archive the harness's messages, they
    /// are cut to an excerpt that says where to read the rest.
    pub async fn render(self, history: Option<&HistorySpill>) -> Result<ChatMessage, HistoryError> {
        let Self {
            mut preamble,
            messages,
            start,
            images,
            max_units,
        } = self;
        let (mut body, images, ends) = render(messages, images);
        if let Some(history) = history {
            let scope = if start == 0 {
                HistoryScope::ColdReplay
            } else {
                HistoryScope::WarmDelta
            };
            // Count UTF-8 bytes conservatively when budgeting the excerpt.
            let available = max_units.saturating_sub(preamble.encode_utf16().count() + 2);
            body = history
                .fit(body, ends, messages, start, available, scope)
                .await?;
        }
        let text = if preamble.is_empty() {
            body
        } else {
            if !body.trim().is_empty() {
                preamble.push_str("\n\n");
                preamble.push_str(&body);
            }
            preamble
        };
        Ok(ChatMessage { text, images })
    }
}

/// A lone plain user message is sent as is; anything else is tagged by role.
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

/// What a session starts with: the tool list, then the harness's system instructions.
#[must_use]
pub fn opening(tool_list: Option<&str>, system_instructions: Option<&str>) -> String {
    let mut out = tool_list.unwrap_or_default().to_owned();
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

/// The note that the tools changed, with the new list, or that none are left.
#[must_use]
pub fn tools_changed(tool_list: Option<&str>) -> String {
    match tool_list {
        Some(list) => format!(
            "<client_tools_update>\nThe available client tools changed for this turn.\n{list}\n</client_tools_update>"
        ),
        None => "<client_tools_update>No client tools are available this turn. Answer in plain text without tool calls.</client_tools_update>".to_owned(),
    }
}
