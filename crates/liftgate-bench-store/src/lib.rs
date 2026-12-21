//! One run snapshot per revision. Trace access is gated independently of the backend.
mod clickhouse;
mod local;

use clickhouse::ClickHouse;
use liftgate_bench_core::{Run, Summary, Trace};
use liftgate_bench_search::{Hit, Query, Scope};
use local::Directory;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use thiserror::Error;
use uuid::Uuid;

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "backend", rename_all = "lowercase", deny_unknown_fields)]
pub enum Config {
    Local {
        directory: Option<PathBuf>,
    },
    Clickhouse {
        url: String,
        database: Option<String>,
        user: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        password_env: Option<String>,
    },
}
impl Default for Config {
    fn default() -> Self {
        Self::Local { directory: None }
    }
}

#[derive(Debug, Error)]
pub enum Error {
    #[error(
        "Invalid storage settings. Check the directory or ClickHouse HTTP loopback or HTTPS URL, database and credentials"
    )]
    Config,
    #[error("Expected a ClickHouse HTTP endpoint returning the test query result")]
    UnexpectedReply,
    #[error("ClickHouse transport unavailable. Check the configured endpoint and TLS")]
    Remote(#[from] liftgate_http_transport::error::PlatformApiError),
    #[error("ClickHouse returned HTTP {0}. Check database, credentials and table permissions")]
    Status(u16),
    #[error("Stored data exceeds the size limit")]
    TooLarge,
    #[error("Invalid benchmark storage record")]
    Json(#[from] serde_json::Error),
    #[error("Unable to access the benchmark directory")]
    Io(#[from] std::io::Error),
    #[error("Unable to access a private benchmark file")]
    File(#[from] liftgate_state_file::StateFileError),
    #[error("Benchmark storage task stopped")]
    Join(#[from] tokio::task::JoinError),
    #[error("Trace collection and access are disabled")]
    Disabled,
}
type Result<T> = std::result::Result<T, Error>;
const MAX_DOCUMENT: usize = 32 * 1024 * 1024;

#[derive(Serialize)]
pub struct Settings {
    pub backend: &'static str,
    pub capture_traces: bool,
    pub recommend_traces: bool,
}

impl Config {
    fn client(&self, password: Option<&str>) -> Result<ClickHouse> {
        let Self::Clickhouse {
            url,
            database,
            user,
            ..
        } = self
        else {
            return Err(Error::Config);
        };
        ClickHouse::client(
            url,
            database.as_deref().unwrap_or("default"),
            user.as_deref().unwrap_or("default"),
            password,
        )
    }
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Local { directory } => {
                if directory.as_ref().is_some_and(|p| {
                    p.as_os_str().is_empty() || p.as_os_str().as_encoded_bytes().contains(&0)
                }) {
                    return Err(Error::Config);
                }
            }
            Self::Clickhouse { .. } => {
                self.client(None)?;
            }
        }
        Ok(())
    }
    pub fn settings(&self, capture: bool) -> Settings {
        let (backend, recommend_traces) = match self {
            Self::Local { .. } => ("local", false),
            Self::Clickhouse { .. } => ("clickhouse", !capture),
        };
        Settings {
            backend,
            capture_traces: capture,
            recommend_traces,
        }
    }
    pub async fn probe(&self, state_dir: &Path, password: Option<&str>) -> Result<()> {
        self.validate()?;
        match self {
            Self::Local { directory } => {
                let root = state_dir
                    .join(directory.as_deref().unwrap_or(Path::new("data")))
                    .join("runs");
                let parent = root.ancestors().find(|p| p.exists()).ok_or(Error::Config)?;
                tempfile::tempfile_in(parent)?;
                Ok(())
            }
            Self::Clickhouse { .. } => self.client(password)?.probe().await,
        }
    }
}

/// The two backends share the same read-after-checkpoint and trace isolation contracts.
/// Adding a backend needs no changes to scheduling, grading, the Web API or clients.
enum Engine {
    Local(Directory),
    Clickhouse(ClickHouse),
}
pub struct Store {
    engine: Engine,
    capture: bool,
}
impl Store {
    pub async fn open(
        config: &Config,
        state_dir: &Path,
        capture: bool,
        password: Option<&str>,
    ) -> Result<Self> {
        config.validate()?;
        let engine = match config {
            Config::Local { directory } => Engine::Local(Directory::open(
                state_dir.join(directory.as_deref().unwrap_or(Path::new("data"))),
            )?),
            Config::Clickhouse { .. } => {
                let db = config.client(password)?;
                db.initialize(capture).await?;
                Engine::Clickhouse(db)
            }
        };
        Ok(Self { engine, capture })
    }
    pub fn capture_enabled(&self) -> bool {
        self.capture
    }
    pub async fn save(&self, run: &Run) -> Result<()> {
        let payload = encode(run)?;
        match &self.engine {
            Engine::Local(db) => db.write(run.summary.id, None, payload).await,
            Engine::Clickhouse(db) => db.save(run, payload).await,
        }
    }
    pub async fn get(&self, id: Uuid) -> Result<Option<Run>> {
        let mut run: Option<Run> = match &self.engine {
            Engine::Local(db) => db.read(id, None).await,
            Engine::Clickhouse(db) => db.get(id, None).await,
        }?;
        // Older saved revisions predate per-check credit. Reconstruct scores
        // from the original measurements without rewriting the user's files.
        if let Some(record) = &mut run {
            record.scores = record.report.scores();
        }
        Ok(run)
    }
    pub async fn list(&self, limit: usize, offset: usize) -> Result<Vec<Summary>> {
        let limit = limit.clamp(1, 100);
        match &self.engine {
            Engine::Local(db) => db.list(limit, offset).await,
            Engine::Clickhouse(db) => db.list(limit, offset).await,
        }
    }
    pub async fn capture(&self, id: Uuid, trace: &Trace) -> Result<()> {
        if !self.capture {
            return Err(Error::Disabled);
        }
        let payload = encode(trace)?;
        match &self.engine {
            Engine::Local(db) => db.write(id, Some(trace.ordinal), payload).await,
            Engine::Clickhouse(db) => db.capture(id, trace, payload).await,
        }
    }
    pub async fn search(&self, query: Query) -> Result<Vec<Hit>> {
        if query.scope() == Scope::Traces && !self.capture {
            return Err(Error::Disabled);
        }
        if let Some(hits) = query.builtin() {
            return Ok(hits);
        }
        let lang = query.lang();
        let hits = match &self.engine {
            Engine::Local(db) => db.search(query).await,
            Engine::Clickhouse(db) => db.search(&query).await,
        }?;
        Ok(liftgate_bench_search::localized(lang, hits))
    }
    pub async fn trace(&self, id: Uuid, ordinal: u32) -> Result<Option<Trace>> {
        if !self.capture {
            return Err(Error::Disabled);
        }
        match &self.engine {
            Engine::Local(db) => db.read(id, Some(ordinal)).await,
            Engine::Clickhouse(db) => db.get(id, Some(ordinal)).await,
        }
    }
}

fn encode<T: Serialize>(item: &T) -> Result<String> {
    let document = serde_json::to_string(item)?;
    if document.len() > MAX_DOCUMENT {
        return Err(Error::TooLarge);
    }
    Ok(document)
}
