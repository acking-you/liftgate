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
    let mut out = Vec::new();
    let mut check = |name: &str, same: bool| {
        if !same {
            out.push(name.to_owned());
        }
    };
    check("kind", a.kind == b.kind);
    check("label", a.label == b.label);
    check("weight", a.weight == b.weight);
    check("model_weights", a.model_weights == b.model_weights);
    check("when", a.when == b.when);
    check("optimization", a.optimization == b.optimization);
    check("instance", a.instance == b.instance);
    check("models", a.models == b.models);
    check("route", a.route == b.route);
    check("auto_members", a.auto_members == b.auto_members);
    check("select", a.select == b.select);
    check("stick", a.stick == b.stick);
    check("failover", a.failover == b.failover);
    check("when_all_cooling", a.when_all_cooling == b.when_all_cooling);
    check("return", a.return_policy == b.return_policy);
    check("max_attempts", a.max_attempts == b.max_attempts);
    check("max_failover_ms", a.max_failover_ms == b.max_failover_ms);
    check("extra", a.extra == b.extra);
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
            let mut field = |name: &str, same: bool| {
                if !same {
                    diff.fields.push(name.to_owned());
                }
            };
            field("name", old.name == new.name);
            field("preferred", old.preferred == new.preferred);
            field(
                "on_unknown_model",
                old.on_unknown_model == new.on_unknown_model,
            );
            field("catalog", old.catalog == new.catalog);
            field("extra", old.extra == new.extra);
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
