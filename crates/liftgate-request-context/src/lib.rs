//! What a harness changes in messages it already sent, so that a resent conversation is still
//! recognized as the same one.
//!
//! WrongStack (`wstack`) does it in two places:
//!
//! - It ends the latest user message with a text part [`LIVE_CONTEXT_MARKER`] and further parts of
//!   live state: plan, mission, gates, decisions, memory, mail. The next request has that message
//!   without them and ends with new ones. After a reply they are a message of their own.
//!   Where the provider caches by itself (OpenAI's wires), live state is always a message of its
//!   own, and the next requests repeat it in its place.
//! - It takes the `<nextsteps>` suggestions out of a reply once the person has seen them.

use std::{
    borrow::Cow,
    hash::{DefaultHasher, Hash, Hasher},
};

/// The text part that opens the live state. Everything after it in the message belongs to it.
pub const LIVE_CONTEXT_MARKER: &str = "[live_context]";

const NEXT_STEPS_OPEN: &str = "<nextsteps";
const NEXT_STEPS_CLOSE: &str = "</nextsteps>";
const NEXT_STEPS_COMPLETE: &str = "-complete";
/// Stands in for a reply that held nothing but suggestions.
const NEXT_STEPS_DELIVERED: &str = "[nextsteps suggestions were delivered to the user]";
/// Opens the message that asks for the suggestions a reply left out.
const NEXT_STEPS_REQUIRED: &str = "[nextsteps_required]";

/// How WrongStack's system prompt explains the live state. It is in every request.
const LIVE_CONTEXT_RULE: &str = "After [live_context], the blocks contain live session state";

/// What it adds to that where every request repeats the live state of the ones before.
const REPLAY_RULE: &str = "Only the latest [live_context] snapshot describes current live state";

/// Whether live state in a message of its own comes back with the next requests.
#[must_use]
pub fn repeats_live_context(system: &str) -> bool {
    system.contains(REPLAY_RULE)
}

/// Whether a system prompt is WrongStack's. Its messages may only be read as described here when
/// it is, because in another conversation the same text is the person's own.
#[must_use]
pub fn explains_live_context(system: &str) -> bool {
    system.contains(LIVE_CONTEXT_RULE)
}

/// Where the live state of a user message starts, given each part's text and `None` for a part
/// that is not text. Only text can follow the marker.
#[must_use]
pub fn live_context_start<'a>(
    parts: impl DoubleEndedIterator<Item = Option<&'a str>> + ExactSizeIterator,
) -> Option<usize> {
    let mut start = None;
    for (index, part) in parts.enumerate().rev() {
        let Some(text) = part else { break };
        if text.trim() == LIVE_CONTEXT_MARKER {
            start = Some(index);
        }
    }
    start
}

/// The live state a session's model read last. A block is known by its first line, which names it.
#[derive(Clone, Debug, Default)]
pub struct SentLiveContext(Vec<Block>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Block {
    name: u64,
    text: u64,
}

impl Block {
    fn new(text: &str) -> Self {
        let text = text.trim();
        Self {
            name: hash(text.lines().next().unwrap_or_default()),
            text: hash(text),
        }
    }
}

impl SentLiveContext {
    #[must_use]
    pub fn new<'a>(parts: impl Iterator<Item = &'a str>) -> Self {
        Self(parts.map(Block::new).collect())
    }

    /// Which parts of the next live state the model has not read. All of them when a block is gone,
    /// because only the full state shows that.
    #[must_use]
    pub fn unread<'a>(&self, parts: impl Iterator<Item = &'a str>) -> Vec<bool> {
        let next: Vec<_> = parts.map(Block::new).collect();
        let count = |blocks: &[Block], name| blocks.iter().filter(|b| b.name == name).count();
        let gone = self
            .0
            .iter()
            .any(|sent| count(&next, sent.name) < count(&self.0, sent.name));
        next.iter()
            .map(|block| gone || !self.0.contains(block))
            .collect()
    }
}

fn hash(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// A reply as WrongStack resends it: without `<nextsteps>` blocks and `<nextsteps-complete/>`.
#[must_use]
pub fn without_next_steps(reply: &str) -> Cow<'_, str> {
    if reply.trim() == NEXT_STEPS_DELIVERED {
        return Cow::Borrowed("");
    }
    if !reply.contains(NEXT_STEPS_OPEN) {
        return Cow::Borrowed(reply);
    }
    let mut out = String::with_capacity(reply.len());
    let mut rest = reply;
    // Once no block closes any more, a search from the next one would read the same rest again.
    let last_close = rfind_ignore_case(reply, NEXT_STEPS_CLOSE);
    let last_open = last_close.and_then(|close| reply.get(..close)?.rfind('>'));
    while let Some(at) = find_ignore_case(rest, NEXT_STEPS_OPEN) {
        let (before, tag) = rest.split_at(at);
        out.push_str(before);
        let closes = last_open.is_some_and(|open| reply.len() - tag.len() < open);
        if let Some(after) = after_next_steps(tag, closes) {
            let after = after.trim_start_matches([' ', '\t']);
            rest = after.strip_prefix('\n').unwrap_or(after);
        } else {
            let (open, after) = tag.split_at(NEXT_STEPS_OPEN.len());
            out.push_str(open);
            rest = after;
        }
    }
    out.push_str(rest);
    Cow::Owned(out)
}

/// What follows the block or marker that `tag` starts with. `None` when it is neither, or when the
/// block is never closed.
fn after_next_steps(tag: &str, closes: bool) -> Option<&str> {
    let name_end = tag.get(NEXT_STEPS_OPEN.len()..)?;
    if let Some(head) = name_end.get(..NEXT_STEPS_COMPLETE.len())
        && head.eq_ignore_ascii_case(NEXT_STEPS_COMPLETE)
    {
        return name_end
            .get(NEXT_STEPS_COMPLETE.len()..)?
            .trim_start()
            .strip_prefix("/>");
    }
    if !closes || name_end.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    let body = name_end.get(name_end.find('>')? + 1..)?;
    let close = find_ignore_case(body, NEXT_STEPS_CLOSE)?;
    body.get(close + NEXT_STEPS_CLOSE.len()..)
}

/// `needle` is ASCII, so a match starts and ends on char boundaries.
fn find_ignore_case(haystack: &str, needle: &str) -> Option<usize> {
    haystack
        .as_bytes()
        .windows(needle.len())
        .position(|window| window.eq_ignore_ascii_case(needle.as_bytes()))
}

fn rfind_ignore_case(haystack: &str, needle: &str) -> Option<usize> {
    haystack
        .as_bytes()
        .windows(needle.len())
        .rposition(|window| window.eq_ignore_ascii_case(needle.as_bytes()))
}

/// Whether a user message asks for the suggestions that the reply before it left out. WrongStack
/// sends it on the side: neither the message nor its answer comes back with the next request.
#[must_use]
pub fn asks_for_next_steps(message: &str) -> bool {
    message.trim_start().starts_with(NEXT_STEPS_REQUIRED)
}

#[cfg(test)]
mod tests {
    use super::{SentLiveContext, without_next_steps};

    #[test]
    fn next_steps_are_taken_out_as_wrongstack_does() {
        for (reply, resent) in [
            ("Done.\n\n<nextsteps>\n1. Test\n</nextsteps>", "Done.\n\n"),
            ("A <nextsteps kind=\"x\">1</nextSTEPS> \t\nB", "A B"),
            // It looks for a lower-case tag before it does anything.
            ("<NextSteps>1</NextSteps>", "<NextSteps>1</NextSteps>"),
            ("Done.<nextsteps-complete />", "Done."),
            ("[nextsteps suggestions were delivered to the user]", ""),
            ("<nextsteps>one</nextsteps><nextsteps>two</nextsteps>", ""),
            ("Never closed: <nextsteps>1", "Never closed: <nextsteps>1"),
            ("<nextstepsish>1</nextsteps>", "<nextstepsish>1</nextsteps>"),
            ("<nextsteps</nextsteps>", "<nextsteps</nextsteps>"),
            ("Plain", "Plain"),
        ] {
            assert_eq!(without_next_steps(reply), resent, "{reply}");
        }
    }

    #[test]
    fn only_new_live_state_is_unread_unless_a_block_is_gone() {
        let sent = SentLiveContext::new(["[plan]\na", "[mail]\n1", "[mail]\n2"].into_iter());
        let unread = |next: &[&'static str]| sent.unread(next.iter().copied());
        assert_eq!(
            unread(&["[plan]\nb", "[mail]\n1", "[mail]\n2", "[gate]"]),
            [true, false, false, true]
        );
        assert_eq!(unread(&["[plan]\na", "[mail]\n1"]), [true, true]);
    }
}
