//! What a draft would do: how it differs from what is live, the models it serves, what
//! validation says, and how it would route a made-up request.

use std::sync::Arc;

use liftgate_route_graph::{
    InstanceDirectory, RouteGraph, RouteId, RouteSource, RouteTrace, TraceGraphRef, TraceResult,
    TraceStatus, ValidationReport, diff_configs, diff_graphs,
};
use liftgate_route_orchestrator::{Failure, Plan, PlanRequest};
use liftgate_session_registry::OVERLAY_ROUTE;

use super::{Conflict, DraftDiff, ManageError, RevisionDiff, Scope, SimulateInput};
use crate::{Routing, Snapshot};

impl Routing {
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

    /// What the draft changes, and what changed under it.
    pub fn diff(&self, id: &str) -> Result<DraftDiff, ManageError> {
        let live = self.read_live().current.clone();
        self.read_changeset(id, |entry| {
            let cs = &entry.cs;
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
        // The graph, and for a config draft the configuration its references resolve in.
        let (graph, draft_config) =
            self.read_changeset(id, |entry| match (&entry.cs.config, &entry.cs.session) {
                (Some(config), _) => {
                    let route = route.unwrap_or(&config.draft.bindings.default);
                    let graph = config
                        .draft
                        .graphs
                        .get(route)
                        .cloned()
                        .ok_or_else(|| ManageError::UnknownRoute(route.clone()))?;
                    Ok((graph, Some(config.draft.clone())))
                }
                (None, Some(draft)) => Ok((draft.graph.clone(), None)),
                (None, None) => Err(ManageError::UnknownChangeset(id.to_owned())),
            })?;
        let snapshot = self.read_live().current.clone();
        let draft_snapshot = match draft_config {
            Some(config) => Snapshot {
                revision: snapshot.revision,
                config: Arc::new(config),
                compiled: snapshot.compiled.clone(),
                immediate: false,
            },
            None => snapshot,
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
        self.read_changeset(id, |entry| Ok(self.report(&entry.cs, dir)))
    }

    /// Routes a made-up request through the draft, without touching anything live.
    pub fn simulate(
        &self,
        id: &str,
        input: &SimulateInput,
        dir: &impl InstanceDirectory,
        now_ms: u64,
    ) -> Result<RouteTrace, ManageError> {
        let cs = self.read_changeset(id, |entry| Ok(entry.cs.clone()))?;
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
                    let (graph, source) = config
                        .draft
                        .graph_for_harness(input.harness.as_deref())
                        .ok_or_else(|| {
                            ManageError::UnknownRoute(config.draft.bindings.default.clone())
                        })?;
                    (graph.clone(), source)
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
            .and_then(|id| self.sessions.read(id, |s| s.routes.get(&key).cloned()))
            .flatten()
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
                    pick = plan.failed(
                        Failure::new(failure.error),
                        clock - now_ms,
                        clock,
                        &health,
                        dir,
                    );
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
}
