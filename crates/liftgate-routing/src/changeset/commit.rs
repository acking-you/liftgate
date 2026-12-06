//! Making a draft live: commits, agents' commits put up for review, and a session's tuned graph
//! saved as a graph of its own.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use liftgate_route_graph::{
    GraphChange, GraphPatch, InstanceDirectory, Op, RouteSource, SessionRoute, apply_config_op,
    diff_configs, validate_config, validate_graph_in,
};
use liftgate_routing_store::{Author, CommitRecord, append_commit};
use liftgate_session_registry::{OVERLAY_ROUTE, Overlay, Pending, SessionRecord};

use super::types::{Changeset, MAX_OPS, SessionDraft};
use super::{
    Apply, CommitOptions, CommitOutcome, Conflict, ManageError, SaveAs, Scope, Submission,
    projected,
};
use crate::events::{ChangesetChange, NoteKind, RoutingEvent, SessionNote};
use crate::request::apply_pending;
use crate::{
    ACTIVE_WINDOW_MS, MAX_KEPT_SNAPSHOTS, MAX_SNAPSHOTS, Routing, Snapshot, compile_all, lock,
};

impl Routing {
    /// Makes a draft live.
    pub fn commit(
        &self,
        id: &str,
        opts: &CommitOptions,
        author: Author,
        now_ms: u64,
        dir: &impl InstanceDirectory,
    ) -> Result<CommitOutcome, ManageError> {
        let review = !author.kind.is_person() && self.settings().agent_commits.needs_review();
        let cs = self.with_changeset(id, |entry| {
            entry.cs.check_version(opts.expect_version)?;
            // Claimed until the commit ends: an edit meanwhile would be acknowledged and then
            // removed with the draft without going live.
            entry.committing = !review;
            Ok(entry.cs.clone())
        })?;
        if review {
            return self.submit(&cs, opts, author, now_ms);
        }
        let _claim = Claim { routing: self, id };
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
        let apply = opts.apply.resolved();
        let marked = self.with_changeset(&cs.id, |entry| {
            entry.cs.submitted = Some(Submission {
                at_ms: now_ms,
                author: author.clone(),
                message: opts.message.clone().filter(|m| !m.trim().is_empty()),
                apply,
            });
            entry.cs.version = entry.cs.version.saturating_add(1);
            entry.cs.updated_ms = now_ms;
            Ok(entry.cs.clone())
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
        let (live_revision, current, compiled_for) = {
            let live = self.read_live();
            (
                live.current.revision,
                Arc::clone(&live.current.config),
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
        // The one diff of this commit: it picks the graphs that get a new revision (revisions
        // are not part of it), fills the log entry and tells the store what to write.
        let diff = diff_configs(before, &draft);
        let apply = opts.apply.resolved();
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
        for change in diff
            .graphs
            .iter()
            .filter(|g| g.change != GraphChange::Removed)
        {
            if let Some(graph) = draft.graphs.get_mut(&change.route) {
                graph.revision = before
                    .graphs
                    .get(&change.route)
                    .map_or(1, |b| b.revision.saturating_add(1));
            }
        }
        let revision = live_revision.saturating_add(1);
        let (message, proposed_by) = cs.credit(opts);
        let record = CommitRecord {
            revision,
            at_ms: now_ms,
            author,
            message,
            routes: diff.graphs.iter().map(|g| g.route.clone()).collect(),
            bindings: diff.default.is_some() || !diff.harness.is_empty(),
            proposed_by,
        };
        // The log as it stands after this commit, built once: written, then kept.
        let history = append_commit(&self.read_live().history, record.clone());
        self.store
            .commit(before, &draft, &diff, revision, &history)?;
        let mut compiled = compile_all(&draft, &compiled_for.0, compiled_for.1.as_ref());
        // The configurations sessions route by until their next user turn, read before the
        // routing lock is taken.
        let mut in_use = BTreeSet::new();
        self.sessions.for_each(now_ms, |s| {
            in_use.insert(s.config_revision);
        });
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
        keep_snapshots(&mut live.older, &in_use);
        live.history = history;
        drop(live);
        let switching = self.sessions.count(now_ms, |s| {
            now_ms.saturating_sub(s.last_active_ms) <= ACTIVE_WINDOW_MS
        });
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
        let apply = opts.apply.resolved();
        let mut pending = Pending {
            on_user_turn: apply == Apply::NextUserTurn,
            committed_ms: now_ms,
            ..Pending::default()
        };
        if draft.graph_changed {
            let compiled = self.compile_draft(&draft.graph, &snapshot, dir);
            pending.overlay = Some(Some(Arc::new(Overlay {
                graph: draft.graph.clone(),
                compiled: Arc::new(compiled),
                base: draft.base_graph.clone(),
                base_revision: draft.base_revision,
                committed_ms: now_ms,
                ops: overlay_ops(draft, &session, &cs.ops),
            })));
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
        let (message, proposed_by) = cs.credit(opts);
        self.add_note(
            &draft.session,
            SessionNote {
                at_ms: now_ms,
                turn: session.turns,
                author: author.clone(),
                changes,
                message,
                apply,
                proposed_by,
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
        let draft = self.read_changeset(id, |entry| {
            entry
                .cs
                .session
                .clone()
                .ok_or(ManageError::NotASessionDraft)
        })?;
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
                set: GraphPatch {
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
        let turn = self.sessions.read(&draft.session, |s| s.turns).unwrap_or(0);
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

/// A draft's commit running: when it ends without removing the draft (an error, or a panic), the
/// draft takes edits again.
struct Claim<'a> {
    routing: &'a Routing,
    id: &'a str,
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        if let Some(entry) = lock(&self.routing.changesets).get_mut(self.id) {
            entry.committing = false;
        }
    }
}

/// Trims the earlier configurations, newest first: the newest [`MAX_SNAPSHOTS`] stay, as do the
/// newest one committed to apply at the next request and the ones sessions still route by until
/// their next user turn, [`MAX_KEPT_SNAPSHOTS`] at most.
fn keep_snapshots(older: &mut VecDeque<Snapshot>, in_use: &BTreeSet<u64>) {
    let mut immediate_seen = false;
    *older = std::mem::take(older)
        .into_iter()
        .enumerate()
        .filter(|(position, snapshot)| {
            let newest_immediate = snapshot.immediate && !immediate_seen;
            immediate_seen |= snapshot.immediate;
            *position < MAX_SNAPSHOTS.saturating_sub(1)
                || newest_immediate
                || in_use.contains(&snapshot.revision)
        })
        .map(|(_, snapshot)| snapshot)
        .take(MAX_KEPT_SNAPSHOTS.saturating_sub(1))
        .collect();
}
