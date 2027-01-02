//! Structural differences between two versions of the routing configuration, by node id.

use std::collections::BTreeMap;

use liftgate_types::route::RouteId;
use serde::{Deserialize, Serialize};

use crate::ids::NodeId;
use crate::model::{Node, RouteGraph, RoutingConfig};

/// How one graph changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphDiff {
    pub route: RouteId,
    pub change: GraphChange,
    /// Graph-level fields that changed (`name`, `preferred`, …).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<NodeId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<NodeId>,
    /// Nodes with another parent or position.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub moved: Vec<NodeId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed: Vec<NodeChange>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphChange {
    Added,
    Removed,
    Changed,
}

impl GraphDiff {
    fn new(route: RouteId, change: GraphChange) -> Self {
        Self {
            route,
            change,
            fields: Vec::new(),
            added: Vec::new(),
            removed: Vec::new(),
            moved: Vec::new(),
            changed: Vec::new(),
        }
    }
}

/// A node whose own settings changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeChange {
    pub node: NodeId,
    pub fields: Vec<String>,
}

/// A harness bound to another graph.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessChange {
    pub harness: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<RouteId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<RouteId>,
}

/// How the whole configuration changed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigDiff {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub graphs: Vec<GraphDiff>,
    /// The global default graph, before and after.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<(RouteId, RouteId)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub harness: Vec<HarnessChange>,
}

impl ConfigDiff {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.graphs.is_empty() && self.default.is_none() && self.harness.is_empty()
    }
}

struct Placed<'a> {
    node: &'a Node,
    parent: Option<&'a NodeId>,
    slot: usize,
}

fn index(graph: &RouteGraph) -> BTreeMap<&NodeId, Placed<'_>> {
    fn walk<'a>(
        node: &'a Node,
        parent: Option<&'a NodeId>,
        slot: usize,
        out: &mut BTreeMap<&'a NodeId, Placed<'a>>,
    ) {
        out.insert(&node.id, Placed { node, parent, slot });
        for (i, child) in node.children().iter().enumerate() {
            walk(child, Some(&node.id), i, out);
        }
    }
    let mut out = BTreeMap::new();
    walk(&graph.root, None, 0, &mut out);
    out
}

/// The settings of a node that differ, ignoring its children (their own entries cover them).
fn changed_fields(a: &Node, b: &Node) -> Vec<String> {
    // Every field is named, so a new one is compared here or left out on purpose: the id is
    // what nodes are matched by, and children are compared as nodes of their own.
    let Node {
        id: _,
        kind,
        label,
        weight,
        model_weights,
        when,
        optimization,
        instance,
        models,
        route,
        members: _,
        auto_members,
        select,
        stick,
        failover,
        when_all_cooling,
        max_online,
        stages: _,
        return_policy,
        max_attempts,
        max_failover_ms,
        extra,
    } = a;
    let mut out = Vec::new();
    let mut check = |field: &str, same: bool| {
        if !same {
            out.push(field.to_owned());
        }
    };
    check("kind", *kind == b.kind);
    check("label", *label == b.label);
    check("weight", *weight == b.weight);
    check("model_weights", *model_weights == b.model_weights);
    check("when", *when == b.when);
    check("optimization", *optimization == b.optimization);
    check("instance", *instance == b.instance);
    check("models", *models == b.models);
    check("route", *route == b.route);
    check("auto_members", *auto_members == b.auto_members);
    check("select", *select == b.select);
    check("stick", *stick == b.stick);
    check("failover", *failover == b.failover);
    check("when_all_cooling", *when_all_cooling == b.when_all_cooling);
    check("max_online", *max_online == b.max_online);
    check("return", *return_policy == b.return_policy);
    check("max_attempts", *max_attempts == b.max_attempts);
    check("max_failover_ms", *max_failover_ms == b.max_failover_ms);
    check("extra", *extra == b.extra);
    out
}

/// How `new` differs from `old`; `None` when they are the same.
#[must_use]
pub fn diff_graphs(old: Option<&RouteGraph>, new: Option<&RouteGraph>) -> Option<GraphDiff> {
    match (old, new) {
        (None, None) => None,
        (None, Some(graph)) => Some(GraphDiff::new(graph.id.clone(), GraphChange::Added)),
        (Some(graph), None) => Some(GraphDiff::new(graph.id.clone(), GraphChange::Removed)),
        (Some(old), Some(new)) => {
            let mut diff = GraphDiff::new(new.id.clone(), GraphChange::Changed);
            // Every field is named, so a new one is compared here or left out on purpose: the
            // id is the graph's key, the revision is what a commit bumps, and the root is
            // compared node by node below.
            let RouteGraph {
                id: _,
                name,
                revision: _,
                preferred,
                on_unknown_model,
                catalog,
                model_groups,
                root: _,
                extra,
            } = old;
            let mut field = |label: &str, same: bool| {
                if !same {
                    diff.fields.push(label.to_owned());
                }
            };
            field("name", *name == new.name);
            field("preferred", *preferred == new.preferred);
            field(
                "on_unknown_model",
                *on_unknown_model == new.on_unknown_model,
            );
            field("catalog", *catalog == new.catalog);
            let names: std::collections::BTreeSet<&String> =
                model_groups.keys().chain(new.model_groups.keys()).collect();
            for name in names {
                field(
                    &format!("model_groups.{name}"),
                    model_groups.get(name) == new.model_groups.get(name),
                );
            }
            field("extra", *extra == new.extra);
            let before = index(old);
            let after = index(new);
            for (id, placed) in &after {
                match before.get(id) {
                    None => diff.added.push((*id).clone()),
                    Some(prev) => {
                        if prev.parent != placed.parent || prev.slot != placed.slot {
                            diff.moved.push((*id).clone());
                        }
                        let fields = changed_fields(prev.node, placed.node);
                        if !fields.is_empty() {
                            diff.changed.push(NodeChange {
                                node: (*id).clone(),
                                fields,
                            });
                        }
                    }
                }
            }
            for id in before.keys() {
                if !after.contains_key(id) {
                    diff.removed.push((*id).clone());
                }
            }
            let unchanged = diff.fields.is_empty()
                && diff.added.is_empty()
                && diff.removed.is_empty()
                && diff.moved.is_empty()
                && diff.changed.is_empty();
            (!unchanged).then_some(diff)
        }
    }
}

/// How `new` differs from `old`.
#[must_use]
pub fn diff_configs(old: &RoutingConfig, new: &RoutingConfig) -> ConfigDiff {
    let mut out = ConfigDiff::default();
    let ids: std::collections::BTreeSet<&RouteId> =
        old.graphs.keys().chain(new.graphs.keys()).collect();
    for id in ids {
        if let Some(diff) = diff_graphs(old.graphs.get(id), new.graphs.get(id)) {
            out.graphs.push(diff);
        }
    }
    if old.bindings.default != new.bindings.default {
        out.default = Some((old.bindings.default.clone(), new.bindings.default.clone()));
    }
    let harnesses: std::collections::BTreeSet<&String> = old
        .bindings
        .harness
        .keys()
        .chain(new.bindings.harness.keys())
        .collect();
    for harness in harnesses {
        let from = old.bindings.harness.get(harness);
        let to = new.bindings.harness.get(harness);
        if from != to {
            out.harness.push(HarnessChange {
                harness: harness.clone(),
                from: from.cloned(),
                to: to.cloned(),
            });
        }
    }
    out
}
