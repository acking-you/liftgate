//! The edits a changeset applies. Every change to the routing rules is one of these, so the
//! dashboard, the CLI, REST and MCP all edit the same way, and an edit log can be replayed.

use std::collections::BTreeMap;

use liftgate_types::provider::{OptimizationPolicy, ProviderId};
use liftgate_types::route::RouteId;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::error_class::ErrorClass;
use crate::fragment::{Axis, Fragment};
use crate::ids::{IdAllocator, NodeId};
use crate::model::{
    AllCooling, AutoMembers, ModelRule, Node, NodeKind, ReturnPolicy, RouteGraph, RoutingConfig,
    Select, Stick, UnknownModel, When, is_known_harness,
};

/// One edit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// A new graph: a copy of `from`, the given `root`, or an empty pool.
    CreateRoute {
        id: RouteId,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        from: Option<RouteId>,
        #[serde(default)]
        root: Option<Node>,
    },
    /// Deletes a graph no binding uses.
    DeleteRoute { id: RouteId },
    /// Graph-level settings.
    SetRoute {
        #[serde(default)]
        route: Option<RouteId>,
        #[serde(default)]
        set: GraphPatch,
        #[serde(default)]
        clear: Vec<GraphField>,
    },
    /// A member into a pool, or a stage into a chain.
    Add {
        #[serde(default)]
        route: Option<RouteId>,
        parent: NodeId,
        #[serde(default)]
        index: Option<usize>,
        node: Node,
    },
    Remove {
        #[serde(default)]
        route: Option<RouteId>,
        node: NodeId,
    },
    Move {
        #[serde(default)]
        route: Option<RouteId>,
        node: NodeId,
        parent: NodeId,
        #[serde(default)]
        index: Option<usize>,
    },
    Update {
        #[serde(default)]
        route: Option<RouteId>,
        node: NodeId,
        #[serde(default)]
        set: NodePatch,
        #[serde(default)]
        clear: Vec<NodeField>,
    },
    /// Puts sibling nodes into a new pool or chain, where the first of them was.
    Wrap {
        #[serde(default)]
        route: Option<RouteId>,
        nodes: Vec<NodeId>,
        kind: NodeKind,
        #[serde(default)]
        id: Option<NodeId>,
    },
    /// Replaces a pool or chain by its children.
    Unwrap {
        #[serde(default)]
        route: Option<RouteId>,
        node: NodeId,
    },
    /// Copies of the fragment's nodes, with new ids: the fragment given, or the one saved in the
    /// fragment library as `library`.
    Paste {
        #[serde(default)]
        route: Option<RouteId>,
        #[serde(default)]
        fragment: Fragment,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        library: Option<String>,
        #[serde(default)]
        at: Option<NodeId>,
        #[serde(default)]
        axis: Axis,
    },
    /// The whole graph.
    Replace {
        #[serde(default)]
        route: Option<RouteId>,
        document: RouteGraph,
    },
    /// The graph requests use when nothing else names one.
    SetDefault { route: RouteId },
    /// The graph a harness uses; `null` follows the default again.
    BindHarness {
        harness: String,
        #[serde(default)]
        route: Option<RouteId>,
    },
    /// (A session) Moves the session to `instance` from its next user turn; without one, lets
    /// the graph choose again.
    Rebind {
        #[serde(default)]
        instance: Option<ProviderId>,
    },
    /// (A session) Drops the session's tuned graph.
    ResetOverlay,
    /// (A session) Runs the session on graph `route`; `null` lets the bindings choose again.
    UseRoute {
        #[serde(default)]
        route: Option<RouteId>,
    },
    /// (A session) Makes the session's tuned graph again from the graph it was copied from, as
    /// that graph is now, replaying the edits that made it.
    RebaseOverlay,
    #[serde(other)]
    Unknown,
}

impl Op {
    /// The graph a node-level edit names.
    #[must_use]
    pub const fn route(&self) -> Option<&RouteId> {
        match self {
            Self::SetRoute { route, .. }
            | Self::Add { route, .. }
            | Self::Remove { route, .. }
            | Self::Move { route, .. }
            | Self::Update { route, .. }
            | Self::Wrap { route, .. }
            | Self::Unwrap { route, .. }
            | Self::Paste { route, .. }
            | Self::Replace { route, .. } => route.as_ref(),
            Self::CreateRoute { .. }
            | Self::DeleteRoute { .. }
            | Self::SetDefault { .. }
            | Self::BindHarness { .. }
            | Self::Rebind { .. }
            | Self::ResetOverlay
            | Self::UseRoute { .. }
            | Self::RebaseOverlay
            | Self::Unknown => None,
        }
    }

    /// Edits only a session's own routing.
    #[must_use]
    pub const fn is_session_only(&self) -> bool {
        matches!(
            self,
            Self::Rebind { .. } | Self::ResetOverlay | Self::UseRoute { .. } | Self::RebaseOverlay
        )
    }

    /// Edits the routing configuration as a whole.
    #[must_use]
    pub const fn is_config_only(&self) -> bool {
        matches!(
            self,
            Self::CreateRoute { .. }
                | Self::DeleteRoute { .. }
                | Self::SetDefault { .. }
                | Self::BindHarness { .. }
        )
    }
}

/// Graph-level settings to set.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GraphPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred: Option<ProviderId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_unknown_model: Option<UnknownModel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qualified: Option<bool>,
}

/// Graph-level settings to unset.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphField {
    Preferred,
    OnUnknownModel,
    #[serde(other)]
    Unknown,
}

/// Node settings to set. `kind` switches between pool and chain.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct NodePatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<NodeKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_weights: Option<BTreeMap<String, u32>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<When>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub optimization: Option<OptimizationPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<ProviderId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models: Option<ModelRule>,
    /// (A graph node) The graph it stands for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<RouteId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_members: Option<AutoMembers>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub select: Option<Select>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stick: Option<Stick>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failover: Option<When>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when_all_cooling: Option<AllCooling>,
    #[serde(default, rename = "return", skip_serializing_if = "Option::is_none")]
    pub return_policy: Option<ReturnPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_attempts: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_failover_ms: Option<u64>,
}

/// Node settings to unset.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeField {
    Label,
    Weight,
    ModelWeights,
    When,
    Optimization,
    Models,
    AutoMembers,
    Select,
    Stick,
    Failover,
    WhenAllCooling,
    Return,
    MaxAttempts,
    MaxFailoverMs,
    #[serde(other)]
    Unknown,
}

/// What an edit did besides the obvious.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpEffect {
    /// Nodes it created (top level of a paste or wrap included).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub created: Vec<NodeId>,
    /// Settings a node lost because its new place cannot have them (`node.field`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dropped: Vec<String>,
    /// Graphs it changed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routes: Vec<RouteId>,
}

impl OpEffect {
    fn drop_field(&mut self, node: &NodeId, field: &str) {
        self.dropped.push(format!("{node}.{field}"));
    }

    fn touch(&mut self, route: &RouteId) {
        if !self.routes.contains(route) {
            self.routes.push(route.clone());
        }
    }

    fn absorb(&mut self, other: Self) {
        self.created.extend(other.created);
        self.dropped.extend(other.dropped);
        for route in other.routes {
            self.touch(&route);
        }
    }
}

/// Why an edit was refused. The configuration is unchanged.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum OpError {
    #[error("unknown operation")]
    UnknownOp,
    #[error("this operation needs \"route\"")]
    MissingRoute,
    #[error("unknown route `{0}`")]
    UnknownRoute(RouteId),
    #[error("route `{0}` already exists")]
    RouteExists(RouteId),
    #[error("route `{route}` is still used by {users}")]
    RouteInUse { route: RouteId, users: String },
    #[error("unknown node `{0}`")]
    UnknownNode(NodeId),
    #[error("node `{0}` is not a pool or a chain")]
    NotAContainer(NodeId),
    #[error("the root node cannot be removed or moved")]
    RootLocked,
    #[error("node `{0}` cannot move into itself")]
    IntoOwnSubtree(NodeId),
    #[error("node id `{0}` is already used")]
    NodeIdTaken(NodeId),
    #[error("nodes to wrap must be siblings")]
    WrapAcrossParents,
    #[error("nothing to wrap")]
    NothingToWrap,
    #[error("only a pool or a chain can wrap nodes")]
    WrapKind,
    #[error("only a pool can become a chain and back")]
    KindChange,
    #[error("the fragment holds no node")]
    EmptyFragment,
    #[error("no fragment is saved as `{0}`")]
    UnknownFragment(String),
    #[error("`{0}` is not a harness")]
    UnknownHarness(String),
    #[error("this operation edits a session; open a session changeset")]
    SessionOnly,
    #[error("this operation edits the routing configuration; open a config changeset")]
    ConfigOnly,
    #[error("the root can only be unwrapped when it holds exactly one node")]
    UnwrapRoot,
    #[error("instance `{0}` is not in the session's graph")]
    InstanceNotInGraph(ProviderId),
    #[error("the session has no tuned graph")]
    NoOverlay,
    #[error("edit {index} of the tuned graph no longer applies: {source}")]
    OverlayReplay {
        index: usize,
        #[source]
        source: Box<OpError>,
    },
}

/// Applies `op` to the routing configuration.
pub fn apply_config_op(config: &mut RoutingConfig, op: &Op) -> Result<OpEffect, OpError> {
    let mut effect = OpEffect::default();
    match op {
        Op::CreateRoute {
            id,
            name,
            from,
            root,
        } => {
            if config.graphs.contains_key(id) {
                return Err(OpError::RouteExists(id.clone()));
            }
            let mut graph = match (from, root) {
                (Some(source), _) => {
                    let mut copy = config
                        .graphs
                        .get(source)
                        .cloned()
                        .ok_or_else(|| OpError::UnknownRoute(source.clone()))?;
                    copy.id = id.clone();
                    copy.revision = 0;
                    copy.name = name
                        .clone()
                        .unwrap_or_else(|| format!("{} copy", copy.name));
                    copy
                }
                (None, Some(root)) => {
                    let mut graph = RouteGraph::empty(id.clone(), name.clone().unwrap_or_default());
                    graph.root = root.clone();
                    graph
                }
                (None, None) => RouteGraph::empty(id.clone(), name.clone().unwrap_or_default()),
            };
            let mut alloc = IdAllocator::default();
            assign_ids(&mut graph.root, &mut alloc)?;
            normalize_tree(&mut graph.root, &mut effect);
            config.graphs.insert(id.clone(), graph);
            effect.touch(id);
        }
        Op::DeleteRoute { id } => {
            if !config.graphs.contains_key(id) {
                return Err(OpError::UnknownRoute(id.clone()));
            }
            let mut users = config.harnesses_of(id);
            if &config.bindings.default == id {
                users.insert(0, "the default binding".to_owned());
            }
            users.extend(
                config
                    .graphs_referring_to(id)
                    .into_iter()
                    .map(|graph| format!("graph {graph}")),
            );
            if !users.is_empty() {
                return Err(OpError::RouteInUse {
                    route: id.clone(),
                    users: users.join(", "),
                });
            }
            config.graphs.remove(id);
            effect.touch(id);
        }
        Op::SetDefault { route } => {
            if !config.graphs.contains_key(route) {
                return Err(OpError::UnknownRoute(route.clone()));
            }
            config.bindings.default = route.clone();
        }
        Op::BindHarness { harness, route } => {
            let harness = harness.trim();
            if !is_known_harness(harness) {
                return Err(OpError::UnknownHarness(harness.to_owned()));
            }
            match route {
                Some(route) => {
                    if !config.graphs.contains_key(route) {
                        return Err(OpError::UnknownRoute(route.clone()));
                    }
                    config
                        .bindings
                        .harness
                        .insert(harness.to_owned(), route.clone());
                }
                None => {
                    config.bindings.harness.remove(harness);
                }
            }
        }
        Op::Rebind { .. } | Op::ResetOverlay | Op::UseRoute { .. } | Op::RebaseOverlay => {
            return Err(OpError::SessionOnly);
        }
        Op::Unknown => return Err(OpError::UnknownOp),
        Op::SetRoute { .. }
        | Op::Add { .. }
        | Op::Remove { .. }
        | Op::Move { .. }
        | Op::Update { .. }
        | Op::Wrap { .. }
        | Op::Unwrap { .. }
        | Op::Paste { .. }
        | Op::Replace { .. } => {
            let route = op.route().ok_or(OpError::MissingRoute)?.clone();
            let graph = config
                .graphs
                .get_mut(&route)
                .ok_or_else(|| OpError::UnknownRoute(route.clone()))?;
            effect.absorb(apply_graph_op(graph, op)?);
            effect.touch(&route);
        }
    }
    Ok(effect)
}

/// Applies a node-level `op` to `graph` (its `route` is the caller's business).
pub fn apply_graph_op(graph: &mut RouteGraph, op: &Op) -> Result<OpEffect, OpError> {
    let mut effect = OpEffect::default();
    match op {
        Op::SetRoute { set, clear, .. } => {
            if let Some(name) = &set.name {
                graph.name = name.trim().to_owned();
            }
            if let Some(preferred) = &set.preferred {
                graph.preferred = Some(preferred.clone());
            }
            if let Some(mode) = set.on_unknown_model {
                graph.on_unknown_model = Some(mode);
            }
            if let Some(qualified) = set.qualified {
                graph.catalog.qualified = qualified;
            }
            for field in clear {
                match field {
                    GraphField::Preferred => graph.preferred = None,
                    GraphField::OnUnknownModel => graph.on_unknown_model = None,
                    GraphField::Unknown => {}
                }
            }
        }
        Op::Add {
            parent,
            index,
            node,
            ..
        } => {
            let mut node = node.clone();
            let mut alloc = IdAllocator::for_graph(graph);
            assign_ids(&mut node, &mut alloc)?;
            normalize_tree(&mut node, &mut effect);
            effect.created.push(node.id.clone());
            insert_into(graph, parent, *index, node, &mut effect)?;
        }
        Op::Remove { node, .. } => {
            let (_, parent, _) = take_node(graph, node)?;
            normalize_at(graph, &parent, &mut effect);
        }
        Op::Move {
            node,
            parent,
            index,
            ..
        } => {
            let moving = graph
                .find(node)
                .ok_or_else(|| OpError::UnknownNode(node.clone()))?;
            if graph.root.id == *node {
                return Err(OpError::RootLocked);
            }
            if moving.contains(parent) {
                return Err(OpError::IntoOwnSubtree(node.clone()));
            }
            if !graph.find(parent).is_some_and(Node::is_container) {
                return Err(graph.find(parent).map_or_else(
                    || OpError::UnknownNode(parent.clone()),
                    |_| OpError::NotAContainer(parent.clone()),
                ));
            }
            let (taken, old_parent, old_slot) = take_node(graph, node)?;
            let index = match (index, &old_parent == parent) {
                (Some(i), true) if *i > old_slot => Some(i.saturating_sub(1)),
                (other, _) => *other,
            };
            insert_into(graph, parent, index, taken, &mut effect)?;
            normalize_at(graph, &old_parent, &mut effect);
        }
        Op::Update {
            node, set, clear, ..
        } => {
            let target = graph
                .find_mut(node)
                .ok_or_else(|| OpError::UnknownNode(node.clone()))?;
            update_node(target, set, clear, &mut effect)?;
        }
        Op::Wrap {
            nodes, kind, id, ..
        } => wrap(graph, nodes, *kind, id.as_ref(), &mut effect)?,
        Op::Unwrap { node, .. } => unwrap(graph, node, &mut effect)?,
        Op::Paste {
            fragment,
            library,
            at,
            axis,
            ..
        } => {
            // The coordinator puts a saved fragment in place of its name before applying.
            if fragment.nodes.is_empty()
                && let Some(name) = library
            {
                return Err(OpError::UnknownFragment(name.clone()));
            }
            paste(graph, fragment, at.as_ref(), *axis, &mut effect)?;
        }
        Op::Replace { document, .. } => {
            let mut document = document.clone();
            document.id = graph.id.clone();
            document.revision = graph.revision;
            let mut alloc = IdAllocator::default();
            assign_ids(&mut document.root, &mut alloc)?;
            normalize_tree(&mut document.root, &mut effect);
            *graph = document;
        }
        Op::CreateRoute { .. }
        | Op::DeleteRoute { .. }
        | Op::SetDefault { .. }
        | Op::BindHarness { .. } => return Err(OpError::ConfigOnly),
        Op::Rebind { .. } | Op::ResetOverlay | Op::UseRoute { .. } | Op::RebaseOverlay => {
            return Err(OpError::SessionOnly);
        }
        Op::Unknown => return Err(OpError::UnknownOp),
    }
    effect.touch(&graph.id);
    Ok(effect)
}

/// Gives unset ids fresh ones and claims the rest; a taken id is an error.
fn assign_ids(node: &mut Node, alloc: &mut IdAllocator) -> Result<(), OpError> {
    let mut taken = None;
    node.visit_mut(&mut |n| {
        if n.id.is_unset() {
            n.id = alloc.fresh();
        } else if !alloc.claim(&n.id) && taken.is_none() {
            taken = Some(n.id.clone());
        }
    });
    taken.map_or(Ok(()), |id| Err(OpError::NodeIdTaken(id)))
}

/// Removes `id` from its parent: the node, the parent's id and the node's former position.
fn take_node(graph: &mut RouteGraph, id: &NodeId) -> Result<(Node, NodeId, usize), OpError> {
    let path = graph
        .root
        .path_to(id)
        .ok_or_else(|| OpError::UnknownNode(id.clone()))?;
    let Some((&slot, parent_path)) = path.split_last() else {
        return Err(OpError::RootLocked);
    };
    let parent = graph
        .root
        .at_path_mut(parent_path)
        .ok_or_else(|| OpError::UnknownNode(id.clone()))?;
    let parent_id = parent.id.clone();
    let children = parent
        .children_mut()
        .ok_or_else(|| OpError::NotAContainer(parent_id.clone()))?;
    if slot >= children.len() {
        return Err(OpError::UnknownNode(id.clone()));
    }
    Ok((children.remove(slot), parent_id, slot))
}

/// Inserts `node` into `parent` at `index` (the end by default); returns the position.
fn insert_into(
    graph: &mut RouteGraph,
    parent: &NodeId,
    index: Option<usize>,
    mut node: Node,
    effect: &mut OpEffect,
) -> Result<usize, OpError> {
    let target = graph
        .find_mut(parent)
        .ok_or_else(|| OpError::UnknownNode(parent.clone()))?;
    let kind = target.kind;
    let children = target
        .children_mut()
        .ok_or_else(|| OpError::NotAContainer(parent.clone()))?;
    let at = index.unwrap_or(children.len()).min(children.len());
    fit(&mut node, kind, effect);
    children.insert(at, node);
    normalize_chain(target, effect);
    Ok(at)
}

/// Drops the settings `node` cannot keep under a parent of `kind`.
fn fit(node: &mut Node, kind: NodeKind, effect: &mut OpEffect) {
    match kind {
        NodeKind::Pool => {
            if node.when.take().is_some() {
                effect.drop_field(&node.id, "when");
            }
        }
        NodeKind::Chain => {
            if node.weight.take().is_some() {
                effect.drop_field(&node.id, "weight");
            }
            if !node.model_weights.is_empty() {
                node.model_weights.clear();
                effect.drop_field(&node.id, "model_weights");
            }
        }
        NodeKind::Instance | NodeKind::Route | NodeKind::Unknown => {}
    }
}

/// A chain's first stage has no condition; every other stage needs one (quota by default).
fn normalize_chain(node: &mut Node, effect: &mut OpEffect) {
    if node.kind != NodeKind::Chain {
        return;
    }
    for (i, stage) in node.stages.iter_mut().enumerate() {
        if i == 0 {
            if stage.when.take().is_some() {
                effect.drop_field(&stage.id, "when");
            }
        } else if stage.when.is_none() {
            stage.when = Some(When::on(vec![ErrorClass::QuotaExhausted]));
        }
    }
}

fn normalize_at(graph: &mut RouteGraph, id: &NodeId, effect: &mut OpEffect) {
    if let Some(node) = graph.find_mut(id) {
        normalize_chain(node, effect);
    }
}

fn normalize_tree(node: &mut Node, effect: &mut OpEffect) {
    let mut drops = Vec::new();
    node.visit_mut(&mut |n| {
        let mut local = OpEffect::default();
        normalize_chain(n, &mut local);
        if n.kind == NodeKind::Pool {
            for member in &mut n.members {
                if member.when.take().is_some() {
                    local.drop_field(&member.id, "when");
                }
            }
        }
        drops.extend(local.dropped);
    });
    effect.dropped.extend(drops);
}

fn update_node(
    node: &mut Node,
    set: &NodePatch,
    clear: &[NodeField],
    effect: &mut OpEffect,
) -> Result<(), OpError> {
    if let Some(kind) = set.kind
        && kind != node.kind
    {
        match (node.kind, kind) {
            (NodeKind::Pool, NodeKind::Chain) => {
                node.kind = NodeKind::Chain;
                node.stages = std::mem::take(&mut node.members);
                for stage in &mut node.stages {
                    fit(stage, NodeKind::Chain, effect);
                }
                normalize_chain(node, effect);
            }
            (NodeKind::Chain, NodeKind::Pool) => {
                node.kind = NodeKind::Pool;
                node.members = std::mem::take(&mut node.stages);
                for member in &mut node.members {
                    fit(member, NodeKind::Pool, effect);
                }
            }
            _ => return Err(OpError::KindChange),
        }
    }
    macro_rules! assign {
        ($($field:ident),*) => {
            $(if let Some(value) = &set.$field {
                node.$field = Some(value.clone());
            })*
        };
    }
    assign!(
        label,
        weight,
        when,
        optimization,
        instance,
        route,
        auto_members,
        select,
        stick,
        failover,
        when_all_cooling,
        return_policy,
        max_attempts,
        max_failover_ms
    );
    if let Some(weights) = &set.model_weights {
        node.model_weights = weights.clone();
    }
    if let Some(models) = &set.models {
        node.models = models.clone();
    }
    for field in clear {
        match field {
            NodeField::Label => node.label = None,
            NodeField::Weight => node.weight = None,
            NodeField::ModelWeights => node.model_weights.clear(),
            NodeField::When => node.when = None,
            NodeField::Optimization => node.optimization = None,
            NodeField::Models => node.models = ModelRule::default(),
            NodeField::AutoMembers => node.auto_members = None,
            NodeField::Select => node.select = None,
            NodeField::Stick => node.stick = None,
            NodeField::Failover => node.failover = None,
            NodeField::WhenAllCooling => node.when_all_cooling = None,
            NodeField::Return => node.return_policy = None,
            NodeField::MaxAttempts => node.max_attempts = None,
            NodeField::MaxFailoverMs => node.max_failover_ms = None,
            NodeField::Unknown => {}
        }
    }
    Ok(())
}

fn wrap(
    graph: &mut RouteGraph,
    nodes: &[NodeId],
    kind: NodeKind,
    id: Option<&NodeId>,
    effect: &mut OpEffect,
) -> Result<(), OpError> {
    if !matches!(kind, NodeKind::Pool | NodeKind::Chain) {
        return Err(OpError::WrapKind);
    }
    let Some(first) = nodes.first() else {
        return Err(OpError::NothingToWrap);
    };
    let mut alloc = IdAllocator::for_graph(graph);
    let container_id = match id {
        Some(id) if alloc.claim(id) => id.clone(),
        Some(id) => return Err(OpError::NodeIdTaken(id.clone())),
        None => alloc.fresh(),
    };
    effect.created.push(container_id.clone());
    if nodes.len() == 1 && graph.root.id == *first {
        let old_root = std::mem::replace(&mut graph.root, Node::blank(kind));
        graph.root.id = container_id;
        if let Some(children) = graph.root.children_mut() {
            children.push(old_root);
        }
        normalize_chain(&mut graph.root, effect);
        return Ok(());
    }
    let parent = graph
        .parent_of(first)
        .map(|(p, _)| p.id.clone())
        .ok_or_else(|| {
            if graph.find(first).is_some() {
                OpError::RootLocked
            } else {
                OpError::UnknownNode(first.clone())
            }
        })?;
    let mut slots = Vec::with_capacity(nodes.len());
    for node in nodes {
        match graph.parent_of(node) {
            Some((p, slot)) if p.id == parent => slots.push(slot),
            Some(_) => return Err(OpError::WrapAcrossParents),
            None => return Err(OpError::UnknownNode(node.clone())),
        }
    }
    slots.sort_unstable();
    slots.dedup();
    let at = slots.first().copied().unwrap_or(0);
    let mut taken = Vec::with_capacity(slots.len());
    {
        let parent_node = graph
            .find_mut(&parent)
            .ok_or_else(|| OpError::UnknownNode(parent.clone()))?;
        let children = parent_node
            .children_mut()
            .ok_or_else(|| OpError::NotAContainer(parent.clone()))?;
        for &slot in slots.iter().rev() {
            if slot < children.len() {
                taken.push(children.remove(slot));
            }
        }
    }
    taken.reverse();
    let mut container = Node::blank(kind);
    container.id = container_id;
    if let Some(head) = taken.first_mut() {
        container.weight = head.weight.take();
        container.model_weights = std::mem::take(&mut head.model_weights);
        container.when = head.when.take();
    }
    for mut child in taken {
        fit(&mut child, kind, effect);
        if let Some(children) = container.children_mut() {
            children.push(child);
        }
    }
    normalize_chain(&mut container, effect);
    insert_into(graph, &parent, Some(at), container, effect)?;
    Ok(())
}

fn unwrap(graph: &mut RouteGraph, id: &NodeId, effect: &mut OpEffect) -> Result<(), OpError> {
    if graph.root.id == *id {
        if !graph.root.is_container() {
            return Err(OpError::NotAContainer(id.clone()));
        }
        let children = graph
            .root
            .children_mut()
            .map(std::mem::take)
            .unwrap_or_default();
        let mut children = children.into_iter();
        return match (children.next(), children.next()) {
            (Some(mut only), None) => {
                only.when = None;
                only.weight = None;
                only.model_weights.clear();
                graph.root = only;
                Ok(())
            }
            (first, second) => {
                let restored: Vec<Node> = first.into_iter().chain(second).chain(children).collect();
                if let Some(slot) = graph.root.children_mut() {
                    *slot = restored;
                }
                Err(OpError::UnwrapRoot)
            }
        };
    }
    if !graph.find(id).is_some_and(Node::is_container) {
        return Err(graph.find(id).map_or_else(
            || OpError::UnknownNode(id.clone()),
            |_| OpError::NotAContainer(id.clone()),
        ));
    }
    let (mut container, parent, slot) = take_node(graph, id)?;
    let mut children = container
        .children_mut()
        .map(std::mem::take)
        .unwrap_or_default();
    if let Some(head) = children.first_mut() {
        if head.weight.is_none() {
            head.weight = container.weight.take();
        }
        if head.when.is_none() {
            head.when = container.when.take();
        }
    }
    for (offset, child) in children.into_iter().enumerate() {
        insert_into(
            graph,
            &parent,
            Some(slot.saturating_add(offset)),
            child,
            effect,
        )?;
    }
    normalize_at(graph, &parent, effect);
    Ok(())
}

fn paste(
    graph: &mut RouteGraph,
    fragment: &Fragment,
    at: Option<&NodeId>,
    axis: Axis,
    effect: &mut OpEffect,
) -> Result<(), OpError> {
    if fragment.nodes.is_empty() {
        return Err(OpError::EmptyFragment);
    }
    let mut fragment = fragment.clone();
    let mut alloc = IdAllocator::for_graph(graph);
    let top = fragment.renumber(&mut alloc);
    effect.created.extend(top);
    let mut nodes = fragment.nodes;
    for node in &mut nodes {
        normalize_tree(node, effect);
    }
    let target = at.cloned().unwrap_or_else(|| first_stage(&graph.root));
    if graph.find(&target).is_none() {
        return Err(OpError::UnknownNode(target));
    }
    match axis {
        Axis::Inside => {
            for node in nodes {
                insert_into(graph, &target, None, node, effect)?;
            }
        }
        Axis::Horizontal | Axis::Unknown => {
            let pool = match graph.parent_of(&target) {
                Some((parent, slot)) if parent.kind == NodeKind::Pool => {
                    let parent = parent.id.clone();
                    for (offset, node) in nodes.into_iter().enumerate() {
                        let index = slot.saturating_add(offset).saturating_add(1);
                        insert_into(graph, &parent, Some(index), node, effect)?;
                    }
                    return Ok(());
                }
                _ if graph
                    .find(&target)
                    .is_some_and(|n| n.kind == NodeKind::Pool) =>
                {
                    target
                }
                _ => {
                    let container = alloc.fresh();
                    wrap(
                        graph,
                        std::slice::from_ref(&target),
                        NodeKind::Pool,
                        Some(&container),
                        effect,
                    )?;
                    graph
                        .parent_of(&target)
                        .map(|(p, _)| p.id.clone())
                        .ok_or_else(|| OpError::UnknownNode(target.clone()))?
                }
            };
            for node in nodes {
                insert_into(graph, &pool, None, node, effect)?;
            }
        }
        Axis::Vertical => {
            let stage = if nodes.len() == 1 {
                nodes.into_iter().next().ok_or(OpError::EmptyFragment)?
            } else {
                let mut pool = Node::blank(NodeKind::Pool);
                pool.id = alloc.fresh();
                effect.created.push(pool.id.clone());
                for mut node in nodes {
                    fit(&mut node, NodeKind::Pool, effect);
                    pool.members.push(node);
                }
                pool
            };
            match enclosing_stage(graph, &target) {
                Some((chain, slot)) => {
                    insert_into(graph, &chain, Some(slot.saturating_add(1)), stage, effect)?;
                }
                None => {
                    let root = graph.root.id.clone();
                    let container = alloc.fresh();
                    wrap(graph, &[root], NodeKind::Chain, Some(&container), effect)?;
                    let chain = graph.root.id.clone();
                    insert_into(graph, &chain, None, stage, effect)?;
                }
            }
        }
    }
    Ok(())
}

/// Where a paste without a target goes: the first stage of a root chain, else the root.
fn first_stage(root: &Node) -> NodeId {
    match root.kind {
        NodeKind::Chain => root
            .stages
            .first()
            .map_or_else(|| root.id.clone(), |s| s.id.clone()),
        NodeKind::Pool | NodeKind::Instance | NodeKind::Route | NodeKind::Unknown => {
            root.id.clone()
        }
    }
}

/// The nearest chain above `id` and the stage of it that holds `id`.
fn enclosing_stage(graph: &RouteGraph, id: &NodeId) -> Option<(NodeId, usize)> {
    let path = graph.root.path_to(id)?;
    for depth in (0..path.len()).rev() {
        let parent = graph.root.at_path(path.get(..depth)?)?;
        if parent.kind == NodeKind::Chain {
            return Some((parent.id.clone(), *path.get(depth)?));
        }
    }
    None
}
