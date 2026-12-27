//! Shared stateful JSON-RPC 2.0 stdio process supervision and dialect adapters.

pub mod adapters;
pub mod claude;
pub mod codebuddy;
pub mod grok;
pub mod omp;
pub mod pi;
pub use liftgate_process_group as job;
pub mod pool;
mod sessions;
pub mod shared;
pub mod stdio_rpc;

#[cfg(test)]
mod tests;
