//! Typed errors for Liftgate Sidebar installation, verification, and launching.

use std::io;
use std::path::PathBuf;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum SidebarInstallError {
    #[error("invalid sidebar release URL or unexpected download host")]
    InvalidUrl,
    #[error("invalid sidebar release metadata: {0}")]
    Metadata(serde_json::Error),
    #[error("release server returned the same page twice")]
    RepeatedPage,
    #[error("timed out looking up sidebar releases")]
    Timeout,
    #[error("quit the sidebar or wait for another installation to finish, then try again")]
    InUse,
    #[error("the installed sidebar changed during the download. Check its status and try again")]
    Changed,
    #[error("unexpected files in the sidebar install directory at {0}")]
    Unmanaged(PathBuf),
    #[error(transparent)]
    State(#[from] liftgate_state_file::StateFileError),
    #[error("invalid GitHub repository slug `{raw}` (expected `owner/repo`)")]
    InvalidRepo { raw: String },
    #[error("invalid release target triple `{raw}`")]
    InvalidTarget { raw: String },
    #[error("invalid release tag `{raw}`")]
    InvalidTag { raw: String },
    #[error(
        "no GitHub release in `{repo}` publishes a Liftgate Sidebar bundle for target `{target}`"
    )]
    NoMatchingRelease { repo: String, target: String },
    #[error("release `{tag}` has no checksums file (`SHA256SUMS`)")]
    MissingChecksumsAsset { tag: String },
    #[error("checksums file for `{tag}` does not contain a SHA-256 entry for `{asset}`")]
    MissingChecksum { tag: String, asset: String },
    #[error("SHA-256 checksum mismatch for `{asset}`: expected `{expected}`, got `{actual}`")]
    ChecksumMismatch {
        asset: String,
        expected: String,
        actual: String,
    },
    #[error("archive `{asset}` is missing required application files for `{target}`")]
    MissingExecutable { asset: String, target: String },
    #[error("failed to extract archive `{asset}`: {source}")]
    ExtractFailed { asset: String, source: io::Error },
    #[error("sidebar installer stopped unexpectedly: {0}")]
    Worker(#[from] tokio::task::JoinError),
    #[error("Liftgate Sidebar is not installed yet (run `lg install sidebar`)")]
    NotInstalled,
    #[error("failed to launch Liftgate Sidebar at `{path}`: {source}")]
    LaunchFailed { path: PathBuf, source: io::Error },
    #[error("filesystem error at `{path}`: {source}")]
    Io { path: PathBuf, source: io::Error },
    #[error("network or transfer error: {0}")]
    Transfer(#[from] liftgate_upgrade::Error),
    #[error("{0}")]
    Core(#[from] liftgate_core::error::CliError),
}
