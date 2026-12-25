//! How a conversation is found again in what a client sends.

use std::collections::HashSet;
use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};

use liftgate_types::canonical::{
    CanonicalMessage, CanonicalPart, CanonicalRole, ProtocolDeveloperSlot, normalize_tool_call_stem,
};
use liftgate_types::openai::HOSTED_IMAGE_TOOL;
use liftgate_types::session_key::{ResentHistory, canonical_arguments};

use crate::store::{Conversation, HOSTED_IMAGE_RESULT, is_large_picture, without_large_pictures};

/// An answer and the last question of the user in front of it.
#[derive(Clone, Copy)]
pub(crate) struct Exchange<'a> {
    question: &'a CanonicalMessage,
    answer: &'a CanonicalMessage,
}

impl Exchange<'_> {
    /// Whether a client means the `stored` exchange with this one.
    pub(crate) fn is(self, stored: Self) -> bool {
        // Some providers just count their calls. So the question has to be the same, too.
        is_same(self.question, stored.question) && is_same(self.answer, stored.answer)
    }
}

/// Whether a client means the `stored` message with the one that it `sent`. It can leave out
/// thoughts and the words before a call. It can also join texts that stand apart here, even with
/// those of a step that the gateway took by itself.
fn is_same(sent: &CanonicalMessage, stored: &CanonicalMessage) -> bool {
    if sent.role != CanonicalRole::Assistant || stored.role != CanonicalRole::Assistant {
        // The file has a note in place of a large picture.
        return sent == stored
            || sent.parts.iter().any(is_large_picture) && without_large_pictures(sent) == *stored;
    }
    match (calls(sent).next(), calls(stored).next()) {
        (Some(call), Some(_)) => calls(stored).any(|other| other == call),
        (None, None) => {
            let said = words(stored);
            !said.is_empty() && words(sent).ends_with(&said)
        }
        _ => false,
    }
}

/// How many of the first messages of a request are the end of the `stored` conversation again, word
/// for word. All others are new. An equal question or answer alone proves nothing, because people
/// and models repeat themselves. At each step of a tool loop some clients also name the same
/// answer, and send the question, the calls and their results again.
pub(crate) fn repeated(sent: &[CanonicalMessage], stored: &Conversation) -> usize {
    let history = ResentHistory::of(&stored.messages);
    let base = stored.developer_slots.iter().find(|slot| slot.is_base());
    // Something has to be new.
    let mine = marks(history, sent, None).filter(|&(end, _)| end < sent.len());
    let mine: Vec<_> = mine.collect();
    let theirs = marks(history, &stored.messages, base).rev();
    let theirs: Vec<_> = theirs.take(mine.len()).collect();
    let mut beginnings = (1..=theirs.len()).rev().filter_map(|len| mine.get(..len));
    let longest = beginnings.find(|mine| {
        let mut pairs = mine.iter().rev().zip(&theirs);
        pairs.all(|((_, mine), (_, stored))| mine == stored)
    });
    longest.and_then(<[_]>::last).map_or(0, |&(end, _)| end)
}

/// The place after each message that a client can send again, and a mark to know it by. The `base`
/// instructions are no part of the messages. Neither are thoughts and what the gateway drew itself.
fn marks<'a>(
    history: ResentHistory,
    messages: &'a [CanonicalMessage],
    base: Option<&'a ProtocolDeveloperSlot>,
) -> impl DoubleEndedIterator<Item = (usize, u64)> + 'a {
    let hasher = BuildHasherDefault::<DefaultHasher>::default();
    messages.iter().enumerate().filter_map(move |(at, msg)| {
        let base = base.filter(|slot| slot.msg_index == at);
        let parts = history.lasting_parts(msg).iter().enumerate();
        let parts = parts.filter(|(at, _)| base.is_none_or(|slot| slot.part_index != *at));
        let mut text = String::new();
        let others = parts.filter_map(|(_, part)| match part {
            // A client can join texts that stand apart here.
            CanonicalPart::Text(part) => {
                text.push_str(&history.stable_text(msg.role, part));
                None
            }
            CanonicalPart::ImageBase64 {
                media_type, data, ..
            } => Some(hasher.hash_one((media_type, data))),
            CanonicalPart::ToolCall {
                call_id,
                name,
                arguments,
                ..
            } if name != HOSTED_IMAGE_TOOL => {
                let arguments = canonical_arguments(name, arguments);
                Some(hasher.hash_one((normalize_tool_call_stem(call_id), name, arguments)))
            }
            CanonicalPart::ToolResult {
                call_id,
                output,
                is_error,
            } if output != HOSTED_IMAGE_RESULT => {
                Some(hasher.hash_one((normalize_tool_call_stem(call_id), output, is_error)))
            }
            _ => None,
        });
        let others: Vec<_> = others.collect();
        // Some clients leave out what was said before a call.
        let text = Some(text.trim()).filter(|text| !text.is_empty() && calls(msg).next().is_none());
        (text.is_some() || !others.is_empty())
            .then(|| (at + 1, hasher.hash_one((msg.role, others, text))))
    })
}

/// Whether a request has more than one turn of the user, so that it can do without a stored part.
pub(crate) fn has_a_past(sent: &[CanonicalMessage]) -> bool {
    let question = sent.iter().rposition(is_question).unwrap_or(0);
    has_every_call(sent) && exchanges(sent.iter().take(question)).next().is_some()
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

pub(crate) fn has_result(msg: &CanonicalMessage) -> bool {
    results(msg).next().is_some()
}

/// The calls that a message has the results of.
fn results(msg: &CanonicalMessage) -> impl Iterator<Item = &str> {
    msg.parts.iter().filter_map(|part| match part {
        CanonicalPart::ToolResult { call_id, .. } => Some(normalize_tool_call_stem(call_id)),
        _ => None,
    })
}

/// Whether every result comes with its call.
fn has_every_call(messages: &[CanonicalMessage]) -> bool {
    let called: HashSet<_> = messages.iter().flat_map(calls).collect();
    messages
        .iter()
        .flat_map(results)
        .all(|id| called.contains(id))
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
