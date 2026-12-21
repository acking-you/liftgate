//! Independent preparation and acceptance of the pinned Liftgate coding tasks.
mod exchange;
mod grade;
pub mod process;
mod workspace;
pub use exchange::{pack, write_results};
pub use grade::{Outcome, sandbox};
pub use workspace::{Source, Work};

use liftgate_bench_core::Invalid;
use liftgate_executable_path::canonicalize_clean;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("File or executable unavailable. Check the repository, PATH and workspace permissions")]
    Io(#[from] std::io::Error),
    #[error("Cannot safely create an output file")]
    Write(#[from] liftgate_state_file::StateFileError),
    #[error("Invalid benchmark fixture data")]
    Format(#[from] serde_json::Error),
    #[error("Invalid task metadata")]
    Toml(#[from] toml::ser::Error),
    #[error("A command returned non-UTF-8 data")]
    Encoding(#[from] std::string::FromUtf8Error),
    #[error(transparent)]
    Invalid(#[from] Invalid),
    #[error("Unable to supervise a child process")]
    Child(#[from] liftgate_process_group::ProcessGroupError),
    #[error("Child pipe unavailable")]
    Pipe,
    #[error("Process output exceeded 4 MiB")]
    OutputLimit,
    #[error("Client or verifier time limit exceeded")]
    Timeout,
    #[error(
        "{name} failed (exit {code:?}). Check the pinned repository, dependencies and toolchain"
    )]
    Process { name: String, code: Option<i32> },
    #[error("Expected a new output directory")]
    Exists,
    #[error("Pinned submodule missing. Run git submodule update --init --recursive")]
    Submodules,
    #[error("Missing fixture or mismatched source preimage")]
    Fixture,
    #[error("Install Bun to prepare and verify Web tasks")]
    Bun,
    #[error("Install codex sandbox or set BENCH_SANDBOX to an absolute executable")]
    Sandbox,
    #[error(
        "Offline build or verifier environment failed. Check sandbox, toolchain and locked dependencies"
    )]
    Environment,
}
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone)]
pub struct Settings {
    pub repo: PathBuf,
    pub vendor: PathBuf,
}
impl Settings {
    pub fn new(repo: &Path, cache: &Path) -> Self {
        let path = std::env::var_os("BENCH_VENDOR")
            .map(PathBuf::from)
            .unwrap_or_else(|| cache.join("vendor"));
        Self {
            repo: canonicalize_clean(repo),
            vendor: canonicalize_clean(&path),
        }
    }
}
pub const INSTALL_TIMEOUT: Duration = Duration::from_secs(1200);

fn checker(id: &str) -> Result<&'static str> {
    let source = include!(concat!(env!("OUT_DIR"), "/checks.rs"));
    Ok(source)
}
fn create_new(dir: &Path) -> Result<()> {
    if dir.try_exists()? {
        return Err(Error::Exists);
    }
    if let Some(parent) = dir.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::create_dir(dir)?;
    Ok(())
}
