//! Public summaries from the current CLI turn. No terminal scraping, signing
//! data, prompts or tool arguments are forwarded. MessageDisplay supplies live text.
//! Only a complete, matching assistant message may fill a gap at Stop.
mod import;
use crate::usage::{Transcript, open_owned};
use serde::Deserialize;
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};
use std::{collections::HashSet, io, path::PathBuf, sync::Arc};

// The interactive CLI batches JSONL writes. A completed MessageDisplay
// callback can precede the corresponding assistant rows by over 100 ms.
// A normal text or public summary row releases the reader immediately.
// Only a still-unresolved first display can incur the full grace period.
const FIRST_BLOCK_GRACE: tokio::time::Duration = tokio::time::Duration::from_millis(450);
const READ_STEP: tokio::time::Duration = tokio::time::Duration::from_millis(12);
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
    replay: Option<Arc<liftgate_recovery::Replay>>,
    import: Option<import::PrivateImport>,
    start: u64,
    offset: u64,
    prompt: Option<String>,
    current: bool,
    done: bool,
    // The CLI can split a single assistant message into several rows.
    // Positions restart at zero in each row and a later snapshot can
    // repeat the blocks in a different order. Retain no summary text.
    seen: HashSet<(String, [u8; 32])>,
    // MessageDisplay uses a UI UUID. The API id in a transcript is a
    // different namespace, so it cannot fence late callbacks.
    displayed: bool,
    published: bool,
    // Some CLI builds commit the public block only with the final text.
    // Never splice it into an already streaming message.
    deferred: Option<(String, String)>,
    resolved: bool,
    terminal_id: Option<String>,
    tool_pending: bool,
    bytes: usize,
    final_text: Option<(String, String)>,
}

impl Cursor {
    fn loading(&self) -> bool {
        self.import
            .as_ref()
            .is_some_and(import::PrivateImport::loading)
    }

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
        let budget = MAX_BYTES.saturating_add(self.replay.as_ref().map_or(0, |r| r.export_bytes()));
        if end.saturating_sub(self.start) > budget {
            return None;
        }
        let (offset, bytes) =
            crate::usage::turn_window(&mut f, self.replay.as_deref(), self.offset, end).ok()?;
        self.offset = offset;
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
            if let Some(import) = &mut self.import
                && !import.public(&row, self.current, self.prompt.as_deref())?
            {
                continue;
            }
            if self.tool_pending && self.current && row.kind == "user" {
                // Only an actual tool boundary of this prompt reopens
                // summary delivery. Parallel results form a single batch.
                self.tool_pending = false;
                self.displayed = false;
                self.published = false;
                self.deferred = None;
                self.resolved = false;
                self.terminal_id = None;
                self.final_text = None;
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
            // A fork may copy the old user with the NEW promptId. Its
            // completed answer is not a live response, even if it arrived
            // after Enter. Require a fresh matching user after that row.
            if self
                .replay
                .as_ref()
                .is_some_and(|r| r.imported_answer(message.id))
            {
                self.current = false;
                continue;
            }
            if message.id.is_empty()
                || message.id.len() > 256
                || self
                    .import
                    .as_ref()
                    .is_some_and(|import| import.hidden(message.id))
                || message.model == Some("<synthetic>")
                || message.content.len() > MAX_BLOCKS
            {
                continue;
            }
            let terminal = matches!(
                message.stop_reason,
                Some("end_turn" | "max_tokens" | "stop_sequence")
            );
            // CC may flush a terminal redacted/empty row ahead of the
            // public summary and text rows. A non-final revision of an
            // already finalized message, however, is stale.
            if terminal {
                self.terminal_id = Some(message.id.to_owned());
            } else if self.terminal_id.as_deref() == Some(message.id) {
                continue;
            }
            let mut complete = String::new();
            for raw in &message.content {
                match serde_json::from_str::<Block>(raw.get()) {
                    Ok(Block::Thinking { thinking }) => {
                        self.resolved |= !thinking.trim().is_empty();
                        // A redacted/empty placeholder may precede a public
                        // block. Never use its signature to identify content.
                        let defer =
                            self.displayed && terminal && !self.published && !self.tool_pending;
                        if (!self.displayed || defer)
                            && !thinking.trim().is_empty()
                            && self.seen.len() < MAX_BLOCKS
                            && self.seen.insert((
                                message.id.to_owned(),
                                Sha256::digest(thinking.as_bytes()).into(),
                            ))
                        {
                            self.bytes = self.bytes.checked_add(thinking.len())?;
                            if self.bytes > MAX_SUMMARY {
                                return None;
                            }
                            if defer {
                                let (id, buf) = self
                                    .deferred
                                    .get_or_insert_with(|| (message.id.to_owned(), String::new()));
                                if id == message.id {
                                    buf.push_str(&thinking);
                                }
                            } else {
                                self.published = true;
                                out.push_str(&thinking);
                            }
                        }
                    }
                    Ok(Block::Text { text }) => {
                        if !text.is_empty() {
                            self.resolved = true;
                        }
                        if terminal {
                            complete.push_str(&text);
                        }
                    }
                    _ => {}
                }
            }
            // The CLI can repeat stop_reason on a standalone thinking
            // row. Do not lose the text row immediately after it.
            if terminal && !complete.is_empty() {
                self.final_text = Some((message.id.to_owned(), complete));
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
    pub async fn output(&self, reader: Option<liftgate_recovery::Reader>) -> PublicOutput {
        let Some(path) = self.path.as_ref().filter(|p| self.accepts(p)).cloned() else {
            return PublicOutput(None);
        };
        let session = self.id.clone();
        let root = self.root.clone();
        let mut c = Cursor {
            path,
            session,
            root,
            replay: self.replay.clone(),
            import: reader.map(import::PrivateImport::new),
            start: 0,
            offset: 0,
            prompt: None,
            current: false,
            done: false,
            seen: HashSet::new(),
            displayed: false,
            published: false,
            deferred: None,
            resolved: false,
            terminal_id: None,
            tool_pending: false,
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
    pub fn before_text(&self) -> bool {
        self.active()
            && self
                .0
                .as_ref()
                .is_some_and(|c| !c.displayed && !c.loading())
    }
    pub fn tool(&mut self) {
        if let Some(c) = &mut self.0 {
            c.tool_pending = true;
            c.deferred = None;
        }
    }
    pub fn displayed(&mut self) {
        if let Some(c) = &mut self.0 {
            c.displayed = true;
        }
    }

    /// Ordinary polling emits public blocks immediately. This short rendezvous
    /// applies only when the first body callback wins the race. There is no
    /// fixed delay when the transcript has already resolved the first block.
    pub async fn before_display(&mut self) -> Option<String> {
        let deadline = tokio::time::Instant::now() + FIRST_BLOCK_GRACE;
        loop {
            if let Some(summary) = self.next().await {
                return Some(summary);
            }
            if !self.before_text() || self.0.as_ref().is_none_or(|c| c.resolved) {
                return None;
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return None;
            }
            tokio::time::sleep_until((now + READ_STEP).min(deadline)).await;
        }
    }
    pub async fn next(&mut self) -> Option<String> {
        if !self.active() || self.0.as_ref().is_some_and(Cursor::loading) {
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
    pub fn completion(&self) -> Option<(&str, &str)> {
        let (id, text) = self.0.as_ref()?.final_text.as_ref()?;
        Some((id, text))
    }

    /// Reuse the accounting wait at Stop. Only a terminal public block
    /// paired with the exact text that the hook delivered can be released.
    pub async fn final_summary(mut self, display: &crate::display::Display) -> Option<String> {
        let prior = self.0.as_ref()?;
        if !prior.displayed || prior.published || prior.tool_pending {
            return None;
        }
        self.next().await;
        let state = self.0?;
        let (message, summary) = state.deferred?;
        let (id, body) = state.final_text?;
        (id == message && display.confirms(&body)).then_some(summary)
    }
}
