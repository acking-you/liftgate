//! What the dashboard, the CLI and agents read: graphs, harness bindings, sessions, catalogs,
//! traces and cooldowns.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use liftgate_route_graph::{
    AttemptOutcome, CKind, CNode, CompiledGraph, CompiledGroup, HARNESSES, InstanceDirectory,
    ModelListing, NodeId, RouteGraph, RouteId, RouteSource, RouteTrace, SessionRoute,
    TraceGraphRef, TraceStatus, TraceStep, leaf_serves,
};
use liftgate_route_orchestrator::Cooldown;
use liftgate_routing_store::{CommitRecord, StoreError};
use liftgate_session_registry::{LastRoute, OVERLAY_ROUTE, SessionId, SessionRecord};
use liftgate_types::provider::ProviderId;
use serde::{Deserialize, Serialize};

use crate::changeset::ChangesetSummary;
use crate::request::{RouteError, RouteRequest, effective_graph};
use crate::{ACTIVE_WINDOW_MS, Routing, lock};

/// The whole routing picture.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Overview {
    pub revision: u64,
    pub default: RouteId,
    pub graphs: Vec<GraphSummary>,
    pub harnesses: Vec<HarnessInfo>,
    pub cooldowns: Vec<Cooldown>,
    pub changesets: Vec<ChangesetSummary>,
    /// The latest commits, newest first.
    pub history: Vec<CommitRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load_error: Option<String>,
}

/// One graph in a list.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GraphSummary {
    pub id: RouteId,
    pub name: String,
    pub revision: u64,
    /// The global default graph.
    pub default: bool,
    /// Harnesses bound to it.
    pub harnesses: Vec<String>,
    /// Its instances, in order (automatic members expanded).
    pub instances: Vec<ProviderId>,
    pub nodes: usize,
    /// Stages of its root chain (1 when the root is not a chain).
    pub stages: usize,
    /// It lists every instance by itself.
    pub automatic: bool,
    /// Sessions whose latest request used it.
    pub sessions: usize,
    /// Graphs its `route` nodes stand for.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub uses: Vec<RouteId>,
    /// Graphs with a `route` node that stands for it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub used_by: Vec<RouteId>,
}

/// A harness and the graph it uses.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HarnessInfo {
    pub id: String,
    pub label: String,
    /// The graph it is bound to; `None` follows the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<RouteId>,
    /// The graph its requests use.
    pub effective: RouteId,
    pub sessions: usize,
    /// The launchers that start it.
    pub launchers: Vec<String>,
}

/// A pool's member a session sticks to (or was pinned to).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoundMember {
    pub pool: NodeId,
    pub member: NodeId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<ProviderId>,
    pub pinned: bool,
}

/// Changes a session waits to take.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PendingView {
    pub on_user_turn: bool,
    pub committed_ms: u64,
    /// `Some(true)` sets a tuned graph, `Some(false)` drops it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlay: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph: Option<Option<RouteId>>,
    #[serde(default)]
    pub routes: Vec<String>,
}

/// One session as the API shows it. Its keys are shortened: they can name accounts.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionView {
    pub id: SessionId,
    pub aliases: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch: Option<String>,
    pub created_ms: u64,
    pub last_active_ms: u64,
    pub turns: u64,
    pub active: bool,
    /// The graph its next request uses.
    pub graph: TraceGraphRef,
    /// The graph it was moved to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chosen_graph: Option<RouteId>,
    /// The graph its tuned copy was made from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlay_base: Option<String>,
    /// That graph's revision when the copy was made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlay_base_revision: Option<u64>,
    /// That graph's revision now: newer means the tuned copy does not have its latest changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlay_base_live: Option<u64>,
    /// Changes committed to its own routing, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<crate::SessionNote>,
    pub place: SessionRoute,
    pub bound: Vec<BoundMember>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<PendingView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<LastRoute>,
    pub config_revision: u64,
    /// A newer configuration waits for its next user turn.
    pub stale: bool,
    /// The graph document (detail views only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document: Option<RouteGraph>,
}

/// Failed attempts in recent traces, by error class and instance: how often a condition would
/// have been met.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FailureStats {
    pub since_ms: u64,
    /// Traces looked at (kept traces only: the newest 2,048).
    pub traces: usize,
    /// Failed attempts by error class.
    pub classes: BTreeMap<String, usize>,
    /// Failed attempts by instance, then error class.
    pub instances: BTreeMap<String, BTreeMap<String, usize>>,
}

/// Which sessions to list.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SessionFilter {
    #[serde(default)]
    pub harness: Option<String>,
    #[serde(default)]
    pub route: Option<String>,
    #[serde(default)]
    pub instance: Option<ProviderId>,
    #[serde(default)]
    pub active: Option<bool>,
    #[serde(default)]
    pub launch: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

/// Which traces to list.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TraceFilter {
    #[serde(default)]
    pub session: Option<String>,
    #[serde(default)]
    pub route: Option<String>,
    #[serde(default)]
    pub instance: Option<ProviderId>,
    #[serde(default)]
    pub status: Option<TraceStatus>,
    #[serde(default)]
    pub before_ms: Option<u64>,
    #[serde(default)]
    pub limit: Option<usize>,
}

/// A graph's models and who serves them.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GraphCatalog {
    pub route: String,
    pub revision: u64,
    /// How harness model menus list the models (`listed` on each).
    #[serde(default)]
    pub listing: ModelListing,
    pub models: Vec<CatalogModel>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CatalogModel {
    pub id: String,
    pub served_by: Vec<CatalogServe>,
    /// A `model@instance` entry.
    #[serde(default)]
    pub qualified: bool,
    /// A model group: `served_by` are its members, shared out by its weights.
    #[serde(default)]
    pub group: bool,
    /// The group's own name for harness model menus.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Harness model menus list it. Requests can name every entry, listed or not.
    #[serde(default = "listed_by_default")]
    pub listed: bool,
}

const fn listed_by_default() -> bool {
    true
}

impl CatalogModel {
    /// The distinct instances serving it, those that can take requests when any can.
    #[must_use]
    pub fn instances(&self) -> Vec<&ProviderId> {
        let ready = self.served_by.iter().any(|s| s.ready);
        distinct_instances(self.served_by.iter().filter(|s| s.ready || !ready))
    }

    /// The instances that take new sessions for it side by side: [`Self::instances`] without
    /// those that only take it over after a failure.
    #[must_use]
    pub fn sharing(&self) -> Vec<&ProviderId> {
        let first_hand = distinct_instances(self.served_by.iter().filter(|s| !s.fallback));
        let mut instances = self.instances();
        instances.retain(|i| first_hand.contains(i));
        instances
    }
}

/// The instances of `serves`, each once, in order.
fn distinct_instances<'a>(serves: impl Iterator<Item = &'a CatalogServe>) -> Vec<&'a ProviderId> {
    let mut out: Vec<&ProviderId> = Vec::new();
    for serve in serves {
        if !out.contains(&&serve.instance) {
            out.push(&serve.instance);
        }
    }
    out
}

/// One leaf serving a model.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CatalogServe {
    pub instance: ProviderId,
    pub node: NodeId,
    /// The model it sends instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub served_as: Option<String>,
    /// Its share of new sessions for the model among the members of its pool.
    pub share: f64,
    pub ready: bool,
    /// An earlier stage serves the model too: this one only takes it over after a failure.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fallback: bool,
}

const HISTORY_SHOWN: usize = 20;

fn launchers_of(harness: &str) -> Vec<String> {
    let names: &[&str] = match harness {
        "codex" => &["lg cx", "lg cxa"],
        "claude-code" => &["lg cc"],
        "claude-desktop" => &["lg cd"],
        "opencode" => &["lg oc"],
        "omp" => &["lg omp"],
        "pi" => &["lg pi"],
        "dsh" => &["lg dsh"],
        "workbuddy" => &["lg wb", "lg wba"],
        _ => &[],
    };
    names.iter().map(|n| (*n).to_owned()).collect()
}

/// A key, cut short: keys can carry account ids.
fn hint(alias: &str) -> String {
    let cut: String = alias.chars().take(20).collect();
    if cut.len() < alias.len() {
        format!("{cut}…")
    } else {
        cut
    }
}

impl Routing {
    /// Everything at once.
    #[must_use]
    pub fn overview(&self, now_ms: u64) -> Overview {
        let (revision, default, mut history) = {
            let live = self.read_live();
            (
                live.current.revision,
                live.current.config.bindings.default.clone(),
                live.history.clone(),
            )
        };
        history.reverse();
        history.truncate(HISTORY_SHOWN);
        Overview {
            revision,
            default,
            graphs: self.graphs(now_ms),
            harnesses: self.harnesses(now_ms),
            cooldowns: self.health.list(now_ms),
            changesets: self.changesets(),
            history,
            load_error: self.load_error.clone(),
        }
    }

    /// Every graph.
    #[must_use]
    pub fn graphs(&self, now_ms: u64) -> Vec<GraphSummary> {
        let snapshot = self.read_live().current.clone();
        // Sessions whose latest request used each graph, counted in one pass.
        let mut sessions: BTreeMap<&str, usize> = snapshot
            .config
            .graphs
            .keys()
            .map(|id| (id.as_str(), 0))
            .collect();
        self.sessions.for_each(now_ms, |s| {
            if let Some(n) = s
                .last
                .as_ref()
                .and_then(|l| sessions.get_mut(l.graph.as_str()))
            {
                *n = n.saturating_add(1);
            }
        });
        snapshot
            .config
            .graphs
            .values()
            .map(|graph| {
                let compiled = snapshot.compiled.get(&graph.id);
                GraphSummary {
                    id: graph.id.clone(),
                    name: graph.name.clone(),
                    revision: graph.revision,
                    default: graph.id == snapshot.config.bindings.default,
                    harnesses: snapshot.config.harnesses_of(&graph.id),
                    instances: compiled.map(|c| c.instances().to_vec()).unwrap_or_default(),
                    nodes: graph.root.count(),
                    stages: if graph.root.kind == liftgate_route_graph::NodeKind::Chain {
                        graph.root.stages.len()
                    } else {
                        1
                    },
                    automatic: graph.root.auto_members.is_some(),
                    uses: graph.references().into_iter().collect(),
                    used_by: snapshot.config.graphs_referring_to(&graph.id),
                    sessions: sessions.get(graph.id.as_str()).copied().unwrap_or(0),
                }
            })
            .collect()
    }

    /// Every harness and its graph.
    #[must_use]
    pub fn harnesses(&self, now_ms: u64) -> Vec<HarnessInfo> {
        let config = self.config();
        // Sessions per harness, counted in one pass.
        let mut sessions: BTreeMap<&'static str, usize> = BTreeMap::new();
        self.sessions.for_each(now_ms, |s| {
            let harness =
                liftgate_route_graph::normalize_harness(s.harness.as_deref().unwrap_or("other"));
            let n = sessions.entry(harness).or_insert(0);
            *n = n.saturating_add(1);
        });
        HARNESSES
            .iter()
            .map(|(id, label)| {
                let route = config.bindings.harness.get(*id).cloned();
                HarnessInfo {
                    id: (*id).to_owned(),
                    label: (*label).to_owned(),
                    effective: route
                        .clone()
                        .unwrap_or_else(|| config.bindings.default.clone()),
                    route,
                    sessions: sessions.get(id).copied().unwrap_or(0),
                    launchers: launchers_of(id),
                }
            })
            .collect()
    }

    /// A graph's models.
    #[must_use]
    pub fn catalog(&self, id: &RouteId, dir: &impl InstanceDirectory) -> Option<GraphCatalog> {
        let compiled = self.compiled(id)?;
        Some(catalog_of(&compiled, dir))
    }

    /// The models a request would see: of the graph it would be routed with.
    pub fn catalog_for(
        &self,
        req: &RouteRequest,
        dir: &impl InstanceDirectory,
        now_ms: u64,
    ) -> Result<GraphCatalog, RouteError> {
        let compiled = self.graph_for(req, now_ms)?;
        Ok(catalog_of(&compiled, dir))
    }

    /// The compiled graph a request would be routed with.
    pub fn graph_for(
        &self,
        req: &RouteRequest,
        now_ms: u64,
    ) -> Result<std::sync::Arc<CompiledGraph>, RouteError> {
        let session = self.sessions.find(&req.keys, now_ms);
        let harness = req
            .harness
            .clone()
            .or_else(|| session.as_ref().and_then(|s| s.harness.clone()));
        let snapshot = self.snapshot_for(session.as_ref(), true);
        let (compiled, _, _) =
            self.pick_graph(req, session.as_ref(), harness.as_deref(), &snapshot)?;
        Ok(compiled)
    }

    /// Revisions of graph `id`, newest first.
    pub fn revisions(&self, id: &RouteId) -> Result<Vec<u64>, StoreError> {
        let mut out = self.store.revisions(id)?;
        if let Some(current) = self.graph(id).map(|g| g.revision)
            && !out.contains(&current)
        {
            out.insert(0, current);
        }
        Ok(out)
    }

    /// Revision `revision` of graph `id`.
    pub fn revision_graph(
        &self,
        id: &RouteId,
        revision: u64,
    ) -> Result<Option<RouteGraph>, StoreError> {
        if let Some(graph) = self.graph(id).filter(|g| g.revision == revision) {
            return Ok(Some(graph));
        }
        self.store.revision(id, revision)
    }

    /// The commit log, newest first.
    #[must_use]
    pub fn history(&self) -> Vec<CommitRecord> {
        let mut out = self.read_live().history.clone();
        out.reverse();
        out
    }

    /// Sessions, most recently active first.
    #[must_use]
    pub fn session_views(&self, filter: &SessionFilter, now_ms: u64) -> Vec<SessionView> {
        let snapshot = self.read_live().current.clone();
        let mut out: Vec<SessionView> = self
            .sessions
            .list(now_ms)
            .iter()
            .map(|s| self.session_view_of(s, &snapshot, now_ms, false))
            .filter(|v| {
                filter
                    .harness
                    .as_ref()
                    .is_none_or(|h| v.harness.as_ref() == Some(h))
                    && filter.route.as_ref().is_none_or(|r| &v.graph.id == r)
                    && filter
                        .instance
                        .as_ref()
                        .is_none_or(|i| v.last.as_ref().is_some_and(|l| &l.instance == i))
                    && filter.active.is_none_or(|a| v.active == a)
                    && filter
                        .launch
                        .as_ref()
                        .is_none_or(|l| v.launch.as_ref() == Some(l))
            })
            .collect();
        out.truncate(filter.limit.unwrap_or(500).min(2_048));
        out
    }

    /// One session, with the graph document it runs on.
    #[must_use]
    pub fn session_view(&self, id: &SessionId, now_ms: u64) -> Option<SessionView> {
        let snapshot = self.read_live().current.clone();
        let session = self.sessions.get(id)?;
        Some(self.session_view_of(&session, &snapshot, now_ms, true))
    }

    fn session_view_of(
        &self,
        session: &SessionRecord,
        snapshot: &crate::Snapshot,
        now_ms: u64,
        detail: bool,
    ) -> SessionView {
        let (graph, document) = match effective_graph(session, snapshot) {
            Some((graph, source, revision)) => (
                TraceGraphRef {
                    id: graph.id.to_string(),
                    revision,
                    overlay: source == RouteSource::Overlay,
                    source,
                },
                detail.then(|| graph.clone()),
            ),
            None => (
                TraceGraphRef {
                    id: snapshot.config.bindings.default.to_string(),
                    revision: 0,
                    overlay: false,
                    source: RouteSource::Default,
                },
                None,
            ),
        };
        let key = if graph.overlay {
            OVERLAY_ROUTE.to_owned()
        } else {
            graph.id.clone()
        };
        let place = session.routes.get(&key).cloned().unwrap_or_default();
        let compiled = if graph.overlay {
            session
                .overlay
                .as_ref()
                .map(|o| std::sync::Arc::clone(&o.compiled))
        } else {
            RouteId::try_new(&graph.id)
                .ok()
                .and_then(|id| snapshot.compiled.get(&id).cloned())
        };
        let member_instance = |member: &NodeId| {
            compiled
                .as_ref()
                .and_then(|c| c.index_of(member).and_then(|i| c.node(i)))
                .and_then(CNode::instance)
                .cloned()
        };
        let mut bound: Vec<BoundMember> = place
            .bindings
            .iter()
            .filter(|(pool, _)| !place.pins.contains_key(*pool))
            .map(|(pool, member)| BoundMember {
                pool: pool.clone(),
                member: member.clone(),
                instance: member_instance(member),
                pinned: false,
            })
            .collect();
        bound.extend(place.pins.iter().map(|(pool, member)| BoundMember {
            pool: pool.clone(),
            member: member.clone(),
            instance: member_instance(member),
            pinned: true,
        }));
        SessionView {
            id: session.id.clone(),
            aliases: session
                .aliases
                .iter()
                .rev()
                .take(3)
                .map(|a| hint(a))
                .collect(),
            harness: session.harness.clone(),
            launch: session.launch.clone(),
            created_ms: session.created_ms,
            last_active_ms: session.last_active_ms,
            turns: session.turns,
            active: now_ms.saturating_sub(session.last_active_ms) <= ACTIVE_WINDOW_MS,
            chosen_graph: session.graph.clone(),
            overlay_base: session.overlay.as_ref().map(|o| o.base.clone()),
            overlay_base_revision: session.overlay.as_ref().map(|o| o.base_revision),
            overlay_base_live: session
                .overlay
                .as_ref()
                .and_then(|o| RouteId::try_new(&o.base).ok())
                .and_then(|id| snapshot.config.graphs.get(&id))
                .map(|g| g.revision),
            notes: self.session_notes(&session.id),
            graph,
            place,
            bound,
            pending: session.pending.as_ref().map(|p| PendingView {
                on_user_turn: p.on_user_turn,
                committed_ms: p.committed_ms,
                overlay: p.overlay.as_ref().map(Option::is_some),
                graph: p.graph.clone(),
                routes: p.routes.keys().cloned().collect(),
            }),
            last: session.last.clone(),
            config_revision: session.config_revision,
            stale: session.config_revision < snapshot.revision,
            document,
        }
    }

    /// The sessions of one launch, most recently active first: the caller's own comes first.
    #[must_use]
    pub fn launch_sessions(&self, launch: &str, now_ms: u64) -> Vec<SessionView> {
        self.session_views(
            &SessionFilter {
                launch: Some(launch.to_owned()),
                ..SessionFilter::default()
            },
            now_ms,
        )
    }

    /// Ends a session.
    pub fn end_session(&self, id: &SessionId) -> bool {
        lock(&self.changesets)
            .retain(|_, entry| entry.cs.scope != crate::Scope::Session(id.clone()));
        self.sessions.end(id)
    }

    /// A failed first turn has no session binding yet. Only return failures
    /// belonging to this launch, even when two harnesses ran at the same time.
    #[must_use]
    pub fn failed_launch_tasks(&self, launch: &str, since_ms: u64) -> Vec<String> {
        lock(&self.traces)
            .kept
            .iter()
            .rev()
            .filter(|entry| {
                entry.launch.as_deref() == Some(launch)
                    && entry.trace.started_ms >= since_ms
                    && matches!(
                        entry.trace.result.status,
                        TraceStatus::Failed | TraceStatus::Rejected
                    )
            })
            .filter_map(|entry| entry.trace.task.clone())
            .take(8)
            .collect()
    }

    /// Traces, newest first.
    #[must_use]
    pub fn traces(&self, filter: &TraceFilter) -> Vec<RouteTrace> {
        lock(&self.traces)
            .kept
            .iter()
            .rev()
            .map(|entry| &entry.trace)
            .filter(|t| {
                filter
                    .session
                    .as_ref()
                    .is_none_or(|s| t.session.as_ref() == Some(s))
                    && filter.route.as_ref().is_none_or(|r| &t.graph.id == r)
                    && filter.instance.as_ref().is_none_or(|i| {
                        // Every instance the request tried, not only the one that ended it.
                        t.result.instance.as_ref() == Some(i) || t.attempted().any(|a| a == i)
                    })
                    && filter.status.is_none_or(|s| t.result.status == s)
                    && filter.before_ms.is_none_or(|b| t.started_ms < b)
            })
            .take(filter.limit.unwrap_or(100).min(crate::MAX_TRACES))
            .cloned()
            .collect()
    }

    #[must_use]
    pub fn trace(&self, id: &str) -> Option<RouteTrace> {
        lock(&self.traces)
            .kept
            .iter()
            .rev()
            .map(|entry| &entry.trace)
            .find(|t| t.id == id)
            .cloned()
    }

    #[must_use]
    pub fn cooldowns(&self, now_ms: u64) -> Vec<Cooldown> {
        self.health.list(now_ms)
    }

    /// Whether `instance` is out of quota or signed out: for `model`, or for anything.
    #[must_use]
    pub fn spent(&self, instance: &ProviderId, model: Option<&str>, now_ms: u64) -> bool {
        match model {
            Some(_) => self
                .health
                .reason(instance, model, now_ms)
                .is_some_and(|(_, class)| class.outlasts_session()),
            None => self
                .health
                .list(now_ms)
                .iter()
                .any(|c| &c.instance == instance && c.error.outlasts_session()),
        }
    }

    /// Ends `instance`'s cooldowns (every one, or only `model`'s); whether any was active.
    pub fn clear_cooldowns(&self, instance: &ProviderId, model: Option<&str>, now_ms: u64) -> bool {
        self.health.clear(instance, model, now_ms)
    }
}

/// The models of a compiled graph: its model groups first, then every model by first
/// appearance, and `model@instance` entries where the graph's listing needs them.
#[must_use]
pub fn catalog_of(graph: &CompiledGraph, dir: &impl InstanceDirectory) -> GraphCatalog {
    let mut models: Vec<CatalogModel> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    let leaves = graph.leaves_under(CompiledGraph::ROOT);
    let mut offered: BTreeMap<usize, Vec<(String, Option<String>)>> = leaves
        .iter()
        .filter_map(|&leaf| {
            let node = graph.node(leaf)?;
            let CKind::Instance {
                instance,
                models: rule,
            } = &node.kind
            else {
                return None;
            };
            // The catalog is read once: whether a name is native to the instance comes from it
            // (`None` when it is not known), as `InstanceDirectory::serves` would say.
            let catalog = dir.models(instance);
            let known = !catalog.is_empty();
            let listed: &[String] = if known { &catalog } else { &rule.only };
            let mut out: Vec<(String, Option<String>)> = Vec::new();
            for name in listed.iter().chain(rule.map.keys().filter(|k| *k != "*")) {
                let native = known.then(|| catalog.iter().any(|m| m == name));
                if let Some(served) = leaf_serves(rule, native, name)
                    && !out.iter().any(|(n, _)| n == name)
                {
                    let mapped = (served != name.as_str()).then(|| served.to_owned());
                    out.push((name.clone(), mapped));
                }
            }
            Some((leaf, out))
        })
        .collect();
    // A leaf that maps `*` serves every model the graph lists (as its own model), so it takes
    // its share of each of them, as the planner gives it one; it adds no names of its own.
    let listed: BTreeSet<String> = offered
        .values()
        .flatten()
        .map(|(name, _)| name.clone())
        .collect();
    for (&leaf, names) in &mut offered {
        let Some(CKind::Instance {
            instance,
            models: rule,
        }) = graph.node(leaf).map(|n| &n.kind)
        else {
            continue;
        };
        if !rule.map.contains_key("*") {
            continue;
        }
        let catalog = dir.models(instance);
        let known = !catalog.is_empty();
        for name in &listed {
            if names.iter().any(|(n, _)| n == name) {
                continue;
            }
            let native = known.then(|| catalog.iter().any(|m| m == name));
            if let Some(served) = leaf_serves(rule, native, name) {
                let mapped = (served != name.as_str()).then(|| served.to_owned());
                names.push((name.clone(), mapped));
            }
        }
    }
    for (&leaf, names) in &offered {
        let Some(node) = graph.node(leaf) else {
            continue;
        };
        let Some(instance) = node.instance().cloned() else {
            continue;
        };
        for (name, served_as) in names {
            let offers = |l: usize| {
                offered
                    .get(&l)
                    .is_some_and(|names| names.iter().any(|(n, _)| n == name))
            };
            let serve = CatalogServe {
                instance: instance.clone(),
                node: node.id.clone(),
                served_as: served_as.clone(),
                share: share_of(graph, leaf, offers, |n| n.weight_for(Some(name))),
                ready: dir.ready(&instance),
                fallback: behind_earlier_stage(graph, leaf, offers),
            };
            match index.get(name) {
                Some(&i) => {
                    if let Some(model) = models.get_mut(i) {
                        model.served_by.push(serve);
                    }
                }
                None => {
                    index.insert(name.clone(), models.len());
                    models.push(CatalogModel {
                        id: name.clone(),
                        served_by: vec![serve],
                        qualified: false,
                        group: false,
                        label: None,
                        listed: true,
                    });
                }
            }
        }
    }
    let listing = graph.listing;
    // Per instance: one entry for each instance serving a model, where the listing asks for it.
    let mut qualified: Vec<CatalogModel> = Vec::new();
    for model in &mut models {
        // Instances share a model when they take new sessions for it side by side. One in a
        // later stage only takes it over after a failure, which the plain id alone follows.
        let sharing: Vec<ProviderId> = model.sharing().into_iter().cloned().collect();
        let per_instance: Vec<ProviderId> = match listing {
            ModelListing::Merged => Vec::new(),
            ModelListing::All => distinct_instances(model.served_by.iter())
                .into_iter()
                .cloned()
                .collect(),
            ModelListing::Split | ModelListing::Unknown if sharing.len() > 1 => sharing,
            ModelListing::Split | ModelListing::Unknown => Vec::new(),
        };
        model.listed = match listing {
            ModelListing::Merged | ModelListing::All => true,
            ModelListing::Split | ModelListing::Unknown => per_instance.is_empty(),
        };
        for instance in per_instance {
            let Some(serve) = model.served_by.iter().find(|s| s.instance == instance) else {
                continue;
            };
            qualified.push(CatalogModel {
                id: format!("{}@{instance}", model.id),
                served_by: vec![CatalogServe {
                    share: 1.0,
                    ..serve.clone()
                }],
                qualified: true,
                group: false,
                label: None,
                listed: true,
            });
        }
    }
    // Model groups come first; one takes the place of the model of its name.
    let groups: Vec<CatalogModel> = graph.groups().map(|g| group_entry(graph, g, dir)).collect();
    models.retain(|m| graph.group(&m.id).is_none());
    let models = groups.into_iter().chain(models).chain(qualified).collect();
    GraphCatalog {
        route: graph.id.clone(),
        revision: graph.revision,
        listing,
        models,
    }
}

/// A model group's entry: every leaf of one of its instances serves it, with the member's model.
fn group_entry(
    graph: &CompiledGraph,
    group: &CompiledGroup,
    dir: &impl InstanceDirectory,
) -> CatalogModel {
    let member_leaf = |leaf: usize| {
        graph
            .node(leaf)
            .and_then(CNode::instance)
            .is_some_and(|i| group.member(i).is_some())
    };
    let served_by = graph
        .leaves_under(CompiledGraph::ROOT)
        .into_iter()
        .filter(|&leaf| member_leaf(leaf))
        .filter_map(|leaf| {
            let node = graph.node(leaf)?;
            let instance = node.instance()?;
            let member = group.member(instance)?;
            Some(CatalogServe {
                instance: instance.clone(),
                node: node.id.clone(),
                served_as: (member.model != group.name).then(|| member.model.clone()),
                share: share_of(graph, leaf, member_leaf, |node| group.weight_of(node)),
                ready: dir.ready(instance),
                fallback: behind_earlier_stage(graph, leaf, member_leaf),
            })
        })
        .collect();
    CatalogModel {
        id: group.name.clone(),
        served_by,
        qualified: false,
        group: true,
        label: group.label.clone(),
        listed: true,
    }
}

/// Whether an earlier stage of a chain above `leaf` holds a leaf `offers` accepts: `leaf` then
/// only takes the model over after a failure.
fn behind_earlier_stage(
    graph: &CompiledGraph,
    leaf: usize,
    offers: impl Fn(usize) -> bool,
) -> bool {
    let mut at = leaf;
    while let Some(node) = graph.node(at)
        && let Some(parent_at) = node.parent
        && let Some(parent) = graph.node(parent_at)
    {
        if let CKind::Chain { stages, .. } = &parent.kind
            && stages
                .iter()
                .take_while(|&&stage| stage != at)
                .any(|&stage| graph.leaves_under(stage).into_iter().any(&offers))
        {
            return true;
        }
        at = parent_at;
    }
    false
}

/// The share of new sessions for a model that `leaf` gets within its stage: its share in its
/// pool, times that pool's share in the pool above it, up to the chain stage (or the root).
/// `offers` tells the leaves that serve the model, `weight` a member's weight for it.
fn share_of(
    graph: &CompiledGraph,
    leaf: usize,
    offers_leaf: impl Fn(usize) -> bool,
    weight: impl Fn(&CNode) -> u32,
) -> f64 {
    let offers = |member: usize| graph.leaves_under(member).into_iter().any(&offers_leaf);
    let mut share = 1.0;
    let mut at = leaf;
    while let Some(node) = graph.node(at)
        && let Some(parent_at) = node.parent
        && let Some(parent) = graph.node(parent_at)
        && let CKind::Pool { members, .. } = &parent.kind
    {
        let total: u64 = members
            .iter()
            .filter(|&&m| offers(m))
            .filter_map(|&m| graph.node(m))
            .map(|m| u64::from(weight(m)))
            .sum();
        if total == 0 {
            return 0.0;
        }
        share *= f64::from(weight(node)) / total as f64;
        at = parent_at;
    }
    share
}

impl Routing {
    /// Failed attempts in the traces kept since `since_ms` (of graph `route` when given): how
    /// often each error class happened, overall and per instance.
    #[must_use]
    pub fn failure_stats(&self, route: Option<&str>, since_ms: u64) -> FailureStats {
        let mut stats = FailureStats {
            since_ms,
            ..FailureStats::default()
        };
        for entry in lock(&self.traces).kept.iter() {
            let trace = &entry.trace;
            if trace.started_ms < since_ms || route.is_some_and(|r| trace.graph.id != r) {
                continue;
            }
            stats.traces = stats.traces.saturating_add(1);
            for step in &trace.steps {
                if let TraceStep::Attempt {
                    instance,
                    outcome: AttemptOutcome::Failed,
                    error: Some(class),
                    ..
                } = step
                {
                    let class = class.as_str().to_owned();
                    let total = stats.classes.entry(class.clone()).or_default();
                    *total = total.saturating_add(1);
                    let per = stats
                        .instances
                        .entry(instance.to_string())
                        .or_default()
                        .entry(class)
                        .or_default();
                    *per = per.saturating_add(1);
                }
            }
        }
        stats
    }
}
