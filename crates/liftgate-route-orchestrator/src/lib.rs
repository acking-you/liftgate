//! Routes requests through compiled route graphs.
//!
//! [`Plan`] walks a [`CompiledGraph`](liftgate_route_graph::CompiledGraph) for one request: pins and session bindings first, then
//! the graph's preferred instance for a model nothing serves, then each pool's policy. When an
//! attempt fails before its first byte, the nearest pool whose `failover` or chain whose next
//! stage's `when` accepts the failure takes the request over. Every decision goes into the
//! trace. [`Health`] keeps the cooldowns of instances that failed, shared by every graph.
//! Pure and synchronous: no async runtime, HTTP or I/O.

#![forbid(unsafe_code)]

mod health;
mod plan;

pub use health::{Cooldown, Health, MAX_COOLDOWNS, UNTIL_CLEARED_MS, cooldown_until};
pub use plan::{Failure, NoRoute, OnlineLimit, OnlineMember, Pick, Plan, PlanRequest};

#[cfg(test)]
mod tests;
