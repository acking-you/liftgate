//! Changesets: drafts of rule changes. Edits only touch the draft; only a commit applies it.

use std::collections::BTreeMap;
use std::sync::Arc;

use liftgate_route_graph::{
    CompiledGraph, ConfigDiff, ErrorClass, GraphDiff, InstanceDirectory, NodeId, Op, OpEffect,
    OpError, RouteGraph, RouteId, RouteSource, RouteTrace, RoutingConfig, SessionRoute,
    TraceGraphRef, TraceResult, TraceStatus, ValidationReport, apply_config_op, apply_graph_op,
    diff_configs, diff_graphs, validate_config, validate_graph_in,
};
use liftgate_route_orchestrator::{Plan, PlanRequest};
use liftgate_routing_store::{Author, CommitRecord, FragmentError, StoreError};
use liftgate_session_registry::{OVERLAY_ROUTE, Overlay, Pending, SessionId, SessionRecord};
use liftgate_types::provider::ProviderId;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::events::{ChangesetChange, NoteKind, RoutingEvent, SessionNote};
use crate::request::apply_pending;
use crate::{
    ACTIVE_WINDOW_MS, CHANGESET_TTL_MS, MAX_CONFIG_CHANGESETS, MAX_SNAPSHOTS, Routing, Snapshot,
    compile_all, lock,
};

const MAX_UNDO: usize = 50;
const MAX_OPS: usize = 500;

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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct DraftState {
    config: Option<ConfigDraft>,
    session: Option<SessionDraft>,
    ops: usize,
}

/// A draft.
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
    #[serde(skip)]
    undo: Vec<DraftState>,
    #[serde(skip)]
    redo: Vec<DraftState>,
}

impl Changeset {
    fn state(&self) -> DraftState {
        DraftState {
            config: self.config.clone(),
            session: self.session.clone(),
            ops: self.ops.len(),
        }
    }

    fn restore(&mut self, state: DraftState) {
        self.config = state.config;
        self.session = state.session;
        self.ops.truncate(state.ops);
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
}

impl Routing {
    pub(crate) fn load_drafts(&self, now_ms: u64) {
        let drafts: Vec<Changeset> = self.store.drafts();
        let mut table = lock(&self.changesets);
        for cs in drafts {
            if cs.scope == Scope::Config
                && cs.config.is_some()
                && now_ms.saturating_sub(cs.updated_ms) <= CHANGESET_TTL_MS
            {
                table.insert(cs.id.clone(), cs);
            }
        }
    }

    fn persist(&self, cs: &Changeset) {
        if cs.scope == Scope::Config {
            // A draft that is not saved still lives until the gateway stops.
            let _ = self.store.save_draft(&cs.id, cs);
        }
    }

    /// The graph a session uses when nothing explicit is asked: its tuned graph, the graph it
    /// was moved to, its harness's or the default.
    pub(crate) fn effective_graph(
        &self,
        session: &SessionRecord,
        snapshot: &Snapshot,
    ) -> Option<(RouteGraph, RouteSource, u64)> {
        if let Some(overlay) = &session.overlay {
            return Some((
                overlay.graph.clone(),
                RouteSource::Overlay,
                overlay.base_revision,
            ));
        }
        self.base_graph(session, snapshot)
    }

    /// The graph a session uses without its tuned graph.
    fn base_graph(
        &self,
        session: &SessionRecord,
        snapshot: &Snapshot,
    ) -> Option<(RouteGraph, RouteSource, u64)> {
        if let Some(graph) = session
            .graph
            .as_ref()
            .and_then(|id| snapshot.config.graphs.get(id))
        {
            return Some((graph.clone(), RouteSource::Session, graph.revision));
        }
        let (graph, bound) = snapshot
            .config
            .graph_for_harness(session.harness.as_deref())?;
        let source = if bound {
            RouteSource::Harness
        } else {
            RouteSource::Default
        };
        Some((graph.clone(), source, graph.revision))
    }

    /// Opens a draft.
    pub fn open_changeset(
        &self,
        scope: Scope,
        author: Author,
        now_ms: u64,
    ) -> Result<ChangesetView, ManageError> {
        let snapshot = self.read_live().current.clone();
        let cs = match &scope {
            Scope::Config => {
                let open = lock(&self.changesets)
                    .values()
                    .filter(|cs| cs.scope == Scope::Config)
                    .count();
                if open >= MAX_CONFIG_CHANGESETS {
                    return Err(ManageError::TooManyChangesets);
                }
                Changeset {
                    id: self.next_id("cs_"),
                    scope: Scope::Config,
                    author,
                    created_ms: now_ms,
                    updated_ms: now_ms,
                    base_revision: snapshot.revision,
                    config: Some(ConfigDraft {
                        base: snapshot.config.as_ref().clone(),
                        draft: snapshot.config.as_ref().clone(),
                    }),
                    session: None,
                    ops: Vec::new(),
                    version: 1,
                    submitted: None,
                    undo: Vec::new(),
                    redo: Vec::new(),
                }
            }
            Scope::Session(id) => {
                if let Some(existing) = lock(&self.changesets).values().find(|cs| cs.scope == scope)
                {
                    return Ok(self.view(existing, Vec::new(), None));
                }
                let session = projected(
                    &self
                        .sessions
                        .get(id)
                        .ok_or_else(|| ManageError::UnknownSession(id.to_string()))?,
                );
                let (graph, source, revision) =
                    self.effective_graph(&session, &snapshot).ok_or_else(|| {
                        ManageError::UnknownRoute(snapshot.config.bindings.default.clone())
                    })?;
                Changeset {
                    id: self.next_id("cs_"),
                    scope: scope.clone(),
                    author,
                    created_ms: now_ms,
                    updated_ms: now_ms,
                    base_revision: snapshot.revision,
                    config: None,
                    session: Some(SessionDraft {
                        session: id.clone(),
                        base_graph: graph.id.to_string(),
                        base_revision: revision,
                        base_source: source,
                        original: graph.clone(),
                        graph,
                        graph_changed: false,
                        reset_overlay: false,
                        use_route: None,
                        pins: None,
                        stages: None,
                    }),
                    ops: Vec::new(),
                    version: 1,
                    submitted: None,
                    undo: Vec::new(),
                    redo: Vec::new(),
                }
            }
        };
        self.persist(&cs);
        let view = self.view(&cs, Vec::new(), None);
        self.emit_changeset(
            &cs.id,
            &cs.scope,
            ChangesetChange::Opened,
            &cs.author,
            now_ms,
        );
        lock(&self.changesets).insert(cs.id.clone(), cs);
        Ok(view)
    }

    /// Opens a config draft that puts revision `revision` of graph `route` back: a rollback,
    /// committed like any other change.
    pub fn open_at_revision(
        &self,
        route: &RouteId,
        revision: u64,
        author: Author,
        now_ms: u64,
        dir: &impl InstanceDirectory,
    ) -> Result<ChangesetView, ManageError> {
        let document =
            self.store
                .revision(route, revision)?
                .ok_or_else(|| ManageError::UnknownRevision {
                    route: route.clone(),
                    revision,
                })?;
        let opened = self.open_changeset(Scope::Config, author, now_ms)?;
        let id = opened.summary.id;
        let replace = Op::Replace {
            route: Some(route.clone()),
            document,
        };
        match self.apply(&id, std::slice::from_ref(&replace), now_ms, dir) {
            Ok(view) => Ok(view),
            Err(err) => {
                let _ = self.discard(&id);
                Err(err)
            }
        }
    }

    /// How graph `route` changed from revision `from` to revision `to` (the one in effect
    /// when `None`).
    pub fn revision_diff(
        &self,
        route: &RouteId,
        from: u64,
        to: Option<u64>,
    ) -> Result<RevisionDiff, ManageError> {
        let load = |revision: u64| -> Result<RouteGraph, ManageError> {
            let live = self.graph(route);
            if let Some(graph) = live.filter(|g| g.revision == revision) {
                return Ok(graph);
            }
            self.store
                .revision(route, revision)?
                .ok_or_else(|| ManageError::UnknownRevision {
                    route: route.clone(),
                    revision,
                })
        };
        let before = load(from)?;
        let after = match to {
            Some(to) => load(to)?,
            None => self
                .graph(route)
                .ok_or_else(|| ManageError::UnknownRoute(route.clone()))?,
        };
        Ok(RevisionDiff {
            route: route.clone(),
            from: before.revision,
            to: after.revision,
            diff: diff_graphs(Some(&before), Some(&after)),
            before,
            after,
        })
    }

    /// Every open draft.
    #[must_use]
    pub fn changesets(&self) -> Vec<ChangesetSummary> {
        let live = self.revision();
        lock(&self.changesets)
            .values()
            .map(|cs| summary(cs, live))
            .collect()
    }

    /// One draft.
    pub fn changeset(&self, id: &str) -> Result<ChangesetView, ManageError> {
        let table = lock(&self.changesets);
        let cs = table
            .get(id)
            .ok_or_else(|| ManageError::UnknownChangeset(id.to_owned()))?;
        Ok(self.view(cs, Vec::new(), None))
    }

    fn view(
        &self,
        cs: &Changeset,
        effects: Vec<OpEffect>,
        report: Option<ValidationReport>,
    ) -> ChangesetView {
        ChangesetView {
            summary: summary(cs, self.revision()),
            config: cs.config.as_ref().map(|c| c.draft.clone()),
            session: cs.session.as_ref().map(|s| SessionDraftView {
                session: s.session.clone(),
                base_graph: s.base_graph.clone(),
                base_revision: s.base_revision,
                graph: s.graph.clone(),
                graph_changed: s.graph_changed,
                reset_overlay: s.reset_overlay,
                use_route: s.use_route.clone(),
                pins: s.pins.clone(),
            }),
            can_undo: !cs.undo.is_empty(),
            can_redo: !cs.redo.is_empty(),
            report: report.unwrap_or_default(),
            effects,
        }
    }

    fn with_changeset<R>(
        &self,
        id: &str,
        f: impl FnOnce(&mut Changeset) -> Result<R, ManageError>,
    ) -> Result<R, ManageError> {
        let mut table = lock(&self.changesets);
        let cs = table
            .get_mut(id)
            .ok_or_else(|| ManageError::UnknownChangeset(id.to_owned()))?;
        f(cs)
    }

    /// Applies a batch of edits to a draft: all of them, or none when one is refused.
    pub fn apply(
        &self,
        id: &str,
        ops: &[Op],
        now_ms: u64,
        dir: &impl InstanceDirectory,
    ) -> Result<ChangesetView, ManageError> {
        self.apply_expecting(id, ops, None, now_ms, dir)
    }

    /// [`Self::apply`], only when the draft is at version `expected` (`If-Match`).
    pub fn apply_expecting(
        &self,
        id: &str,
        ops: &[Op],
        expected: Option<u64>,
        now_ms: u64,
        dir: &impl InstanceDirectory,
    ) -> Result<ChangesetView, ManageError> {
        let snapshot = self.read_live().current.clone();
        // A paste by library name carries the saved fragment from here on, so a replay never
        // depends on the library.
        let ops: Vec<Op> = ops
            .iter()
            .enumerate()
            .map(|(index, op)| {
                self.resolve_library(op)
                    .map_err(|source| ManageError::Op { index, source })
            })
            .collect::<Result<_, _>>()?;
        let ops = ops.as_slice();
        let (view_cs, effects) = self.with_changeset(id, |cs| {
            check_version(cs, expected)?;
            if cs.ops.len().saturating_add(ops.len()) > MAX_OPS {
                return Err(ManageError::TooManyOps);
            }
            let before = cs.state();
            let mut effects = Vec::with_capacity(ops.len());
            for (index, op) in ops.iter().enumerate() {
                let result = match (&mut cs.config, &mut cs.session) {
                    (Some(config), _) => apply_config_op(&mut config.draft, op),
                    (None, Some(draft)) => self.apply_session_op(draft, op, &snapshot, dir),
                    (None, None) => Err(OpError::UnknownOp),
                };
                match result {
                    Ok(effect) => effects.push(effect),
                    Err(source) => {
                        cs.restore(before);
                        return Err(ManageError::Op { index, source });
                    }
                }
            }
            cs.ops.extend(ops.iter().cloned());
            cs.undo.push(before);
            if cs.undo.len() > MAX_UNDO {
                cs.undo.remove(0);
            }
            cs.redo.clear();
            touch(cs, now_ms);
            Ok((cs.clone(), effects))
        })?;
        self.persist(&view_cs);
        self.emit_changeset(
            &view_cs.id,
            &view_cs.scope,
            ChangesetChange::Edited,
            &view_cs.author,
            now_ms,
        );
        let report = self.report(&view_cs, dir);
        Ok(self.view(&view_cs, effects, Some(report)))
    }

    fn resolve_library(&self, op: &Op) -> Result<Op, OpError> {
        match op {
            Op::Paste {
                route,
                fragment,
                library: Some(name),
                at,
                axis,
            } if fragment.nodes.is_empty() => {
                let saved = self
                    .fragment(name)
                    .ok_or_else(|| OpError::UnknownFragment(name.clone()))?;
                Ok(Op::Paste {
                    route: route.clone(),
                    fragment: saved.fragment,
                    library: Some(name.clone()),
                    at: at.clone(),
                    axis: *axis,
                })
            }
            other => Ok(other.clone()),
        }
    }

    fn apply_session_op(
        &self,
        draft: &mut SessionDraft,
        op: &Op,
        snapshot: &Snapshot,
        dir: &impl InstanceDirectory,
    ) -> Result<OpEffect, OpError> {
        match op {
            Op::Rebind { instance } => {
                match instance {
                    Some(instance) => {
                        let compiled = self.compile_draft(&draft.graph, snapshot, dir);
                        let (pins, stages) = compiled
                            .route_to_instance(instance)
                            .ok_or_else(|| OpError::InstanceNotInGraph(instance.clone()))?;
                        draft.pins = Some(pins);
                        draft.stages = Some(stages);
                    }
                    None => {
                        draft.pins = Some(BTreeMap::new());
                        draft.stages = None;
                    }
                }
                Ok(OpEffect::default())
            }
            Op::ResetOverlay => {
                let session = self
                    .sessions
                    .get(&draft.session)
                    .ok_or_else(|| OpError::UnknownNode(NodeId::default()))?;
                let mut bare = session.clone();
                bare.overlay = None;
                if let Some((graph, _, _)) = self.base_graph(&bare, snapshot) {
                    draft.graph = graph;
                }
                draft.graph_changed = false;
                draft.reset_overlay = true;
                Ok(OpEffect::default())
            }
            Op::UseRoute { route } => {
                let graph = match route {
                    Some(route) => snapshot
                        .config
                        .graphs
                        .get(route)
                        .cloned()
                        .ok_or_else(|| OpError::UnknownRoute(route.clone()))?,
                    None => {
                        let session = self
                            .sessions
                            .get(&draft.session)
                            .ok_or_else(|| OpError::UnknownNode(NodeId::default()))?;
                        snapshot
                            .config
                            .graph_for_harness(session.harness.as_deref())
                            .map(|(g, _)| g.clone())
                            .ok_or(OpError::UnknownOp)?
                    }
                };
                draft.graph = graph;
                draft.use_route = Some(route.clone());
                draft.graph_changed = false;
                draft.reset_overlay = true;
                Ok(OpEffect::default())
            }
            Op::RebaseOverlay => {
                let session = self
                    .sessions
                    .get(&draft.session)
                    .ok_or(OpError::NoOverlay)?;
                let overlay = session.overlay.as_ref().ok_or(OpError::NoOverlay)?;
                let base_id = RouteId::try_new(&overlay.base).map_err(|_| OpError::NoOverlay)?;
                let base = snapshot
                    .config
                    .graphs
                    .get(&base_id)
                    .cloned()
                    .ok_or_else(|| OpError::UnknownRoute(base_id.clone()))?;
                let mut graph = base.clone();
                let mut effect = OpEffect::default();
                for (index, op) in overlay.ops.iter().enumerate() {
                    let done = apply_graph_op(&mut graph, op).map_err(|source| {
                        OpError::OverlayReplay {
                            index,
                            source: Box::new(source),
                        }
                    })?;
                    effect.created.extend(done.created);
                    effect.dropped.extend(done.dropped);
                }
                draft.graph = graph;
                draft.base_graph = base_id.to_string();
                draft.base_revision = base.revision;
                draft.graph_changed = true;
                draft.reset_overlay = false;
                Ok(effect)
            }
            op if op.is_config_only() => Err(OpError::ConfigOnly),
            op => {
                let effect = apply_graph_op(&mut draft.graph, op)?;
                draft.graph_changed = true;
                draft.reset_overlay = false;
                Ok(effect)
            }
        }
    }

    fn compile_draft(
        &self,
        graph: &RouteGraph,
        snapshot: &Snapshot,
        dir: &impl InstanceDirectory,
    ) -> CompiledGraph {
        let preferred = (graph.id == snapshot.config.bindings.default)
            .then(|| dir.default_preferred())
            .flatten();
        CompiledGraph::compile_in(graph, &snapshot.config.graphs, &dir.automatic(), preferred)
    }

    fn report(&self, cs: &Changeset, dir: &impl InstanceDirectory) -> ValidationReport {
        match (&cs.config, &cs.session) {
            (Some(config), _) => validate_config(&config.draft, dir),
            (None, Some(draft)) if draft.graph_changed => {
                validate_graph_in(&draft.graph, &self.config().graphs, dir)
            }
            _ => ValidationReport::default(),
        }
    }

    /// Takes back the last batch of edits.
    pub fn undo(
        &self,
        id: &str,
        dir: &impl InstanceDirectory,
    ) -> Result<ChangesetView, ManageError> {
        self.step_back(id, true, None, 0, dir)
    }

    /// Applies again a batch taken back.
    pub fn redo(
        &self,
        id: &str,
        dir: &impl InstanceDirectory,
    ) -> Result<ChangesetView, ManageError> {
        self.step_back(id, false, None, 0, dir)
    }

    /// Undoes (`undo`) or redoes a batch, only when the draft is at version `expected`.
    pub fn step_back(
        &self,
        id: &str,
        undo: bool,
        expected: Option<u64>,
        now_ms: u64,
        dir: &impl InstanceDirectory,
    ) -> Result<ChangesetView, ManageError> {
        let cs = self.with_changeset(id, |cs| {
            check_version(cs, expected)?;
            let now = cs.state();
            if undo {
                let previous = cs.undo.pop().ok_or(ManageError::NothingToUndo)?;
                cs.restore(previous);
                cs.redo.push(now);
            } else {
                let next = cs.redo.pop().ok_or(ManageError::NothingToRedo)?;
                cs.restore(next);
                cs.undo.push(now);
            }
            touch(cs, now_ms.max(cs.updated_ms));
            Ok(cs.clone())
        })?;
        self.persist(&cs);
        self.emit_changeset(
            &cs.id,
            &cs.scope,
            ChangesetChange::Edited,
            &cs.author,
            cs.updated_ms,
        );
        let report = self.report(&cs, dir);
        Ok(self.view(&cs, Vec::new(), Some(report)))
    }

    /// What the draft changes, and what changed under it.
    pub fn diff(&self, id: &str) -> Result<DraftDiff, ManageError> {
        let live = self.read_live().current.clone();
        self.with_changeset(id, |cs| {
            Ok(match (&cs.config, &cs.session) {
                (Some(config), _) => {
                    let ours = diff_configs(&config.base, &config.draft);
                    let conflict = (cs.base_revision != live.revision).then(|| Conflict {
                        base_revision: cs.base_revision,
                        live_revision: live.revision,
                        theirs: diff_configs(&config.base, &live.config),
                        ours: ours.clone(),
                    });
                    DraftDiff {
                        config: Some(ours),
                        graph: None,
                        conflict,
                        pins_changed: false,
                        reset_overlay: false,
                        use_route: None,
                    }
                }
                (None, Some(draft)) => DraftDiff {
                    config: None,
                    graph: diff_graphs(Some(&draft.original), Some(&draft.graph)),
                    conflict: None,
                    pins_changed: draft.pins.is_some(),
                    reset_overlay: draft.reset_overlay,
                    use_route: draft.use_route.clone(),
                },
                (None, None) => return Err(ManageError::UnknownChangeset(id.to_owned())),
            })
        })
    }

    /// The models a draft graph serves and each instance's share of them: graph `route` of a
    /// config draft (its default graph when `None`), or a session draft's graph.
    pub fn draft_catalog(
        &self,
        id: &str,
        route: Option<&RouteId>,
        dir: &impl InstanceDirectory,
    ) -> Result<crate::GraphCatalog, ManageError> {
        let cs = self.with_changeset(id, |cs| Ok(cs.clone()))?;
        let snapshot = self.read_live().current.clone();
        let (graph, draft_snapshot) = match (&cs.config, &cs.session) {
            (Some(config), _) => {
                let route = route.unwrap_or(&config.draft.bindings.default);
                let graph = config
                    .draft
                    .graphs
                    .get(route)
                    .cloned()
                    .ok_or_else(|| ManageError::UnknownRoute(route.clone()))?;
                let draft_snapshot = Snapshot {
                    revision: snapshot.revision,
                    config: Arc::new(config.draft.clone()),
                    compiled: snapshot.compiled.clone(),
                    immediate: false,
                };
                (graph, draft_snapshot)
            }
            (None, Some(draft)) => (draft.graph.clone(), snapshot),
            (None, None) => return Err(ManageError::UnknownChangeset(id.to_owned())),
        };
        let compiled = self.compile_draft(&graph, &draft_snapshot, dir);
        Ok(crate::views::catalog_of(&compiled, dir))
    }

    /// Validates a draft.
    pub fn validate(
        &self,
        id: &str,
        dir: &impl InstanceDirectory,
    ) -> Result<ValidationReport, ManageError> {
        let cs = self.with_changeset(id, |cs| Ok(cs.clone()))?;
        Ok(self.report(&cs, dir))
    }

    /// Routes a made-up request through the draft, without touching anything live.
    pub fn simulate(
        &self,
        id: &str,
        input: &SimulateInput,
        dir: &impl InstanceDirectory,
        now_ms: u64,
    ) -> Result<RouteTrace, ManageError> {
        let cs = self.with_changeset(id, |cs| Ok(cs.clone()))?;
        let snapshot = self.read_live().current.clone();
        let (graph, source) = match (&cs.config, &cs.session) {
            (Some(config), _) => match &input.route {
                Some(route) => (
                    config
                        .draft
                        .graphs
                        .get(route)
                        .cloned()
                        .ok_or_else(|| ManageError::UnknownRoute(route.clone()))?,
                    RouteSource::Path,
                ),
                None => {
                    let (graph, bound) = config
                        .draft
                        .graph_for_harness(input.harness.as_deref())
                        .ok_or_else(|| {
                        ManageError::UnknownRoute(config.draft.bindings.default.clone())
                    })?;
                    (
                        graph.clone(),
                        if bound {
                            RouteSource::Harness
                        } else {
                            RouteSource::Default
                        },
                    )
                }
            },
            (None, Some(draft)) => (
                draft.graph.clone(),
                if draft.graph_changed {
                    RouteSource::Overlay
                } else {
                    draft.base_source
                },
            ),
            (None, None) => return Err(ManageError::UnknownChangeset(id.to_owned())),
        };
        let draft_snapshot = match &cs.config {
            Some(config) => Snapshot {
                revision: snapshot.revision,
                config: Arc::new(config.draft.clone()),
                compiled: snapshot.compiled.clone(),
                immediate: false,
            },
            None => snapshot.clone(),
        };
        let compiled = Arc::new(self.compile_draft(&graph, &draft_snapshot, dir));
        let session_id = input.session.clone().or_else(|| match &cs.scope {
            Scope::Session(id) => Some(id.clone()),
            Scope::Config => None,
        });
        let key = if source == RouteSource::Overlay {
            OVERLAY_ROUTE.to_owned()
        } else {
            graph.id.to_string()
        };
        let place = session_id
            .as_ref()
            .and_then(|id| self.sessions.get(id))
            .and_then(|s| s.routes.get(&key).cloned())
            .unwrap_or_default();
        let place = match (&cs.session, place) {
            (Some(draft), mut place) => {
                if let Some(pins) = &draft.pins {
                    place.pins.clone_from(pins);
                }
                if let Some(stages) = &draft.stages {
                    place
                        .stages
                        .extend(stages.iter().map(|(k, v)| (k.clone(), *v)));
                }
                place
            }
            (None, place) => place,
        };
        let health = self.health.fork(now_ms);
        let trace_id = self.next_id("sim_");
        let mut plan = Plan::new(
            Arc::clone(&compiled),
            PlanRequest {
                model: input.model.as_deref(),
                session: place,
                new_user_turn: input.new_user_turn,
                seed: input.seed.unwrap_or(1),
                now_ms,
                trace_id: Some(trace_id.clone()),
            },
            dir,
        );
        let mut result = TraceResult {
            status: TraceStatus::Rejected,
            instance: None,
            model: None,
            error: None,
            duration_ms: 0,
        };
        let mut pick = plan.first(&health, dir).ok();
        let mut clock = now_ms;
        while let Some(current) = pick.take() {
            match input
                .failures
                .iter()
                .find(|f| f.instance == current.instance)
            {
                Some(failure) => {
                    clock = clock.saturating_add(1);
                    result.error = Some(failure.error);
                    result.status = TraceStatus::Failed;
                    pick = plan.failed(failure.error, None, clock - now_ms, clock, &health, dir);
                }
                None => {
                    plan.succeeded(0, clock - now_ms);
                    result = TraceResult {
                        status: TraceStatus::Ok,
                        instance: Some(current.instance),
                        model: current.model,
                        error: None,
                        duration_ms: clock - now_ms,
                    };
                }
            }
        }
        Ok(RouteTrace {
            id: trace_id,
            started_ms: now_ms,
            session: session_id.map(|s| s.to_string()),
            harness: input.harness.clone(),
            model: input.model.clone(),
            task: None,
            graph: TraceGraphRef {
                id: compiled.id.clone(),
                revision: compiled.revision,
                overlay: source == RouteSource::Overlay,
                source,
            },
            steps: plan.take_steps(),
            result,
        })
    }

    /// Drops a draft.
    pub fn discard(&self, id: &str) -> Result<(), ManageError> {
        let cs = lock(&self.changesets)
            .remove(id)
            .ok_or_else(|| ManageError::UnknownChangeset(id.to_owned()))?;
        let _ = self.store.delete_draft(id);
        self.emit_changeset(
            id,
            &cs.scope,
            ChangesetChange::Discarded,
            &cs.author,
            cs.updated_ms,
        );
        Ok(())
    }

    /// Makes a draft live.
    pub fn commit(
        &self,
        id: &str,
        opts: &CommitOptions,
        author: Author,
        now_ms: u64,
        dir: &impl InstanceDirectory,
    ) -> Result<CommitOutcome, ManageError> {
        let cs = self.with_changeset(id, |cs| {
            check_version(cs, opts.expect_version)?;
            Ok(cs.clone())
        })?;
        if !author.kind.is_person() && self.settings().agent_commits.needs_review() {
            return self.submit(&cs, opts, author, now_ms);
        }
        let outcome = match &cs.scope {
            Scope::Config => self.commit_config(&cs, opts, author.clone(), now_ms, dir)?,
            Scope::Session(_) => self.commit_session(&cs, opts, &author, now_ms, dir)?,
        };
        lock(&self.changesets).remove(id);
        let _ = self.store.delete_draft(id);
        self.emit_changeset(id, &cs.scope, ChangesetChange::Committed, &author, now_ms);
        Ok(outcome)
    }

    /// Puts an agent's commit up for review: the draft stays, marked, until a person commits or
    /// drops it. Editing it again takes the submission back.
    fn submit(
        &self,
        cs: &Changeset,
        opts: &CommitOptions,
        author: Author,
        now_ms: u64,
    ) -> Result<CommitOutcome, ManageError> {
        let apply = if opts.apply == Apply::Unknown {
            Apply::NextUserTurn
        } else {
            opts.apply
        };
        let marked = self.with_changeset(&cs.id, |cs| {
            cs.submitted = Some(Submission {
                at_ms: now_ms,
                author: author.clone(),
                message: opts.message.clone().filter(|m| !m.trim().is_empty()),
                apply,
            });
            cs.version = cs.version.saturating_add(1);
            cs.updated_ms = now_ms;
            Ok(cs.clone())
        })?;
        self.persist(&marked);
        self.emit_changeset(
            &marked.id,
            &marked.scope,
            ChangesetChange::Submitted,
            &author,
            now_ms,
        );
        Ok(CommitOutcome {
            committed: false,
            revision: self.revision(),
            routes: Vec::new(),
            bindings: false,
            apply,
            sessions_switching: 0,
            session: match &marked.scope {
                Scope::Session(id) => Some(id.clone()),
                Scope::Config => None,
            },
            awaiting_review: true,
            changeset: Some(marked.id.clone()),
        })
    }

    fn commit_config(
        &self,
        cs: &Changeset,
        opts: &CommitOptions,
        author: Author,
        now_ms: u64,
        dir: &impl InstanceDirectory,
    ) -> Result<CommitOutcome, ManageError> {
        if let Some(err) = &self.load_error {
            return Err(ManageError::StoreUnavailable(err.clone()));
        }
        let config = cs.config.as_ref().ok_or(ManageError::NotASessionDraft)?;
        // One commit at a time; requests keep routing on the current snapshot while the files
        // are written, and only the swap takes the write lock.
        let _commit = lock(&self.commit_lock);
        let (live_revision, current, history, compiled_for) = {
            let live = self.read_live();
            (
                live.current.revision,
                Arc::clone(&live.current.config),
                live.history.clone(),
                live.compiled_for.clone(),
            )
        };
        let mut draft = config.draft.clone();
        if cs.base_revision != live_revision {
            if !opts.rebase {
                return Err(ManageError::Conflict(Box::new(Conflict {
                    base_revision: cs.base_revision,
                    live_revision,
                    theirs: diff_configs(&config.base, &current),
                    ours: diff_configs(&config.base, &config.draft),
                })));
            }
            let mut replay = current.as_ref().clone();
            for (index, op) in cs.ops.iter().enumerate() {
                apply_config_op(&mut replay, op)
                    .map_err(|source| ManageError::Rebase { index, source })?;
            }
            draft = replay;
        }
        let report = validate_config(&draft, dir);
        if !report.is_ok() {
            return Err(ManageError::Invalid(report));
        }
        let before = current.as_ref();
        for (id, graph) in &mut draft.graphs {
            if diff_graphs(before.graphs.get(id), Some(graph)).is_some() {
                graph.revision = before
                    .graphs
                    .get(id)
                    .map_or(1, |b| b.revision.saturating_add(1));
            }
        }
        let diff = diff_configs(before, &draft);
        let apply = if opts.apply == Apply::Unknown {
            Apply::NextUserTurn
        } else {
            opts.apply
        };
        if diff.is_empty() {
            return Ok(CommitOutcome {
                committed: false,
                revision: live_revision,
                routes: Vec::new(),
                bindings: false,
                apply,
                sessions_switching: 0,
                session: None,
                awaiting_review: false,
                changeset: None,
            });
        }
        let revision = live_revision.saturating_add(1);
        let record = CommitRecord {
            revision,
            at_ms: now_ms,
            author,
            message: opts
                .message
                .clone()
                .or_else(|| cs.submitted.as_ref().and_then(|s| s.message.clone()))
                .filter(|m| !m.trim().is_empty()),
            routes: diff.graphs.iter().map(|g| g.route.clone()).collect(),
            bindings: diff.default.is_some() || !diff.harness.is_empty(),
            proposed_by: cs.submitted.as_ref().map(|s| s.author.clone()),
        };
        self.store.commit(before, &draft, &record, &history)?;
        let mut compiled = compile_all(&draft, &compiled_for.0, compiled_for.1.as_ref());
        let mut live = self.write_live();
        if live.compiled_for != compiled_for {
            // Instances changed while the files were written.
            compiled = compile_all(&draft, &live.compiled_for.0, live.compiled_for.1.as_ref());
        }
        let previous = std::mem::replace(
            &mut live.current,
            Snapshot {
                revision,
                config: Arc::new(draft),
                compiled: Arc::new(compiled),
                immediate: apply == Apply::NextRequest,
            },
        );
        live.older.push_front(previous);
        live.older.truncate(MAX_SNAPSHOTS.saturating_sub(1));
        live.history.push(record.clone());
        let skip = live
            .history
            .len()
            .saturating_sub(liftgate_routing_store::MAX_HISTORY);
        live.history.drain(..skip);
        drop(live);
        let switching = self
            .sessions
            .list(now_ms)
            .iter()
            .filter(|s| now_ms.saturating_sub(s.last_active_ms) <= ACTIVE_WINDOW_MS)
            .count();
        self.emit(&RoutingEvent::Committed {
            changeset: cs.id.clone(),
            record: record.clone(),
        });
        Ok(CommitOutcome {
            committed: true,
            revision,
            routes: record.routes,
            bindings: record.bindings,
            apply,
            sessions_switching: switching,
            session: None,
            awaiting_review: false,
            changeset: None,
        })
    }

    fn commit_session(
        &self,
        cs: &Changeset,
        opts: &CommitOptions,
        author: &Author,
        now_ms: u64,
        dir: &impl InstanceDirectory,
    ) -> Result<CommitOutcome, ManageError> {
        let draft = cs.session.as_ref().ok_or(ManageError::NotASessionDraft)?;
        // Changes committed earlier and still waiting for their turn are part of what this
        // commit builds on.
        let session = projected(
            &self
                .sessions
                .get(&draft.session)
                .ok_or_else(|| ManageError::UnknownSession(draft.session.to_string()))?,
        );
        let snapshot = self.read_live().current.clone();
        if draft.graph_changed {
            let report = validate_graph_in(&draft.graph, &snapshot.config.graphs, dir);
            if !report.is_ok() {
                return Err(ManageError::Invalid(report));
            }
        }
        let apply = if opts.apply == Apply::Unknown {
            Apply::NextUserTurn
        } else {
            opts.apply
        };
        let mut pending = Pending {
            on_user_turn: apply == Apply::NextUserTurn,
            committed_ms: now_ms,
            ..Pending::default()
        };
        if draft.graph_changed {
            let compiled = self.compile_draft(&draft.graph, &snapshot, dir);
            pending.overlay = Some(Some(Overlay {
                graph: draft.graph.clone(),
                compiled: Arc::new(compiled),
                base: draft.base_graph.clone(),
                base_revision: draft.base_revision,
                committed_ms: now_ms,
                ops: overlay_ops(draft, &session, &cs.ops),
            }));
            if !session.routes.contains_key(OVERLAY_ROUTE)
                && let Some(place) = session.routes.get(&draft.base_graph)
            {
                pending
                    .routes
                    .insert(OVERLAY_ROUTE.to_owned(), place.clone());
            }
        } else if draft.reset_overlay {
            pending.overlay = Some(None);
        }
        if let Some(route) = &draft.use_route {
            pending.graph = Some(route.clone());
        }
        if let Some(pins) = &draft.pins {
            let key = if draft.graph_changed || (!draft.reset_overlay && session.overlay.is_some())
            {
                OVERLAY_ROUTE.to_owned()
            } else {
                draft.graph.id.to_string()
            };
            let mut place: SessionRoute = pending
                .routes
                .get(&key)
                .cloned()
                .or_else(|| session.routes.get(&key).cloned())
                .unwrap_or_default();
            place.pins.clone_from(pins);
            if let Some(stages) = &draft.stages {
                place
                    .stages
                    .extend(stages.iter().map(|(k, v)| (k.clone(), *v)));
            }
            pending.routes.insert(key, place);
        }
        self.sessions.update(&draft.session, |s| {
            let pending = match s.pending.take() {
                Some(queued) => compose(queued, pending),
                None => pending,
            };
            // A change waiting for the next user turn keeps later ones waiting with it: they
            // were made on top of it, and none may take effect before its time.
            let now = !pending.on_user_turn;
            s.pending = Some(pending);
            if now {
                apply_pending(s);
            }
        });
        let mut changes = Vec::new();
        if draft.graph_changed {
            changes.push(NoteKind::Tuned);
        } else if draft.reset_overlay && draft.use_route.is_none() {
            changes.push(NoteKind::Reset);
        }
        if draft.use_route.is_some() {
            changes.push(NoteKind::MovedGraph);
        }
        if draft.pins.is_some() {
            changes.push(NoteKind::Rebound);
        }
        self.add_note(
            &draft.session,
            SessionNote {
                at_ms: now_ms,
                turn: session.turns,
                author: author.clone(),
                changes,
                message: opts
                    .message
                    .clone()
                    .or_else(|| cs.submitted.as_ref().and_then(|s| s.message.clone()))
                    .filter(|m| !m.trim().is_empty()),
                apply,
                proposed_by: cs.submitted.as_ref().map(|s| s.author.clone()),
            },
            &cs.id,
        );
        Ok(CommitOutcome {
            committed: true,
            revision: snapshot.revision,
            routes: Vec::new(),
            bindings: false,
            apply,
            sessions_switching: 1,
            session: Some(draft.session.clone()),
            awaiting_review: false,
            changeset: None,
        })
    }

    /// Saves a session draft's graph as a graph of its own, committed at once.
    pub fn save_as(
        &self,
        id: &str,
        save: &SaveAs,
        author: Author,
        now_ms: u64,
        dir: &impl InstanceDirectory,
    ) -> Result<CommitOutcome, ManageError> {
        let cs = self.with_changeset(id, |cs| Ok(cs.clone()))?;
        let draft = cs.session.as_ref().ok_or(ManageError::NotASessionDraft)?;
        let mut ops = vec![Op::CreateRoute {
            id: save.id.clone(),
            name: save.name.clone().or_else(|| Some(draft.graph.name.clone())),
            from: None,
            root: Some(draft.graph.root.clone()),
        }];
        if draft.graph.preferred.is_some()
            || draft.graph.on_unknown_model.is_some()
            || draft.graph.catalog.qualified
        {
            ops.push(Op::SetRoute {
                route: Some(save.id.clone()),
                set: liftgate_route_graph::GraphPatch {
                    name: None,
                    preferred: draft.graph.preferred.clone(),
                    on_unknown_model: draft.graph.on_unknown_model,
                    qualified: Some(draft.graph.catalog.qualified),
                },
                clear: Vec::new(),
            });
        }
        if let Some(harness) = &save.bind_harness {
            ops.push(Op::BindHarness {
                harness: harness.clone(),
                route: Some(save.id.clone()),
            });
        }
        let config = self.open_changeset(Scope::Config, author.clone(), now_ms)?;
        let config_id = config.summary.id;
        let committed = self.apply(&config_id, &ops, now_ms, dir).and_then(|_| {
            self.commit(
                &config_id,
                &CommitOptions {
                    message: save
                        .message
                        .clone()
                        .or_else(|| Some(format!("Saved from session {}", draft.session))),
                    apply: Apply::NextUserTurn,
                    rebase: false,
                    expect_version: None,
                },
                author.clone(),
                now_ms,
                dir,
            )
        });
        let outcome = match committed {
            Ok(outcome) => outcome,
            Err(err) => {
                let _ = self.discard(&config_id);
                return Err(err);
            }
        };
        if outcome.awaiting_review {
            // The new graph waits for a person; the session stays as it is until then.
            return Ok(CommitOutcome {
                session: Some(draft.session.clone()),
                ..outcome
            });
        }
        let turn = self.sessions.get(&draft.session).map_or(0, |s| s.turns);
        let mut changes = vec![NoteKind::SavedAs];
        if save.switch_session {
            changes.push(NoteKind::MovedGraph);
        }
        self.add_note(
            &draft.session,
            SessionNote {
                at_ms: now_ms,
                turn,
                author,
                changes,
                message: save.message.clone(),
                apply: Apply::NextUserTurn,
                proposed_by: None,
            },
            id,
        );
        if save.switch_session {
            self.sessions.update(&draft.session, |s| {
                s.pending = Some(Pending {
                    overlay: Some(None),
                    graph: Some(Some(save.id.clone())),
                    routes: BTreeMap::new(),
                    on_user_turn: true,
                    committed_ms: now_ms,
                });
            });
        }
        let _ = self.discard(id);
        Ok(CommitOutcome {
            session: Some(draft.session.clone()),
            ..outcome
        })
    }
}

/// The session as it will be once the changes committed for it so far take effect.
fn projected(session: &SessionRecord) -> SessionRecord {
    let mut projected = session.clone();
    apply_pending(&mut projected);
    projected
}

/// Changes queued for a session with later ones on top: the later win where both change the
/// same thing, and all wait for the later of the two moments.
fn compose(mut queued: Pending, later: Pending) -> Pending {
    if later.overlay.is_some() {
        queued.overlay = later.overlay;
    }
    if later.graph.is_some() {
        queued.graph = later.graph;
    }
    queued.routes.extend(later.routes);
    queued.on_user_turn |= later.on_user_turn;
    queued.committed_ms = later.committed_ms;
    queued
}

fn check_version(cs: &Changeset, expected: Option<u64>) -> Result<(), ManageError> {
    match expected {
        Some(expected) if expected != cs.version => Err(ManageError::VersionMismatch {
            expected,
            actual: cs.version,
        }),
        _ => Ok(()),
    }
}

/// A change to the draft: a new version, and an agent's submission taken back.
fn touch(cs: &mut Changeset, now_ms: u64) {
    cs.updated_ms = now_ms;
    cs.version = cs.version.saturating_add(1);
    cs.submitted = None;
}

/// Edits kept per tuned graph to make it again; past this the graph itself is kept instead.
const MAX_OVERLAY_OPS: usize = MAX_OPS;

/// The edits that make a session's new tuned graph from the graph it was copied from: the old
/// tuned graph's (when the draft started from it) and the draft's own since its last reset.
fn overlay_ops(draft: &SessionDraft, session: &SessionRecord, ops: &[Op]) -> Vec<Op> {
    let previous = || {
        session
            .overlay
            .as_ref()
            .map(|o| o.ops.clone())
            .unwrap_or_default()
    };
    let mut acc: Vec<Op> = if draft.base_source == RouteSource::Overlay {
        previous()
    } else {
        Vec::new()
    };
    for op in ops {
        match op {
            Op::ResetOverlay | Op::UseRoute { .. } => acc.clear(),
            Op::RebaseOverlay => acc = previous(),
            op if op.is_session_only() || op.is_config_only() => {}
            other => acc.push(other.clone()),
        }
    }
    if acc.len() > MAX_OVERLAY_OPS {
        return vec![Op::Replace {
            route: None,
            document: draft.graph.clone(),
        }];
    }
    acc
}

fn summary(cs: &Changeset, live_revision: u64) -> ChangesetSummary {
    ChangesetSummary {
        id: cs.id.clone(),
        scope: cs.scope.clone(),
        author: cs.author.clone(),
        created_ms: cs.created_ms,
        updated_ms: cs.updated_ms,
        ops: cs.ops.len(),
        base_revision: cs.base_revision,
        stale: cs.scope == Scope::Config && cs.base_revision != live_revision,
        version: cs.version,
        submitted: cs.submitted.clone(),
    }
}
