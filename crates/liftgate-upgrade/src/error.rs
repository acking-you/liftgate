use std::path::PathBuf;
use thiserror::Error;

/// Structured validation failure for self-upgrade CLI arguments.
#[derive(Debug, Error)]
pub enum UpgradeInputError {
    #[error("refusing non-HTTPS download URL `{url}`")]
    NonHttpsUrl { url: String },

    #[error("repository `{repo}` must be in `owner/name` format")]
    InvalidRepoFormat { repo: String },

    #[error("invalid GitHub repository slug `{repo}`")]
    InvalidRepoSlug { repo: String },

    #[error("invalid release version or tag `{tag}`")]
    InvalidReleaseTag { tag: String },

    #[error("invalid target triple `{target}`")]
    InvalidTargetTriple { target: String },
}

/// Structured network or external download-tool failure.
#[derive(Debug, Error)]
pub enum TransferError {
    #[error("upstream returned HTTP {status}")]
    HttpStatus { status: u16 },

    #[error("transfer timed out")]
    TimedOut,

    #[error("failed to spawn `{tool}`")]
    SpawnTool {
        tool: &'static str,
        #[source]
        source: std::io::Error,
    },

    #[error("`{tool}` stdout pipe was unavailable")]
    MissingStdoutPipe { tool: &'static str },

    #[error("I/O error communicating with `{tool}`")]
    ToolIo {
        tool: &'static str,
        #[source]
        source: std::io::Error,
    },

    #[error("`{tool}` exited with {status}")]
    ToolExitStatus {
        tool: &'static str,
        status: std::process::ExitStatus,
    },

    #[error("`{tool}` failed: {stderr}")]
    ToolStderr { tool: &'static str, stderr: String },

    #[error("no HTTPS download utility (`curl`, `wget`, or `fetch`) was found on PATH")]
    NoHttpsDownloadTool,

    #[error("payload exceeded {limit_mib} MiB safety limit")]
    PayloadTooLarge { limit_mib: u64 },

    #[error("invalid JSON response payload")]
    InvalidJson {
        #[from]
        source: serde_json::Error,
    },

    #[error("could not resolve latest release tag from GitHub redirect")]
    MissingReleaseRedirectTag,

    #[error("loopback HTTP {op} failed")]
    LoopbackIo {
        op: &'static str,
        #[source]
        source: std::io::Error,
    },

    #[error("malformed HTTP response header")]
    MalformedHttpHeader,

    #[error("HTTP response header exceeded safety limit")]
    HttpHeaderTooLarge,
}

/// Structured archive, manifest, extraction, or smoke-check failure.
#[derive(Debug, Error)]
pub enum ArchiveError {
    #[error("`SHA256SUMS` for `{tag}` did not contain an entry for `{asset}`")]
    MissingChecksumEntry { tag: String, asset: String },

    #[error("malformed release manifest JSON")]
    MalformedManifestJson {
        #[from]
        source: serde_json::Error,
    },

    #[error("manifest is missing valid version, URL, or 128-character SHA-512 hex digest")]
    InvalidManifestFields,

    #[error("corrupt ZIP archive")]
    CorruptZip {
        #[source]
        source: zip::result::ZipError,
    },

    #[error("failed reading ZIP entry #{index}")]
    ZipEntry {
        index: usize,
        #[source]
        source: zip::result::ZipError,
    },

    #[error("corrupt tar.gz archive")]
    CorruptTarGz {
        #[source]
        source: std::io::Error,
    },

    #[error("corrupt tar entry")]
    CorruptTarEntry {
        #[source]
        source: std::io::Error,
    },

    #[error("invalid tar entry path")]
    InvalidTarEntryPath {
        #[source]
        source: std::io::Error,
    },

    #[error("decompression failed")]
    Decompress {
        #[source]
        source: std::io::Error,
    },

    #[error("extracted binary exceeded {limit_mib} MiB safety limit")]
    ExtractedBinaryTooLarge { limit_mib: u64 },

    #[error("archive did not contain expected executable `{expected}`")]
    MissingExecutable { expected: String },

    #[error("staged binary `--version` smoke check timed out")]
    SmokeCheckTimeout,

    #[error("staged binary failed to execute on this host")]
    SmokeCheckExec {
        #[source]
        source: std::io::Error,
    },

    #[error("staged binary `--version` exited with {status}: {stderr}")]
    SmokeCheckFailed {
        status: std::process::ExitStatus,
        stderr: String,
    },

    #[error("downloaded `agy` binary failed `--version` smoke check")]
    AgySmokeCheckFailed,
}

#[derive(Debug, Error)]
pub enum Error {
    #[error("filesystem operation failed at `{}`", path.display())]
    StateIo {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("invalid upgrade parameter")]
    InvalidInput {
        #[from]
        source: UpgradeInputError,
    },

    #[error("failed to query or download release from `{url}`")]
    Network {
        url: String,
        #[source]
        source: TransferError,
    },

    #[error("release `{tag}` has no prebuilt archive for target `{target}`")]
    UnsupportedTarget { tag: String, target: String },

    #[error("SHA-256 verification failed for `{asset}` (expected `{expected}`, got `{actual}`)")]
    ChecksumMismatch {
        asset: String,
        expected: String,
        actual: String,
    },

    #[error("failed to verify or unpack release archive `{asset}`")]
    Archive {
        asset: String,
        #[source]
        source: ArchiveError,
    },

    #[error("permission denied replacing `{}`", path.display())]
    PermissionDenied {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error(
        "in-place binary self-upgrade is not supported when running inside {bundle_kind} (`{}`); download the latest desktop package from `{release_url}` instead",
        exe_path.display()
    )]
    PackagedBundle {
        bundle_kind: &'static str,
        exe_path: PathBuf,
        release_url: String,
    },
}
