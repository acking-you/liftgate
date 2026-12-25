//! How a turn of a conversation is found again in what a client sends.

use std::collections::HashSet;

use liftgate_types::canonical::{
    CanonicalMessage, CanonicalPart, CanonicalRole, normalize_tool_call_stem,
};
use liftgate_types::openai::HOSTED_IMAGE_TOOL;

use crate::store::{is_large_picture, without_large_pictures};

/// An answer and the last question of the user in front of it.
#[derive(Clone, Copy)]
pub(crate) struct Exchange<'a> {
    question: &'a CanonicalMessage,
    answer: &'a CanonicalMessage,
}

impl Exchange<'_> {
    /// Whether a client means the `stored` exchange with this one. It can leave out thoughts and
    /// the words before a call. It can also join texts that stand apart here, even with those of a
    /// step that the gateway took by itself.
    pub(crate) fn is(self, stored: Self) -> bool {
        let same_calls = match (calls(self.answer).next(), calls(stored.answer).next()) {
            (Some(call), Some(_)) => Some(calls(stored.answer).any(|other| other == call)),
            (None, None) => None,
            _ => Some(false),
        };
        // Some providers just count their calls. So the question has to be the same, too.
        same_calls != Some(false)
            && is_same_question(self.question, stored.question)
            && (same_calls.is_some() || {
                let said = words(stored.answer);
                !said.is_empty() && words(self.answer).ends_with(&said)
            })
    }
}

/// Whether a request brings its whole conversation, so that it needs no stored one. `stored` is the
/// conversation of the answer that it names, if that is known.
///
/// An answer among the messages proves nothing. At each step of a tool loop some clients name the
/// same answer, and send the question, the calls and their results again.
pub(crate) fn is_whole(sent: &[CanonicalMessage], stored: Option<&[CanonicalMessage]>) -> bool {
    let Some(question) = sent.iter().rposition(is_question) else {
        return false;
    };
    let (past, turn) = sent.split_at(question);
    has_every_call(sent)
        && match stored {
            // One of the turns before is stored. Or the named answer belongs to the turn that goes
            // on, and the client may have changed the question since.
            Some(stored) => {
                exchanges(past).any(|mine| exchanges(stored).any(|theirs| mine.is(theirs)))
                    || stored.last().is_some_and(|named| {
                        let called = |call| calls(named).any(|other| other == call);
                        turn.iter().flat_map(calls).any(called)
                    })
            }
            // It has more than one turn of the user.
            None => exchanges(past).next().is_some(),
        }
}

/// The file has a note in place of a large picture.
fn is_same_question(sent: &CanonicalMessage, stored: &CanonicalMessage) -> bool {
    sent == stored
        || sent.parts.iter().any(is_large_picture) && without_large_pictures(sent) == *stored
}

pub(crate) fn exchanges<'a>(
    messages: impl IntoIterator<Item = &'a CanonicalMessage>,
) -> impl Iterator<Item = Exchange<'a>> {
    let mut question = None;
    messages.into_iter().filter_map(move |msg| {
        if msg.role == CanonicalRole::Assistant {
            return question.map(|question| Exchange {
                question,
                answer: msg,
            });
        }
        if is_question(msg) {
            question = Some(msg);
        }
        None
    })
}

/// Whether the user said something, or showed it. Tool results and instructions do not count.
pub(crate) fn is_question(msg: &CanonicalMessage) -> bool {
    msg.role == CanonicalRole::User
        && msg.parts.iter().any(|part| match part {
            CanonicalPart::Text(text) => !text.trim_start().starts_with("<developer_instructions>"),
            CanonicalPart::ImageBase64 { in_tool_result, .. } => !in_tool_result,
            _ => false,
        })
}

/// Whether every result comes with its call.
fn has_every_call(messages: &[CanonicalMessage]) -> bool {
    let called: HashSet<&str> = messages.iter().flat_map(calls).collect();
    messages
        .iter()
        .flat_map(|msg| &msg.parts)
        .all(|part| match part {
            CanonicalPart::ToolResult { call_id, .. } => {
                called.contains(normalize_tool_call_stem(call_id))
            }
            _ => true,
        })
}

/// The calls that the client knows of.
pub(crate) fn calls(msg: &CanonicalMessage) -> impl Iterator<Item = &str> {
    msg.parts.iter().filter_map(|part| match part {
        CanonicalPart::ToolCall { call_id, name, .. } if name != HOSTED_IMAGE_TOOL => {
            Some(normalize_tool_call_stem(call_id))
        }
        _ => None,
    })
}

/// All that a message says, without the space in between.
fn words(msg: &CanonicalMessage) -> String {
    msg.parts
        .iter()
        .filter_map(|part| match part {
            CanonicalPart::Text(text) => Some(text),
            _ => None,
        })
        .flat_map(|text| text.split_whitespace())
        .collect()
}
