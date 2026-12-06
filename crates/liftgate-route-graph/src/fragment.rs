//! Copied pieces of a graph: what the clipboard, `paste` and the fragment library carry.

use serde::{Deserialize, Serialize};

use crate::ids::{IdAllocator, NodeId};
use crate::model::Node;

/// Marks a clipboard text as a Liftgate fragment.
pub const FRAGMENT_MARKER: &str = "liftgate.route-fragment";

fn marker() -> String {
    FRAGMENT_MARKER.to_owned()
}

const fn version_one() -> u32 {
    1
}

/// Nodes copied with their subtrees and the attributes they had in their parent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Fragment {
    #[serde(default = "marker")]
    pub liftgate: String,
    #[serde(default = "version_one")]
    pub version: u32,
    pub nodes: Vec<Node>,
}

impl Default for Fragment {
    fn default() -> Self {
        Self::of(Vec::new())
    }
}

impl Fragment {
    #[must_use]
    pub fn of(nodes: Vec<Node>) -> Self {
        Self {
            liftgate: marker(),
            version: 1,
            nodes,
        }
    }

    /// Gives every node a new id: a paste always makes new nodes. Returns the new top-level ids.
    pub(crate) fn renumber(&mut self, alloc: &mut IdAllocator) -> Vec<NodeId> {
        let mut top = Vec::with_capacity(self.nodes.len());
        for node in &mut self.nodes {
            node.visit_mut(&mut |n| n.id = alloc.fresh());
            top.push(node.id.clone());
        }
        top
    }
}

/// Where pasted nodes go relative to the node they are pasted at.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Axis {
    /// Beside it, as members of the same pool.
    #[default]
    Horizontal,
    /// Below the stage it is in, as new stages.
    Vertical,
    /// Into it, when it is a pool or a chain.
    Inside,
    #[serde(other)]
    Unknown,
}
