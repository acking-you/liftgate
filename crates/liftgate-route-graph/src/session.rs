//! What a session remembers about the graph it runs on.

use std::collections::BTreeMap;

use liftgate_types::provider::OptimizationPolicy;
use serde::{Deserialize, Serialize};

use crate::ids::NodeId;

/// A session's place in one graph.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionRoute {
    /// Pool → the member the session sticks to.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub bindings: BTreeMap<NodeId, NodeId>,
    /// Pool → the member someone fixed the session to (a rebind); wins over the pool's policy.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pins: BTreeMap<NodeId, NodeId>,
    /// Chain → the stage the session is on.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub stages: BTreeMap<NodeId, u8>,
    /// The optimization policy the session started with, so a later change of a default
    /// leaves the running session alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub optimization: Option<OptimizationPolicy>,
}

impl SessionRoute {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bindings.is_empty()
            && self.pins.is_empty()
            && self.stages.is_empty()
            && self.optimization.is_none()
    }
}
