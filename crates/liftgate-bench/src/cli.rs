use clap::{Args, Parser, Subcommand};
use liftgate_bench_core::{Client, Invalid, Language, PlanRequest};
use std::{num::NonZeroU16, path::PathBuf};
use uuid::Uuid;

#[derive(Parser)]
#[command(
    name = "lg-bench",
    version,
    about = "Paired Liftgate CodeMode evaluations. JSON on stdout, diagnostics on stderr."
)]
pub struct Cli {
    /// Bench configuration and local storage root, default ~/.liftgate/bench.
    #[arg(long, env = "LIFTGATE_BENCH_DIR", global = true)]
    pub state_dir: Option<PathBuf>,
    /// TOML settings file. Defaults to config.toml in the Bench state directory.
    #[arg(long, global = true)]
    pub config: Option<PathBuf>,
    /// Full Liftgate checkout for task execution. Defaults to the current checkout.
    #[arg(long, global = true)]
    pub repo: Option<PathBuf>,
    /// Dedicated local lg gateway port. Without one, serve cannot launch model jobs.
    #[arg(long, global = true)]
    pub lg_port: Option<NonZeroU16>,
    /// Opt into sanitised route and tool traces. Off by default, including on ClickHouse.
    #[arg(long, global = true, conflicts_with = "no_traces")]
    pub capture_traces: bool,
    /// Disable trace capture and retrieval for this invocation.
    #[arg(long, global = true)]
    pub no_traces: bool,
    /// Catalog and evaluation prompt language (zh or en).
    #[arg(long, global = true, default_value = "zh")]
    pub lang: Language,
    /// Indent JSON output.
    #[arg(long, global = true)]
    pub pretty: bool,
    #[command(subcommand)]
    pub action: Action,
}

#[derive(Subcommand)]
pub enum Action {
    /// Serve the dashboard and REST API on 127.0.0.1. Use port 0 for an available port.
    Serve {
        #[arg(long, default_value_t = 5176)]
        port: u16,
        /// Override the configured automatic idle update policy.
        #[arg(long, conflicts_with = "no_auto_update")]
        auto_update: bool,
        #[arg(long)]
        no_auto_update: bool,
    },
    /// Check or install the verified lg-bench release. Never changes lg.
    Upgrade {
        /// Only report the available version.
        #[arg(long, short)]
        check: bool,
        /// Reinstall even when already current.
        #[arg(long, short)]
        force: bool,
        /// Choose a release tag (defaults to latest).
        #[arg(long, visible_alias = "tag")]
        version: Option<String>,
    },
    /// Show the selected backend and trace settings, without credentials.
    Status,
    /// Inspect, test or switch the storage backend. Passwords are accepted only via JSON on stdin.
    Storage {
        /// Apply changes to an already running local Bench server, including its persisted selection.
        #[arg(long, global = true)]
        port: Option<NonZeroU16>,
        #[command(subcommand)]
        command: Storage,
    },
    /// Machine-readable OpenAPI description for the local server.
    Api,
    /// Select all tasks, a difficulty tier, category, suite, quick or comma-separated IDs.
    #[command(visible_alias = "list")]
    Tasks {
        #[arg(long, default_value = "all")]
        tasks: String,
    },
    /// Show a single task. Send only its instruction field to the model.
    Task { id: String },
    /// Map functional categories to task IDs, usable directly with --tasks.
    Categories,
    /// Show the difficulty scale and bilingual labels. Use a tier ID with --tasks.
    Difficulty,
    /// Liftgate client adapters and observable mode names.
    Harnesses,
    /// Explain the direct baseline and available CodeMode variants.
    Modes,
    /// Show the points assigned to each of the six checks in order.
    Rubric,
    /// Compare absolute capability and cost on the same tasks. Defaults to bundled history.
    Compare(Compare),
    /// Read the selected lg gateway's model catalog without launching a client.
    Models,
    /// Search one pair or trace at a time. Space-separated terms must all match.
    Search(Search),
    /// Built-in measurements or their recomputed per-pair scores.
    History {
        #[arg(long, conflicts_with = "traces")]
        scores: bool,
        #[arg(long)]
        traces: bool,
    },
    /// Preview an ordered schedule without contacting lg or any model.
    Plan(Matrix),
    /// Run pairs sequentially through lg. This consumes provider quota.
    Run(Matrix),
    /// Cancel an active run on the local Bench server.
    Cancel {
        id: Uuid,
        #[arg(long, default_value = "5176")]
        port: NonZeroU16,
    },
    /// List persisted runs, newest first.
    Runs {
        #[arg(long, default_value_t = 30)]
        limit: usize,
        #[arg(long, default_value_t = 0)]
        offset: usize,
    },
    /// Retrieve status, schedule, measurements and scores.
    Show { id: Uuid },
    /// Export a portable liftgate.bench/1 file, excluding traces.
    Report { id: Uuid },
    /// Show individual pair scores, including exclusions.
    Scores { id: Uuid },
    /// Show the trace for a report arm's traceOrdinal. Requires opt-in.
    Trace { id: Uuid, ordinal: u32 },
    /// Store a portable report under a new run ID. Use - for stdin.
    Import { file: PathBuf },
    /// Export independent task packages.
    Pack {
        #[arg(long, default_value = "quick")]
        tasks: String,
        directory: PathBuf,
    },
    /// Check original task baselines locally without launching a model.
    Audit {
        #[arg(long, default_value = "quick")]
        tasks: String,
    },
    /// Create a new workspace, printing just the task instruction.
    Prepare { id: String, workdir: PathBuf },
    /// Independently verify a workspace. Optionally emit reward.json and ctrf.json.
    Verify {
        id: String,
        workdir: PathBuf,
        #[arg(long)]
        out: Option<PathBuf>,
    },
}

#[derive(Subcommand, Clone, Copy)]
pub enum Storage {
    /// Return the target and trace settings, never the password.
    Show,
    /// Test JSON from stdin without saving. Use null for the current connection.
    Test,
    /// Validate and activate JSON from stdin, e.g. {"storage":{"backend":"local"}}.
    Set,
    /// Restore the original TOML or built-in settings without deleting data.
    Reset,
    /// Reload the current saved selection in a running server. Requires --port.
    Reload,
}

#[derive(Args)]
pub struct Compare {
    /// Use a stored run instead of bundled history.
    #[arg(long)]
    pub run_id: Option<Uuid>,
    /// Compare models within this cohort. By default each cohort is evaluated separately.
    #[arg(long)]
    cohort: Option<String>,
    /// Also include a compatible cohort with other models.
    #[arg(long, requires = "cohort")]
    with: Option<String>,
    /// Read the additional cohort from a separate saved run.
    #[arg(long, requires = "with")]
    pub with_run: Option<Uuid>,
    #[arg(long)]
    harness: Option<String>,
    #[arg(long)]
    effort: Option<String>,
    /// Select the direct (off) or CodeMode (on) arm.
    #[arg(long, default_value = "on")]
    side: liftgate_bench_core::Side,
    /// Comma-separated IDs. By default all models in the cohort must match.
    #[arg(long)]
    models: Option<String>,
    #[arg(long)]
    client: Option<String>,
    #[arg(long)]
    category: Option<String>,
    /// Include only tasks in this difficulty tier.
    #[arg(long)]
    tier: Option<String>,
}
impl Compare {
    pub fn filter(&self) -> liftgate_bench_compare::Filter {
        liftgate_bench_compare::Filter {
            cohort: self.cohort.clone(),
            with: self.with.clone(),
            with_run: self.with_run,
            harness: self.harness.clone(),
            effort: self.effort.clone(),
            side: Some(self.side),
            models: self.models.clone(),
            client: self.client.clone(),
            category: self.category.clone(),
            tier: self.tier.clone(),
        }
    }
}

#[derive(Args)]
pub struct Search {
    /// Optional text when an exact field filter is given.
    #[arg(default_value = "")]
    q: String,
    /// tasks, history, runs or traces. Trace search requires opt-in.
    #[arg(long, default_value = "runs")]
    scope: liftgate_bench_search::Scope,
    /// Restrict saved pairs or traces to a specific run.
    #[arg(long)]
    run_id: Option<Uuid>,
    #[arg(long)]
    task: Option<String>,
    #[arg(long)]
    model: Option<String>,
    #[arg(long)]
    harness: Option<String>,
    #[arg(long)]
    limit: Option<usize>,
    #[arg(long, default_value_t = 0)]
    offset: usize,
}
impl Search {
    pub fn query(&self, lang: Language) -> Result<liftgate_bench_search::Query, Invalid> {
        liftgate_bench_search::Request {
            lang,
            scope: self.scope,
            run_id: self.run_id,
            q: self.q.clone(),
            task: self.task.clone(),
            model: self.model.clone(),
            harness: self.harness.clone(),
            limit: self.limit,
            offset: self.offset,
        }
        .try_into()
    }
}

#[derive(Args)]
pub struct Matrix {
    /// quick, all, a suite name, category, difficulty tier or comma-separated task IDs.
    #[arg(long, default_value = "quick")]
    tasks: String,
    /// One or more comma-separated model IDs.
    #[arg(long = "model", value_delimiter = ',', required = true)]
    models: Vec<String>,
    /// Comma-separated lg clients. See lg-bench harnesses.
    #[arg(long = "harness", value_delimiter = ',', default_value = "codex")]
    harnesses: Vec<String>,
    /// Codex entry point. cli, app, both or split.
    #[arg(long, default_value = "cli")]
    client: Client,
    /// Codex reasoning level. Defaults to high.
    #[arg(long)]
    effort: Option<String>,
    /// Request CodeMode-only for the Codex on arm.
    #[arg(long)]
    strict: bool,
    /// Maximum seconds per arm.
    #[arg(long, default_value_t = 540)]
    limit: u32,
    #[arg(long,default_value_t=liftgate_bench_core::seed())]
    seed: u64,
}
impl Matrix {
    pub fn request(&self, lang: Language) -> Result<PlanRequest, Invalid> {
        Ok(PlanRequest {
            lang,
            tasks: self.tasks.clone(),
            models: self.models.clone(),
            harnesses: self.harnesses.clone(),
            client: self.client,
            effort: self.effort.clone(),
            strict: self.strict,
            limit: self.limit.try_into()?,
            seed: self.seed,
        })
    }
}
