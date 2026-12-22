//! A streamed reply: frames that each hold the whole answer so far.

use serde_json::Value;

use crate::{
    Conversation,
    frame::{self, FrameReader, Oversized},
    provisional::settled,
};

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
    #[error("the reply has a frame over {} characters", frame::MAX_UNITS)]
    Oversized,
}

impl From<Oversized> for ReplyError {
    fn from(Oversized: Oversized) -> Self {
        Self::Oversized
    }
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
        self.frames.push(bytes);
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
