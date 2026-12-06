//! The tree surgery edits share: taking a node out, putting one in, wrapping, unwrapping and
//! pasting, and the settings a node keeps or loses in its new place.

use super::{OpEffect, OpError};
use crate::error_class::ErrorClass;
use crate::fragment::{Axis, Fragment};
use crate::ids::{IdAllocator, NodeId};
use crate::model::{Node, NodeKind, RouteGraph, When};

/// Removes `id` from its parent: the node, the parent's id and the node's former position.
pub(super) fn take_node(
    graph: &mut RouteGraph,
    id: &NodeId,
) -> Result<(Node, NodeId, usize), OpError> {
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
pub(super) fn insert_into(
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
pub(super) fn fit(node: &mut Node, kind: NodeKind, effect: &mut OpEffect) {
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
pub(super) fn normalize_chain(node: &mut Node, effect: &mut OpEffect) {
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

pub(super) fn normalize_at(graph: &mut RouteGraph, id: &NodeId, effect: &mut OpEffect) {
    if let Some(node) = graph.find_mut(id) {
        normalize_chain(node, effect);
    }
}

pub(super) fn normalize_tree(node: &mut Node, effect: &mut OpEffect) {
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

pub(super) fn wrap(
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

pub(super) fn unwrap(
    graph: &mut RouteGraph,
    id: &NodeId,
    effect: &mut OpEffect,
) -> Result<(), OpError> {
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

pub(super) fn paste(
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
