//! Reads one reply: what each piece adds for a person to see, and the tool calls it ends with.
//! No I/O.

use liftgate_gemini_app_proto::{Conversation, Reply, ReplyError};
use liftgate_provider_chat::ToolBridge;
use liftgate_xml_tools::{IncrementalToolParser, ParsedStreamItem, XmlBatch, XmlEvent};

/// What a piece of the body adds.
#[derive(Debug, Default)]
pub(crate) struct Delta {
    pub(crate) thought: String,
    pub(crate) prose: String,
}

/// A complete reply.
pub(crate) struct Answer {
    /// The prose not given out yet.
    pub(crate) prose: String,
    /// Its calls, checked as one batch.
    pub(crate) calls: XmlBatch,
    /// Diagnostics of those calls, for a model that may make any.
    pub(crate) xml: Option<XmlEvent>,
    /// A broken call was mended: the harness gets another reply than the conversation holds.
    pub(crate) mended: bool,
    /// Whether there was no prose and no call at all.
    pub(crate) empty: bool,
    /// The length of its text.
    pub(crate) bytes: usize,
    /// Where the conversation goes on from.
    pub(crate) conversation: Conversation,
}

/// One reply on its way in. Every frame repeats the whole text so far, calls included: prose is
/// given out as it settles, the calls wait for the end.
pub(crate) struct ReplyReader<'a> {
    reply: Reply,
    tools: &'a ToolBridge,
    /// For a model that may call tools.
    parser: Option<IncrementalToolParser>,
    thoughts: Shown,
    prose: Shown,
    calls: XmlBatch,
    spoke: bool,
}

impl<'a> ReplyReader<'a> {
    /// Reads the reply to a message that continued `conversation`.
    pub(crate) fn new(
        conversation: Conversation,
        tools: &'a ToolBridge,
        parser: Option<IncrementalToolParser>,
    ) -> Self {
        Self {
            reply: Reply::to(conversation),
            tools,
            parser,
            thoughts: Shown::default(),
            prose: Shown::default(),
            calls: XmlBatch::default(),
            spoke: false,
        }
    }

    pub(crate) const fn is_complete(&self) -> bool {
        self.reply.is_complete()
    }

    /// Reads the next bytes of the body. Nothing after a complete answer takes it back.
    pub(crate) fn feed(&mut self, bytes: &[u8]) -> Result<Delta, ReplyError> {
        if let Err(err) = self.reply.feed(bytes)
            && !self.reply.is_complete()
        {
            return Err(err);
        }
        let thought = self
            .thoughts
            .advance(self.reply.thoughts(), self.reply.is_answering())
            .to_owned();
        let said = before_calls(self.parser.as_ref(), self.reply.text());
        let new = self.prose.advance(said, false).to_owned();
        Ok(Delta {
            thought,
            prose: self.parse(&new),
        })
    }

    /// Ends the reply with its body.
    pub(crate) fn finish(mut self) -> Result<Answer, ReplyError> {
        let text = self.reply.text();
        let bytes = text.len();
        let said = before_calls(self.parser.as_ref(), text);
        let calls = text.get(said.len()..).unwrap_or_default();
        // A rewritten answer may skip prose, but never any of the calls after it.
        let rest = format!("{}{calls}", self.prose.advance(said, true));
        let conversation = std::mem::take(&mut self.reply).finish()?;
        let mut prose = self.parse(&rest);
        let (mut xml, mut mended) = (None, false);
        if let Some(mut parser) = self.parser.take() {
            let mut items = Vec::new();
            parser.finish_framed(&mut items);
            prose.push_str(&self.collect(items));
            xml = Some(self.calls.report(&parser));
            mended = parser.recovered_envelopes() > 0;
        }
        Ok(Answer {
            prose,
            xml,
            mended,
            empty: self.calls.is_empty() && !self.spoke,
            calls: self.calls,
            bytes,
            conversation,
        })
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
        prose
    }
}

/// The part of `text` before anything that may be a call.
fn before_calls<'t>(parser: Option<&IncrementalToolParser>, text: &'t str) -> &'t str {
    parser.map_or(text, |parser| parser.preview_prefix(text))
}

/// How much was given out of a text that arrives whole each time.
#[derive(Debug, Default)]
struct Shown(String);

impl Shown {
    /// What `text` adds. A frame may rewrite what an earlier one said, which cannot be taken
    /// back: go on after the last words shown, and at the `last` frame after as many characters.
    fn advance<'t>(&mut self, text: &'t str, last: bool) -> &'t str {
        let shown = self.0.as_str();
        if shown.starts_with(text) {
            return "";
        }
        let from = if text.starts_with(shown) {
            shown.len()
        } else if let Some(end) = end_of_shown(shown, text) {
            end
        } else if last {
            text.char_indices()
                .nth(shown.chars().count())
                .map_or(text.len(), |(at, _)| at)
        } else {
            return "";
        };
        text.clone_into(&mut self.0);
        text.get(from..).unwrap_or_default()
    }
}

/// Where the last words of `shown` end in the rewritten `text`: the longest of them it still has,
/// at the place nearest to where they were.
fn end_of_shown(shown: &str, text: &str) -> Option<usize> {
    [48, 24, 12].into_iter().find_map(|bytes| {
        let words = shown.get(shown.ceil_char_boundary(shown.len().saturating_sub(bytes))..)?;
        text.match_indices(words)
            .map(|(at, _)| at + words.len())
            .min_by_key(|end| end.abs_diff(shown.len()))
    })
}
