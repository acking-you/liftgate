//! A streamed `StreamGenerate` reply: length-prefixed frames, each with the whole answer so far.

use serde_json::Value;

use crate::Conversation;

/// The longest frame read, in UTF-16 units. Every frame repeats the answer so far.
const MAX_FRAME_UNITS: usize = 16 * 1024 * 1024;

/// One reply as far as it has arrived.
#[derive(Debug, Default)]
pub struct Reply {
    frames: FrameReader,
    conversation: Conversation,
    text: String,
    thoughts: String,
    complete: bool,
    /// The status of a part that carried no answer. It explains a reply that never completes.
    status: Option<i64>,
}

/// Why a reply has no complete answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ReplyError {
    #[error("{0}")]
    Refused(Refusal),
    #[error("the reply ended before it was complete")]
    Incomplete,
    #[error("the reply has a frame over {MAX_FRAME_UNITS} characters")]
    Oversized,
}

/// Why the service turned a message away.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("the session is signed out")]
    SignedOut,
    #[error("the account's usage limit is reached")]
    UsageLimit,
    #[error("the service has a temporary error")]
    Temporary,
    #[error("the conversation uses another model")]
    ModelChanged,
    #[error("the selected model is not available")]
    ModelUnavailable,
    #[error("this network address is temporarily blocked")]
    AddressBlocked,
    #[error("unknown error {0}")]
    Unknown(i64),
}

impl Refusal {
    const fn from_code(code: i64) -> Self {
        match code {
            1013 => Self::Temporary,
            1037 => Self::UsageLimit,
            1050 => Self::ModelChanged,
            1052 => Self::ModelUnavailable,
            1060 => Self::AddressBlocked,
            code => Self::Unknown(code),
        }
    }

    /// A canonical RPC status: 7 is `PERMISSION_DENIED`, 16 `UNAUTHENTICATED`.
    const fn from_status(status: i64) -> Self {
        match status {
            7 | 16 => Self::SignedOut,
            status => Self::Unknown(status),
        }
    }
}

impl Reply {
    /// A reply to a message that continued `conversation`.
    #[must_use]
    pub fn to(conversation: Conversation) -> Self {
        Self {
            conversation,
            ..Self::default()
        }
    }

    /// Reads the next bytes of the body.
    pub fn feed(&mut self, bytes: &[u8]) -> Result<(), ReplyError> {
        self.frames.buffer.extend_from_slice(bytes);
        while let Some(frame) = self.frames.next()? {
            for part in frame.as_array().into_iter().flatten() {
                self.part(part)?;
            }
        }
        Ok(())
    }

    fn part(&mut self, part: &Value) -> Result<(), ReplyError> {
        if let Some(code) = part.pointer("/5/2/0/1/0").and_then(Value::as_i64) {
            return Err(ReplyError::Refused(Refusal::from_code(code)));
        }
        let Some(answer) = part
            .get(2)
            .and_then(Value::as_str)
            .and_then(|json| serde_json::from_str::<Value>(json).ok())
        else {
            self.status = part.pointer("/5/0").and_then(Value::as_i64).or(self.status);
            return Ok(());
        };
        if let Some(ids) = answer.get(1).and_then(Value::as_array) {
            self.conversation.merge(ids);
        }
        // Other candidates are alternative drafts of the same answer.
        if let Some(draft) = answer.pointer("/4/0") {
            if let Some(id) = nonempty(draft.get(0)) {
                self.conversation.set_draft(id);
            }
            if let Some(text) = nonempty(draft.pointer("/1/0")) {
                text.clone_into(&mut self.text);
            }
            if let Some(thoughts) = nonempty(draft.pointer("/37/0/0")) {
                thoughts.clone_into(&mut self.thoughts);
            }
            self.complete |= draft.pointer("/8/0").and_then(Value::as_i64) == Some(2);
        }
        // Saved once the answer is complete, and sent after it.
        if let Some(context) = nonempty(answer.get(25)) {
            self.conversation.set_context(context);
            self.complete = true;
        }
        Ok(())
    }

    /// The answer. While it is incomplete, the part a later frame is not expected to change.
    #[must_use]
    pub fn text(&self) -> &str {
        if self.complete {
            &self.text
        } else {
            settled(&self.text)
        }
    }

    /// The model's thoughts, as far as the service shows them. They are whole once the answer
    /// has begun; until then, the part a later frame is not expected to change.
    #[must_use]
    pub fn thoughts(&self) -> &str {
        if self.is_answering() {
            &self.thoughts
        } else {
            settled(&self.thoughts)
        }
    }

    /// Whether the answer has begun.
    #[must_use]
    pub const fn is_answering(&self) -> bool {
        self.complete || !self.text.is_empty()
    }

    #[must_use]
    pub const fn is_complete(&self) -> bool {
        self.complete
    }

    /// Ends the reply with its body: where the conversation continues from.
    pub fn finish(self) -> Result<Conversation, ReplyError> {
        match (self.complete, self.status) {
            (true, _) => Ok(self.conversation),
            (false, Some(status)) => Err(ReplyError::Refused(Refusal::from_status(status))),
            (false, None) => Err(ReplyError::Incomplete),
        }
    }
}

fn nonempty(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// An unfinished text without its provisional end: the service closes an open code fence and
/// escapes an unpaired Markdown marker there, and takes both back in the next frame.
fn settled(text: &str) -> &str {
    let text = match text.rsplit_once('\n') {
        // In a list or a quote, the fence is indented like its block.
        Some((before, last)) if last.trim_start_matches([' ', '\t', '>']) == "```" => before,
        _ => text,
    };
    let line = text.rfind('\n').map_or(0, |at| at + 1);
    let escape = text
        .get(line..)
        .unwrap_or_default()
        .match_indices('\\')
        .find(|(at, _)| {
            let marker = text.get(line + at..).unwrap_or_default();
            let marker = marker.trim_start_matches('\\');
            marker.is_empty() || marker.starts_with(['`', '*', '_', '~'])
        });
    escape
        .and_then(|(at, _)| text.get(..line + at))
        .unwrap_or(text)
}

/// Splits the body into frames: a line with the frame's length, then its JSON.
#[derive(Debug, Default)]
struct FrameReader {
    buffer: Vec<u8>,
    frame: Option<Frame>,
}

/// The frame being read, as far as it was measured.
#[derive(Debug)]
struct Frame {
    /// UTF-16 units still to come.
    units: usize,
    /// Bytes measured; past the buffer's end while the last character is incomplete.
    end: usize,
}

impl FrameReader {
    /// The next complete frame. One that is not JSON is skipped: the next one repeats its text.
    fn next(&mut self) -> Result<Option<Value>, ReplyError> {
        loop {
            let Some(frame) = &mut self.frame else {
                let Some(newline) = self.buffer.iter().position(|b| *b == b'\n') else {
                    return if self.buffer.len() > MAX_FRAME_UNITS {
                        Err(ReplyError::Oversized)
                    } else {
                        Ok(None)
                    };
                };
                let units = self
                    .buffer
                    .get(..newline)
                    .and_then(|line| std::str::from_utf8(line).ok())
                    .and_then(|line| line.trim().parse::<usize>().ok());
                match units {
                    Some(units) if units > MAX_FRAME_UNITS => return Err(ReplyError::Oversized),
                    Some(units) => {
                        // The length counts the newline after it.
                        self.buffer.drain(..newline);
                        self.frame = Some(Frame { units, end: 0 });
                    }
                    // A blank line, or the `)]}'` guard the body starts with.
                    None => {
                        self.buffer.drain(..=newline);
                    }
                }
                continue;
            };
            while frame.units > 0 {
                let Some(lead) = self.buffer.get(frame.end) else {
                    return Ok(None);
                };
                let (bytes, units) = match lead {
                    0xC0..=0xDF => (2, 1),
                    0xE0..=0xEF => (3, 1),
                    0xF0..=0xF7 => (4, 2),
                    _ => (1, 1),
                };
                frame.end += bytes;
                frame.units = frame.units.saturating_sub(units);
            }
            let Some(json) = self.buffer.get(..frame.end) else {
                return Ok(None);
            };
            let parsed = serde_json::from_slice(json);
            self.buffer.drain(..frame.end);
            self.frame = None;
            if let Ok(frame) = parsed {
                return Ok(Some(frame));
            }
        }
    }
}
