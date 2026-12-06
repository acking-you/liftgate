//! Opening, listing, editing and dropping drafts.

use std::collections::BTreeMap;

use liftgate_route_graph::{
    InstanceDirectory, NodeId, Op, OpEffect, OpError, RouteId, ValidationReport, apply_config_op,
    apply_graph_op,
};
use liftgate_routing_store::Author;

use super::types::{Changeset, ConfigDraft, MAX_OPS, SessionDraft, Steps};
use super::{
    ChangesetSummary, ChangesetView, Entry, ManageError, Scope, SessionDraftView, projected,
};
use crate::events::ChangesetChange;
use crate::request::{Resolved, effective_graph, resolve};
use crate::{MAX_CONFIG_CHANGESETS, Routing, Snapshot, lock};

impl Routing {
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
                    .filter(|entry| entry.cs.scope == Scope::Config)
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
                }
            }
            Scope::Session(id) => {
                if let Some(existing) = lock(&self.changesets)
                    .values()
                    .find(|entry| entry.cs.scope == scope)
                {
                    return Ok(self.view(&existing.cs, existing.steps(), Vec::new(), None));
                }
                let session = projected(
                    &self
                        .sessions
                        .get(id)
                        .ok_or_else(|| ManageError::UnknownSession(id.to_string()))?,
                );
                let (graph, source, revision) =
                    effective_graph(&session, &snapshot).ok_or_else(|| {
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
                        graph: graph.clone(),
                        graph_changed: false,
                        reset_overlay: false,
                        use_route: None,
                        pins: None,
                        stages: None,
                    }),
                    ops: Vec::new(),
                    version: 1,
                    submitted: None,
                }
            }
        };
        self.persist(&cs);
        let view = self.view(&cs, Steps::default(), Vec::new(), None);
        self.emit_changeset(
            &cs.id,
            &cs.scope,
            ChangesetChange::Opened,
            &cs.author,
            now_ms,
        );
        lock(&self.changesets).insert(cs.id.clone(), Entry::new(cs));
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

    /// Every open draft.
    #[must_use]
    pub fn changesets(&self) -> Vec<ChangesetSummary> {
        let live = self.revision();
        lock(&self.changesets)
            .values()
            .map(|entry| entry.cs.summary(live))
            .collect()
    }

    /// One draft.
    pub fn changeset(&self, id: &str) -> Result<ChangesetView, ManageError> {
        self.read_changeset(id, |entry| {
            Ok(self.view(&entry.cs, entry.steps(), Vec::new(), None))
        })
    }

    fn view(
        &self,
        cs: &Changeset,
        steps: Steps,
        effects: Vec<OpEffect>,
        report: Option<ValidationReport>,
    ) -> ChangesetView {
        ChangesetView {
            summary: cs.summary(self.revision()),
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
            can_undo: steps.undo,
            can_redo: steps.redo,
            report: report.unwrap_or_default(),
            effects,
        }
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
        let (cs, steps, effects) = self.with_changeset(id, |entry| {
            entry.cs.check_version(expected)?;
            if entry.cs.ops.len().saturating_add(ops.len()) > MAX_OPS {
                return Err(ManageError::TooManyOps);
            }
            let effects = entry.batch(|cs| {
                let mut effects = Vec::with_capacity(ops.len());
                for (index, op) in ops.iter().enumerate() {
                    let result = match (&mut cs.config, &mut cs.session) {
                        (Some(config), _) => apply_config_op(&mut config.draft, op),
                        (None, Some(draft)) => self.apply_session_op(draft, op, &snapshot, dir),
                        (None, None) => Err(OpError::UnknownOp),
                    };
                    effects.push(result.map_err(|source| ManageError::Op { index, source })?);
                }
                cs.ops.extend(ops.iter().cloned());
                Ok(effects)
            })?;
            entry.cs.touch(now_ms);
            Ok((entry.cs.clone(), entry.steps(), effects))
        })?;
        self.persist(&cs);
        self.emit_changeset(
            &cs.id,
            &cs.scope,
            ChangesetChange::Edited,
            &cs.author,
            now_ms,
        );
        let report = self.report(&cs, dir);
        Ok(self.view(&cs, steps, effects, Some(report)))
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
                // The graph the session uses without its tuned graph.
                let (moved_to, harness) = self
                    .sessions
                    .read(&draft.session, |s| (s.graph.clone(), s.harness.clone()))
                    .ok_or_else(|| OpError::UnknownNode(NodeId::default()))?;
                if let Some(Resolved::Graph(graph, _)) = resolve(
                    &snapshot.config,
                    None,
                    moved_to.as_ref(),
                    harness.as_deref(),
                ) {
                    draft.graph = graph.clone();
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
                        let harness = self
                            .sessions
                            .read(&draft.session, |s| s.harness.clone())
                            .ok_or_else(|| OpError::UnknownNode(NodeId::default()))?;
                        snapshot
                            .config
                            .graph_for_harness(harness.as_deref())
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
                let overlay = self
                    .sessions
                    .read(&draft.session, |s| s.overlay.clone())
                    .flatten()
                    .ok_or(OpError::NoOverlay)?;
                let base_id = RouteId::try_new(&overlay.base).map_err(|_| OpError::NoOverlay)?;
                let base = snapshot
                    .config
                    .graphs
                    .get(&base_id)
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

    /// Undoes (`undo`) or redoes a batch, only when the draft is at version `expected`.
    pub fn step_back(
        &self,
        id: &str,
        undo: bool,
        expected: Option<u64>,
        now_ms: u64,
        dir: &impl InstanceDirectory,
    ) -> Result<ChangesetView, ManageError> {
        let (cs, steps) = self.with_changeset(id, |entry| {
            entry.cs.check_version(expected)?;
            if undo {
                entry.undo()?;
            } else {
                entry.redo()?;
            }
            let at = now_ms.max(entry.cs.updated_ms);
            entry.cs.touch(at);
            Ok((entry.cs.clone(), entry.steps()))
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
        Ok(self.view(&cs, steps, Vec::new(), Some(report)))
    }

    /// Drops a draft.
    pub fn discard(&self, id: &str) -> Result<(), ManageError> {
        let entry = {
            let mut table = lock(&self.changesets);
            // A draft whose commit runs goes live anyway: dropping it now would only hide that.
            if table.get(id).is_some_and(|entry| entry.committing) {
                return Err(ManageError::Committing);
            }
            table.remove(id)
        }
        .ok_or_else(|| ManageError::UnknownChangeset(id.to_owned()))?;
        let _ = self.store.delete_draft(id);
        self.emit_changeset(
            id,
            &entry.cs.scope,
            ChangesetChange::Discarded,
            &entry.cs.author,
            entry.cs.updated_ms,
        );
        Ok(())
    }
}
