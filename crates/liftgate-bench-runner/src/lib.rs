//! A job owns one dedicated local lg gateway for the whole balanced schedule.
mod app;
mod clients;
mod meter;

pub use app::bridge;
use clients::Client;
use liftgate_bench_core::{
    Arm, Cohort, Entry, Invalid, Language, Mode, Pair, Plan, Report, Run, Side, State, Status,
    Summary, Trace, now_ms,
};
use liftgate_bench_store::Store;
use liftgate_bench_tasks::{Settings, Source, Work, sandbox};
use liftgate_executable_path::find_on_path;
pub use liftgate_upgrade::{UpgradeArgs, UpgradeOutcome, sweep_stale_backups};
use meter::Gateway;
pub use meter::models;
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs::File,
    num::NonZeroU16,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use thiserror::Error;
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum Error {
    #[error(transparent)]
    Invalid(#[from] Invalid),
    #[error(transparent)]
    Task(#[from] liftgate_bench_tasks::Error),
    #[error(transparent)]
    Storage(#[from] liftgate_bench_store::Error),
    #[error("Failed to create an isolated client state file")]
    File(#[from] liftgate_state_file::StateFileError),
    #[error("Unable to read the client binary or start an isolated session")]
    Io(#[from] std::io::Error),
    #[error("Invalid lg telemetry or client response")]
    Json(#[from] serde_json::Error),
    #[error("Cannot connect to the dedicated local lg gateway")]
    Transport(#[from] liftgate_http_transport::error::PlatformApiError),
    #[error("Gateway returned HTTP {0}. Check the dedicated local lg instance")]
    Http(u16),
    #[error("Gateway ledger changed or request history was overwritten")]
    Ledger,
    #[error("Could not check, verify or install the Bench release")]
    Upgrade(#[from] liftgate_upgrade::Error),
    #[error("A benchmark, upgrade or other gateway request is already in progress")]
    Busy,
    #[error("Install lg and the requested harness first")]
    Client,
    #[error("Cannot launch the desktop App Server. Check BENCH_APP_CLI")]
    App,
    #[error("Run cancelled")]
    Cancelled,
}
type Result<T> = std::result::Result<T, Error>;

pub struct Job {
    _lock: File,
    _activity: File,
    gateway: Gateway,
    settings: Settings,
    store: Arc<Store>,
    record: Run,
    lg: PathBuf,
}

async fn digest(lg: &Path) -> Result<String> {
    let mut file = tokio::fs::File::open(lg).await?;
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 65536];
    loop {
        let n = file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    use std::fmt::Write as _;
    let mut hex = String::with_capacity(64);
    for byte in hash.finalize() {
        write!(hex, "{byte:02x}").expect("writing into String cannot fail");
    }
    Ok(hex)
}

fn lock(root: &Path, name: &str, shared: bool) -> Result<File> {
    liftgate_state_file::create_private_dir_all(root)?;
    let file = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(root.join(name))?;
    let acquired = if shared {
        file.try_lock_shared()
    } else {
        file.try_lock()
    };
    acquired.map_err(|e| match e {
        std::fs::TryLockError::WouldBlock => Error::Busy,
        std::fs::TryLockError::Error(err) => Error::Io(err),
    })?;
    Ok(file)
}

/// Let jobs start during the download. Only commit under the exclusive activity lock.
pub async fn upgrade(
    root: &Path,
    args: &UpgradeArgs,
    installed: impl FnOnce(),
) -> Result<UpgradeOutcome> {
    let _single = lock(root, "upgrade.lock", false)?;
    if !args.check {
        drop(lock(root, "activity.lock", false)?);
    }
    let exe = std::env::current_exe()?;
    let release = liftgate_upgrade::Product::Bench
        .check(args, &exe, args.proxy.as_deref(), None)
        .await?;
    if !release.should_install {
        return Ok(release.outcome);
    }
    let staged = release.stage(root, None).await?;
    let _idle = lock(root, "activity.lock", false)?;
    let result = staged.install()?;
    installed();
    Ok(result)
}

impl Job {
    pub fn create(
        store: Arc<Store>,
        settings: Settings,
        state_dir: &Path,
        port: NonZeroU16,
        plan: Plan,
    ) -> Result<Self> {
        let activity = lock(state_dir, "activity.lock", true)?;
        let lock = lock(state_dir, &format!("gateway-{port}.lock"), false)?;
        let lg = find_on_path(&["lg", "lg.exe"]).ok_or(Error::Client)?;
        sandbox("read-only")?;
        if plan.pairs.iter().any(|p| p.entry.client == "app") {
            app::binary()?;
        }
        let head = plan.pairs.first().ok_or(Error::Client)?;
        let models: HashSet<_> = plan.pairs.iter().map(|p| &p.entry.model).collect();
        let count = plan.pairs.len();
        let name = match (plan.lang, models.len()) {
            (Language::Zh, 1) => format!("{} · {count} 对", head.entry.model),
            (Language::Zh, n) => format!("{n} 个模型 · {count} 对"),
            (Language::En, 1) => format!("{} · Pairs {count}", head.entry.model),
            (Language::En, n) => format!("Models {n} · Pairs {count}"),
        };
        let record = Run::new(name, Some(plan), Report::default(), store.capture_enabled());
        Ok(Self {
            _lock: lock,
            _activity: activity,
            gateway: Gateway(port),
            settings,
            store,
            record,
            lg,
        })
    }
    pub fn id(&self) -> Uuid {
        self.record.summary.id
    }
    pub fn summary(&self) -> &Summary {
        &self.record.summary
    }
    pub async fn checkpoint(&self) -> Result<()> {
        self.store.save(&self.record).await?;
        Ok(())
    }

    async fn trial(
        &self,
        source: &Source,
        entry: &Entry,
        side: Side,
        version: &str,
    ) -> Result<(Arm, Option<Trace>)> {
        let plan = self.record.plan.as_ref().ok_or(Error::Client)?;
        let task = plan.lang.task(&entry.task)?;
        let tmp = Work::new()?;
        let tree = tmp.path.join("candidate");
        source.prepare(task, &tree).await?;
        let before = self.gateway.snapshot(false).await?;
        if before.gateway_version != version {
            return Err(Error::Ledger);
        }
        let client = Client {
            lg: &self.lg,
            port: self.gateway.0,
            vendor: &self.settings.vendor,
            strict: plan.strict,
            limit: Duration::from_secs(u64::from(u32::from(plan.limit))),
        };
        let started = now_ms();
        let (status, seconds) = client
            .run(
                entry,
                &task.instruction,
                side,
                &tmp.path.join("home"),
                &tree,
            )
            .await?;
        let window = before.window(self.gateway.snapshot(true).await?)?;
        let mut arm = window.measure(entry, side, status, seconds, started)?;
        let trace = if self.record.summary.capture_traces {
            let ordinal = self.record.summary.finished as u32 + 1;
            let trace = window.trace(&self.gateway, entry, side, ordinal).await;
            if !trace.partial {
                arm.errors =
                    Some(trace.tools.iter().filter(|t| t.status == "error").count() as u64);
                if entry.harness == "codex" {
                    arm.execs =
                        Some(trace.tools.iter().filter(|t| t.tool == "exec").count() as u64);
                }
            }
            arm.trace_ordinal = Some(ordinal);
            Some(trace)
        } else {
            None
        };
        if arm.issue.is_none() {
            let out = source.verify(task, Some(&tree)).await?;
            if arm.status == Status::Valid {
                arm.status = if !out.scope_ok {
                    Status::Scope
                } else if !out.build {
                    Status::Build
                } else if !out.checks.primary() {
                    Status::Primary
                } else {
                    Status::Valid
                };
            }
            arm.patch_bytes = out.patch_bytes;
            arm.build = out.scope_ok.then_some(out.build);
            arm.checks = out.checks;
        }
        Ok((arm, trace))
    }

    fn add_pair(
        &mut self,
        entry: &Entry,
        first: Side,
        build: &str,
        version: &str,
    ) -> Result<usize> {
        let plan = self.record.plan.as_ref().ok_or(Error::Client)?;
        let h = &entry.harness;
        let id = format!("bench-{}-{h}", self.record.summary.id.simple());
        let groups = &mut self.record.report.cohorts;
        let index = groups.iter().position(|c| c.id == id).unwrap_or_else(|| {
            let mode = if h != "codex" {
                Mode::Native
            } else if plan.strict {
                Mode::Strict
            } else {
                Mode::Hybrid
            };
            let now = time::OffsetDateTime::now_utc();
            let n = plan.pairs.iter().filter(|p| p.entry.harness == *h).count();
            groups.push(Cohort {
                id,
                title: format!(
                    "{h} · {} {:02}:{:02} UTC",
                    now.date(),
                    now.hour(),
                    now.minute()
                ),
                date: now.date().to_string(),
                build: build.into(),
                limit: plan.limit,
                mode,
                note: match plan.lang {
                    Language::Zh => format!(
                        "网关 {version} · 种子 {} · 计划 {n} 对 · 图片工具关闭",
                        plan.seed
                    ),
                    Language::En => format!(
                        "Gateway {version} · Seed {} · Planned pairs {n} · Image tools off",
                        plan.seed
                    ),
                },
                pairs: Vec::new(),
            });
            groups.len() - 1
        });
        groups[index].pairs.push(Pair {
            entry: entry.clone(),
            first: first.into(),
            off: None,
            on: None,
            instruction: match plan.lang {
                Language::Zh => None,
                Language::En => Some(plan.lang.task(&entry.task)?.instruction.clone()),
            },
        });
        Ok(index)
    }

    async fn drive(&mut self, cancel: &CancellationToken) -> Result<()> {
        let prepare = async {
            let version = self.gateway.snapshot(false).await?.gateway_version;
            let build = digest(&self.lg).await?;
            let plan = self.record.plan.as_ref().ok_or(Error::Client)?;
            let tasks: Vec<_> = plan
                .pairs
                .iter()
                .map(|p| plan.lang.task(&p.entry.task))
                .collect::<std::result::Result<_, _>>()?;
            let source = Source::load(self.settings.clone(), &tasks).await?;
            Ok::<_, Error>((source, version, build, tasks.len()))
        };
        let (source, version, build, count) = tokio::select! {
            biased;
            ()=cancel.cancelled()=>return Err(Error::Cancelled),
            ready=prepare=>ready?,
        };
        let mut skip = HashSet::new();
        for index in 0..count {
            let next = self
                .record
                .plan
                .as_ref()
                .and_then(|p| p.pairs.get(index))
                .ok_or(Error::Client)?;
            let entry = next.entry.clone();
            let first = next.first;
            let config = (
                entry.harness.clone(),
                entry.client.clone(),
                entry.model.clone(),
            );
            if skip.contains(&config) {
                continue;
            }
            let mut group = None;
            for side in [first, first.other()] {
                let (arm, trace) = tokio::select! {
                    biased;
                    ()=cancel.cancelled()=>return Err(Error::Cancelled),
                    trial=self.trial(&source,&entry,side,&version)=>trial?,
                };
                if let Some(data) = trace {
                    self.store.capture(self.id(), &data).await?;
                }
                let cohort = match group {
                    Some(i) => i,
                    None => {
                        let i = self.add_pair(&entry, first, &build, &version)?;
                        group = Some(i);
                        i
                    }
                };
                let pair = self
                    .record
                    .report
                    .cohorts
                    .get_mut(cohort)
                    .and_then(|g| g.pairs.last_mut())
                    .ok_or(Error::Client)?;
                *pair.side_mut(side) = Some(arm);
                let invalid = matches!(pair.exclusion(), Some("unverified" | "routing"));
                self.record.refresh();
                self.checkpoint().await?;
                if invalid {
                    skip.insert(config);
                    break;
                }
            }
        }
        self.record.summary.state = if skip.is_empty() {
            State::Completed
        } else {
            State::Incomplete
        };
        Ok(())
    }

    /// Persist a terminal state on both cancellation and recoverable execution failures.
    pub async fn run(mut self, cancel: CancellationToken) -> Result<Summary> {
        let result = self.drive(&cancel).await;
        if let Err(e) = &result {
            self.record.summary.state = if matches!(e, Error::Cancelled) {
                State::Cancelled
            } else {
                State::Failed
            };
            self.record.summary.error = Some(e.to_string());
        }
        self.record.refresh();
        self.checkpoint().await?;
        result?;
        Ok(self.record.summary)
    }
}
