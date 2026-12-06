//! Node identifiers and their allocation.

use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Longest node id a document may carry.
pub const MAX_NODE_ID_BYTES: usize = 64;

/// Why a string is not a [`NodeId`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum NodeIdError {
    #[error("node id must not be empty")]
    Empty,
    #[error("node id exceeds {MAX_NODE_ID_BYTES} bytes")]
    TooLong,
    #[error(
        "node id must start with an ASCII letter or digit and contain only letters, digits, '_', '-', '.' or ':'"
    )]
    InvalidCharacters,
}

/// A node's identifier: unique within its graph and kept across edits, so a session's bindings
/// survive commits. Unset (empty) only in edit input, where it is assigned.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct NodeId(Arc<str>);

impl NodeId {
    /// Validates `raw` (trimmed).
    pub fn try_new(raw: impl AsRef<str>) -> Result<Self, NodeIdError> {
        let raw = raw.as_ref().trim();
        let Some((first, rest)) = raw.as_bytes().split_first() else {
            return Err(NodeIdError::Empty);
        };
        if raw.len() > MAX_NODE_ID_BYTES {
            return Err(NodeIdError::TooLong);
        }
        let tail_ok = |b: &u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':');
        if !first.is_ascii_alphanumeric() || !rest.iter().all(tail_ok) {
            return Err(NodeIdError::InvalidCharacters);
        }
        Ok(Self(Arc::from(raw)))
    }

    /// The id of a builtin graph's root.
    #[must_use]
    pub fn root() -> Self {
        Self(Arc::from("root"))
    }

    /// An id the compiler makes up (an automatic member `<pool>.<instance>`); never written to a
    /// document, so it may exceed the length a document allows.
    #[must_use]
    pub(crate) fn synthetic(raw: String) -> Self {
        Self(Arc::from(raw))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Edit input left it out; the operation assigns one.
    #[must_use]
    pub fn is_unset(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for NodeId {
    type Error = NodeIdError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::try_new(value)
    }
}

impl From<NodeId> for String {
    fn from(value: NodeId) -> Self {
        value.0.as_ref().to_owned()
    }
}

/// Hands out ids not yet used in a graph: `n1`, `n2`, …
#[derive(Debug, Default)]
pub struct IdAllocator {
    used: HashSet<String>,
    next: u64,
}

impl IdAllocator {
    /// Allocates around the ids `graph` already uses.
    #[must_use]
    pub fn for_graph(graph: &crate::RouteGraph) -> Self {
        let mut alloc = Self::default();
        graph.root.visit(&mut |node, _| {
            alloc.note(&node.id);
        });
        alloc
    }

    fn note(&mut self, id: &NodeId) {
        if id.is_unset() {
            return;
        }
        if let Some(n) = id
            .as_str()
            .strip_prefix('n')
            .and_then(|d| d.parse::<u64>().ok())
        {
            self.next = self.next.max(n.saturating_add(1));
        }
        self.used.insert(id.as_str().to_owned());
    }

    /// Records `id` as used; `false` when another node already has it.
    pub fn claim(&mut self, id: &NodeId) -> bool {
        if self.used.contains(id.as_str()) {
            return false;
        }
        self.note(id);
        true
    }

    /// A new id no node of the graph uses.
    pub fn fresh(&mut self) -> NodeId {
        loop {
            let n = self.next.max(1);
            self.next = n.saturating_add(1);
            let candidate = format!("n{n}");
            if self.used.insert(candidate.clone()) {
                return NodeId(Arc::from(candidate));
            }
        }
    }
}
