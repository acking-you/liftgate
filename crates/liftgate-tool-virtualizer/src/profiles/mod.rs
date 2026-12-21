//! Built-in zero-cost [`crate::HarnessToolProfile`] implementations.

mod claude_code;
mod codex;
mod dsh;
mod generic;
mod omp;
mod opencode;
mod pi;

pub use claude_code::ClaudeCodeToolProfile;
pub use codex::CodexToolProfile;
pub(crate) use codex::CommandBatch;
pub use dsh::{DshCatalogPrepass, DshToolProfile};
pub use generic::GenericToolProfile;
pub use omp::OmpToolProfile;
pub use opencode::OpenCodeToolProfile;
pub use pi::PiToolProfile;
