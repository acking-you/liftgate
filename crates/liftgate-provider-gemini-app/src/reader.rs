//! Reads one answer: what each look at it adds for a person to see, and the tool calls it ends
//! with. No I/O.

use std::borrow::Cow;

use liftgate_provider_chat::ToolBridge;
use liftgate_xml_tools::{IncrementalToolParser, ParsedStreamItem, XmlBatch, XmlEvent};
use serde::Deserialize;

/// An answer as the page shows it: Markdown blocks, the last of which may still change.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct Shown {
    pub(crate) blocks: Vec<String>,
}

impl Shown {
    /// The text of the blocks, without the last one while the answer is `growing`.
    fn text(&self, growing: bool) -> String {
        let blocks = match self.blocks.split_last() {
            Some((_, settled)) if growing => settled,
            _ => &self.blocks,
        };
        blocks
            .iter()
            .map(|block| plainly_fenced(block))
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}

/// What every tool call begins with.
const CALL: &str = "<agy_tool_call_";

/// `block` with a tool call of its in the plainest code fence. The model puts calls in a fence,
/// which keeps the page from reading them as Markdown, and the parser takes off a plain one.
fn plainly_fenced(block: &str) -> Cow<'_, str> {
    let Some((before, call)) = block.find(CALL).and_then(|at| block.split_at_checked(at)) else {
        return Cow::Borrowed(block);
    };
    let head = before.trim_end();
    let fence = head.trim_end_matches(|c: char| c.is_ascii_alphanumeric());
    let prose = fence.trim_end_matches('`');
    if fence.len() - prose.len() < 3 {
        return Cow::Borrowed(block);
    }
    let call = call.trim_end().trim_end_matches('`').trim_end();
    // One that was opened in the middle of a line is a part of the text to the page.
    let gap = if prose.is_empty() { "" } else { "\n\n" };
    Cow::Owned(format!("{prose}{gap}```\n{call}\n```"))
}

/// A complete answer.
pub(crate) struct Answer {
    /// The prose not given out yet.
    pub(crate) prose: String,
    /// Its calls, checked as one batch.
    pub(crate) calls: XmlBatch,
    /// Diagnostics of those calls, for a model that may make any.
    pub(crate) xml: Option<XmlEvent>,
    /// Whether there was no prose and no call at all.
    pub(crate) empty: bool,
    /// All of it.
    pub(crate) text: String,
}

/// One answer on its way in. Every look shows all of it so far, calls included: prose is given out
/// as it settles, the calls wait for the end.
pub(crate) struct Reader<'a> {
    tools: &'a ToolBridge,
    /// For a model that may call tools.
    parser: Option<IncrementalToolParser>,
    /// The prose given out.
    given: String,
    /// White space that is prose only if more follows: a call may.
    held: String,
    calls: XmlBatch,
    spoke: bool,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(tools: &'a ToolBridge, parser: Option<IncrementalToolParser>) -> Self {
        Self {
            tools,
            parser,
            given: String::new(),
            held: String::new(),
            calls: XmlBatch::default(),
            spoke: false,
        }
    }

    /// The prose `shown` adds.
    pub(crate) fn look(&mut self, shown: &Shown) -> String {
        let text = shown.text(true);
        let said = before_calls(self.parser.as_ref(), &text);
        // A block that changed after another followed it is given out at the end.
        let Some(new) = said.strip_prefix(self.given.as_str()).map(str::to_owned) else {
            return String::new();
        };
        self.given.push_str(&new);
        self.parse(&new)
    }

    /// Ends the answer.
    pub(crate) fn finish(mut self, shown: &Shown) -> Answer {
        let text = shown.text(false);
        let rest = text.strip_prefix(self.given.as_str()).map_or_else(
            || {
                // What was given out cannot be taken back: go on after as many characters.
                let from = text.char_indices().nth(self.given.chars().count());
                let said = before_calls(self.parser.as_ref(), &text).len();
                let from = from.map_or(text.len(), |(at, _)| at).min(said);
                text.get(from..).unwrap_or_default().to_owned()
            },
            str::to_owned,
        );
        let mut prose = self.parse(&rest);
        let mut xml = None;
        if let Some(mut parser) = self.parser.take() {
            let mut items = Vec::new();
            parser.finish_framed(&mut items);
            prose.push_str(&self.collect(items));
            xml = Some(self.calls.report(&parser));
        }
        Answer {
            prose,
            xml,
            empty: self.calls.is_empty() && !self.spoke,
            calls: self.calls,
            text,
        }
    }

    /// The prose in `new`. Its calls join the batch.
    fn parse(&mut self, new: &str) -> String {
        let mut items = Vec::new();
        match &mut self.parser {
            Some(parser) => parser.feed_framed(new, &mut items),
            None => items.push(ParsedStreamItem::TextDelta(new.to_owned())),
        }
        self.collect(items)
    }

    fn collect(&mut self, items: Vec<ParsedStreamItem>) -> String {
        let mut prose = String::new();
        for item in items {
            match item {
                // Prose around a rejected call is not part of the answer.
                ParsedStreamItem::TextDelta(_) if self.calls.issue().is_some() => {}
                ParsedStreamItem::TextDelta(text) => prose.push_str(&text),
                ParsedStreamItem::ToolCall(call) => {
                    let kind = self.tools.xml_kind(&call.name);
                    self.calls.push(call, kind);
                }
                ParsedStreamItem::ToolCallAborted { error, .. } => self.calls.reject(error.into()),
                ParsedStreamItem::ToolCallStart { .. } | ParsedStreamItem::ToolCallDelta(_) => {}
            }
        }
        self.spoke |= !prose.trim().is_empty();
        prose.insert_str(0, &std::mem::take(&mut self.held));
        self.held = prose.split_off(prose.trim_end().len());
        prose
    }
}

/// The part of `text` before anything that may be a call.
fn before_calls<'t>(parser: Option<&IncrementalToolParser>, text: &'t str) -> &'t str {
    parser.map_or(text, |parser| parser.preview_prefix(text))
}
