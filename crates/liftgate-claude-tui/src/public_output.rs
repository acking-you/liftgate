//! Public summaries from the current CLI turn. No terminal scraping, signing
//! data, prompts or tool arguments. MessageDisplay remains the live text source.
//! Only a complete, matching assistant message may fill a gap at Stop.
use crate::usage::{Transcript, open_owned};
use serde::Deserialize;
use serde_json::value::RawValue;
use std::{
    collections::HashSet,
    io::{self, Read, Seek},
    path::PathBuf,
};

const MAX_BYTES: u64 = 8 * 1024 * 1024;
const MAX_SUMMARY: usize = 256 * 1024;
const MAX_BLOCKS: usize = 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Row<'a> {
    session_id: &'a str,
    #[serde(rename = "type")]
    kind: &'a str,
    prompt_id: Option<&'a str>,
    is_sidechain: Option<bool>,
    is_meta: Option<bool>,
    is_api_error_message: Option<bool>,
    #[serde(borrow)]
    message: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct Answer<'a> {
    id: &'a str,
    model: Option<&'a str>,
    stop_reason: Option<&'a str>,
    #[serde(borrow)]
    content: Vec<&'a RawValue>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Block {
    Thinking {
        thinking: String,
    },
    Text {
        text: String,
    },
    #[serde(other)]
    Ignore,
}

struct Cursor {
    path: PathBuf,
    root: PathBuf,
    session: String,
    start: u64,
    offset: u64,
    prompt: Option<String>,
    current: bool,
    done: bool,
    seen: HashSet<(String, usize)>,
    displayed: HashSet<String>,
    bytes: usize,
    final_text: Option<(String, String)>,
}

impl Cursor {
    fn open(&self) -> io::Result<Option<std::fs::File>> {
        match open_owned(&self.path, &self.root, &self.session) {
            Ok(file) => Ok(Some(file)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn read(&mut self) -> Option<String> {
        let Some(mut f) = self.open().ok()? else {
            return Some(String::new());
        };
        let end = f.metadata().ok()?.len();
        if end == self.offset {
            return Some(String::new());
        }
        if end < self.offset || end - self.start > MAX_BYTES {
            return None;
        }
        f.seek(io::SeekFrom::Start(self.offset)).ok()?;
        let mut bytes = Vec::new();
        f.take(end - self.offset).read_to_end(&mut bytes).ok()?;
        let mut out = String::new();
        for line in bytes.split_inclusive(|b| *b == b'\n') {
            if !line.ends_with(b"\n") {
                break;
            }
            self.offset += line.len() as u64;
            let Ok(row) = serde_json::from_slice::<Row<'_>>(line) else {
                continue;
            };
            if row.session_id != self.session
                || row.is_sidechain == Some(true)
                || row.is_meta == Some(true)
                || row.is_api_error_message == Some(true)
            {
                continue;
            }
            if row.kind == "user"
                && let Some(key) = row.prompt_id
            {
                if self.current && Some(key) != self.prompt.as_deref() {
                    self.done = true;
                    break;
                }
                self.current = Some(key) == self.prompt.as_deref();
            }
            if !self.current
                || row.kind != "assistant"
                || row
                    .prompt_id
                    .is_some_and(|p| Some(p) != self.prompt.as_deref())
            {
                continue;
            }
            let Some(message) = row
                .message
                .and_then(|m| serde_json::from_str::<Answer<'_>>(m.get()).ok())
            else {
                continue;
            };
            if message.id.is_empty()
                || message.id.len() > 256
                || message.model == Some("<synthetic>")
                || message.content.len() > MAX_BLOCKS
            {
                continue;
            }
            let terminal = matches!(
                message.stop_reason,
                Some("end_turn" | "max_tokens" | "stop_sequence")
            );
            let mut complete = String::new();
            for (index, raw) in message.content.iter().enumerate() {
                match serde_json::from_str::<Block>(raw.get()) {
                    Ok(Block::Thinking { thinking })
                        // An empty signed block still occupies its position.
                        // It must not reopen the wait for a late summary.
                        if !self.displayed.contains(message.id)
                            && self.seen.len() < MAX_BLOCKS
                            && self.seen.insert((message.id.to_owned(), index))
                            && !thinking.trim().is_empty() =>
                    {
                        self.bytes = self.bytes.checked_add(thinking.len())?;
                        if self.bytes > MAX_SUMMARY {
                            return None;
                        }
                        out.push_str(&thinking);
                    }
                    Ok(Block::Text { text }) if terminal => complete.push_str(&text),
                    _ => {}
                }
            }
            if terminal {
                if !complete.is_empty() {
                    self.final_text = Some((message.id.to_owned(), complete));
                }
                self.done = true;
                break;
            }
        }
        Some(out)
    }
}

#[derive(Default)]
pub(crate) struct PublicOutput(Option<Cursor>);

impl Transcript {
    /// Freeze the lower bound *before* Enter. A fork can include arbitrary
    /// earlier message IDs. They must never identify this prompt.
    pub async fn output(&self) -> PublicOutput {
        let Some(path) = self.path.as_ref().filter(|p| self.accepts(p)).cloned() else {
            return PublicOutput(None);
        };
        let session = self.id.clone();
        let root = self.root.clone();
        let mut c = Cursor {
            path,
            session,
            root,
            start: 0,
            offset: 0,
            prompt: None,
            current: false,
            done: false,
            seen: HashSet::new(),
            displayed: HashSet::new(),
            bytes: 0,
            final_text: None,
        };
        PublicOutput(
            tokio::task::spawn_blocking(move || {
                c.start = match c.open().ok()? {
                    Some(f) => f.metadata().ok()?.len(),
                    None => 0,
                };
                c.offset = c.start;
                Some(c)
            })
            .await
            .ok()
            .flatten(),
        )
    }
}

impl PublicOutput {
    pub fn confirm(&mut self, prompt: Option<String>) {
        if let Some(c) = &mut self.0 {
            c.prompt = prompt;
        }
    }
    pub fn active(&self) -> bool {
        self.0
            .as_ref()
            .is_some_and(|c| c.prompt.is_some() && !c.done)
    }
    pub fn before_text(&self, id: &str) -> bool {
        self.active() && self.0.as_ref().is_some_and(|c| !c.displayed.contains(id))
    }
    pub fn displayed(&mut self, id: &str) {
        if let Some(c) = &mut self.0 {
            if c.displayed.len() >= MAX_BLOCKS {
                self.0 = None
            } else {
                c.displayed.insert(id.to_owned());
            }
        }
    }
    pub fn first(&self) -> bool {
        self.active()
            && self
                .0
                .as_ref()
                .is_some_and(|c| c.displayed.is_empty() && c.seen.is_empty())
    }
    pub async fn next(&mut self) -> Option<String> {
        if !self.active() {
            return None;
        }
        let mut c = self.0.take()?;
        let (state, result) = tokio::task::spawn_blocking(move || {
            let result = c.read();
            (c, result)
        })
        .await
        .ok()?;
        if result.is_some() {
            self.0 = Some(state)
        }
        result.filter(|s| !s.is_empty())
    }
    pub fn into_completion(self) -> Option<(String, String)> {
        self.0?.final_text
    }
}
