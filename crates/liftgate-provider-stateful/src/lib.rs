//! Shared stateful JSON-RPC 2.0 stdio process supervision and dialect adapters.

pub mod adapters;
pub mod codebuddy;
pub mod omp;
pub mod pi;
pub use liftgate_process_group as job;
pub mod pool;
pub mod stdio_rpc;

#[cfg(test)]
mod tests;
