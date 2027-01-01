//! A native UUID is leased, never popped from the ledger at startup. The
//! previous completed boundary survives even a killed gateway. Before a tool
//! can leave the gateway, replace it with a non-resumable record of the
//! interrupted turn. Only a verified completion can advance the boundary.

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use liftgate_state_file::{StateFileError, read_json_bounded, update_json_private_bounded};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::OnceCell;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{Error, Launch, usage::Seal};

const LIMIT_PER_CLASS: usize = 64;
const FILE_BYTES: u64 = 512 * 1024;
const TTL: u64 = 24 * 60 * 60;
type Fingerprint = [u8; 32];

pub(crate) fn digest<const N: usize>(pieces: [&[u8]; N]) -> Fingerprint {
    let mut hash = Sha256::new();
    for part in pieces {
        hash.update(part.len().to_le_bytes());
        hash.update(part);
    }
    hash.finalize().into()
}

/// Stable gateway identity, plus the exact completed prefix if there is one.
#[derive(Clone, Copy)]
pub struct ResumeKey {
    scope: Fingerprint,
    prefix: Option<Fingerprint>,
    previous: Option<Fingerprint>,
    prompt: Fingerprint,
    ambiguous: bool,
}

impl ResumeKey {
    pub fn new(
        instance: &str,
        thread: Option<&str>,
        tools: u64,
        prefix: Option<Fingerprint>,
        previous: Option<&str>,
        prompt: Fingerprint,
        ambiguous: bool,
    ) -> Self {
        let scope = digest([
            instance.as_bytes(),
            thread.unwrap_or_default().as_bytes(),
            &tools.to_le_bytes(),
        ]);
        Self {
            scope,
            prefix,
            previous: previous.map(|s| digest([s.as_bytes()])),
            prompt,
            ambiguous,
        }
    }

    /// Bind the durable candidate as strictly as the live PTY selector.
    /// Unlinked direct callers retain their original scope.
    #[must_use]
    pub fn scoped(mut self, owner: Option<&str>) -> Self {
        if let Some(owner) = owner {
            self.scope = digest([&self.scope, owner.as_bytes()]);
        }
        self
    }

    /// Check interrupted turns even when an ambiguous history disallows
    /// --resume. Starting over with the same prompt could repeat the tool.
    fn candidate(&self, home: &Path, scope: &Fingerprint) -> Result<Option<Candidate>, Error> {
        let Some(prefix) = self.prefix else {
            return Ok(None);
        };
        let path = home.with_file_name("liftgate-claude-resume.json");
        let Ok(Some(entries)) = read_json_bounded::<Ledger>(&path, FILE_BYTES) else {
            return Ok(None);
        };
        let time = now();
        let mut response = None;
        let mut native = None;
        let mut ambiguous = self.ambiguous;
        for entry in entries {
            if !entry.live_at(time) || self.previous.is_some_and(|p| p != entry.response) {
                continue;
            }
            let same_branch = entry.matches(scope, &prefix);
            // An explicit response ID was resolved under the current login.
            // A catalog or mode change prevents native resume but does not
            // make the same user operation on that response safe to repeat.
            if !same_branch && self.previous.is_none() {
                continue;
            }
            if entry.tool_turn == Some(self.prompt) {
                return Err(Error::ToolInterrupted);
            }
            ambiguous |= response
                .replace(entry.response)
                .is_some_and(|old| old != entry.response);
            if same_branch && entry.tool_turn.is_none() && entry.turns > 0 {
                ambiguous |= native.replace(entry).is_some();
            }
        }
        Ok(response
            .filter(|_| !ambiguous)
            .map(|response| Candidate { response, native }))
    }
}

// Even if a branch must start in a new CLI, its tools still originate
// from the same completed response as other requests on this branch.
struct Candidate {
    response: Fingerprint,
    native: Option<Record>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Record {
    session: [u8; 16],
    scope: Fingerprint,
    prefix: Fingerprint,
    response: Fingerprint,
    transcript: Seal,
    turns: u64,
    written: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tool_turn: Option<Fingerprint>,
}

impl Record {
    fn live_at(&self, time: u64) -> bool {
        self.written <= time && time - self.written < TTL
    }

    fn matches(&self, scope: &Fingerprint, prefix: &Fingerprint) -> bool {
        self.scope == *scope && self.prefix == *prefix
    }
}

type Ledger = Vec<Record>;

/// A live, idle PTY can already have a bookmark. Hold its UUID separately
/// from the shared cwd until the PTY and all its handles have been dropped.
/// Kernel locks disappear on process exit, even after an unclean shutdown.
struct Lease {
    id: Uuid,
    path: PathBuf,
    _lock: File,
}

impl Lease {
    fn claim(home: &Path, id: Uuid) -> Option<Self> {
        let path = home.with_file_name(format!("claude-{id}.lock"));
        let mut options = OpenOptions::new();
        options.create(true).read(true).write(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let file = options.open(&path).ok()?;
        file.try_lock().ok()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            // The previous owner may have unlinked the file after open.
            let meta = file.metadata().ok()?;
            if !meta.is_file() || meta.nlink() != 1 {
                return None;
            }
        }
        Some(Self {
            id,
            path,
            _lock: file,
        })
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        // No one can acquire a still-linked file until we close it.
        let _ = std::fs::remove_file(&self.path);
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn update<T>(home: &Path, edit: impl FnOnce(&mut Ledger) -> T) -> Result<T, StateFileError> {
    let path = home.with_file_name("liftgate-claude-resume.json");
    let mut result = None;
    let time = now();
    update_json_private_bounded::<Ledger, StateFileError>(&path, FILE_BYTES, |entries| {
        entries.retain(|e| e.live_at(time));
        result = Some(edit(entries));
        // Newest first in each class. A burst of unrelated first turns
        // must not displace a recovered conversation or a replay guard.
        let (mut ordinary, mut continuing, mut guards) = (0, 0, 0);
        entries.retain(|entry| {
            let count = if entry.tool_turn.is_some() {
                &mut guards
            } else if entry.transcript.forked || entry.turns > 1 {
                &mut continuing
            } else {
                &mut ordinary
            };
            *count += 1;
            *count <= LIMIT_PER_CLASS
        });
        Ok(())
    })?;
    Ok(result.expect("update_json_private_bounded ran the edit on success"))
}

#[derive(Default)]
struct Progress {
    completed: Option<Seal>,
    prefix: Option<Fingerprint>,
    published: Option<Fingerprint>,
    tool_guard: Option<Arc<ToolGuard>>,
}

/// A checkpoint is shared with the PTY pump. A handle can only publish
/// a position after the pump has observed a terminal transcript entry.
#[derive(Clone)]
pub struct Checkpoint {
    home: Arc<Path>,
    scope: Fingerprint,
    lease: Arc<Lease>,
    prior_turns: u64,
    prior_offset: u64,
    progress: Arc<Mutex<Progress>>,
}

impl std::fmt::Debug for Checkpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Checkpoint").finish_non_exhaustive()
    }
}

impl Checkpoint {
    pub(crate) async fn open(
        launch: &Launch,
        account: Option<Fingerprint>,
        patch: u32,
    ) -> Result<Option<Self>, Error> {
        let (Some(key), Some(account)) = (&launch.resume, account) else {
            return Ok(None);
        };
        let home = launch.installation.home.clone();
        let scope = digest([
            b"liftgate-claude-3",
            env!("CARGO_PKG_VERSION").as_bytes(),
            launch
                .installation
                .work_root()
                .as_os_str()
                .as_encoded_bytes(),
            &key.scope,
            &account,
            &patch.to_le_bytes(),
            launch.installation.binary.as_os_str().as_encoded_bytes(),
            launch.model.as_bytes(),
            launch.effort.as_deref().unwrap_or_default().as_bytes(),
            &[u8::from(launch.code_mode)],
            launch.system.as_bytes(),
        ]);
        let key = *key;
        let config = home.clone();
        let claimed = tokio::task::spawn_blocking(move || -> Result<_, Error> {
            // A lookup never writes the ledger. Re-read after locking: an
            // owner could have advanced or blocked this UUID in between.
            let prior = key.candidate(&config, &scope)?;
            if let Some(candidate) = prior.as_ref().and_then(|p| p.native.as_ref())
                && let Some(lease) = Lease::claim(&config, Uuid::from_bytes(candidate.session))
                && let Some(entry) = key.candidate(&config, &scope)?.and_then(|p| p.native)
                && entry.session == candidate.session
                && entry.response == candidate.response
                && let Some(offset) = entry.transcript.verified_offset(&config, lease.id)
            {
                return Ok(Some((lease, entry.turns, offset, Some(entry.response))));
            }
            // An occupied native session may cause an independent cold
            // branch. Both still compete for the same first tool admission.
            Ok(Lease::claim(&config, Uuid::new_v4())
                .map(|lease| (lease, 0, 0, prior.map(|e| e.response))))
        })
        .await
        .map_err(|_| Error::Resume)??;
        let Some((lease, prior_turns, prior_offset, published)) = claimed else {
            return Ok(None);
        };
        let checkpoint = Self {
            home: home.into(),
            scope,
            lease: Arc::new(lease),
            prior_turns,
            prior_offset,
            progress: Arc::new(Mutex::new(Progress {
                published,
                ..Progress::default()
            })),
        };
        checkpoint.next_prompt(key.prompt);
        Ok(Some(checkpoint))
    }

    pub(crate) fn id(&self) -> Uuid {
        self.lease.id
    }

    /// A non-routable correlation value. Never expose the CLI UUID or owner.
    pub fn reference(&self) -> String {
        use std::fmt::Write as _;
        let hash = digest([&self.scope, self.id().as_bytes()]);
        let mut result = String::with_capacity(24);
        for byte in &hash[..12] {
            let _ = write!(result, "{byte:02x}");
        }
        result
    }

    pub fn prior_turns(&self) -> u64 {
        self.prior_turns
    }

    pub(crate) fn prior_offset(&self) -> u64 {
        self.prior_offset
    }

    fn progress(&self) -> std::sync::MutexGuard<'_, Progress> {
        self.progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn completed(&self, seal: Option<Seal>) {
        self.progress().completed = seal;
    }

    /// Even if just one PTY is idle, another conversation with the same
    /// visible prefix can have been evicted to disk or live in a second gateway.
    pub async fn has_other_branch(&self) -> bool {
        let Some(prefix) = self.progress().prefix else {
            return false;
        };
        let path = self.home.with_file_name("liftgate-claude-resume.json");
        let (scope, id) = (self.scope, self.id());
        tokio::task::spawn_blocking(move || {
            let time = now();
            let Ok(Some(entries)) = read_json_bounded::<Ledger>(&path, FILE_BYTES) else {
                return false;
            };
            entries.iter().any(|e| {
                e.live_at(time) && e.session != *id.as_bytes() && e.matches(&scope, &prefix)
            })
        })
        .await
        .unwrap_or(true)
    }

    /// Share one decision until this client turn is complete, including tool
    /// batches and any follow-up the driver queued alongside their results.
    pub fn next_prompt(&self, prompt: Fingerprint) {
        let mut progress = self.progress();
        progress.tool_guard = progress.published.take().map(|response| {
            Arc::new(ToolGuard {
                home: Arc::clone(&self.home),
                lease: Arc::clone(&self.lease),
                response,
                prompt,
                decision: OnceCell::new(),
            })
        });
    }

    pub(crate) fn tool_guard(&self) -> Option<Arc<ToolGuard>> {
        self.progress().tool_guard.clone()
    }

    /// Publish the next boundary only after a completed reply. If this fails,
    /// a prior tool marker continues to reject a retry of its original input.
    pub async fn save(&self, prefix: Fingerprint, response: &str, turns: u64) {
        let seal = {
            let mut progress = self.progress();
            progress.prefix = Some(prefix);
            progress.tool_guard = None;
            progress.completed.take()
        };
        let Some(transcript) = seal else {
            return;
        };
        let home = self.home.clone();
        let lease = Arc::clone(&self.lease);
        let response = digest([response.as_bytes()]);
        let record = Record {
            scope: self.scope,
            session: *self.id().as_bytes(),
            prefix,
            response,
            transcript,
            turns,
            written: now(),
            tool_turn: None,
        };
        let saved = tokio::task::spawn_blocking(move || {
            update(&home, |entries| {
                // The blocking writer can outlive its awaiting task.
                // A client can lose the final reply after this commit. Keep
                // the old request's marker alongside the new bookmark.
                entries.retain(|e| e.tool_turn.is_some() || &e.session != lease.id.as_bytes());
                entries.insert(0, record);
            })
        })
        .await;
        if matches!(saved, Ok(Ok(()))) {
            self.progress().published = Some(response);
        }
    }
}

/// Shared by PreToolUse and MCP. The first request on either channel must
/// commit before *either* can authorize a side effect. Repeated calls in the
/// same turn require no further writes.
pub(crate) struct ToolGuard {
    home: Arc<Path>,
    lease: Arc<Lease>,
    response: Fingerprint,
    prompt: Fingerprint,
    decision: OnceCell<Decision>,
}

enum Decision {
    Granted,
    Duplicate,
    Unavailable,
}

impl ToolGuard {
    fn block_replay(&self) -> Decision {
        update(&self.home, |entries| {
            if entries
                .iter()
                .any(|e| e.response == self.response && e.tool_turn == Some(self.prompt))
            {
                return Decision::Duplicate;
            }
            // Only retire this PTY's own completed point. For a different
            // branch the original may still be live, or another request may
            // have turned it into a marker while this CLI was starting.
            let mut entry = if let Some(index) = entries.iter().position(|e| {
                e.session == *self.lease.id.as_bytes()
                    && e.response == self.response
                    && e.tool_turn.is_none()
            }) {
                entries.remove(index)
            } else if let Some(original) = entries.iter().find(|e| e.response == self.response) {
                original.clone()
            } else {
                return Decision::Unavailable;
            };
            // Older readers also skip zero-turn records.
            entry.turns = 0;
            entry.tool_turn = Some(self.prompt);
            entry.written = now();
            entries.insert(0, entry);
            Decision::Granted
        })
        .unwrap_or(Decision::Unavailable)
    }

    pub(crate) fn refusal(&self) -> Option<Error> {
        match self.decision.get()? {
            Decision::Granted => None,
            Decision::Duplicate => Some(Error::ToolInterrupted),
            Decision::Unavailable => Some(Error::Resume),
        }
    }

    pub(crate) async fn authorize(self: &Arc<Self>, stop: &CancellationToken) -> Result<(), Error> {
        self.decision
            .get_or_init(|| {
                let guard = Arc::clone(self);
                async move {
                    tokio::task::spawn_blocking(move || guard.block_replay())
                        .await
                        .unwrap_or(Decision::Unavailable)
                }
            })
            .await;
        if let Some(error) = self.refusal() {
            stop.cancel();
            return Err(error);
        }
        if stop.is_cancelled() {
            return Err(Error::Closed);
        }
        Ok(())
    }
}
