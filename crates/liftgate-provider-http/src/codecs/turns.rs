//! The turns of a conversation as Anthropic and Gemini take them.
//!
//! Right behind the calls of a step they want one result for each, and Anthropic wants no text in
//! front of these. But clients write things down as they happen. Codex puts what a tool hook adds
//! in front of a result, or between two calls. A script in its Code Mode can send more output for
//! its call, also after later calls. The gateway itself puts a note in the place of an old picture.

use std::borrow::Cow;
use std::collections::HashMap;

use liftgate_types::canonical::{CanonicalMessage, CanonicalPart, CanonicalRole};

/// All that one side says and does until it is the other one's turn.
type Turn<'a> = (CanonicalRole, Vec<Cow<'a, CanonicalPart>>);

/// What comes back to the assistant until it goes on.
#[derive(Default)]
struct Reply<'a> {
    /// How many calls with this ID still have no result.
    waiting: HashMap<&'a str, usize>,
    /// The first output of each call.
    results: Vec<Cow<'a, CanonicalPart>>,
    /// More output of calls of earlier steps, and the line for a picture in it.
    more: Vec<(String, String)>,
    /// All else, and where it stood.
    others: Vec<(Place, &'a CanonicalPart)>,
}

#[derive(Clone, Copy)]
enum Place {
    /// Behind so many results.
    Behind(usize),
    /// In the result with this number, as a picture.
    In(usize),
    /// In more output of a call of an earlier step, as a picture.
    InMore(usize),
}

/// Puts one result for each call of a step right behind its calls. All else keeps its order.
pub(super) fn wire_turns(messages: &[CanonicalMessage]) -> impl Iterator<Item = Turn<'_>> {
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
                    *reply.waiting.entry(call_id).or_default() += 1;
                    names.insert(call_id.as_str(), name.as_str());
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
    fn add(&mut self, parts: &'a [CanonicalPart], names: &HashMap<&str, &str>) {
        // Where the last output went. The pictures in it go there, too.
        let mut last = None;
        for part in parts {
            let place = match part {
                CanonicalPart::ToolResult {
                    call_id,
                    output,
                    is_error,
                } => {
                    let waiting = self.waiting.get_mut(call_id.as_str());
                    last = Some(if let Some(calls) = waiting.filter(|calls| **calls > 0) {
                        *calls -= 1;
                        self.results.push(Cow::Borrowed(part));
                        Place::In(self.results.len())
                    } else {
                        let name = names.get(call_id.as_str()).copied();
                        self.add_more(call_id, name, output, *is_error)
                    });
                    continue;
                }
                CanonicalPart::ImageBase64 {
                    in_tool_result: true,
                    ..
                } => last,
                _ => None,
            };
            let place = place.unwrap_or(Place::Behind(self.results.len()));
            self.others.push((place, part));
        }
    }

    /// Adds more output of a call that has its result.
    fn add_more(&mut self, id: &str, name: Option<&str>, output: &str, failed: bool) -> Place {
        let mut results = self.results.iter_mut().enumerate().rev();
        if let Some((at, result)) = results.find(|(_, result)| is_result(result, id)) {
            join(result, output, failed);
            return Place::In(at + 1);
        }
        let call = name.map_or_else(
            || format!("the earlier tool call {id}"),
            |name| format!("the earlier call of `{name}` ({id})"),
        );
        let what = if failed { "Error" } else { "More output" };
        let text = format!("[{what} from {call}]\n{output}");
        self.more.push((text, format!("[Image from {call}]")));
        Place::InMore(self.more.len() - 1)
    }

    /// The results come first. Whatever no longer stands where it stood comes with a line that
    /// says so.
    fn into_parts(self) -> Vec<Cow<'a, CanonicalPart>> {
        let mut parts = self.results;
        let count = parts.len();
        let is_in_place = self.more.is_empty()
            && self.others.iter().all(|(place, _)| match place {
                Place::Behind(result) | Place::In(result) => *result == count,
                Place::InMore(_) => false,
            });
        let mut pictures = Vec::with_capacity(self.more.len());
        for (text, picture) in self.more {
            match parts.last_mut() {
                Some(last) => join(last, &text, false),
                None => parts.push(Cow::Owned(CanonicalPart::Text(text))),
            }
            pictures.push(picture);
        }
        for (place, part) in self.others {
            let line = match place {
                Place::Behind(result) if (1..count).contains(&result) => {
                    let next = result + 1;
                    Some(format!("[Between tool results {result} and {next}]"))
                }
                Place::In(result) if !is_in_place => {
                    Some(format!("[Image from tool result {result} of {count}]"))
                }
                Place::InMore(at) => pictures.get(at).cloned(),
                Place::Behind(_) | Place::In(_) => None,
            };
            parts.extend(line.map(|line| Cow::Owned(CanonicalPart::Text(line))));
            parts.push(Cow::Borrowed(part));
        }
        parts
    }
}

fn is_result(part: &CanonicalPart, id: &str) -> bool {
    matches!(part, CanonicalPart::ToolResult { call_id, .. } if call_id == id)
}

/// Adds more output to a result.
fn join(part: &mut Cow<'_, CanonicalPart>, more: &str, failed: bool) {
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
