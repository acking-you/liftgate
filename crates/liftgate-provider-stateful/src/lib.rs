//! Shared stateful JSON-RPC 2.0 stdio process supervision and dialect adapters.

pub mod adapters;
pub use liftgate_process_group as job;
pub mod pool;
pub mod stdio_rpc;

#[cfg(test)]
mod tests;
