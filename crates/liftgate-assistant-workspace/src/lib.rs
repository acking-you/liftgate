//! Authoritative assistant topics. Admission and completion are durable, while
//! live progress can be reattached from any local dashboard connection.
#![forbid(unsafe_code)]

mod images;
mod topic;

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use liftgate_assistant_sessions::Harness;
use liftgate_state_file::{
    StateFileError, create_private_dir_all, read_json_bounded, write_private,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Mutex, watch};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use images::Uploads;
pub use topic::{Entry, History, Input, Issue, Selection, Topic};

const MAX_TOPICS: usize = 40;
const MAX_TURNS: usize = 300;
const MAX_RUNS: usize = 4;
const MAX_BOOK: usize = 16 * 1024 * 1024;
const MAX_PROMPT: usize = 120 * 1024;
// Reserve room for each admitted reply, including JSON escaping and action records.
const REPLY_RESERVE: usize = 2 * 1024 * 1024;
pub const MAX_REQUEST: usize = 17 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("assistant_storage")]
    Storage(#[from] StateFileError),
    #[error("assistant_storage")]
    Io(#[from] std::io::Error),
    #[error("assistant_storage")]
    Format(#[from] serde_json::Error),
    #[error("assistant_supervision")]
    Task(#[from] tokio::task::JoinError),
    #[error("invalid_assistant_turn")]
    Invalid,
    #[error("assistant_image")]
    Image,
    #[error("workspace_changed")]
    Changed,
    #[error("workspace_full")]
    Full,
    #[error("prompt_limit")]
    Prompt,
    #[error("assistant_busy")]
    Busy,
}

#[derive(Clone, Deserialize, Serialize)]
struct Book {
    revision: Uuid,
    topics: Vec<Topic>,
}

impl Book {
    fn topic(&mut self, id: Uuid) -> Result<&mut Topic, Error> {
        self.topics
            .iter_mut()
            .find(|t| t.id == id)
            .ok_or(Error::Changed)
    }

    fn validate(&self) -> Result<(), Error> {
        if self.topics.len() > MAX_TOPICS || self.topics.iter().any(|t| t.turns.len() > MAX_TURNS) {
            return Err(Error::Full);
        }
        let mut ids = HashSet::new();
        let mut segments = HashMap::new();
        for topic in &self.topics {
            if topic.id.is_nil() || !ids.insert(topic.id) || topic.title.len() > 1024 {
                return Err(Error::Invalid);
            }
            for turn in &topic.turns {
                if turn.id.is_nil() || !ids.insert(turn.id) {
                    return Err(Error::Invalid);
                }
            }
            // A native segment may span models, never topics or harnesses.
            let selection = topic.selection.iter().map(|s| (s.segment, s.harness.id()));
            for (segment, harness) in selection.chain(
                topic
                    .turns
                    .iter()
                    .filter_map(|t| Some((t.segment?, t.harness.as_str()))),
            ) {
                let owner = (topic.id, harness);
                if segment.is_nil()
                    || segments
                        .insert(segment, owner)
                        .is_some_and(|prev| prev != owner)
                {
                    return Err(Error::Invalid);
                }
            }
        }
        Ok(())
    }

    fn images(&self) -> impl Iterator<Item = &images::Image> {
        self.topics
            .iter()
            .flat_map(|t| &t.turns)
            .flat_map(|turn| &turn.images)
    }

    fn save(&mut self, home: &Path, running: usize) -> Result<(), Error> {
        self.validate()?;
        self.revision = Uuid::new_v4();
        let bytes = serde_json::to_vec(&self)?;
        if bytes.len().saturating_add(running * REPLY_RESERVE) > MAX_BOOK {
            return Err(Error::Full);
        }
        create_private_dir_all(home)?;
        write_private(&home.join("topics.json"), &bytes)?;
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Edit {
    Import {
        topics: Vec<Topic>,
    },
    Create {
        topic: Uuid,
    },
    Rename {
        topic: Uuid,
        title: String,
    },
    Select {
        topic: Uuid,
        harness: Harness,
        model: String,
    },
    Delete {
        topic: Uuid,
    },
}

#[derive(Clone, Serialize)]
struct Running {
    entry: Arc<Entry>,
    stage: String,
    #[serde(skip)]
    can_publish: bool,
    #[serde(skip)]
    stop: CancellationToken,
    #[serde(skip)]
    gate: Arc<Mutex<()>>,
}

/// Only a worker owns this permit. Replacements wait until the old process
/// group and relay have been dropped, even across multiple rapid interrupts.
pub struct Job {
    pub topic: Uuid,
    pub id: Uuid,
    pub selection: Selection,
    pub at: u64,
    pub resume: bool,
    pub history: History,
    pub prompt: String,
    pub images: Vec<PathBuf>,
    pub stop: CancellationToken,
    pub gate: Arc<Mutex<()>>,
}

struct State {
    home: PathBuf,
    book: Book,
    running: HashMap<Uuid, Running>,
    unsaved: bool,
    changed: watch::Sender<Uuid>,
}

impl State {
    fn notify(&self) {
        self.changed.send_replace(Uuid::new_v4());
    }

    fn commit(&mut self, mut next: Book, count: usize) -> Result<(), Error> {
        next.save(&self.home, count)?;
        self.book = next;
        self.unsaved = false;
        self.notify();
        Ok(())
    }

    fn edit(&mut self, revision: Uuid, edit: Edit) -> Result<(), Error> {
        if self.book.revision != revision {
            return Err(Error::Changed);
        }
        let mut book = self.book.clone();
        let mut removed = None;
        match edit {
            Edit::Import { topics } => {
                // Legacy browser topics never supplied gateway-owned records.
                if topics.is_empty()
                    || topics
                        .iter()
                        .any(|old| book.topics.iter().any(|t| t.id == old.id))
                    || topics
                        .iter()
                        .flat_map(|t| &t.turns)
                        .any(|turn| !turn.legacy())
                {
                    return Err(Error::Changed);
                }
                book.topics.extend(topics);
            }
            Edit::Create { topic } => book.topics.insert(0, Topic::empty(topic)),
            Edit::Rename { topic, title } => book.topic(topic)?.title = title,
            Edit::Select {
                topic,
                harness,
                model,
            } => {
                if self.running.contains_key(&topic) {
                    return Err(Error::Busy);
                }
                book.topic(topic)?.select(harness, model)?;
            }
            Edit::Delete { topic } => {
                if self.running.contains_key(&topic) {
                    return Err(Error::Busy);
                }
                let at = book
                    .topics
                    .iter()
                    .position(|t| t.id == topic)
                    .ok_or(Error::Changed)?;
                removed = Some(book.topics.remove(at));
                if book.topics.is_empty() {
                    book.topics.push(Topic::empty(Uuid::new_v4()));
                }
            }
        }
        self.commit(book, self.running.len())?;
        if let Some(topic) = removed {
            for image in topic.turns.iter().flat_map(|entry| &entry.images) {
                image.remove(&self.home)?;
            }
        }
        Ok(())
    }

    fn begin(&mut self, mut input: Input) -> Result<Job, Error> {
        let topic = input.topic;
        let old = self.running.get(&topic);
        if old.is_some() != input.interrupt || old.is_some_and(|run| run.stop.is_cancelled()) {
            return Err(Error::Changed);
        }
        let count = self.running.len() + usize::from(old.is_none());
        if count > MAX_RUNS {
            return Err(Error::Busy);
        }
        if (input.user.trim().is_empty() && input.images.is_empty() && input.evidence.is_empty())
            || input.memories.len() != input.preferences.len()
            || input.preferences.len() > 120
            || input.evidence.len() > 8
        {
            return Err(Error::Invalid);
        }
        let mut book = self.book.clone();
        let target = book.topic(topic)?;
        if target.turns.last().map(|t| t.id) != input.after
            || target
                .selection
                .as_ref()
                .is_some_and(|s| s.harness != input.harness || s.model != input.model)
        {
            return Err(Error::Changed);
        }
        let gate = old.map_or_else(|| Arc::new(Mutex::new(())), |run| run.gate.clone());
        if let Some(old) = old {
            let mut previous = old.entry.as_ref().clone();
            previous.error = Some("steered".into());
            *target.turns.last_mut().ok_or(Error::Changed)? = Arc::new(previous);
        }
        let selection = target.select(input.harness, input.model.clone())?;
        let resume = target
            .turns
            .iter()
            .any(|turn| turn.segment == Some(selection.segment) && turn.resumed.is_some());
        let continuation = target.continuation(&mut input)?;
        let mut history = History::before(target, input.source_turn, input.issue)?;
        if input.interrupt {
            history.continuing(target.turns.len().saturating_sub(1));
        }
        let mut previous = None;
        let mut reused = Vec::new();
        let mut continuation_of = None;
        if let Some(index) = continuation {
            let original = target.turns.get(index).ok_or(Error::Changed)?;
            continuation_of = Some(original.id);
            reused.extend(original.images.iter().map(|image| image.path(&self.home)));
            previous = Some(json!({
                "turn": index + 1, "evidence":original.evidence,
                "submissionStarted": history.continuing(index)
            }));
        }
        let prompt = json!({
            "user": input.user, "preferences": input.preferences, "evidence": input.evidence,
            "earlierTurnsAvailableViaHistory": target.turns.len(), "attachedImages": input.images.len() + reused.len(),
            "continuation":previous,
            "interruptedPreviousTurn": input.interrupt, "issue":input.issue, "source":history.target(),
            "publishingDisabled":!history.can_publish()
        }).to_string();
        if prompt.len() > MAX_PROMPT {
            return Err(Error::Prompt);
        }
        let used = self
            .book
            .images()
            .fold(0_u64, |sum, image| sum.saturating_add(image.bytes));
        let mut uploads = Uploads::save(&self.home, std::mem::take(&mut input.images), used)?;
        let mut entry = Entry::new(input, &selection, std::mem::take(&mut uploads.images));
        entry.continuation_of = continuation_of;
        if target.title.is_empty() {
            target.title = if entry.user.trim().is_empty() {
                entry.evidence.first().map_or_else(
                    || format!("🖼 × {}", entry.images.len()),
                    |item| item.label.chars().take(44).collect(),
                )
            } else {
                entry.user.chars().take(44).collect()
            };
        }
        // On gateway restart never auto-replay a native command. During the
        // run the live entry replaces this placeholder in every dashboard.
        let mut pending = entry.clone();
        pending.error = Some("interrupted".into());
        target.turns.push(Arc::new(pending));
        self.commit(book, count)?;
        let id = entry.id;
        let at = entry.at;
        let stop = CancellationToken::new();
        let run = Running {
            entry: Arc::new(entry),
            stage: "starting".into(),
            can_publish: history.can_publish(),
            stop: stop.clone(),
            gate: gate.clone(),
        };
        if let Some(previous) = self.running.insert(topic, run) {
            previous.stop.cancel();
        }
        reused.append(&mut uploads.paths);
        Ok(Job {
            topic,
            at,
            id,
            selection,
            resume,
            history,
            prompt,
            images: reused,
            stop,
            gate,
        })
    }

    fn finish(&mut self, topic: Uuid, id: Uuid, failure: Option<String>) -> Result<(), Error> {
        if self
            .running
            .get(&topic)
            .is_none_or(|run| run.entry.id != id)
        {
            return Ok(()); // A steering message already replaced this run.
        }
        let run = self.running.remove(&topic).ok_or(Error::Changed)?;
        let mut entry = Arc::unwrap_or_clone(run.entry);
        entry.error = if run.stop.is_cancelled() {
            Some("stopped".into())
        } else {
            failure
        };
        *self
            .book
            .topic(topic)?
            .turns
            .last_mut()
            .ok_or(Error::Changed)? = Arc::new(entry);
        self.persist()
    }

    // Keep replies and returned GitHub links available in memory even if
    // storage fills up. A later successful commit includes them.
    fn persist(&mut self) -> Result<(), Error> {
        let result = self.book.save(&self.home, self.running.len());
        self.unsaved = result.is_err();
        self.notify();
        result
    }
}

#[derive(Clone)]
pub struct Workspace {
    state: Arc<Mutex<State>>,
    changed: watch::Receiver<Uuid>,
}

impl Workspace {
    pub async fn open(root: PathBuf) -> Result<Self, Error> {
        tokio::task::spawn_blocking(move || {
            let home = root.join("assistant");
            let book: Book = read_json_bounded(&home.join("topics.json"), MAX_BOOK as u64)?
                .unwrap_or_else(|| Book {
                    revision: Uuid::new_v4(),
                    topics: Vec::new(),
                });
            book.validate()?;
            let (tx, changed) = watch::channel(Uuid::new_v4());
            Ok(Self {
                state: Arc::new(Mutex::new(State {
                    home,
                    book,
                    running: HashMap::new(),
                    unsaved: false,
                    changed: tx,
                })),
                changed,
            })
        })
        .await?
    }

    async fn transaction<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut State) -> Result<T, Error> + Send + 'static,
    ) -> Result<T, Error> {
        let mut state = self.state.clone().lock_owned().await;
        tokio::task::spawn_blocking(move || f(&mut state)).await?
    }

    pub async fn edit(&self, revision: Uuid, edit: Edit) -> Result<(), Error> {
        self.transaction(move |s| s.edit(revision, edit)).await
    }

    pub async fn image(&self, id: Uuid) -> Result<Vec<u8>, Error> {
        let (home, image) = {
            let state = self.state.lock().await;
            let image = state
                .book
                .images()
                .find(|image| image.id == id)
                .cloned()
                .ok_or(Error::Image)?;
            (state.home.clone(), image)
        };
        tokio::task::spawn_blocking(move || {
            let url = image.read(&home)?;
            Ok(serde_json::to_vec(&json!({"image":url}))?)
        })
        .await?
    }

    pub async fn begin(&self, input: Input) -> Result<Job, Error> {
        self.transaction(move |s| s.begin(input)).await
    }

    pub async fn finish(
        &self,
        topic: Uuid,
        id: Uuid,
        failure: Option<String>,
    ) -> Result<(), Error> {
        self.transaction(move |s| s.finish(topic, id, failure))
            .await
    }

    pub async fn progress(&self, topic: Uuid, id: Uuid, event: Value) {
        let mut state = self.state.lock().await;
        let Some(run) = state
            .running
            .get_mut(&topic)
            .filter(|run| run.entry.id == id && !run.stop.is_cancelled())
        else {
            return;
        };
        if let Some(kind) = event.get("kind").and_then(Value::as_str) {
            kind.clone_into(&mut run.stage);
        }
        Arc::make_mut(&mut run.entry).event(&event);
        state.notify();
    }

    /// Record the intent before GitHub receives a write. A reply racing a
    /// steering message still belongs to its original entry, but must never
    /// authorize the next write once that run has been replaced or stopped.
    pub async fn receipt(&self, topic: Uuid, id: Uuid, event: Value) -> Result<(), Error> {
        self.transaction(move |state| {
            let active = state.running.get(&topic).is_some_and(|run| {
                run.entry.id == id && run.can_publish && !run.stop.is_cancelled()
            });
            let starting = event.get("tool").and_then(Value::as_str) == Some("issue_submit");
            if starting && !active {
                return Err(Error::Changed);
            }
            let mut next = state.book.clone();
            let turn = next
                .topic(topic)?
                .turns
                .iter_mut()
                .rev()
                .find(|entry| entry.id == id)
                .ok_or(Error::Changed)?;
            Arc::make_mut(turn).event(&event);
            let saved = if starting {
                // Don't mark a refused write as attempted. After a public write
                // keep its result in memory even when a later disk write fails.
                state.commit(next, state.running.len())?;
                Ok(())
            } else {
                state.book = next;
                state.persist()
            };
            if let Some(run) = state
                .running
                .get_mut(&topic)
                .filter(|run| run.entry.id == id)
            {
                Arc::make_mut(&mut run.entry).event(&event);
            }
            saved?;
            if active { Ok(()) } else { Err(Error::Changed) }
        })
        .await
    }

    pub async fn stop(&self, topic: Uuid, id: Uuid) -> Result<(), Error> {
        let mut state = self.state.lock().await;
        let run = state
            .running
            .get_mut(&topic)
            .filter(|run| run.entry.id == id)
            .ok_or(Error::Changed)?;
        run.stage = "stopping".into();
        run.stop.cancel();
        state.notify();
        Ok(())
    }

    /// Short long-poll. A cursor only skips unchanged snapshots. Disconnecting
    /// drops this reader, never the job. No event replay or gap recovery needed.
    pub async fn snapshot(
        &self,
        revision: Option<Uuid>,
        cursor: Option<Uuid>,
    ) -> Result<Vec<u8>, Error> {
        let mut changed = self.changed.clone();
        if let Some(cursor) = cursor {
            let _ = tokio::time::timeout(
                Duration::from_secs(12),
                changed.wait_for(|id| *id != cursor),
            )
            .await;
        }
        #[derive(Serialize)]
        struct Snapshot {
            cursor: Uuid,
            revision: Uuid,
            #[serde(skip_serializing_if = "Option::is_none")]
            topics: Option<Vec<Topic>>,
            running: HashMap<Uuid, Running>,
            unsaved: bool,
        }
        // Keep immutable entries shared across snapshot readers. Serializing
        // several tabs' histories must not block admission, steering or stop.
        let snapshot = {
            let state = self.state.lock().await;
            Snapshot {
                cursor: *state.changed.borrow(),
                revision: state.book.revision,
                topics: (revision != Some(state.book.revision)).then(|| state.book.topics.clone()),
                running: state.running.clone(),
                unsaved: state.unsaved,
            }
        };
        tokio::task::spawn_blocking(move || Ok(serde_json::to_vec(&snapshot)?)).await?
    }
}
