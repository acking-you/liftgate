use clap::{Args, Parser, Subcommand};
use liftgate_bench_core::{Client, Invalid, PlanRequest};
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
    },
    /// Show the selected backend and trace settings, without credentials.
    Status,
    /// Machine-readable OpenAPI description for the local server.
    Api,
    /// Browse the built-in tasks. No model calls.
    #[command(visible_alias = "list")]
    Tasks {
        #[arg(long, default_value = "all")]
        tasks: String,
    },
    /// Show a single task. Send only its instruction field to the model.
    Task { id: String },
    /// Liftgate client adapters and observable mode names.
    Harnesses,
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
    pub fn query(&self) -> Result<liftgate_bench_search::Query, Invalid> {
        liftgate_bench_search::Request {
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
    /// quick, pilot, original, followup, reserve, regression, feature, all or a list of task IDs.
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
    pub fn request(&self) -> Result<PlanRequest, Invalid> {
        Ok(PlanRequest {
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
