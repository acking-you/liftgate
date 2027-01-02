//! The compiled, read-only form of a graph that requests are routed with: automatic members
//! expanded, every node in one indexed arena.

use std::collections::{BTreeMap, HashMap};

use liftgate_types::provider::{OptimizationPolicy, ProviderId};
use liftgate_types::route::RouteId;

use crate::ids::NodeId;
use crate::model::{
    AllCooling, MAX_EXPANDED_NODES, MAX_REFERENCE_DEPTH, ModelGroup, ModelListing, ModelRule, Node,
    NodeKind, ReturnPolicy, RouteGraph, Select, Stick, UnknownModel, When, pool_weight,
};

/// A compiled graph.
#[derive(Clone, Debug)]
pub struct CompiledGraph {
    /// The graph's id; `instance:<id>` for the one-instance graph of an explicit request.
    pub id: String,
    pub name: String,
    pub revision: u64,
    pub preferred: Option<ProviderId>,
    pub on_unknown_model: UnknownModel,
    pub listing: ModelListing,
    /// The graph's model groups, by name (a graph it refers to keeps its own to itself).
    groups: BTreeMap<String, CompiledGroup>,
    nodes: Vec<CNode>,
    index: HashMap<NodeId, usize>,
    /// Ids two compiled nodes share (an expanded node and a node of the document, say).
    duplicates: Vec<NodeId>,
    /// The distinct instances of the leaves, in tree order.
    instances: Vec<ProviderId>,
}

/// A model group as requests are routed with it: each instance once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledGroup {
    pub name: String,
    pub label: Option<String>,
    pub members: Vec<GroupServe>,
}

/// One member of a [`CompiledGroup`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupServe {
    pub instance: ProviderId,
    /// The model the instance serves the group with.
    pub model: String,
    pub weight: u32,
}

impl CompiledGroup {
    fn of(name: &str, group: &ModelGroup) -> Self {
        let mut members: Vec<GroupServe> = Vec::with_capacity(group.members.len());
        for member in &group.members {
            // The first entry of an instance counts; validation reports the others.
            if members.iter().any(|m| m.instance == member.instance) {
                continue;
            }
            members.push(GroupServe {
                instance: member.instance.clone(),
                model: member.model_for(name).to_owned(),
                weight: member.weight_or_default(),
            });
        }
        Self {
            name: name.to_owned(),
            label: group
                .label
                .as_deref()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_owned),
            members,
        }
    }

    /// The member on `instance`.
    #[must_use]
    pub fn member(&self, instance: &ProviderId) -> Option<&GroupServe> {
        self.members.iter().find(|m| &m.instance == instance)
    }

    /// What `node` weighs in its pool for a request of this group: a leaf weighs what its
    /// instance's member does (nothing when its instance is no member), a pool or chain its
    /// own weight for the group's name.
    #[must_use]
    pub fn weight_of(&self, node: &CNode) -> u32 {
        match node.instance() {
            Some(instance) => self.member(instance).map_or(0, |m| m.weight),
            None => node.weight_for(Some(&self.name)),
        }
    }
}

/// One node of a [`CompiledGraph`].
#[derive(Clone, Debug)]
pub struct CNode {
    pub id: NodeId,
    pub parent: Option<usize>,
    /// Position among the parent's children.
    pub slot: usize,
    pub weight: Option<u32>,
    pub model_weights: BTreeMap<String, u32>,
    pub when: Option<When>,
    pub optimization: Option<OptimizationPolicy>,
    /// The graph this node stands for, when it is a `route` node expanded in place.
    pub reference: Option<RouteId>,
    pub kind: CKind,
}

/// What a compiled node does.
#[derive(Clone, Debug)]
pub enum CKind {
    Instance {
        instance: ProviderId,
        models: ModelRule,
    },
    Pool {
        members: Vec<usize>,
        select: Select,
        stick: Stick,
        failover: Option<When>,
        all_cooling: AllCooling,
        max_online: Option<u8>,
    },
    Chain {
        stages: Vec<usize>,
        ret: ReturnPolicy,
        /// The budget set on the chain. A root chain without one takes the request's defaults;
        /// a nested one without one moves within the budget around it.
        max_attempts: Option<u8>,
        max_failover_ms: Option<u64>,
    },
    /// A kind this version does not know, a leaf without an instance, or a `route` node whose
    /// graph is missing, refers back to itself or nests too deep: never routed to.
    Inert,
}

/// What expanding `route` nodes needs: the graphs they may name, the instances of automatic
/// pools, and the graphs being expanded (a reference back into one of them takes nothing).
struct Expansion<'a> {
    graphs: &'a BTreeMap<RouteId, RouteGraph>,
    instances: &'a [ProviderId],
    stack: Vec<RouteId>,
}

impl CNode {
    /// The weight in the parent pool for `model`.
    #[must_use]
    pub fn weight_for(&self, model: Option<&str>) -> u32 {
        pool_weight(self.weight, &self.model_weights, model)
    }

    #[must_use]
    pub const fn instance(&self) -> Option<&ProviderId> {
        match &self.kind {
            CKind::Instance { instance, .. } => Some(instance),
            CKind::Pool { .. } | CKind::Chain { .. } | CKind::Inert => None,
        }
    }

    #[must_use]
    pub fn children(&self) -> &[usize] {
        match &self.kind {
            CKind::Pool { members, .. } => members,
            CKind::Chain { stages, .. } => stages,
            CKind::Instance { .. } | CKind::Inert => &[],
        }
    }
}

impl CompiledGraph {
    /// The arena index of the root.
    pub const ROOT: usize = 0;

    /// Compiles `graph` on its own (its `route` nodes take nothing); `instances` (in order)
    /// become the members of automatic pools and `preferred_fallback` the preferred instance
    /// when the graph names none.
    #[must_use]
    pub fn compile(
        graph: &RouteGraph,
        instances: &[ProviderId],
        preferred_fallback: Option<ProviderId>,
    ) -> Self {
        Self::compile_in(graph, &BTreeMap::new(), instances, preferred_fallback)
    }

    /// Compiles `graph`, expanding each `route` node into the graph of `graphs` it names, in
    /// place: that graph's root takes the node's place (with the node's id, weight and
    /// condition) and the nodes below it get ids prefixed with `<node>:`. A reference to a
    /// missing graph, one back into a graph being expanded, or one past
    /// [`MAX_REFERENCE_DEPTH`] or [`MAX_EXPANDED_NODES`] takes nothing.
    #[must_use]
    pub fn compile_in(
        graph: &RouteGraph,
        graphs: &BTreeMap<RouteId, RouteGraph>,
        instances: &[ProviderId],
        preferred_fallback: Option<ProviderId>,
    ) -> Self {
        let mut out = Self {
            id: graph.id.as_str().to_owned(),
            name: graph.name.clone(),
            revision: graph.revision,
            preferred: graph.preferred.clone().or(preferred_fallback),
            on_unknown_model: graph.unknown_model(),
            listing: graph.catalog.listing(),
            groups: graph
                .model_groups
                .iter()
                .map(|(name, group)| (name.clone(), CompiledGroup::of(name, group)))
                .collect(),
            nodes: Vec::new(),
            index: HashMap::new(),
            duplicates: Vec::new(),
            instances: Vec::new(),
        };
        let mut ctx = Expansion {
            graphs,
            instances,
            stack: vec![graph.id.clone()],
        };
        out.push(&graph.root, None, 0, "", &mut ctx);
        out.instances = out.collect_instances();
        out
    }

    /// The graph of a request that named `instance`: that instance alone.
    #[must_use]
    pub fn single(instance: &ProviderId) -> Self {
        let leaf = Node::instance(NodeId::root(), instance.clone());
        let mut out = Self {
            id: format!("instance:{instance}"),
            name: instance.as_str().to_owned(),
            revision: 0,
            preferred: Some(instance.clone()),
            on_unknown_model: UnknownModel::Preferred,
            listing: ModelListing::Split,
            groups: BTreeMap::new(),
            nodes: Vec::new(),
            index: HashMap::new(),
            duplicates: Vec::new(),
            instances: Vec::new(),
        };
        let graphs = BTreeMap::new();
        let mut ctx = Expansion {
            graphs: &graphs,
            instances: &[],
            stack: Vec::new(),
        };
        out.push(&leaf, None, 0, "", &mut ctx);
        out.instances = out.collect_instances();
        out
    }

    fn push(
        &mut self,
        node: &Node,
        parent: Option<usize>,
        slot: usize,
        prefix: &str,
        ctx: &mut Expansion<'_>,
    ) -> usize {
        let id = if prefix.is_empty() || node.id.is_unset() {
            node.id.clone()
        } else {
            NodeId::synthetic(format!("{prefix}{}", node.id))
        };
        let idx = self.nodes.len();
        self.nodes.push(CNode {
            id: id.clone(),
            parent,
            slot,
            weight: node.weight,
            model_weights: node.model_weights.clone(),
            when: node.when.clone(),
            optimization: node.optimization.clone(),
            reference: None,
            kind: CKind::Inert,
        });
        if !id.is_unset() {
            match self.index.entry(id.clone()) {
                std::collections::hash_map::Entry::Occupied(_) => self.duplicates.push(id.clone()),
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert(idx);
                }
            }
        }
        let kind = self.kind_of(node, idx, &id, prefix, ctx);
        if let Some(slot) = self.nodes.get_mut(idx) {
            slot.kind = kind;
        }
        idx
    }

    /// What `node`, compiled at `idx` under id `id`, does; its children are pushed with
    /// `prefix`.
    fn kind_of(
        &mut self,
        node: &Node,
        idx: usize,
        id: &NodeId,
        prefix: &str,
        ctx: &mut Expansion<'_>,
    ) -> CKind {
        match node.kind {
            NodeKind::Instance => match &node.instance {
                Some(instance) => CKind::Instance {
                    instance: instance.clone(),
                    models: node.models.clone(),
                },
                None => CKind::Inert,
            },
            NodeKind::Pool => {
                let mut members: Vec<usize> = node
                    .members
                    .iter()
                    .enumerate()
                    .map(|(i, child)| self.push(child, Some(idx), i, prefix, ctx))
                    .collect();
                if let Some(auto) = &node.auto_members {
                    let explicit = node
                        .members
                        .iter()
                        .filter_map(|m| m.instance.as_ref())
                        .cloned()
                        .collect::<Vec<_>>();
                    let instances = ctx.instances;
                    for instance in instances {
                        if auto.exclude.contains(instance) || explicit.contains(instance) {
                            continue;
                        }
                        let mut leaf = Node::instance(
                            NodeId::synthetic(format!("{id}.{instance}")),
                            instance.clone(),
                        );
                        leaf.weight = auto.weights.get(instance).copied();
                        let slot = members.len();
                        members.push(self.push(&leaf, Some(idx), slot, "", ctx));
                    }
                }
                CKind::Pool {
                    members,
                    select: node.select_or_default(),
                    stick: node.stick_or_default(),
                    failover: node.failover.clone(),
                    all_cooling: node.when_all_cooling.unwrap_or_default(),
                    max_online: node.max_online.map(|n| n.max(1)),
                }
            }
            NodeKind::Chain => CKind::Chain {
                stages: node
                    .stages
                    .iter()
                    .enumerate()
                    .map(|(i, child)| self.push(child, Some(idx), i, prefix, ctx))
                    .collect(),
                ret: node.return_policy.unwrap_or_default(),
                max_attempts: node.max_attempts.map(|n| n.max(1)),
                max_failover_ms: node.max_failover_ms,
            },
            NodeKind::Route => self.expand(node, idx, id, ctx),
            NodeKind::Unknown => CKind::Inert,
        }
    }

    /// A `route` node at `idx`: the root of the graph it names, in its place.
    fn expand(&mut self, node: &Node, idx: usize, id: &NodeId, ctx: &mut Expansion<'_>) -> CKind {
        let Some(route) = &node.route else {
            return CKind::Inert;
        };
        let refused = ctx.stack.contains(route)
            || ctx.stack.len() > MAX_REFERENCE_DEPTH
            || self.nodes.len() >= MAX_EXPANDED_NODES;
        let Some(target) = ctx.graphs.get(route).filter(|_| !refused) else {
            return CKind::Inert;
        };
        if let Some(slot) = self.nodes.get_mut(idx) {
            slot.reference = Some(route.clone());
            if slot.optimization.is_none() {
                slot.optimization = target.root.optimization.clone();
            }
        }
        ctx.stack.push(route.clone());
        let inner = format!("{id}:");
        let kind = self.kind_of(&target.root, idx, id, &inner, ctx);
        ctx.stack.pop();
        kind
    }

    /// Ids two compiled nodes share; empty for a graph without such a clash.
    #[must_use]
    pub fn duplicates(&self) -> &[NodeId] {
        &self.duplicates
    }

    #[must_use]
    pub fn nodes(&self) -> &[CNode] {
        &self.nodes
    }

    #[must_use]
    pub fn node(&self, idx: usize) -> Option<&CNode> {
        self.nodes.get(idx)
    }

    #[must_use]
    pub fn index_of(&self, id: &NodeId) -> Option<usize> {
        self.index.get(id).copied()
    }

    /// Indices from the root down to `idx`, both included.
    #[must_use]
    pub fn path_to(&self, idx: usize) -> Vec<usize> {
        let mut path = Vec::new();
        let mut cursor = Some(idx);
        while let Some(i) = cursor {
            path.push(i);
            cursor = self.nodes.get(i).and_then(|n| n.parent);
            if path.len() > self.nodes.len() {
                break;
            }
        }
        path.reverse();
        path
    }

    /// Leaves at and below `idx`, in tree order.
    #[must_use]
    pub fn leaves_under(&self, idx: usize) -> Vec<usize> {
        let mut out = Vec::new();
        let mut stack = vec![idx];
        while let Some(i) = stack.pop() {
            let Some(node) = self.nodes.get(i) else {
                continue;
            };
            match &node.kind {
                CKind::Instance { .. } => out.push(i),
                CKind::Pool { .. } | CKind::Chain { .. } => {
                    stack.extend(node.children().iter().rev().copied());
                }
                CKind::Inert => {}
            }
        }
        out
    }

    /// The distinct instances of the leaves at and below `idx`, in tree order.
    #[must_use]
    pub fn instances_under(&self, idx: usize) -> Vec<&ProviderId> {
        let mut out: Vec<&ProviderId> = Vec::new();
        for leaf in self.leaves_under(idx) {
            if let Some(instance) = self.nodes.get(leaf).and_then(CNode::instance)
                && !out.contains(&instance)
            {
                out.push(instance);
            }
        }
        out
    }

    /// The model group named `model`.
    #[must_use]
    pub fn group(&self, model: &str) -> Option<&CompiledGroup> {
        self.groups.get(model)
    }

    /// The model groups, by name.
    pub fn groups(&self) -> impl Iterator<Item = &CompiledGroup> {
        self.groups.values()
    }

    /// The distinct instances of the graph, in tree order.
    #[must_use]
    pub fn instances(&self) -> &[ProviderId] {
        &self.instances
    }

    fn collect_instances(&self) -> Vec<ProviderId> {
        self.instances_under(Self::ROOT)
            .into_iter()
            .cloned()
            .collect()
    }

    /// The pins and stages that send a session to the first leaf of `instance`: what a rebind
    /// commits. `None` when the graph has no such leaf.
    #[must_use]
    pub fn route_to_instance(
        &self,
        instance: &ProviderId,
    ) -> Option<(BTreeMap<NodeId, NodeId>, BTreeMap<NodeId, u8>)> {
        let leaf = self
            .leaves_under(Self::ROOT)
            .into_iter()
            .find(|&i| self.nodes.get(i).and_then(CNode::instance) == Some(instance))?;
        let path = self.path_to(leaf);
        let mut pins = BTreeMap::new();
        let mut stages = BTreeMap::new();
        for pair in path.windows(2) {
            let &[parent, child] = pair else {
                continue;
            };
            let (Some(parent), Some(child)) = (self.nodes.get(parent), self.nodes.get(child))
            else {
                continue;
            };
            match parent.kind {
                CKind::Pool { .. } => {
                    pins.insert(parent.id.clone(), child.id.clone());
                }
                CKind::Chain { .. } => {
                    stages.insert(
                        parent.id.clone(),
                        u8::try_from(child.slot).unwrap_or(u8::MAX),
                    );
                }
                CKind::Instance { .. } | CKind::Inert => {}
            }
        }
        Some((pins, stages))
    }
}

/// The model leaf `rule` serves for `model`, given whether the instance's catalog lists it
/// (`None` when the catalog is not known); `None` when the leaf does not take `model`.
#[must_use]
pub fn leaf_serves<'a>(
    rule: &'a ModelRule,
    native: Option<bool>,
    model: &'a str,
) -> Option<&'a str> {
    if let Some(mapped) = rule.map.get(model) {
        return Some(mapped);
    }
    let listed = match native {
        Some(listed) => listed,
        None => rule.only.iter().any(|m| m == model),
    };
    let allowed = (rule.only.is_empty() || rule.only.iter().any(|m| m == model))
        && !rule.except.iter().any(|m| m == model);
    if listed && allowed {
        return Some(model);
    }
    rule.map.get("*").map(String::as_str)
}

/// Splits `model@instance` when `instance` is one of `instances`; any other `@` is part of a
/// model id (a Vertex-style `model@version`, say).
#[must_use]
pub fn split_qualified_model<'m>(
    model: &'m str,
    instances: &[ProviderId],
) -> Option<(&'m str, ProviderId)> {
    let (base, suffix) = model.rsplit_once('@')?;
    if base.is_empty() {
        return None;
    }
    let instance = ProviderId::try_new(suffix).ok()?;
    instances.contains(&instance).then_some((base, instance))
}
