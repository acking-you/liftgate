//! Navigating a graph's tree.

use std::collections::BTreeSet;

use liftgate_types::provider::ProviderId;
use liftgate_types::route::RouteId;

use crate::ids::NodeId;
use crate::model::{Node, NodeKind, RouteGraph};

impl Node {
    /// The members of a pool or the stages of a chain; nothing for a leaf.
    #[must_use]
    pub fn children(&self) -> &[Self] {
        match self.kind {
            NodeKind::Pool => &self.members,
            NodeKind::Chain => &self.stages,
            NodeKind::Instance | NodeKind::Route | NodeKind::Unknown => &[],
        }
    }

    pub fn children_mut(&mut self) -> Option<&mut Vec<Self>> {
        match self.kind {
            NodeKind::Pool => Some(&mut self.members),
            NodeKind::Chain => Some(&mut self.stages),
            NodeKind::Instance | NodeKind::Route | NodeKind::Unknown => None,
        }
    }

    #[must_use]
    pub const fn is_container(&self) -> bool {
        matches!(self.kind, NodeKind::Pool | NodeKind::Chain)
    }

    /// Visits this node and every node below it, depth first, with its depth (this node is 0).
    pub fn visit<'a, F: FnMut(&'a Self, usize)>(&'a self, f: &mut F) {
        self.visit_at(0, f);
    }

    fn visit_at<'a, F: FnMut(&'a Self, usize)>(&'a self, depth: usize, f: &mut F) {
        f(self, depth);
        for child in self.children() {
            child.visit_at(depth.saturating_add(1), f);
        }
    }

    /// Visits this node and every node below it, depth first, mutably.
    pub fn visit_mut<F: FnMut(&mut Self)>(&mut self, f: &mut F) {
        f(self);
        if let Some(children) = self.children_mut() {
            for child in children {
                child.visit_mut(f);
            }
        }
    }

    /// Child indices from this node down to `id`; empty for this node itself.
    #[must_use]
    pub fn path_to(&self, id: &NodeId) -> Option<Vec<usize>> {
        if &self.id == id {
            return Some(Vec::new());
        }
        self.children().iter().enumerate().find_map(|(i, child)| {
            child.path_to(id).map(|mut rest| {
                rest.insert(0, i);
                rest
            })
        })
    }

    #[must_use]
    pub fn at_path(&self, path: &[usize]) -> Option<&Self> {
        path.iter()
            .try_fold(self, |node, &i| node.children().get(i))
    }

    pub fn at_path_mut(&mut self, path: &[usize]) -> Option<&mut Self> {
        let mut node = self;
        for &i in path {
            node = node.children_mut()?.get_mut(i)?;
        }
        Some(node)
    }

    #[must_use]
    pub fn find(&self, id: &NodeId) -> Option<&Self> {
        self.at_path(&self.path_to(id)?)
    }

    pub fn find_mut(&mut self, id: &NodeId) -> Option<&mut Self> {
        let path = self.path_to(id)?;
        self.at_path_mut(&path)
    }

    /// This node and every node below it.
    #[must_use]
    pub fn count(&self) -> usize {
        let mut n = 0usize;
        self.visit(&mut |_, _| n = n.saturating_add(1));
        n
    }

    /// Container levels on the longest path down from here (a leaf has none).
    #[must_use]
    pub fn container_depth(&self) -> usize {
        if !self.is_container() {
            return 0;
        }
        self.children()
            .iter()
            .map(Self::container_depth)
            .max()
            .unwrap_or(0)
            .saturating_add(1)
    }

    /// The instances of the leaves at and below this node.
    #[must_use]
    pub fn instances(&self) -> BTreeSet<ProviderId> {
        let mut out = BTreeSet::new();
        self.visit(&mut |node, _| {
            if node.kind == NodeKind::Instance
                && let Some(instance) = &node.instance
            {
                out.insert(instance.clone());
            }
        });
        out
    }

    /// The graphs `route` nodes at and below this node stand for.
    #[must_use]
    pub fn references(&self) -> BTreeSet<RouteId> {
        let mut out = BTreeSet::new();
        self.visit(&mut |node, _| {
            if node.kind == NodeKind::Route
                && let Some(route) = &node.route
            {
                out.insert(route.clone());
            }
        });
        out
    }

    /// Whether `id` is this node or below it.
    #[must_use]
    pub fn contains(&self, id: &NodeId) -> bool {
        self.path_to(id).is_some()
    }
}

impl RouteGraph {
    /// The graphs this graph's `route` nodes stand for.
    #[must_use]
    pub fn references(&self) -> BTreeSet<RouteId> {
        self.root.references()
    }

    #[must_use]
    pub fn find(&self, id: &NodeId) -> Option<&Node> {
        self.root.find(id)
    }

    pub fn find_mut(&mut self, id: &NodeId) -> Option<&mut Node> {
        self.root.find_mut(id)
    }

    /// The parent of `id` and the index of `id` in it; `None` for the root or an unknown id.
    #[must_use]
    pub fn parent_of(&self, id: &NodeId) -> Option<(&Node, usize)> {
        let path = self.root.path_to(id)?;
        let (&last, parent_path) = path.split_last()?;
        Some((self.root.at_path(parent_path)?, last))
    }

    /// Leaves of `instance`, in tree order.
    #[must_use]
    pub fn leaves_of(&self, instance: &ProviderId) -> Vec<NodeId> {
        let mut out = Vec::new();
        self.root.visit(&mut |node, _| {
            if node.kind == NodeKind::Instance && node.instance.as_ref() == Some(instance) {
                out.push(node.id.clone());
            }
        });
        out
    }
}
