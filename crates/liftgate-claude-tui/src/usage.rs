//! Optional accounting, independent of the text and tool protocol. Restrict
//! reads to a transcript named by SessionStart inside this instance's projects
//! directory. Never deserialize or retain prompt, response or tool contents.

use liftgate_recovery::Replay;
use liftgate_types::acp::AcpUsage;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use std::collections::HashMap;
use std::io::{self, Read, Seek};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use tokio::time::{Duration, Instant, sleep_until};

mod links;

const MAX_READ: u64 = 8 * 1024 * 1024;
const MAX_MESSAGES: usize = 8192;

/// A second MCP request can belong to the same native assistant message.
/// Shared samples are for display only. They never enter the usage ledger.
pub enum Sample {
    New(PromptUsage),
    Shared(AcpUsage),
    /// A later MCP suspension or Stop may be the first point at which the
    /// official transcript exposes the completed native message.
    Pending(tokio::sync::oneshot::Receiver<AcpUsage>),
}

pub(crate) struct Reply {
    pub ids: Vec<String>,
    pub tx: tokio::sync::oneshot::Sender<Option<Sample>>,
}

#[derive(Clone, Debug)]
pub struct UsageTap(pub(crate) tokio::sync::mpsc::Sender<Reply>);

impl UsageTap {
    pub async fn snapshot(&self) -> Option<Sample> {
        self.for_tools(Vec::new()).await
    }

    /// These are the CLI's validated, private MCP IDs, never client call IDs.
    pub async fn for_tools(&self, ids: Vec<String>) -> Option<Sample> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.0.try_send(Reply { ids, tx }).ok()?;
        tokio::time::timeout(Duration::from_millis(400), rx)
            .await
            .ok()?
            .ok()?
    }
}

#[derive(Default, Clone, Copy, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Usage {
    pub input_tokens: u64,
    pub cache_read_input_tokens: u64,
    pub cache_creation_input_tokens: u64,
    pub cache_creation: liftgate_types::acp::CacheCreation,
    pub output_tokens: u64,
}

/// What one prompt used: its model calls together, and the last of them alone. Each call sends the
/// conversation again, so only the last one shows how long the conversation is.
#[derive(Clone, Copy, Deserialize, Serialize)]
pub struct PromptUsage {
    pub total: AcpUsage,
    pub last: AcpUsage,
}

#[derive(Deserialize)]
struct Record<'a> {
    #[serde(rename = "sessionId")]
    session: &'a str,
    #[serde(rename = "type")]
    kind: &'a str,
    #[serde(rename = "promptId")]
    prompt: Option<&'a str>,
    #[serde(borrow)]
    message: Option<Message<'a>>,
}

#[derive(Deserialize)]
struct Message<'a> {
    id: Option<&'a str>,
    usage: Option<Usage>,
    stop_reason: Option<&'a str>,
    #[serde(borrow)]
    content: Option<&'a RawValue>,
}

// A split summary row can already carry the final usage and stop reason.
// It is not a safe checkpoint until the matching answer has actually landed.
// Only inspect block types. Never retain text, signatures or tool arguments.
fn summary_only(content: Option<&RawValue>) -> bool {
    #[derive(Deserialize)]
    struct Kind<'a> {
        #[serde(rename = "type")]
        kind: &'a str,
    }
    content
        .and_then(|v| serde_json::from_str::<Vec<Kind<'_>>>(v.get()).ok())
        .is_some_and(|blocks| {
            !blocks.is_empty()
                && blocks
                    .iter()
                    .all(|b| matches!(b.kind, "thinking" | "redacted_thinking"))
        })
}

pub(crate) struct Transcript {
    pub(crate) root: PathBuf,
    pub(crate) id: String,
    pub(crate) path: Option<PathBuf>,
    pub(crate) replay: Option<Arc<Replay>>,
    offset: u64,
    pending: Option<Batch>,
    seal: Option<Seal>,
}

/// An opaque reference to the native file, never a caller-supplied path.
/// Only this CLI's project folder underneath the isolated home is eligible.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Seal {
    // Preserve the first completed turn of an imported conversation even
    // when many unrelated one-shot requests finish in between.
    #[serde(default)]
    pub(crate) forked: bool,
    project: String,
    offset: u64,
    tail: [u8; 32],
}

impl Seal {
    pub(crate) fn verified_offset(&self, home: &Path, id: uuid::Uuid) -> Option<u64> {
        let root = home.join("projects");
        let path = root.join(&self.project).join(format!("{id}.jsonl"));
        self.check(&path, &root, &id.to_string())
            .ok()?
            .then_some(self.offset)
    }

    fn check(&self, path: &Path, root: &Path, id: &str) -> io::Result<bool> {
        let mut file = open_owned(path, root, id)?;
        let len = file.metadata()?.len();
        if self.offset == 0 || len < self.offset || len - self.offset > MAX_READ {
            return Ok(false);
        }
        let start = self.offset.saturating_sub(1024);
        file.seek(io::SeekFrom::Start(start))?;
        let mut buf = Vec::new();
        file.take(len - start).read_to_end(&mut buf)?;
        let Some((tail, extra)) = buf.split_at_checked((self.offset - start) as usize) else {
            return Ok(false);
        };
        if crate::resume::digest([tail]) != self.tail {
            return Ok(false);
        }
        // The CLI can append housekeeping records after Stop. Any further
        // conversation (or an unreadable tail) invalidates the bookmark.
        #[derive(Deserialize)]
        struct Kind<'a> {
            #[serde(rename = "type")]
            kind: &'a str,
        }
        Ok(extra.split_inclusive(|&b| b == b'\n').all(|line| {
            line.ends_with(b"\n")
                && serde_json::from_slice::<Kind<'_>>(line)
                    .is_ok_and(|r| !matches!(r.kind, "user" | "assistant"))
        }))
    }
}

impl Transcript {
    pub fn new(home: &Path, id: &str, offset: u64, replay: Option<Replay>) -> Self {
        Self {
            replay: replay.map(Arc::new),
            root: home.join("projects"),
            id: id.to_owned(),
            path: None,
            offset,
            seal: None,
            pending: None,
        }
    }

    pub fn take_seal(&mut self) -> Option<Seal> {
        self.seal.take()
    }

    // The new native transcript can be created after SessionStart. Bind the
    // callback to the claimed UUID and the provider-owned projects directory.
    pub fn accepts(&self, path: &Path) -> bool {
        path.file_name().and_then(|n| n.to_str()) == Some(&format!("{}.jsonl", self.id))
            && path.parent().is_some_and(|dir| {
                matches!(dir.components().next_back(), Some(Component::Normal(_)))
                    && dir.parent().is_some_and(|parent| {
                        parent == self.root
                            || self
                                .root
                                .canonicalize()
                                .as_deref()
                                .is_ok_and(|p| p == parent)
                    })
            })
    }

    pub fn set_path(&mut self, path: Option<PathBuf>) {
        self.path = path;
    }

    // A slow transcript read can outlive the caller. Keep the delta for
    // the next suspension or Stop without replaying the transcript.
    pub fn deliver(
        &mut self,
        tx: tokio::sync::oneshot::Sender<Option<Sample>>,
        sample: Option<Sample>,
    ) {
        if let Err(Some(Sample::New(usage))) = tx.send(sample)
            && let Some(batch) = &mut self.pending
        {
            batch.undelivered = usage.total;
        }
    }

    pub async fn tool_sample(&mut self, prompt: &str, ids: Vec<String>) -> Option<Sample> {
        let sample = self.sample(prompt, false).await;
        if ids.is_empty() || matches!(sample, Some(Sample::New(_))) {
            return sample;
        }
        let batch = self.pending.as_mut()?;
        if batch.links.is_empty() && sample.is_some() {
            // Older clients may provide a usage record without any block IDs.
            return sample;
        }
        batch.links.subscribe(ids, &batch.charged)
    }

    /// One transcript cursor spans the entire CLI prompt, including all MCP
    /// suspensions. Only independent, positive changes are billable.
    pub async fn sample(&mut self, prompt: &str, final_turn: bool) -> Option<Sample> {
        let mut batch = self.pending.take().unwrap_or_else(|| Batch {
            replay: self.replay.take(),
            ..Batch::default()
        });
        let wait = if final_turn { 550 } else { 80 };
        let deadline = Instant::now() + Duration::from_millis(wait);
        let mut delay = Duration::from_millis(20);
        loop {
            let path = self.path.clone()?;
            let root = self.root.clone();
            let id = self.id.clone();
            let offset = self.offset;
            let prompt = prompt.to_owned();
            let (next, read_batch) = tokio::task::spawn_blocking(move || {
                read(&path, &root, &id, offset, &prompt, batch)
            })
            .await
            .ok()?
            .ok()?;
            batch = read_batch;
            self.offset = next;
            if final_turn && batch.terminal.is_some() {
                self.seal = batch.seal.take();
                return batch.drain(true);
            }
            if !final_turn && (batch.tool_ready || Instant::now() >= deadline) {
                let sample = batch.drain(false);
                self.pending = Some(batch);
                return sample;
            }
            if Instant::now() >= deadline {
                return None;
            }
            sleep_until((Instant::now() + delay).min(deadline)).await;
            delay = (delay * 2).min(Duration::from_millis(120));
        }
    }
}

#[derive(Default)]
struct Batch {
    in_prompt: bool,
    terminal: Option<String>,
    replay: Option<Arc<Replay>>,
    messages: HashMap<String, Usage>,
    undelivered: AcpUsage,
    charged: HashMap<String, AcpUsage>,
    links: links::Links,
    last_tool: Option<String>,
    tool_ready: bool,
    seal: Option<Seal>,
}

impl From<Usage> for AcpUsage {
    fn from(u: Usage) -> Self {
        let mut out = Self {
            input_tokens: u.input_tokens,
            output_tokens: u.output_tokens,
            cached_read_tokens: u.cache_read_input_tokens,
            cached_write_tokens: u.cache_creation_input_tokens,
            cache_creation: u.cache_creation.bounded(u.cache_creation_input_tokens),
            ..Self::default()
        };
        out.total_tokens = out.total_prompt_tokens().saturating_add(out.output_tokens);
        out
    }
}

impl Batch {
    fn drain(&mut self, final_turn: bool) -> Option<Sample> {
        if !final_turn && !self.tool_ready && self.last_tool.is_none() {
            return None;
        }
        self.tool_ready = false;
        let mut sum = std::mem::take(&mut self.undelivered);
        for (id, u) in &self.messages {
            let current = AcpUsage::from(*u);
            let charged = self.charged.entry(id.clone()).or_default();
            let mut delta = current.saturating_sub(*charged);
            // Some versions refine the same block more than once.
            // Never re-bill a component that has already been accounted.
            delta.total_tokens = delta
                .total_prompt_tokens()
                .saturating_add(delta.output_tokens);
            delta.cache_creation = delta.cache_creation.bounded(delta.cached_write_tokens);
            *charged = charged.saturating_add(delta);
            sum = sum.saturating_add(delta);
        }
        self.links.notify(&self.charged);
        if sum.total_tokens > 0 {
            let key = self.terminal.as_ref().or(self.last_tool.as_ref());
            let last = key
                .and_then(|k| self.messages.get(k))
                .copied()
                .map(AcpUsage::from)
                .unwrap_or(sum);
            return Some(Sample::New(PromptUsage { total: sum, last }));
        }
        if !final_turn {
            let usage = self.charged.get(self.last_tool.as_ref()?)?;
            return (usage.total_tokens > 0).then_some(Sample::Shared(*usage));
        }
        None
    }
}

pub(crate) fn open_owned(path: &Path, root: &Path, id: &str) -> io::Result<std::fs::File> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    let dir = path.parent().ok_or_else(invalid)?;
    if path.file_name().and_then(|name| name.to_str()) != Some(&format!("{id}.jsonl"))
        || !matches!(dir.components().next_back(), Some(Component::Normal(_)))
        || !root.symlink_metadata()?.is_dir()
        || !dir.parent().is_some_and(|parent| {
            parent == root || root.canonicalize().as_deref().is_ok_and(|p| p == parent)
        })
        || !dir.symlink_metadata()?.is_dir()
        || !path.symlink_metadata()?.is_file()
    {
        return Err(invalid());
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    options.open(path)
}

// A new native fork can append its exported prefix *after* Enter. Keep
// reads bounded to the usual per-turn tail, even with 24 MiB of old images.
// Advance to a newline before parsing when the archive crosses that bound.
pub(crate) fn turn_window(
    file: &mut std::fs::File,
    replay: Option<&Replay>,
    offset: u64,
    end: u64,
) -> io::Result<(u64, Vec<u8>)> {
    let limit = MAX_READ.saturating_add(replay.map_or(0, Replay::export_bytes));
    if end < offset || end - offset > limit {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let start = offset.max(end.saturating_sub(MAX_READ));
    file.seek(io::SeekFrom::Start(start))?;
    let mut buf = Vec::new();
    file.take(end - start).read_to_end(&mut buf)?;
    if start > offset {
        let skip = buf
            .iter()
            .position(|&b| b == b'\n')
            .map_or(buf.len(), |i| i + 1);
        buf.drain(..skip);
        return Ok((start + skip as u64, buf));
    }
    Ok((start, buf))
}

fn read(
    path: &Path,
    root: &Path,
    id: &str,
    offset: u64,
    prompt: &str,
    mut batch: Batch,
) -> io::Result<(u64, Batch)> {
    let mut file = open_owned(path, root, id)?;
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    let len = file.metadata()?.len();
    let (mut next, buf) = turn_window(&mut file, batch.replay.as_deref(), offset, len)?;
    for line in buf.split_inclusive(|&b| b == b'\n') {
        if !line.ends_with(b"\n") {
            break;
        }
        next += line.len() as u64;
        let Ok(row) = serde_json::from_slice::<Record<'_>>(line) else {
            continue;
        };
        if row.session != id {
            continue;
        }
        // A later conversation entry is not part of the confirmed reply.
        // Keep its usage separate and never seal across another submission.
        if let Some(id) = &batch.terminal
            && matches!(row.kind, "user" | "assistant")
            && (row.kind != "assistant"
                || row.message.as_ref().and_then(|m| m.id) != Some(id.as_str()))
        {
            return Ok((next, batch));
        }
        if row.kind == "user" {
            batch.last_tool = None;
            if let Some(found) = row.prompt {
                batch.in_prompt = found == prompt;
            }
        }
        if !batch.in_prompt || row.kind != "assistant" {
            continue;
        }
        let Some(Message {
            id: Some(key),
            usage,
            stop_reason,
            content,
        }) = row.message
        else {
            continue;
        };
        if batch
            .replay
            .as_ref()
            .is_some_and(|fork| fork.imported_answer(key))
        {
            batch.in_prompt = false;
            continue;
        }
        if key.is_empty() || key.len() > 256 {
            continue;
        }
        if stop_reason == Some("tool_use") {
            batch.links.observe(key, content);
        }
        if batch.last_tool.as_deref() != Some(key) {
            batch.last_tool = None;
        }
        if let Some(usage) = usage.filter(|u| u != &Usage::default()) {
            if batch.messages.len() >= MAX_MESSAGES && !batch.messages.contains_key(key) {
                return Err(invalid());
            }
            batch.messages.insert(key.to_owned(), usage);
        }
        if stop_reason == Some("tool_use")
            && batch.messages.contains_key(key)
            && !summary_only(content)
        {
            batch.tool_ready = true;
            batch.last_tool = Some(key.to_owned());
        }
        if matches!(
            stop_reason,
            Some("end_turn" | "stop_sequence" | "max_tokens")
        ) && batch.messages.contains_key(key)
            && !summary_only(content)
        {
            batch.terminal = Some(key.to_owned());
        }
    }
    if batch.terminal.is_some()
        && let Some(project) = path
            .parent()
            .and_then(Path::file_name)
            .and_then(|s| s.to_str())
    {
        let start = next.saturating_sub(1024);
        let mut file = open_owned(path, root, id)?;
        file.seek(io::SeekFrom::Start(start))?;
        let mut tail = Vec::new();
        file.take(next - start).read_to_end(&mut tail)?;
        batch.seal = Some(Seal {
            forked: batch.replay.is_some(),
            project: project.to_owned(),
            offset: next,
            tail: crate::resume::digest([&tail]),
        });
    }
    Ok((next, batch))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closed_tool_receiver_defers_spend_without_inflating_client_context() {
        let mut transcript = Transcript::new(Path::new("."), "fixture", 0, None);
        let mut batch = Batch {
            tool_ready: true,
            last_tool: Some("tool".into()),
            ..Default::default()
        };
        batch.messages.insert(
            "tool".into(),
            Usage {
                output_tokens: 2,
                ..Default::default()
            },
        );
        let (tx, rx) = tokio::sync::oneshot::channel();
        let sampled = batch.drain(false);
        transcript.pending = Some(batch);
        drop(rx);
        transcript.deliver(tx, sampled);
        let mut batch = transcript.pending.take().unwrap();
        batch.terminal = Some("reply".into());
        batch.messages.insert(
            "reply".into(),
            Usage {
                output_tokens: 3,
                ..Default::default()
            },
        );
        let Some(Sample::New(usage)) = batch.drain(true) else {
            panic!("missing final usage")
        };
        assert_eq!(
            (usage.total.output_tokens, usage.last.output_tokens),
            (5, 3)
        );
        assert!(batch.drain(true).is_none());
    }
}
