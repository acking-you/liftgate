//! The turns of a conversation as Anthropic and Gemini take them.
//!
//! Right behind the calls of a step they want one result for each, and nothing in front of these or
//! in between. But clients write things down as they happen. Codex puts what a tool hook adds in
//! front of a result, or between two calls. A script in its Code Mode can send more output for its
//! call, also after later calls. The gateway itself puts a note in the place of an old picture.

use std::borrow::Cow;
use std::collections::HashSet;

use liftgate_types::canonical::{CanonicalMessage, CanonicalPart, CanonicalRole};

/// All that one side says and does until it is the other one's turn.
type Turn<'a> = (CanonicalRole, Vec<Cow<'a, CanonicalPart>>);

pub(super) fn wire_turns(messages: &[CanonicalMessage]) -> impl Iterator<Item = Turn<'_>> {
    let mut turns: Vec<(CanonicalRole, Vec<&CanonicalPart>)> = Vec::new();
    for (at, msg) in messages.iter().enumerate() {
        match turns.as_mut_slice() {
            // A call in front still waits for its result, so this belongs to the same step.
            [.., (_, step), (CanonicalRole::User, between)]
                if msg.role == CanonicalRole::Assistant
                    && results(between.iter().copied()).next().is_none()
                    && waits(step, messages.get(at..).unwrap_or_default()) =>
            {
                step.extend(&msg.parts);
            }
            [.., (role, parts)] if *role == msg.role => parts.extend(&msg.parts),
            _ => turns.push((msg.role, msg.parts.iter().collect())),
        }
    }
    let mut called = HashSet::new();
    turns.into_iter().map(move |(role, parts)| {
        let parts = match role {
            CanonicalRole::Assistant => {
                called = calls(parts.iter().copied()).collect();
                parts.into_iter().map(Cow::Borrowed).collect()
            }
            CanonicalRole::User => results_first(parts, &called),
        };
        (role, parts)
    })
}

/// Whether the next results are for a call of this `step`.
fn waits(step: &[&CanonicalPart], later: &[CanonicalMessage]) -> bool {
    let called: HashSet<_> = calls(step.iter().copied()).collect();
    let mut next = later
        .iter()
        .skip_while(|msg| results(&msg.parts).next().is_none())
        .take_while(|msg| msg.role == CanonicalRole::User)
        .flat_map(|msg| results(&msg.parts));
    !called.is_empty() && next.any(|id| called.contains(id))
}

fn calls<'a>(parts: impl IntoIterator<Item = &'a CanonicalPart>) -> impl Iterator<Item = &'a str> {
    parts.into_iter().filter_map(|part| match part {
        CanonicalPart::ToolCall { call_id, .. } => Some(call_id.as_str()),
        _ => None,
    })
}

/// The calls that these parts have a result of.
fn results<'a>(
    parts: impl IntoIterator<Item = &'a CanonicalPart>,
) -> impl Iterator<Item = &'a str> {
    parts.into_iter().filter_map(|part| match part {
        CanonicalPart::ToolResult { call_id, .. } => Some(call_id.as_str()),
        _ => None,
    })
}

/// One result for each call, then the pictures of these, then all else. What stood between two
/// results comes with a line that says so.
fn results_first<'a>(
    parts: Vec<&'a CanonicalPart>,
    called: &HashSet<&str>,
) -> Vec<Cow<'a, CanonicalPart>> {
    let mut turn: Vec<Cow<'a, CanonicalPart>> = Vec::new();
    let (mut later, mut pictures, mut others) = (Vec::new(), Vec::new(), Vec::new());
    // The result in front, counted from 1.
    let mut result = 0;
    for part in parts {
        match part {
            CanonicalPart::ToolResult {
                call_id,
                output,
                is_error,
            } if called.contains(call_id.as_str()) => {
                let same = turn.iter().position(|part| match part.as_ref() {
                    CanonicalPart::ToolResult { call_id: id, .. } => id == call_id,
                    _ => false,
                });
                result = same.unwrap_or(turn.len()) + 1;
                match turn.get_mut(result - 1) {
                    Some(same) => add(same, output, *is_error),
                    None => turn.push(Cow::Borrowed(part)),
                }
            }
            CanonicalPart::ToolResult {
                call_id, output, ..
            } => later.push(format!(
                "[More output of the earlier tool call {call_id}]\n{output}"
            )),
            CanonicalPart::ImageBase64 {
                in_tool_result: true,
                ..
            } => pictures.push((result, part)),
            _ => others.push((result, part)),
        }
    }
    let count = turn.len();
    for more in later {
        match turn.last_mut() {
            Some(last) => add(last, &more, false),
            None => turn.push(Cow::Owned(CanonicalPart::Text(more))),
        }
    }
    let pictures = pictures.into_iter().map(|(result, part)| {
        let place = format!("[Image from tool result {result} of {count}]");
        ((count > 1).then_some(place), part)
    });
    let others = others.into_iter().map(|(result, part)| {
        let place = format!("[Between tool results {result} and {}]", result + 1);
        ((1..count).contains(&result).then_some(place), part)
    });
    for (place, part) in pictures.chain(others) {
        turn.extend(place.map(|place| Cow::Owned(CanonicalPart::Text(place))));
        turn.push(Cow::Borrowed(part));
    }
    turn
}

/// Adds more output to a result.
fn add(part: &mut Cow<'_, CanonicalPart>, more: &str, failed: bool) {
    let text = match part.to_mut() {
        CanonicalPart::ToolResult {
            output, is_error, ..
        } => {
            *is_error |= failed;
            output
        }
        CanonicalPart::Text(text) => text,
        _ => return,
    };
    if !text.is_empty() {
        text.push('\n');
    }
    text.push_str(more);
}
