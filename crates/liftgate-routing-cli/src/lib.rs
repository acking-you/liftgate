//! The routing commands of the `lg` CLI.
//!
//! [`route`]: `lg route` (graphs, bindings, changesets, history, rollback, compare, fragments,
//! settings), `lg session`, `lg trace` and `lg cooldown`. Each works through a running gateway's
//! routing API, or on the local `routing/` state when no gateway runs, and returns an outcome
//! the CLI renders. [`agent`]: `lg guide`, printed from the operation registry, and `lg mcp`,
//! the stdio bridge to the gateway's MCP endpoint. [`gateway`] makes their calls to a gateway;
//! [`error`] says why a command failed and what to do about it.

#![forbid(unsafe_code)]

pub mod agent;
pub mod error;
pub mod gateway;
pub mod render;
pub mod route;
