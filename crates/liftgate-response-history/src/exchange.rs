//! How a conversation is found again in what a client sends.

use std::collections::HashSet;
use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};

use liftgate_types::canonical::{
    CanonicalMessage, CanonicalPart, CanonicalRole, normalize_tool_call_stem,
};
use liftgate_types::openai::HOSTED_IMAGE_TOOL;
use liftgate_types::session_key::ResentHistory;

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
    let mut end = 0;
    let mine = runs(sent).filter_map(|run| {
        end += run.len();
        Some((end, mark(history, run, None)?))
    });
    let mut mine: Vec<_> = mine.collect();
    // The last one is always new.
    mine.pop();
    let base = stored.developer_slots.iter().find(|slot| slot.is_base());
    let base = base.and_then(|slot| {
        stored
            .messages
            .get(slot.msg_index)?
            .parts
            .get(slot.part_index)
    });
    let theirs = runs(&stored.messages)
        .rev()
        .filter_map(|run| mark(history, run, base));
    let theirs: Vec<_> = theirs.take(mine.len()).collect();
    let mut beginnings = (1..=theirs.len()).rev().filter_map(|len| mine.get(..len));
    let longest = beginnings.find(|mine| {
        let mut pairs = mine.iter().rev().zip(&theirs);
        pairs.all(|((_, mine), stored)| mine == stored)
    });
    longest.and_then(<[_]>::last).map_or(0, |&(end, _)| end)
}

/// An answer stands in more than one message if the client began it.
fn runs(messages: &[CanonicalMessage]) -> impl DoubleEndedIterator<Item = &[CanonicalMessage]> {
    let is_answer = |msg: &CanonicalMessage| msg.role == CanonicalRole::Assistant;
    messages.chunk_by(move |one, next| is_answer(one) && is_answer(next))
}

/// By this mark a message is known again, if a client can send anything of it. Thoughts do not count,
/// nor pictures that the gateway drew itself. The `base` instructions are no part of the messages.
fn mark(
    history: ResentHistory,
    run: &[CanonicalMessage],
    base: Option<&CanonicalPart>,
) -> Option<u64> {
    let hasher = BuildHasherDefault::<DefaultHasher>::default();
    let role = run.first()?.role;
    let is_base = |part: &CanonicalPart| base.is_some_and(|base| std::ptr::eq(base, part));
    let parts = run.iter().flat_map(|msg| history.lasting_parts(msg));
    let parts: Vec<_> = parts.filter(|part| !is_base(part)).collect();
    let others = parts.iter().filter_map(|part| match part {
        CanonicalPart::ImageBase64 {
            media_type, data, ..
        } => Some(hasher.hash_one((media_type, data))),
        CanonicalPart::ToolCall { call_id, name, .. } if name != HOSTED_IMAGE_TOOL => {
            Some(hasher.hash_one((normalize_tool_call_stem(call_id), name)))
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
    let text = match role {
        // The ID of a call names the answer. Some clients leave out what was said before it.
        CanonicalRole::Assistant if !others.is_empty() => String::new(),
        CanonicalRole::Assistant => history.stable_answer(parts),
        CanonicalRole::User => {
            let texts = parts.into_iter().filter_map(|part| match part {
                CanonicalPart::Text(text) => Some(history.stable_text(role, text)),
                _ => None,
            });
            texts.collect::<String>().trim().to_owned()
        }
    };
    (!others.is_empty() || !text.is_empty()).then(|| hasher.hash_one((role, others, text)))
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
