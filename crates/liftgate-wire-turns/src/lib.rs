//! The turns of a conversation as Anthropic and Gemini take them.
//!
//! Right behind the calls of a step they want one result for each. Anthropic wants nothing in
//! front of these, and Gemini, which gets no call IDs, can only go by their order. But clients
//! write things down as they happen. Codex puts what a tool hook adds in front of a result, or
//! between two calls. A script in its Code Mode can send more output for its call, also after later
//! calls. Claude Code sends the result first that is done first. The gateway itself puts a note in
//! the place of an old picture.

#![forbid(unsafe_code)]

use std::borrow::Cow;
use std::collections::HashMap;

use liftgate_types::canonical::{CanonicalMessage, CanonicalPart, CanonicalRole};

/// All that one side says and does until it is the other one's turn.
pub type Turn<'a> = (CanonicalRole, Vec<Cow<'a, CanonicalPart>>);

/// What comes back to the assistant until it goes on.
#[derive(Default)]
struct Reply<'a> {
    /// The result of each call of the step, as soon as it is there.
    results: Vec<Option<Cow<'a, CanonicalPart>>>,
    /// Which of these are for calls with this ID.
    calls: HashMap<&'a str, Vec<usize>>,
    /// The calls that have a result, in the order in which these came.
    came: Vec<usize>,
    /// All else, and where it stood.
    others: Vec<(Place, Cow<'a, CanonicalPart>)>,
}

#[derive(Clone)]
enum Place {
    /// Behind so many results.
    Behind(usize),
    /// In the result of this call, as a picture.
    In(usize),
    /// Anywhere, as output of a call that is not of this step.
    Late,
    /// In such output, as a picture. This line says so.
    InLate(String),
}

/// Puts the results of a step right behind its calls and in their order, and all else behind them.
pub fn wire_turns(messages: &[CanonicalMessage]) -> impl Iterator<Item = Turn<'_>> {
    let mut names = HashMap::new();
    steps(messages).flat_map(move |step| {
        let mut said = Vec::new();
        let mut reply = Reply::default();
        for msg in step {
            if msg.role == CanonicalRole::User {
                reply.add(&msg.parts, &names);
                continue;
            }
            for part in &msg.parts {
                if let CanonicalPart::ToolCall { call_id, name, .. } = part {
                    names.insert(call_id.as_str(), name.as_str());
                    reply.expect(call_id);
                }
                said.push(Cow::Borrowed(part));
            }
        }
        [
            (CanonicalRole::Assistant, said),
            (CanonicalRole::User, reply.into_parts()),
        ]
    })
}

/// Splits a conversation where the assistant goes on. It does not go on while a call waits for a
/// result that comes later, so all until then is one step.
fn steps(messages: &[CanonicalMessage]) -> impl Iterator<Item = &[CanonicalMessage]> {
    // For each message, where the last result of its calls is.
    let mut results = vec![0; messages.len()];
    let mut waiting: HashMap<&str, Vec<usize>> = HashMap::new();
    for (at, msg) in messages.iter().enumerate() {
        for part in &msg.parts {
            match part {
                CanonicalPart::ToolCall { call_id, .. } => {
                    waiting.entry(call_id).or_default().push(at);
                }
                CanonicalPart::ToolResult { call_id, .. } => {
                    let call = waiting.get_mut(call_id.as_str()).and_then(Vec::pop);
                    if let Some(result) = call.and_then(|call| results.get_mut(call)) {
                        *result = at;
                    }
                }
                _ => {}
            }
        }
    }
    let mut results = results.into_iter().enumerate();
    let mut end = 0;
    messages.chunk_by(move |msg, next| {
        let (at, result) = results.next().unwrap_or_default();
        end = end.max(result);
        at < end || msg.role == next.role || next.role == CanonicalRole::User
    })
}

impl<'a> Reply<'a> {
    fn expect(&mut self, id: &'a str) {
        self.calls.entry(id).or_default().push(self.results.len());
        self.results.push(None);
    }

    /// Where output with this ID goes: to the first such call that waits, or else to the last one.
    fn slot(&mut self, id: &str) -> Option<(usize, &mut Option<Cow<'a, CanonicalPart>>)> {
        let calls = self.calls.get(id)?;
        let waits = |call: &&usize| self.results.get(**call).is_some_and(Option::is_none);
        let call = *calls.iter().find(waits).or(calls.last())?;
        Some((call, self.results.get_mut(call)?))
    }

    fn add(&mut self, parts: &'a [CanonicalPart], names: &HashMap<&str, &str>) {
        // Where the pictures of the last output stand.
        let mut last = None;
        for part in parts {
            let place = match part {
                CanonicalPart::ToolResult {
                    call_id,
                    output,
                    is_error,
                } => {
                    last = Some(if let Some((call, slot)) = self.slot(call_id) {
                        if let Some(result) = slot {
                            join(result, output, *is_error);
                        } else {
                            *slot = Some(Cow::Borrowed(part));
                            self.came.push(call);
                        }
                        Place::In(call)
                    } else {
                        let (what, call) = match names.get(call_id.as_str()) {
                            Some(name) => (
                                "More output",
                                format!("the earlier call of `{name}` ({call_id})"),
                            ),
                            None => ("Output", format!("the earlier tool call {call_id}")),
                        };
                        let what = if *is_error { "Error" } else { what };
                        let text = CanonicalPart::Text(format!("[{what} from {call}]\n{output}"));
                        self.others.push((Place::Late, Cow::Owned(text)));
                        Place::InLate(format!("[Image from {call}]"))
                    });
                    continue;
                }
                CanonicalPart::ImageBase64 {
                    in_tool_result: true,
                    ..
                } => last.clone(),
                _ => None,
            };
            let place = place.unwrap_or(Place::Behind(self.came.len()));
            self.others.push((place, Cow::Borrowed(part)));
        }
    }

    /// The results come first. What stood between two of them gets a line that says so, and so does
    /// each picture if it is not clear any more which result it belongs to.
    fn into_parts(self) -> Vec<Cow<'a, CanonicalPart>> {
        let mut calls = self.came.clone();
        calls.sort_unstable();
        // Only the results that are there count.
        let number = |call: usize| calls.partition_point(|other| *other <= call);
        let count = calls.len();
        let is_clear = self.others.iter().all(|(place, _)| match place {
            Place::Behind(results) => *results == count,
            Place::In(call) => number(*call) == count,
            Place::Late | Place::InLate(_) => false,
        });
        let mut parts: Vec<_> = self.results.into_iter().flatten().collect();
        // Late output is not the user's word, so it goes into a result, but not into a failed one.
        let host = parts.iter().rposition(|result| {
            matches!(
                result.as_ref(),
                CanonicalPart::ToolResult {
                    is_error: false,
                    ..
                }
            )
        });
        for (place, part) in self.others {
            let line = match place {
                Place::Behind(results) => {
                    let around = results.checked_sub(1).map(|before| before..=results);
                    match around.and_then(|around| self.came.get(around)) {
                        Some([a, b]) => {
                            let (a, b) = (number(*a), number(*b));
                            Some(format!("[Between tool results {a} and {b}]"))
                        }
                        _ => None,
                    }
                }
                Place::In(_) if is_clear => None,
                Place::In(call) => {
                    let result = number(call);
                    Some(format!("[Image from tool result {result} of {count}]"))
                }
                Place::Late => {
                    let host = host.and_then(|host| parts.get_mut(host));
                    if let (Some(result), CanonicalPart::Text(text)) = (host, part.as_ref()) {
                        join(result, text, false);
                        continue;
                    }
                    None
                }
                Place::InLate(line) => Some(line),
            };
            parts.extend(line.map(|line| Cow::Owned(CanonicalPart::Text(line))));
            parts.push(part);
        }
        parts
    }
}

/// Adds more output to a result.
fn join(result: &mut Cow<'_, CanonicalPart>, more: &str, failed: bool) {
    if let CanonicalPart::ToolResult {
        output, is_error, ..
    } = result.to_mut()
    {
        if !output.is_empty() {
            output.push('\n');
        }
        output.push_str(more);
        *is_error |= failed;
    }
}
