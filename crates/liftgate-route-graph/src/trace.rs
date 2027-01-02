//! The record of how one request was routed: which graph, what each pool and chain decided,
//! every attempt and every move. Never carries prompt content or credentials.

use liftgate_types::provider::ProviderId;
use serde::{Deserialize, Serialize};

use crate::error_class::ErrorClass;
use crate::ids::NodeId;

/// One request's routing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RouteTrace {
    pub id: String,
    pub started_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    /// The model the request asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The telemetry task of the turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    pub graph: TraceGraphRef,
    #[serde(default)]
    pub steps: Vec<TraceStep>,
    pub result: TraceResult,
}

impl RouteTrace {
    /// The instances the request went to, in order.
    pub fn attempted(&self) -> impl Iterator<Item = &ProviderId> {
        self.steps.iter().filter_map(|step| match step {
            TraceStep::Attempt { instance, .. } => Some(instance),
            _ => None,
        })
    }
}

/// The graph a request was routed with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceGraphRef {
    /// The graph's id; `instance:<id>` for a request that named an instance.
    pub id: String,
    pub revision: u64,
    /// The session's own tuned copy.
    #[serde(default)]
    pub overlay: bool,
    pub source: RouteSource,
}

/// Why a request used its graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteSource {
    /// `/p/<spec>` in the path.
    Path,
    /// The `x-liftgate-provider` header.
    Header,
    /// The session's tuned copy.
    Overlay,
    /// The graph the session was moved to.
    Session,
    /// The graph the request's harness is bound to.
    Harness,
    /// The global default graph.
    Default,
    #[serde(other)]
    Unknown,
}

impl RouteSource {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Path => "path",
            Self::Header => "header",
            Self::Overlay => "overlay",
            Self::Session => "session",
            Self::Harness => "harness",
            Self::Default => "default",
            Self::Unknown => "unknown",
        }
    }
}

/// One decision or event while routing a request.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum TraceStep {
    /// No instance of the graph serves the requested model.
    UnknownModel {
        model: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        preferred: Option<ProviderId>,
        rejected: bool,
    },
    /// A chain chose the stage the request starts on.
    Stage {
        node: NodeId,
        stage: u8,
        /// Stages passed over because nothing in them can take the request.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        skipped: Vec<u8>,
    },
    /// A pool chose a member.
    Pool {
        node: NodeId,
        decision: PoolDecision,
        chosen: NodeId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        instance: Option<ProviderId>,
        /// The weighted draw, out of the candidates' total weight.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        roll: Option<u64>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        candidates: Vec<TraceCandidate>,
    },
    /// The request went to an instance.
    Attempt {
        node: NodeId,
        instance: ProviderId,
        /// The model served, when the leaf maps the requested one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        outcome: AttemptOutcome,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<ErrorClass>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        first_byte_ms: Option<u64>,
        elapsed_ms: u64,
    },
    /// A context budget decision, without request text, tool input or file names.
    Spill {
        instance: String,
        event: liftgate_types::telemetry::SpillEvent,
        /// Present on overflow groups. Original and inline byte counts are totals.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        occurrences: Option<u64>,
    },
    /// The attempt's account came online under its pool's limit, after others went offline or
    /// after waiting for one of them.
    Online {
        instance: ProviderId,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        offline: Vec<ProviderId>,
        waited_ms: u64,
    },
    /// A failed request moved on.
    Failover {
        /// The pool or chain that took it over.
        node: NodeId,
        via: FailoverVia,
        error: ErrorClass,
        /// The member or stage it moved to.
        to: NodeId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cooldown_until_ms: Option<u64>,
    },
    /// An instance was passed over for new sessions after a failure nothing took over.
    Cooldown {
        instance: ProviderId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        error: ErrorClass,
        until_ms: u64,
    },
    #[serde(other)]
    Unknown,
}

/// What took a failed request over.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailoverVia {
    /// Another member of the same pool.
    Pool,
    /// A lower stage of a chain.
    Chain,
    #[serde(other)]
    Unknown,
}

impl FailoverVia {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pool => "pool",
            Self::Chain => "chain",
            Self::Unknown => "unknown",
        }
    }
}

/// How a pool decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PoolDecision {
    /// The member the session sticks to.
    Sticky,
    /// The member a rebind fixed the session to.
    Pinned,
    Weighted,
    Priority,
    LeastBusy,
    Quota,
    /// Every candidate was cooling down: the one whose cooldown ends first.
    Soonest,
    /// The model is served nowhere: the graph's preferred instance.
    Preferred,
    /// Another member after a failure.
    Failover,
    #[serde(other)]
    Unknown,
}

impl PoolDecision {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sticky => "sticky",
            Self::Pinned => "pinned",
            Self::Weighted => "weighted",
            Self::Priority => "priority",
            Self::LeastBusy => "least_busy",
            Self::Quota => "quota",
            Self::Soonest => "soonest",
            Self::Preferred => "preferred",
            Self::Failover => "failover",
            Self::Unknown => "unknown",
        }
    }
}

/// A member a pool considered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceCandidate {
    pub node: NodeId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<ProviderId>,
    pub weight: u32,
    pub status: CandidateStatus,
}

/// Whether a member could take the request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateStatus {
    Eligible,
    Cooling,
    NotReady,
    NoModel,
    Tried,
    ZeroWeight,
    /// A pool or chain with nothing that can take the request.
    Unavailable,
    #[serde(other)]
    Unknown,
}

/// How an attempt went.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptOutcome {
    /// Its first event arrived: the turn streams from it.
    Ok,
    Failed,
    #[serde(other)]
    Unknown,
}

/// How the request ended up.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceResult {
    pub status: TraceStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<ProviderId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorClass>,
    pub duration_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraceStatus {
    /// Still choosing or waiting for a first byte.
    Running,
    /// Streaming from an instance.
    Ok,
    /// Every attempt failed.
    Failed,
    /// Nothing could take the request.
    Rejected,
    #[serde(other)]
    Unknown,
}

impl TraceStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Ok => "ok",
            Self::Failed => "failed",
            Self::Rejected => "rejected",
            Self::Unknown => "unknown",
        }
    }
}
