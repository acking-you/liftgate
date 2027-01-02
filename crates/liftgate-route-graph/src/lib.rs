//! Route graphs: the documents that orchestrate Liftgate's provider instances.
//!
//! A graph is a tree whose leaves are instances (`providers.json` entries). A **pool** places its
//! members side by side: its model catalog is the union of theirs, a model several members serve
//! is shared out by weight, and a session keeps the member it started on. A **chain** stacks its
//! stages: a request that fails before its first byte on a condition the next stage's `when`
//! lists moves down to that stage. Either kind nests inside the other, and a **route** node
//! puts another graph in its place, expanded when the graph is compiled.
//!
//! This crate holds the document types, validation, the edit operations a changeset applies
//! (copy and paste included), structural diffs and the compiled snapshot requests are routed
//! with. Pure: no async runtime, HTTP or I/O.

#![forbid(unsafe_code)]

mod compile;
mod diff;
mod directory;
mod error_class;
mod fragment;
mod ids;
mod model;
mod ops;
mod session;
mod trace;
mod validate;
mod walk;

pub use compile::{
    CKind, CNode, CompiledGraph, CompiledGroup, GroupServe, leaf_serves, split_qualified_model,
};
pub use diff::{
    ConfigDiff, GraphChange, GraphDiff, HarnessChange, NodeChange, diff_configs, diff_graphs,
};
#[cfg(any(test, feature = "test-support"))]
pub use directory::StaticDirectory;
pub use directory::{InstanceDirectory, Presence};
pub use error_class::{AutoCooldown, ErrorClass};
pub use fragment::{Axis, FRAGMENT_MARKER, Fragment};
pub use ids::{IdAllocator, MAX_NODE_ID_BYTES, NodeId, NodeIdError};
pub use model::{
    AllCooling, AutoMembers, AutoSource, Bindings, CatalogOptions, CooldownScope, CooldownSpec,
    DEFAULT_MAX_ATTEMPTS, DEFAULT_MAX_FAILOVER_MS, GroupMember, HARNESSES, MAX_DEPTH,
    MAX_EXPANDED_NODES, MAX_GRAPHS, MAX_GROUP_MEMBERS, MAX_MODEL_GROUPS, MAX_NODES,
    MAX_REFERENCE_DEPTH, MAX_SLOW_START_MS, MAX_STAGES, MIN_SLOW_START_MS, ModelGroup,
    ModelListing, ModelRule, Node, NodeKind, ReturnPolicy, RouteGraph, RoutingConfig, Select,
    Stick, UnknownModel, When, is_known_harness, normalize_harness,
};
pub use ops::{
    GraphField, GraphPatch, NodeField, NodePatch, Op, OpEffect, OpError, apply_config_op,
    apply_graph_op,
};
pub use session::SessionRoute;
pub use trace::{
    AttemptOutcome, CandidateStatus, FailoverVia, PoolDecision, RouteSource, RouteTrace,
    TraceCandidate, TraceGraphRef, TraceResult, TraceStatus, TraceStep,
};
pub use validate::{
    Issue, IssueCode, IssueLevel, ValidationReport, validate_config, validate_graph,
    validate_graph_in,
};

pub use liftgate_types::route::RouteId;

#[cfg(test)]
mod tests;
