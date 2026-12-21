//! Portable, deterministic coding benchmark contracts. No client or storage dependency.
mod difficulty;
mod language;
mod plan;
mod report;

pub use difficulty::*;
pub use language::*;
pub use plan::*;
pub use report::*;
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;
use thiserror::Error;
use uuid::Uuid;

pub const SCHEMA: &str = "liftgate.bench/1";
pub const HISTORY_JSON: &str = include_str!("../../../bench/data/history.json");
pub static HISTORY: LazyLock<Report> = LazyLock::new(|| {
    let report: Report =
        serde_json::from_str(HISTORY_JSON).expect("bundled history matches the report schema");
    report
        .validate()
        .expect("bundled history matches the catalog");
    report
});
pub const MODES: &str = include_str!("../../../bench/data/modes.json");
pub const MAX_REPORT_BYTES: usize = 8_000_000;

#[derive(Debug, Error)]
#[error("{0}")]
pub struct Invalid(pub &'static str);

#[derive(Clone, Deserialize, Serialize)]
pub struct Catalog {
    pub quick: Vec<String>,
    pub base: String,
    pub tasks: Vec<Task>,
    pub rubric: Rubric,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Rubric {
    pub id: String,
    pub points: [u8; 6],
    pub rule: String,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Task {
    pub difficulty: Difficulty,
    pub id: String,
    pub title: String,
    pub suite: String,
    pub category: String,
    pub instruction: String,
    pub scope: String,
    pub initial: String,
    pub build: bool,
    pub labels: [String; 6],
}
impl Task {
    pub fn web(&self) -> bool {
        self.scope == "web"
    }
    pub fn scope_path(&self) -> String {
        if self.web() {
            "web/src".into()
        } else {
            format!("crates/{}/src", self.scope)
        }
    }
}
#[derive(Clone, Deserialize, Serialize)]
pub struct Harness {
    pub id: String,
    pub command: String,
    pub name: String,
    pub enabled: String,
    pub detail: String,
    pub modes: Vec<String>,
}
pub static CATALOG: LazyLock<Catalog> = LazyLock::new(|| {
    let catalog: Catalog = serde_json::from_str(include_str!("../../../bench/tasks/catalog.json"))
        .expect("bundled task catalog matches the schema");
    assert_eq!(
        catalog
            .rubric
            .points
            .map(u16::from)
            .into_iter()
            .sum::<u16>(),
        100
    );
    catalog
});
pub static HARNESSES: LazyLock<Vec<Harness>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../bench/data/harnesses.json"))
        .expect("bundled client adapters match the schema")
});

pub fn task(id: &str) -> Result<&'static Task, Invalid> {
    Language::Zh.task(id)
}
pub fn harness(id: &str) -> Result<&'static Harness, Invalid> {
    HARNESSES
        .iter()
        .find(|h| h.id == id)
        .ok_or(Invalid("Unknown harness. See lg-bench harnesses"))
}

pub fn now_ms() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Running,
    Completed,
    Incomplete,
    Cancelled,
    Failed,
    Imported,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Summary {
    pub id: Uuid,
    pub name: String,
    pub state: State,
    pub created_ms: u64,
    pub updated_ms: u64,
    pub revision: u64,
    pub planned: usize,
    pub finished: usize,
    pub scored: usize,
    pub capture_traces: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct Run {
    pub summary: Summary,
    pub plan: Option<Plan>,
    pub report: Report,
    pub scores: Vec<Score>,
}
impl Run {
    pub fn new(name: String, plan: Option<Plan>, report: Report, capture_traces: bool) -> Self {
        let now = now_ms();
        let imported = plan.is_none();
        let mut run = Self {
            summary: Summary {
                id: Uuid::new_v4(),
                name,
                created_ms: now,
                updated_ms: now,
                revision: 0,
                state: if imported {
                    State::Imported
                } else {
                    State::Running
                },
                planned: plan.as_ref().map_or(0, |p| p.pairs.len() * 2),
                finished: 0,
                scored: 0,
                capture_traces,
                error: None,
            },
            plan,
            report,
            scores: Vec::new(),
        };
        run.refresh();
        if imported {
            run.summary.planned = run.summary.finished;
        }
        run
    }

    pub fn refresh(&mut self) {
        self.summary.revision += 1;
        self.summary.updated_ms = now_ms();
        self.summary.finished = self
            .report
            .cohorts
            .iter()
            .flat_map(|c| &c.pairs)
            .map(|p| usize::from(p.off.is_some()) + usize::from(p.on.is_some()))
            .sum();
        self.scores = self.report.scores();
        self.summary.scored = self.scores.iter().filter(|s| s.on.is_some()).count();
    }
}

/// A trace is an opt-in sibling of a run, never a field of the score report.
#[derive(Serialize, Deserialize)]
pub struct Trace {
    pub ordinal: u32,
    pub entry: Entry,
    pub side: Side,
    pub requests: Vec<RequestTrace>,
    pub tools: Vec<ToolTrace>,
    pub partial: bool,
}
#[derive(Serialize, Deserialize)]
pub struct RequestTrace {
    pub task_id: String,
    pub phase: String,
    pub model: String,
    pub provider: String,
    pub elapsed_ms: u64,
    pub ttft_ms: Option<u64>,
    pub auxiliary: bool,
    pub route: Option<Route>,
}
#[derive(Serialize, Deserialize)]
pub struct Route {
    pub id: String,
    pub steps: Vec<Step>,
}
#[derive(Serialize, Deserialize)]
pub struct Step {
    pub step: String,
    pub node: Option<String>,
    pub instance: Option<String>,
    pub chosen: Option<String>,
    pub outcome: Option<String>,
}
#[derive(Serialize, Deserialize)]
pub struct ToolTrace {
    pub task_id: String,
    pub tool: String,
    pub status: liftgate_types::telemetry::ToolCallStatus,
    pub duration_ms: Option<u64>,
    pub input_bytes: u64,
    pub output_bytes: u64,
    pub forwarded_bytes: Option<u64>,
}
