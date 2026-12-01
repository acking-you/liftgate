//! Self-upgrade command (`lg upgrade` / `liftgate upgrade`) backed by GitHub Releases.
//!
//! Security & reliability guarantees:
//! - Queries GitHub Releases REST API (`releases/latest` or `releases/tags/<tag>`) with
//!   automatic redirect fallback when unauthenticated REST API calls hit HTTP 403/429 rate limits.
//! - Strictly enforces `https://` for all non-loopback network traffic and passes any
//!   `GITHUB_TOKEN` / `GH_TOKEN` via `curl --config -` stdin so tokens never appear in `argv`.
//! - Verifies downloaded archives fail-closed against `SHA256SUMS` (and GitHub's native
//!   `sha256:` asset digest when present) before unpacking.
//! - Unpacks `.tar.gz` and `.zip` archives in pure safe Rust with strict per-file byte caps
//!   and filename-only matching (immune to `../` path traversal and symlink entries).
//! - Smoke-tests the staged binary (`--version`), gracefully stops & restarts any active
//!   managed background gateway daemon, and atomically replaces both `lg` and `liftgate`
//!   (with automatic rollback and Windows running-executable rename handling).

use std::cmp::Ordering;
use std::collections::VecDeque;
use std::ffi::OsStr;
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use tar::Archive;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, BufWriter};
use tokio::net::TcpStream;
use tokio::process::Command;
use tokio::sync::watch;
use tokio::time::timeout;
use uuid::Uuid;
use zip::ZipArchive;

use crate::cli::UpgradeArgs;
use crate::daemon;
use crate::error::{ArchiveError, CliError, TransferError, UpgradeInputError};
use crate::state::StatePaths;

const CURRENT_VERSION_RAW: &str = env!("CARGO_PKG_VERSION");
const COMPILE_TARGET: &str = env!("LIFTGATE_BUILD_TARGET");

const MAX_METADATA_BYTES: u64 = 2 * 1024 * 1024;
const MAX_ARCHIVE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_BINARY_EXTRACT_BYTES: u64 = 512 * 1024 * 1024;
const FETCH_METADATA_TIMEOUT: Duration = Duration::from_secs(25);
const FETCH_ARCHIVE_TIMEOUT: Duration = Duration::from_secs(600);
const BACKUP_MARKER: &str = ".old-upgrade";
const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(60);
const MAX_CURL_STDERR_BYTES: usize = 64 * 1024;
const MAX_HTTP_HEADER_FILE_BYTES: u64 = 256 * 1024;

/// High-level lifecycle stage of an active Liftgate self-upgrade or `agy` install/update.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferStage {
    Checking,
    Downloading,
    Verifying,
    Extracting,
    Testing,
    Installing,
}

impl TransferStage {
    /// Short human-readable stage title.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Checking => "Checking",
            Self::Downloading => "Downloading",
            Self::Verifying => "Verifying",
            Self::Extracting => "Extracting",
            Self::Testing => "Testing",
            Self::Installing => "Installing",
        }
    }

    /// 1-based step index across the 6-stage upgrade lifecycle.
    #[must_use]
    pub const fn step_index(self) -> u8 {
        match self {
            Self::Checking => 1,
            Self::Downloading => 2,
            Self::Verifying => 3,
            Self::Extracting => 4,
            Self::Testing => 5,
            Self::Installing => 6,
        }
    }
}

/// Real-time progress snapshot emitted during verified downloads and binary installations.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct TransferProgress {
    pub stage: TransferStage,
    pub message: String,
    pub asset_name: Option<String>,
    pub target_version: Option<String>,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub bytes_per_sec: f64,
    pub eta_secs: Option<u64>,
}

impl TransferProgress {
    /// Creates a checking-stage initial progress snapshot.
    #[must_use]
    pub fn checking(message: impl Into<String>) -> Self {
        Self {
            stage: TransferStage::Checking,
            message: message.into(),
            asset_name: None,
            target_version: None,
            downloaded_bytes: 0,
            total_bytes: None,
            bytes_per_sec: 0.0,
            eta_secs: None,
        }
    }

    /// Creates a non-download lifecycle stage snapshot carrying optional asset/version metadata.
    #[must_use]
    pub fn stage(
        stage: TransferStage,
        message: impl Into<String>,
        asset_name: Option<String>,
        target_version: Option<String>,
    ) -> Self {
        Self {
            stage,
            message: message.into(),
            asset_name,
            target_version,
            downloaded_bytes: 0,
            total_bytes: None,
            bytes_per_sec: 0.0,
            eta_secs: None,
        }
    }

    /// Returns download completion ratio in `0.0..=1.0` when total byte length is known.
    #[must_use]
    pub fn progress_fraction(&self) -> Option<f64> {
        let total = self.total_bytes.filter(|&t| t > 0)?;
        Some((self.downloaded_bytes as f64 / total as f64).clamp(0.0, 1.0))
    }
}

pub(crate) struct DownloadProgressContext<'a> {
    pub tx: &'a watch::Sender<TransferProgress>,
    pub asset_name: String,
    pub target_version: Option<String>,
    pub known_total_bytes: Option<u64>,
}

pub(crate) fn emit_progress(tx: Option<&watch::Sender<TransferProgress>>, snap: TransferProgress) {
    if let Some(sender) = tx {
        let _ = sender.send_replace(snap);
    }
}

struct SpeedTracker {
    started_at: Instant,
    samples: VecDeque<(Instant, u64)>,
}

impl SpeedTracker {
    fn new(now: Instant) -> Self {
        let mut samples = VecDeque::with_capacity(32);
        samples.push_back((now, 0));
        Self {
            started_at: now,
            samples,
        }
    }

    fn record(&mut self, now: Instant, downloaded_bytes: u64) -> f64 {
        const WINDOW: Duration = Duration::from_secs(2);
        const MIN_SAMPLE_GAP: Duration = Duration::from_millis(80);

        let should_push = self
            .samples
            .back()
            .is_none_or(|(last_t, _)| now.duration_since(*last_t) >= MIN_SAMPLE_GAP);
        if should_push {
            self.samples.push_back((now, downloaded_bytes));
        }
        while self.samples.len() > 2
            && self
                .samples
                .front()
                .is_some_and(|(t, _)| now.duration_since(*t) > WINDOW)
        {
            let _ = self.samples.pop_front();
        }

        if let Some(&(oldest_t, oldest_b)) = self.samples.front() {
            let dt = now.duration_since(oldest_t).as_secs_f64();
            if dt >= 0.15 {
                return downloaded_bytes.saturating_sub(oldest_b) as f64 / dt;
            }
        }
        let elapsed = now.duration_since(self.started_at).as_secs_f64();
        if elapsed > 0.01 {
            downloaded_bytes as f64 / elapsed
        } else {
            0.0
        }
    }
}

fn estimate_eta_secs(downloaded: u64, total: Option<u64>, rate_bps: f64) -> Option<u64> {
    let total = total?;
    if downloaded >= total {
        return Some(0);
    }
    if !rate_bps.is_finite() || rate_bps < 1.0 {
        return None;
    }
    let remaining = total.saturating_sub(downloaded) as f64;
    let secs = (remaining / rate_bps).ceil();
    if secs.is_finite() && secs >= 0.0 {
        Some(secs.min(u64::MAX as f64) as u64)
    } else {
        None
    }
}

struct TempFileGuard {
    path: PathBuf,
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PreId {
    Numeric(u64),
    Alpha(String),
}

impl Ord for PreId {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Numeric(a), Self::Numeric(b)) => a.cmp(b),
            // Per SemVer 2.0.0 §11.4.3: numeric identifiers always have lower precedence than non-numeric.
            (Self::Numeric(_), Self::Alpha(_)) => Ordering::Less,
            (Self::Alpha(_), Self::Numeric(_)) => Ordering::Greater,
            (Self::Alpha(a), Self::Alpha(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PreId {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Parsed SemVer 2.0.0 release version (`vMAJOR.MINOR.PATCH[-PRERELEASE][+BUILD]`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pre: Vec<PreId>,
}

impl SemVer {
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        let without_v = trimmed
            .strip_prefix('v')
            .or_else(|| trimmed.strip_prefix('V'))
            .unwrap_or(trimmed);
        let without_build = without_v.split('+').next().unwrap_or(without_v);
        let (core, pre_raw) = match without_build.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (without_build, None),
        };
        let mut nums = core.split('.');
        let major = nums.next()?.parse::<u64>().ok()?;
        let minor = nums.next()?.parse::<u64>().ok()?;
        let patch = nums.next()?.parse::<u64>().ok()?;
        if nums.next().is_some() {
            return None;
        }
        let mut pre = Vec::new();
        if let Some(p) = pre_raw {
            if p.is_empty() {
                return None;
            }
            for part in p.split('.') {
                if part.is_empty() {
                    return None;
                }
                if part.bytes().all(|b| b.is_ascii_digit()) {
                    pre.push(PreId::Numeric(part.parse::<u64>().ok()?));
                } else {
                    pre.push(PreId::Alpha(part.to_owned()));
                }
            }
        }
        Some(Self {
            major,
            minor,
            patch,
            pre,
        })
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        match (
            self.major.cmp(&other.major),
            self.minor.cmp(&other.minor),
            self.patch.cmp(&other.patch),
        ) {
            (Ordering::Equal, Ordering::Equal, Ordering::Equal) => {
                match (self.pre.is_empty(), other.pre.is_empty()) {
                    (true, true) => Ordering::Equal,
                    // Final release has higher precedence than pre-release.
                    (true, false) => Ordering::Greater,
                    (false, true) => Ordering::Less,
                    (false, false) => self.pre.cmp(&other.pre),
                }
            }
            (Ordering::Equal, Ordering::Equal, p) => p,
            (Ordering::Equal, m, _) => m,
            (maj, _, _) => maj,
        }
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Clone, Debug, Deserialize)]
struct GithubReleaseResponse {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

#[derive(Clone, Debug, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    digest: Option<String>,
}

#[derive(Clone, Debug)]
struct ResolvedReleasePlan {
    repo: String,
    tag: String,
    release_title: String,
    release_url: String,
    published_at: Option<String>,
    prerelease: bool,
    notes_excerpt: Option<String>,
    target_triple: String,
    archive_name: String,
    archive_url: String,
    archive_size: Option<u64>,
    api_sha256: Option<String>,
    checksums_url: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct UpgradeOutcome {
    pub status: &'static str,
    pub current_version: String,
    pub target_version: String,
    pub tag: String,
    pub update_available: bool,
    pub upgraded: bool,
    pub target_triple: String,
    pub archive_name: String,
    pub archive_url: String,
    pub archive_size_bytes: Option<u64>,
    pub sha256: Option<String>,
    pub release_url: String,
    pub published_at: Option<String>,
    pub installed_binaries: Vec<String>,
    pub daemon_restarted: bool,
    #[serde(skip_serializing)]
    pub repo: String,
    #[serde(skip_serializing)]
    pub release_title: String,
    #[serde(skip_serializing)]
    pub prerelease: bool,
    #[serde(skip_serializing)]
    pub notes_excerpt: Option<String>,
}

struct StageDirGuard {
    path: PathBuf,
}

impl StageDirGuard {
    fn create(state_paths: &StatePaths) -> Result<Self, CliError> {
        let base = state_paths.ensure_ephemeral_dir()?;
        let path = base.join(format!(
            "upgrade-stage-{}-{}",
            std::process::id(),
            Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&path).map_err(|source| CliError::StateIo {
            path: path.clone(),
            source,
        })?;
        Ok(Self { path })
    }
}

impl Drop for StageDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[cfg(test)]
mod tests;

mod install;
pub use install::*;

mod release_plan;
pub use release_plan::*;

mod transfer;
pub(crate) use transfer::*;

mod loopback;
use loopback::*;

mod archive;
pub use archive::*;

mod replace;
pub use replace::*;
