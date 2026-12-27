//! Typed errors for Liftgate Sidebar installation, verification, and launching.

use std::io;
use std::path::PathBuf;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum SidebarInstallError {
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
    #[error("release `{tag}` has no checksums file (`SHA256SUMS` or `SHA256SUMS-sidebar`)")]
    MissingChecksumsAsset { tag: String },
    #[error("checksums file for `{tag}` does not contain a SHA-256 entry for `{asset}`")]
    MissingChecksum { tag: String, asset: String },
    #[error("SHA-256 checksum mismatch for `{asset}`: expected `{expected}`, got `{actual}`")]
    ChecksumMismatch {
        asset: String,
        expected: String,
        actual: String,
    },
    #[error("unsafe path `{entry}` in archive `{asset}`")]
    UnsafeArchivePath { asset: String, entry: String },
    #[error("archive `{asset}` is missing expected sidebar executable for `{target}`")]
    MissingExecutable { asset: String, target: String },
    #[error("failed to extract archive `{asset}`: {message}")]
    ExtractFailed { asset: String, message: String },
    #[error("Liftgate Sidebar is not installed yet (run `lg sidebar install`)")]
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
