//! Reader steps are private. Reopen public output only after both the
//! authenticated final read and the matching CLI tool result. A string
//! containing the completion marker in an earlier fragment proves nothing.
use super::{Answer, MAX_BLOCKS, Row};
use liftgate_recovery::Reader;
use serde::Deserialize;
use std::collections::HashSet;

#[derive(Deserialize)]
struct ReadCall<'a> {
    r#type: &'a str,
    id: &'a str,
    name: &'a str,
    #[serde(borrow)]
    input: ReadCursor<'a>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadCursor<'a> {
    cursor: &'a str,
}

#[derive(Deserialize)]
struct User<'a> {
    role: &'a str,
    #[serde(borrow)]
    content: [ResultBlock<'a>; 1],
}

#[derive(Deserialize)]
struct ResultBlock<'a> {
    r#type: &'a str,
    tool_use_id: &'a str,
    #[serde(default)]
    is_error: bool,
    #[serde(borrow)]
    content: [Text<'a>; 1],
}

#[derive(Deserialize)]
struct Text<'a> {
    r#type: &'a str,
    text: &'a str,
}

pub(super) struct PrivateImport {
    reader: Option<Reader>,
    last_call: Option<String>,
    hidden: HashSet<String>,
}

impl PrivateImport {
    pub(super) fn new(reader: Reader) -> Self {
        Self {
            reader: Some(reader),
            last_call: None,
            hidden: HashSet::new(),
        }
    }

    pub(super) fn loading(&self) -> bool {
        self.reader.as_ref().is_some_and(Reader::required)
    }

    pub(super) fn hidden(&self, message: &str) -> bool {
        self.hidden.contains(message)
    }

    /// Called only for rows from the current private session. Keep the
    /// IDs of intermediate messages suppressed even if the CLI repeats
    /// them as late revisions after the acknowledgement.
    pub(super) fn public(
        &mut self,
        row: &Row<'_>,
        current: bool,
        prompt: Option<&str>,
    ) -> Option<bool> {
        let Some(reader) = self.reader.as_ref() else {
            return Some(true);
        };
        let Some(raw) = row.message else {
            return Some(false);
        };
        if !current || row.prompt_id.is_some_and(|key| Some(key) != prompt) {
            return Some(false);
        }
        if row.kind == "assistant" {
            let message = serde_json::from_str::<Answer<'_>>(raw.get()).ok()?;
            if message.id.is_empty()
                || message.id.len() > 256
                || message.content.len() > MAX_BLOCKS
                || self.hidden.len() >= MAX_BLOCKS
            {
                return None;
            }
            self.hidden.insert(message.id.to_owned());
            for part in message.content {
                if let Ok(call) = serde_json::from_str::<ReadCall<'_>>(part.get())
                    && call.r#type == "tool_use"
                    && call.name.strip_prefix("mcp__lg__") == Some(liftgate_recovery::READ_TOOL)
                    && !call.id.is_empty()
                    && call.id.len() <= 256
                    && reader.confirmed_cursor(call.input.cursor)
                {
                    if self.last_call.as_ref().is_some_and(|id| id != call.id) {
                        return None;
                    }
                    self.last_call = Some(call.id.to_owned());
                }
            }
        } else if row.kind == "user"
            && row.prompt_id == prompt
            && let Some(id) = self.last_call.as_deref()
            && let Ok(user) = serde_json::from_str::<User<'_>>(raw.get())
        {
            let [result] = user.content;
            let [text] = result.content;
            if user.role == "user"
                && result.r#type == "tool_result"
                && !result.is_error
                && result.tool_use_id == id
                && text.r#type == "text"
                && text.text == Reader::COMPLETE_TEXT
            {
                self.reader = None;
                self.last_call = None;
            }
        }
        Some(false)
    }
}
