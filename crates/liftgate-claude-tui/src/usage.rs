//! Optional accounting, independent of the text and tool protocol. Restrict
//! reads to a transcript named by SessionStart inside this instance's projects
//! directory. Never deserialize or retain prompt, response or tool contents.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{self, Read, Seek};
use std::path::{Component, Path, PathBuf};
use tokio::time::{Duration, Instant, sleep_until};

const MAX_READ: u64 = 8 * 1024 * 1024;
const MAX_MESSAGES: usize = 8192;

#[derive(Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Usage {
    pub input_tokens: u64,
    pub cache_read_input_tokens: u64,
    pub cache_creation_input_tokens: u64,
    pub cache_creation: liftgate_types::acp::CacheCreation,
    pub output_tokens: u64,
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
}

pub(crate) struct Transcript {
    pub(crate) root: PathBuf,
    pub(crate) id: String,
    pub(crate) path: Option<PathBuf>,
    offset: u64,
    seal: Option<Seal>,
}

/// An opaque reference to the native file, never a caller-supplied path.
/// Only this CLI's project folder underneath the isolated home is eligible.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Seal {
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
    pub fn new(home: &Path, id: &str, offset: u64) -> Self {
        Self {
            root: home.join("projects"),
            id: id.to_owned(),
            path: None,
            offset,
            seal: None,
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

    /// The last record can be written after Stop. Advance only to complete
    /// lines and associate each sample with its own UserPromptSubmit id.
    pub async fn usage(&mut self, prompt: &str) -> Option<Usage> {
        let mut batch = Batch::default();
        let deadline = Instant::now() + Duration::from_millis(550);
        let mut delay = Duration::from_millis(25);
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
            if batch.terminal {
                self.seal = batch.seal.take();
                return batch.total();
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
    terminal: bool,
    messages: HashMap<String, Usage>,
    seal: Option<Seal>,
}

impl Batch {
    fn total(self) -> Option<Usage> {
        let mut total = Usage::default();
        for usage in self.messages.into_values() {
            total.input_tokens = total.input_tokens.saturating_add(usage.input_tokens);
            total.output_tokens = total.output_tokens.saturating_add(usage.output_tokens);
            total.cache_read_input_tokens = total
                .cache_read_input_tokens
                .saturating_add(usage.cache_read_input_tokens);
            total.cache_creation = total.cache_creation.saturating_add(
                usage
                    .cache_creation
                    .bounded(usage.cache_creation_input_tokens),
            );
            total.cache_creation_input_tokens = total
                .cache_creation_input_tokens
                .saturating_add(usage.cache_creation_input_tokens);
        }
        (total != Usage::default()).then_some(total)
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
    if len < offset || len - offset > MAX_READ {
        return Err(invalid());
    }
    file.seek(io::SeekFrom::Start(offset))?;
    let mut buf = Vec::new();
    file.take(len - offset).read_to_end(&mut buf)?;
    let mut next = offset;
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
        if batch.terminal && matches!(row.kind, "user" | "assistant") {
            return Ok((next, batch));
        }
        if row.kind == "user"
            && let Some(found) = row.prompt
        {
            batch.in_prompt = found == prompt;
        }
        if !batch.in_prompt || row.kind != "assistant" {
            continue;
        }
        let Some(Message {
            id: Some(key),
            usage: Some(usage),
            stop_reason,
        }) = row.message
        else {
            continue;
        };
        if key.is_empty() || key.len() > 256 || usage == Usage::default() {
            continue;
        }
        if batch.messages.len() >= MAX_MESSAGES {
            return Err(invalid());
        }
        batch.terminal = matches!(
            stop_reason,
            Some("end_turn" | "stop_sequence" | "max_tokens")
        );
        batch.messages.insert(key.to_owned(), usage);
    }
    if batch.terminal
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
            project: project.to_owned(),
            offset: next,
            tail: crate::resume::digest([&tail]),
        });
    }
    Ok((next, batch))
}
