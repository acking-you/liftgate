//! The drafts, their undo history, and what the API exchanges about them.

use std::collections::BTreeMap;

use liftgate_route_graph::{
    ConfigDiff, ErrorClass, GraphDiff, NodeId, Op, OpEffect, OpError, RouteGraph, RouteId,
    RouteSource, RoutingConfig, ValidationReport,
};
use liftgate_routing_store::{Author, FragmentError, StoreError};
use liftgate_session_registry::SessionId;
use liftgate_types::provider::ProviderId;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::MAX_CONFIG_CHANGESETS;

/// Batches of edits a draft can take back.
const MAX_UNDO: usize = 50;
/// Edits one changeset holds.
pub(super) const MAX_OPS: usize = 500;

/// What a changeset edits.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// The routing configuration: graphs, the default graph, harness bindings.
    Config,
    /// One session's own routing: its tuned graph, the graph it uses, its pins.
    Session(SessionId),
}

/// When existing sessions start using a commit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Apply {
    /// At their next user turn: an agent's tool loop never changes instance half way.
    #[default]
    NextUserTurn,
    /// At their next request.
    NextRequest,
    #[serde(other)]
    Unknown,
}

impl Apply {
    /// This moment, with a value a newer version wrote taken as the default (`next_user_turn`).
    pub(super) const fn resolved(self) -> Self {
        match self {
            Self::NextUserTurn | Self::Unknown => Self::NextUserTurn,
            Self::NextRequest => Self::NextRequest,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ConfigDraft {
    pub(crate) base: RoutingConfig,
    pub(crate) draft: RoutingConfig,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct SessionDraft {
    pub(crate) session: SessionId,
    /// The graph the session used when the draft was opened, and its revision.
    pub(crate) base_graph: String,
    pub(crate) base_revision: u64,
    pub(crate) base_source: RouteSource,
    /// The graph being tuned, and what it was.
    pub(crate) graph: RouteGraph,
    pub(crate) original: RouteGraph,
    pub(crate) graph_changed: bool,
    pub(crate) reset_overlay: bool,
    pub(crate) use_route: Option<Option<RouteId>>,
    pub(crate) pins: Option<BTreeMap<NodeId, NodeId>>,
    pub(crate) stages: Option<BTreeMap<NodeId, u8>>,
}

/// A draft as it was before a batch of edits, or before one was taken back; memory only.
#[derive(Debug)]
struct DraftState {
    config: Option<ConfigDraft>,
    session: Option<SessionDraft>,
    /// How many edits its log held.
    ops: usize,
    /// The edits taking a batch back removed from the log: applying the batch again puts them
    /// back, so a rebase replays them.
    tail: Vec<Op>,
}

/// A draft. This is what `routing/changesets/<id>.json` holds; its undo history stays in
/// memory, in the [`Entry`] that keeps it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Changeset {
    pub(crate) id: String,
    pub(crate) scope: Scope,
    pub(crate) author: Author,
    pub(crate) created_ms: u64,
    pub(crate) updated_ms: u64,
    pub(crate) base_revision: u64,
    pub(crate) config: Option<ConfigDraft>,
    pub(crate) session: Option<SessionDraft>,
    /// Every edit applied, to replay on a newer configuration.
    pub(crate) ops: Vec<Op>,
    /// Bumped by every change to the draft: what `If-Match` compares.
    #[serde(default)]
    pub(crate) version: u64,
    /// An agent committed it and it waits for a person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) submitted: Option<Submission>,
}

impl Changeset {
    fn state(&self) -> DraftState {
        DraftState {
            config: self.config.clone(),
            session: self.session.clone(),
            ops: self.ops.len(),
            tail: Vec::new(),
        }
    }

    /// Puts the draft back as `state` has it; returns the edits that leaves out of its log.
    fn restore(&mut self, state: DraftState) -> Vec<Op> {
        self.config = state.config;
        self.session = state.session;
        let cut = self.ops.split_off(state.ops.min(self.ops.len()));
        self.ops.extend(state.tail);
        cut
    }

    /// Refuses a draft that is not at version `expected` (`If-Match`), when one is expected.
    pub(super) fn check_version(&self, expected: Option<u64>) -> Result<(), ManageError> {
        match expected {
            Some(expected) if expected != self.version => Err(ManageError::VersionMismatch {
                expected,
                actual: self.version,
            }),
            _ => Ok(()),
        }
    }

    /// A change to the draft: a new version, and an agent's submission taken back.
    pub(super) fn touch(&mut self, now_ms: u64) {
        self.updated_ms = now_ms;
        self.version = self.version.saturating_add(1);
        self.submitted = None;
    }

    pub(super) fn summary(&self, live_revision: u64) -> ChangesetSummary {
        ChangesetSummary {
            id: self.id.clone(),
            scope: self.scope.clone(),
            author: self.author.clone(),
            created_ms: self.created_ms,
            updated_ms: self.updated_ms,
            ops: self.ops.len(),
            base_revision: self.base_revision,
            stale: self.scope == Scope::Config && self.base_revision != live_revision,
            version: self.version,
            submitted: self.submitted.clone(),
        }
    }

    /// The message of a commit of this draft (the committer's, else the one it was submitted
    /// with) and the agent who submitted it, when a person commits an agent's submission.
    pub(super) fn credit(&self, opts: &CommitOptions) -> (Option<String>, Option<Author>) {
        let message = opts
            .message
            .clone()
            .or_else(|| self.submitted.as_ref().and_then(|s| s.message.clone()))
            .filter(|m| !m.trim().is_empty());
        let proposed_by = self.submitted.as_ref().map(|s| s.author.clone());
        (message, proposed_by)
    }
}

/// An open draft and its undo history. The history stays out of [`Changeset`], so copying the
/// draft never copies it, and it is never written anywhere.
#[derive(Debug)]
pub(crate) struct Entry {
    pub(crate) cs: Changeset,
    /// Its commit is running: edits are refused until it ends, so none is acknowledged and then
    /// lost with the draft.
    pub(crate) committing: bool,
    /// Before each batch of edits, oldest first.
    undo: Vec<DraftState>,
    /// Before each batch taken back, the latest last.
    redo: Vec<DraftState>,
}

/// Whether a draft has a batch of edits to take back, and one to apply again.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Steps {
    pub(super) undo: bool,
    pub(super) redo: bool,
}

impl Entry {
    pub(crate) const fn new(cs: Changeset) -> Self {
        Self {
            cs,
            committing: false,
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }

    pub(super) fn steps(&self) -> Steps {
        Steps {
            undo: !self.undo.is_empty(),
            redo: !self.redo.is_empty(),
        }
    }

    /// Applies `edit` to the draft as one batch: when it fails the draft is put back as it was;
    /// when it succeeds the batch can be taken back, and nothing taken back before can be
    /// applied again.
    pub(super) fn batch<R>(
        &mut self,
        edit: impl FnOnce(&mut Changeset) -> Result<R, ManageError>,
    ) -> Result<R, ManageError> {
        let before = self.cs.state();
        match edit(&mut self.cs) {
            Ok(out) => {
                self.undo.push(before);
                if self.undo.len() > MAX_UNDO {
                    self.undo.remove(0);
                }
                self.redo.clear();
                Ok(out)
            }
            Err(err) => {
                self.cs.restore(before);
                Err(err)
            }
        }
    }

    /// Takes back the last batch of edits.
    pub(super) fn undo(&mut self) -> Result<(), ManageError> {
        let previous = self.undo.pop().ok_or(ManageError::NothingToUndo)?;
        let mut now = self.cs.state();
        now.tail = self.cs.restore(previous);
        now.ops = self.cs.ops.len();
        self.redo.push(now);
        Ok(())
    }

    /// Applies again the last batch taken back.
    pub(super) fn redo(&mut self) -> Result<(), ManageError> {
        let next = self.redo.pop().ok_or(ManageError::NothingToRedo)?;
        let now = self.cs.state();
        self.cs.restore(next);
        self.undo.push(now);
        Ok(())
    }
}

/// A draft in a list.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChangesetSummary {
    pub id: String,
    pub scope: Scope,
    pub author: Author,
    pub created_ms: u64,
    pub updated_ms: u64,
    pub ops: usize,
    pub base_revision: u64,
    /// The configuration changed since the draft was opened.
    pub stale: bool,
    /// Bumped by every change to the draft.
    pub version: u64,
    /// An agent committed it and it waits for a person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submitted: Option<Submission>,
}

/// An agent's commit waiting for a person (the routing settings ask for review).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Submission {
    pub at_ms: u64,
    pub author: Author,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    pub apply: Apply,
}

/// How a graph changed between two of its revisions.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RevisionDiff {
    pub route: RouteId,
    pub from: u64,
    pub to: u64,
    /// `None` when the two are the same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<GraphDiff>,
    pub before: RouteGraph,
    pub after: RouteGraph,
}

/// A session draft as the API shows it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionDraftView {
    pub session: SessionId,
    pub base_graph: String,
    pub base_revision: u64,
    pub graph: RouteGraph,
    pub graph_changed: bool,
    pub reset_overlay: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub use_route: Option<Option<RouteId>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pins: Option<BTreeMap<NodeId, NodeId>>,
}

/// A draft with its content and what validation says about it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChangesetView {
    #[serde(flatten)]
    pub summary: ChangesetSummary,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<RoutingConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionDraftView>,
    pub can_undo: bool,
    pub can_redo: bool,
    pub report: ValidationReport,
    /// What the last batch of edits did besides the obvious.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<OpEffect>,
}

/// How a draft differs from what it was opened on, and from what is live now.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DraftDiff {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<ConfigDiff>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph: Option<GraphDiff>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict: Option<Conflict>,
    #[serde(default)]
    pub pins_changed: bool,
    #[serde(default)]
    pub reset_overlay: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub use_route: Option<Option<RouteId>>,
}

/// The configuration moved on under a draft.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Conflict {
    pub base_revision: u64,
    pub live_revision: u64,
    /// What others committed since.
    pub theirs: ConfigDiff,
    /// What the draft changes.
    pub ours: ConfigDiff,
}

/// How to commit.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CommitOptions {
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub apply: Apply,
    /// When the configuration moved on, replay the draft's edits on top of it.
    #[serde(default)]
    pub rebase: bool,
    /// Commit only the draft at this version (`If-Match`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect_version: Option<u64>,
}

/// What a commit did.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CommitOutcome {
    /// `false` when the draft changed nothing.
    pub committed: bool,
    pub revision: u64,
    #[serde(default)]
    pub routes: Vec<RouteId>,
    #[serde(default)]
    pub bindings: bool,
    pub apply: Apply,
    /// Sessions active in the last minute that move to it at their next user turn (or request).
    pub sessions_switching: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    /// The commit waits for a person: the routing settings ask agents' commits to be reviewed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub awaiting_review: bool,
    /// The changeset that waits for review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changeset: Option<String>,
}

/// Saving a session's tuned graph as a graph of its own.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SaveAs {
    pub id: RouteId,
    #[serde(default)]
    pub name: Option<String>,
    /// The session runs on the new graph from its next user turn (its tuned graph goes).
    #[serde(default)]
    pub switch_session: bool,
    /// Also bind this harness to it.
    #[serde(default)]
    pub bind_harness: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
}

/// A request to try a draft on.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SimulateInput {
    #[serde(default)]
    pub harness: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    /// Route as this session would (its place in the graph).
    #[serde(default)]
    pub session: Option<SessionId>,
    /// Route this graph instead of the harness's.
    #[serde(default)]
    pub route: Option<RouteId>,
    /// Instances that fail, and how.
    #[serde(default)]
    pub failures: Vec<SimulateFailure>,
    #[serde(default)]
    pub seed: Option<u64>,
    #[serde(default = "yes")]
    pub new_user_turn: bool,
}

const fn yes() -> bool {
    true
}

/// An instance that fails in a simulation.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SimulateFailure {
    pub instance: ProviderId,
    pub error: ErrorClass,
}

/// Why a changeset operation was refused.
#[derive(Debug, Error)]
pub enum ManageError {
    #[error("unknown changeset `{0}`")]
    UnknownChangeset(String),
    #[error("unknown session `{0}`")]
    UnknownSession(String),
    #[error("unknown route `{0}`")]
    UnknownRoute(RouteId),
    #[error("too many open changesets (at most {MAX_CONFIG_CHANGESETS})")]
    TooManyChangesets,
    #[error("too many edits in one changeset (at most {MAX_OPS})")]
    TooManyOps,
    #[error("edit {index} was refused: {source}")]
    Op {
        index: usize,
        #[source]
        source: OpError,
    },
    #[error("the draft is not valid")]
    Invalid(ValidationReport),
    #[error("the routing configuration changed since the draft was opened")]
    Conflict(Box<Conflict>),
    #[error("replaying the draft on the current configuration failed at edit {index}: {source}")]
    Rebase {
        index: usize,
        #[source]
        source: OpError,
    },
    #[error(
        "the routing configuration on disk could not be read ({0}); fix or move it before committing"
    )]
    StoreUnavailable(String),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("nothing to undo")]
    NothingToUndo,
    #[error("nothing to redo")]
    NothingToRedo,
    #[error("this needs a session changeset")]
    NotASessionDraft,
    #[error("the draft changed (version {actual}, not {expected}); reload it")]
    VersionMismatch { expected: u64, actual: u64 },
    #[error("route `{route}` keeps no revision {revision}")]
    UnknownRevision { route: RouteId, revision: u64 },
    #[error("unknown node `{0}`")]
    UnknownNode(NodeId),
    #[error("no fragment is saved as `{0}`")]
    UnknownFragment(String),
    #[error(transparent)]
    Fragment(#[from] FragmentError),
    #[error("only a person (the dashboard or the CLI) can change this")]
    PersonOnly,
    #[error("the changeset is being committed")]
    Committing,
}
