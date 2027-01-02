//! Routing one request.

use std::sync::Arc;

use liftgate_route_graph::{
    CompiledGraph, ErrorClass, InstanceDirectory, RouteGraph, RouteId, RouteSource, RouteTrace,
    RoutingConfig, SessionRoute, TraceGraphRef, TraceResult, TraceStatus, TraceStep,
};
use liftgate_route_orchestrator::{Failure, NoRoute, Pick, Plan, PlanRequest};
use liftgate_session_registry::{LastRoute, OVERLAY_ROUTE, Overlay, SessionId, SessionRecord};
use liftgate_types::provider::{OptimizationPolicy, ProviderId};
use thiserror::Error;

use crate::{Routing, Snapshot};

/// What a request named explicitly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// `/p/<instance>`: that instance only.
    Instance(ProviderId),
    /// `/p/route:<id>`.
    Route(RouteId),
}

/// What routing needs to know about a request.
#[derive(Clone, Debug, Default)]
pub struct RouteRequest {
    /// An explicit target and where it came from (`path` or `header`).
    pub target: Option<(Target, RouteSource)>,
    /// The caller's session keys.
    pub keys: Vec<String>,
    /// The harness, from the launch scope or the request itself.
    pub harness: Option<String>,
    /// The launch the request came through.
    pub launch: Option<String>,
    pub model: Option<String>,
    /// The request starts a user turn (its last input is a user message, not a tool result).
    pub new_user_turn: bool,
    /// A title or memory request riding along with the session: it follows the session's
    /// routing but never changes it, and is never a user turn.
    pub auxiliary: bool,
    /// The telemetry task of the turn.
    pub task: Option<String>,
}

/// Why a request could not be routed.
#[derive(Debug, Error)]
pub enum RouteError {
    #[error("unknown route `{0}`")]
    UnknownRoute(RouteId),
    #[error(transparent)]
    NoRoute(#[from] NoRoute),
}

/// A request under way: its plan and what its trace and session need.
#[derive(Debug)]
pub struct Routed {
    plan: Plan,
    pub trace_id: String,
    pub graph: TraceGraphRef,
    /// The session's key for the graph (`overlay`, a graph id or `instance:<id>`).
    pub graph_key: String,
    pub session: Option<SessionId>,
    pub harness: Option<String>,
    pub launch: Option<String>,
    pub model: Option<String>,
    pub task: Option<String>,
    /// The configuration revision the request uses.
    pub revision: u64,
    pub started_ms: u64,
    pub keys: Vec<String>,
    pub new_user_turn: bool,
    pub auxiliary: bool,
    instance: Option<ProviderId>,
    served: Option<String>,
}

impl Routed {
    /// The optimization policy the session started with, if it did.
    #[must_use]
    pub fn session_optimization(&self) -> Option<&OptimizationPolicy> {
        self.plan.session().optimization.as_ref()
    }

    /// More keys for the session (the response's own id, say).
    pub fn add_keys(&mut self, keys: impl IntoIterator<Item = String>) {
        for key in keys {
            if !self.keys.contains(&key) {
                self.keys.push(key);
            }
        }
    }

    /// The attempt's account came online: `offline` went offline for it, and the request waited.
    pub fn came_online(&mut self, offline: Vec<ProviderId>, waited_ms: u64) {
        if let Some(instance) = self.instance.clone()
            && (!offline.is_empty() || waited_ms > 0)
        {
            self.plan.note(TraceStep::Online {
                instance,
                offline,
                waited_ms,
            });
        }
    }

    fn track(&mut self, pick: &Pick) {
        self.instance = Some(pick.instance.clone());
        self.served.clone_from(&pick.model);
    }
}

/// What a session remembers after a request; kept by the caller until it has a key for a
/// session that had none (a stateless client's first exchange).
#[derive(Clone, Debug)]
pub struct Remember {
    pub graph_key: String,
    pub place: SessionRoute,
    pub last: LastRoute,
    pub harness: Option<String>,
    pub launch: Option<String>,
    pub revision: u64,
    pub new_user_turn: bool,
}

/// How a successful request left its session.
#[derive(Clone, Debug)]
pub struct SessionOutcome {
    pub session: Option<SessionId>,
    /// Set when there was no key to remember the session by.
    pub remember: Option<Remember>,
}

impl Routing {
    /// Routes a request: picks its graph and the instance of its first attempt.
    pub fn route(
        &self,
        req: RouteRequest,
        dir: &impl InstanceDirectory,
        now_ms: u64,
    ) -> Result<(Routed, Pick), RouteError> {
        let trace_id = self.next_id("tr_");
        let new_user_turn = req.new_user_turn && !req.auxiliary;
        let mut session = self.sessions.find(&req.keys, now_ms);
        if let Some(due) = session.as_ref().filter(|s| {
            s.pending
                .as_ref()
                .is_some_and(|p| !p.on_user_turn || new_user_turn)
        }) {
            let id = due.id.clone();
            self.sessions.update(&id, apply_pending);
            session = self.sessions.get(&id);
        }
        let harness = req
            .harness
            .clone()
            .or_else(|| session.as_ref().and_then(|s| s.harness.clone()));
        let snapshot = self.snapshot_for(session.as_ref(), new_user_turn);
        let (compiled, graph, graph_key) =
            self.pick_graph(&req, session.as_ref(), harness.as_deref(), &snapshot)?;
        let place = session
            .as_ref()
            .and_then(|s| s.routes.get(&graph_key))
            .cloned()
            .unwrap_or_default();
        let seed = uuid::Uuid::new_v4().as_u128() as u64;
        let mut plan = Plan::new(
            compiled,
            PlanRequest {
                model: req.model.as_deref(),
                session: place,
                new_user_turn,
                seed,
                now_ms,
                trace_id: Some(trace_id.clone()),
            },
            dir,
        );
        let first = plan.first(&self.health, dir);
        let mut routed = Routed {
            plan,
            trace_id,
            graph,
            graph_key,
            session: session.map(|s| s.id),
            harness,
            launch: req.launch,
            model: req.model,
            task: req.task,
            revision: snapshot.revision,
            started_ms: now_ms,
            keys: req.keys,
            new_user_turn,
            auxiliary: req.auxiliary,
            instance: None,
            served: None,
        };
        match first {
            Ok(pick) => {
                routed.track(&pick);
                Ok((routed, pick))
            }
            Err(no_route) => {
                self.close(routed, TraceStatus::Rejected, None, now_ms);
                Err(RouteError::NoRoute(no_route))
            }
        }
    }

    /// The attempt failed before its first byte: the next one's destination, if any.
    pub fn failed(
        &self,
        routed: &mut Routed,
        failure: Failure,
        now_ms: u64,
        dir: &impl InstanceDirectory,
    ) -> Option<Pick> {
        let elapsed = now_ms.saturating_sub(routed.started_ms);
        let next = routed
            .plan
            .failed(failure, elapsed, now_ms, &self.health, dir)?;
        routed.track(&next);
        Some(next)
    }

    /// The attempt's first event arrived (`first_byte_ms` after the request when the gateway
    /// waited for it): the session keeps its place, the trace is kept.
    pub fn succeeded(
        &self,
        mut routed: Routed,
        first_byte_ms: Option<u64>,
        now_ms: u64,
        optimization: Option<&OptimizationPolicy>,
    ) -> SessionOutcome {
        let elapsed = now_ms.saturating_sub(routed.started_ms);
        routed
            .plan
            .succeeded(first_byte_ms.unwrap_or(elapsed), elapsed);
        if routed.auxiliary {
            // A title or memory request may have gone elsewhere for its own model: the
            // session keeps its place.
            let session = routed.session.clone();
            self.close(routed, TraceStatus::Ok, None, now_ms);
            return SessionOutcome {
                session,
                remember: None,
            };
        }
        let mut place = routed.plan.session().clone();
        if place.optimization.is_none() {
            place.optimization = optimization.cloned();
        }
        let remember = routed.instance.clone().map(|instance| Remember {
            graph_key: routed.graph_key.clone(),
            place,
            last: LastRoute {
                graph: routed.graph.id.clone(),
                revision: routed.graph.revision,
                source: routed.graph.source,
                instance,
                model: routed.served.clone(),
                at_ms: now_ms,
                trace: Some(routed.trace_id.clone()),
            },
            harness: routed.harness.clone(),
            launch: routed.launch.clone(),
            revision: routed.revision,
            new_user_turn: routed.new_user_turn,
        });
        let session = remember
            .as_ref()
            .and_then(|r| self.remember_with(routed.session.as_ref(), r, &routed.keys, now_ms));
        routed.session.clone_from(&session);
        self.close(routed, TraceStatus::Ok, None, now_ms);
        SessionOutcome {
            remember: if session.is_none() { remember } else { None },
            session,
        }
    }

    /// Nothing more to try: the request fails with its last error.
    pub fn gave_up(&self, routed: Routed, class: Option<ErrorClass>, now_ms: u64) {
        if let Some(id) = &routed.session {
            self.sessions.update(id, |s| s.last_active_ms = now_ms);
        }
        self.close(routed, TraceStatus::Failed, class, now_ms);
    }

    /// Adds keys `session` is known by from now on (the anchor of its first exchange).
    pub fn add_keys(&self, session: &SessionId, keys: &[String], now_ms: u64) {
        let _ = self.sessions.remember(Some(session), keys, now_ms, |_| {});
    }

    /// Remembers a session that had no key when its request succeeded, now that it has one.
    pub fn remember(&self, remember: &Remember, keys: &[String], now_ms: u64) -> Option<SessionId> {
        self.remember_with(None, remember, keys, now_ms)
    }

    fn remember_with(
        &self,
        existing: Option<&SessionId>,
        remember: &Remember,
        keys: &[String],
        now_ms: u64,
    ) -> Option<SessionId> {
        self.sessions.remember(existing, keys, now_ms, |s| {
            if s.harness.is_none() {
                s.harness.clone_from(&remember.harness);
            }
            if s.launch.is_none() {
                s.launch.clone_from(&remember.launch);
            }
            s.set_route(&remember.graph_key, remember.place.clone());
            s.last = Some(remember.last.clone());
            s.config_revision = s.config_revision.max(remember.revision);
            if remember.new_user_turn || s.turns == 0 {
                s.turns = s.turns.saturating_add(1);
            }
        })
    }

    fn close(&self, routed: Routed, status: TraceStatus, error: Option<ErrorClass>, now_ms: u64) {
        let Routed {
            mut plan,
            trace_id,
            graph,
            session,
            launch,
            harness,
            model,
            task,
            started_ms,
            instance,
            served,
            ..
        } = routed;
        self.push_trace(
            launch,
            RouteTrace {
                id: trace_id,
                started_ms,
                session: session.map(String::from),
                harness,
                model,
                task,
                graph,
                steps: plan.take_steps(),
                result: TraceResult {
                    status,
                    instance,
                    model: served,
                    error,
                    duration_ms: now_ms.saturating_sub(started_ms),
                },
            },
        );
    }

    /// The configuration a session runs on: the current one, unless the session has not
    /// reached its next user turn since a commit that waits for it.
    pub(crate) fn snapshot_for(
        &self,
        session: Option<&SessionRecord>,
        new_user_turn: bool,
    ) -> Snapshot {
        let live = self.read_live();
        let current = &live.current;
        let Some(session) = session else {
            return current.clone();
        };
        if new_user_turn || session.config_revision >= current.revision {
            return current.clone();
        }
        // The newest commit since the session's revision that applies at the next request; a
        // later one waiting for the next user turn stays out, though an immediate one carries
        // the deferred ones before it in.
        if let Some(due) = std::iter::once(current)
            .chain(live.older.iter())
            .filter(|s| s.revision > session.config_revision && s.immediate)
            .max_by_key(|s| s.revision)
        {
            return due.clone();
        }
        live.older
            .iter()
            .find(|s| s.revision == session.config_revision)
            .unwrap_or(current)
            .clone()
    }

    pub(crate) fn pick_graph(
        &self,
        req: &RouteRequest,
        session: Option<&SessionRecord>,
        harness: Option<&str>,
        snapshot: &Snapshot,
    ) -> Result<(Arc<CompiledGraph>, TraceGraphRef, String), RouteError> {
        let graph_ref = |compiled: &CompiledGraph, source, overlay| TraceGraphRef {
            id: compiled.id.clone(),
            revision: compiled.revision,
            overlay,
            source,
        };
        if let Some((target, source)) = &req.target {
            return match target {
                Target::Instance(instance) => {
                    let compiled = self.single(instance);
                    let key = compiled.id.clone();
                    Ok((
                        Arc::clone(&compiled),
                        graph_ref(&compiled, *source, false),
                        key,
                    ))
                }
                Target::Route(id) => {
                    let compiled = snapshot
                        .compiled
                        .get(id)
                        .cloned()
                        .ok_or_else(|| RouteError::UnknownRoute(id.clone()))?;
                    Ok((
                        Arc::clone(&compiled),
                        graph_ref(&compiled, *source, false),
                        id.to_string(),
                    ))
                }
            };
        }
        let resolved = resolve(
            &snapshot.config,
            session.and_then(|s| s.overlay.as_deref()),
            session.and_then(|s| s.graph.as_ref()),
            harness,
        )
        .ok_or_else(|| RouteError::UnknownRoute(snapshot.config.bindings.default.clone()))?;
        match resolved {
            Resolved::Overlay(overlay) => {
                let compiled = Arc::clone(&overlay.compiled);
                let reference = graph_ref(&compiled, RouteSource::Overlay, true);
                Ok((compiled, reference, OVERLAY_ROUTE.to_owned()))
            }
            Resolved::Graph(graph, source) => {
                let compiled = snapshot
                    .compiled
                    .get(&graph.id)
                    .cloned()
                    .ok_or_else(|| RouteError::UnknownRoute(graph.id.clone()))?;
                let reference = graph_ref(&compiled, source, false);
                let key = compiled.id.clone();
                Ok((compiled, reference, key))
            }
        }
    }
}

/// What a request without an explicit target runs on.
pub(crate) enum Resolved<'a> {
    /// The session's tuned graph.
    Overlay(&'a Overlay),
    /// A graph of the configuration, and why.
    Graph(&'a RouteGraph, RouteSource),
}

/// The one place the order is kept in which a request without an explicit target finds its
/// graph: the session's tuned graph, the graph the session was moved to, the graph its harness
/// is bound to, the default graph.
pub(crate) fn resolve<'a>(
    config: &'a RoutingConfig,
    overlay: Option<&'a Overlay>,
    moved_to: Option<&RouteId>,
    harness: Option<&str>,
) -> Option<Resolved<'a>> {
    if let Some(overlay) = overlay {
        return Some(Resolved::Overlay(overlay));
    }
    if let Some(graph) = moved_to.and_then(|id| config.graphs.get(id)) {
        return Some(Resolved::Graph(graph, RouteSource::Session));
    }
    config
        .graph_for_harness(harness)
        .map(|(graph, source)| Resolved::Graph(graph, source))
}

/// The graph a session uses when nothing explicit is asked, why, and its revision (for a tuned
/// graph, the revision of the graph it was copied from, at the time).
pub(crate) fn effective_graph<'a>(
    session: &'a SessionRecord,
    snapshot: &'a Snapshot,
) -> Option<(&'a RouteGraph, RouteSource, u64)> {
    let resolved = resolve(
        &snapshot.config,
        session.overlay.as_deref(),
        session.graph.as_ref(),
        session.harness.as_deref(),
    )?;
    Some(match resolved {
        Resolved::Overlay(overlay) => (&overlay.graph, RouteSource::Overlay, overlay.base_revision),
        Resolved::Graph(graph, source) => (graph, source, graph.revision),
    })
}

/// Applies a session's committed changes that waited for this request.
pub(crate) fn apply_pending(session: &mut SessionRecord) {
    let Some(pending) = session.pending.take() else {
        return;
    };
    if let Some(overlay) = pending.overlay {
        session.overlay = overlay;
        if session.overlay.is_none() {
            session.routes.remove(OVERLAY_ROUTE);
        }
    }
    if let Some(graph) = pending.graph {
        session.graph = graph;
    }
    for (key, place) in pending.routes {
        session.set_route(&key, place);
    }
}
