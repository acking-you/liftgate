//! Loopback-only, versioned Bench API. All launches use the operator's fixed local gateway.
mod routes;

use liftgate_bench_core::{HISTORY, Invalid, PlanRequest, Report, Run, Summary};
use liftgate_bench_runner::Job;
use liftgate_bench_settings::Manager;
use liftgate_bench_store::Store;
use liftgate_bench_tasks::Settings;
use std::{
    num::NonZeroU16,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use thiserror::Error;
use tokio::{
    net::TcpListener,
    sync::{RwLock, oneshot},
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};
use uuid::Uuid;

pub const OPENAPI: &str = include_str!("../../../bench/openapi.json");
pub const ARCHIVE: &str = include_str!("../../../bench/data/history-traces.json");
pub const PREFIX: &str = "/api/v1";

#[derive(Debug, Error)]
pub enum Error {
    #[error(transparent)]
    Request(#[from] Invalid),
    #[error(transparent)]
    Store(#[from] liftgate_bench_store::Error),
    #[error(transparent)]
    Settings(#[from] liftgate_bench_settings::Error),
    #[error("Storage is disconnected. Check the connection in storage settings")]
    Disconnected,
    #[error(transparent)]
    Runner(#[from] liftgate_bench_runner::Error),
    #[error("Malformed JSON or unsupported fields. See /openapi.json")]
    Body,
    #[error("Specify --lg-port for a dedicated local lg gateway to access models or launch runs")]
    Disabled,
    #[error("No matching run or trace")]
    Missing,
    #[error("A benchmark or storage operation is already running")]
    Busy,
    #[error("The job worker stopped")]
    Worker,
}

type Result<T> = std::result::Result<T, Error>;

/// Imported data does not get to choose the storage key or overwrite a prior run.
pub async fn import(store: &Store, mut report: Report) -> Result<Summary> {
    report.validate()?;
    let name = report.cohorts.first().ok_or(Error::Body)?.title.clone();
    let prefix = Uuid::new_v4().simple().to_string();
    for (n, c) in report.cohorts.iter_mut().enumerate() {
        c.id = format!("import-{prefix}-{n}");
        for p in &mut c.pairs {
            for a in [&mut p.off, &mut p.on].into_iter().flatten() {
                a.trace_ordinal = None;
            }
        }
    }
    let run = Run::new(name, None, report, false);
    store.save(&run).await?;
    Ok(run.summary)
}
pub fn history() -> Result<Report> {
    let report: Report = serde_json::from_str(HISTORY).map_err(|_| Error::Body)?;
    report.validate()?;
    Ok(report)
}

/// Only the explicitly selected additional cohort participates. A missing ID
/// cannot fall through to a different run with a similar title.
pub async fn include_cohort(
    store: &Store,
    report: &mut Report,
    filter: &liftgate_bench_compare::Filter,
) -> Result<()> {
    if let Some(id) = filter.with_run {
        let name = filter
            .with
            .as_deref()
            .ok_or(Invalid("Specify the additional cohort"))?;
        if report.cohorts.iter().any(|c| c.id == name) {
            return Err(Invalid("Additional cohort already exists in the primary report").into());
        }
        let extra = store.get(id).await?.ok_or(Error::Missing)?;
        if extra.report.base != report.base {
            return Err(Invalid("Source revisions differ").into());
        }
        report.cohorts.push(
            extra
                .report
                .cohorts
                .into_iter()
                .find(|c| c.id == name)
                .ok_or(Error::Missing)?,
        );
    }
    Ok(())
}

pub struct Options {
    pub storage: RwLock<Database>,
    pub settings: Settings,
    pub state_dir: PathBuf,
    pub gateway: Option<NonZeroU16>,
    pub update_interval: Option<std::time::Duration>,
    pub html: &'static str,
}
pub struct Database {
    pub manager: Manager,
    pub store: Option<Arc<Store>>,
}
impl Database {
    fn store(&self) -> Result<&Arc<Store>> {
        self.store.as_ref().ok_or(Error::Disconnected)
    }
}

struct Active {
    id: Uuid,
    cancel: CancellationToken,
}
struct Server {
    options: Options,
    port: u16,
    jobs: TaskTracker,
    active: Mutex<Option<Active>>,
    stop: CancellationToken,
    restart: CancellationToken,
}

struct Reservation(Arc<Server>);
impl Drop for Reservation {
    fn drop(&mut self) {
        self.0
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
    }
}
impl Server {
    async fn upgrade(&self, check: bool) -> Result<liftgate_bench_runner::UpgradeOutcome> {
        let args = liftgate_bench_runner::UpgradeArgs {
            check,
            ..Default::default()
        };
        Ok(
            liftgate_bench_runner::upgrade(&self.options.state_dir, &args, || {
                self.restart.cancel();
                self.stop.cancel();
            })
            .await?,
        )
    }
    async fn auto_update(&self, interval: std::time::Duration) {
        let timing = liftgate_auto_update::FleetAutoUpdateOptions::from_env();
        let interval = timing.interval_override.unwrap_or(interval);
        let mut delay = timing.initial_delay;
        loop {
            tokio::time::sleep(delay).await;
            delay = match self.upgrade(false).await {
                Ok(result) if result.upgraded => return,
                Ok(_) => interval,
                Err(Error::Runner(liftgate_bench_runner::Error::Busy)) => timing.defer_retry,
                Err(e) => {
                    eprintln!("Bench auto-update: {e}");
                    interval
                }
            };
        }
    }
    async fn store(&self) -> Result<Arc<Store>> {
        Ok(self.options.storage.read().await.store()?.clone())
    }
    fn active(&self) -> Option<Uuid> {
        self.active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|a| a.id)
    }
    fn reserve(self: &Arc<Self>, id: Uuid, cancel: CancellationToken) -> Result<Reservation> {
        let mut guard = self.active.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_some() || self.stop.is_cancelled() {
            return Err(Error::Busy);
        }
        *guard = Some(Active { id, cancel });
        Ok(Reservation(self.clone()))
    }
    async fn launch(self: &Arc<Self>, params: PlanRequest) -> Result<Summary> {
        let port = self.options.gateway.ok_or(Error::Disabled)?;
        // Pin the backend until the active job reservation becomes visible.
        let db = self.options.storage.read().await;
        let job = Job::create(
            db.store()?.clone(),
            self.options.settings.clone(),
            &self.options.state_dir,
            port,
            params.plan()?,
        )?;
        let token = self.stop.child_token();
        let guard = self.reserve(job.id(), token.clone())?;
        drop(db);
        let (tx, rx) = oneshot::channel();
        self.jobs.spawn(async move {
            let _guard = guard;
            if let Err(e) = job.checkpoint().await {
                let _ = tx.send(Err(Error::Runner(e)));
                return;
            }
            let _ = tx.send(Ok(job.summary().clone()));
            if let Err(e) = job.run(token).await {
                eprintln!("Bench job stopped: {e}");
            }
        });
        rx.await.map_err(|_| Error::Worker)?
    }
    fn cancel(&self, id: Uuid) -> Result<()> {
        let active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        let current = active
            .as_ref()
            .filter(|a| a.id == id)
            .ok_or(Error::Missing)?;
        current.cancel.cancel();
        Ok(())
    }
}
pub async fn serve(
    listener: TcpListener,
    options: Options,
    stop: CancellationToken,
) -> std::io::Result<bool> {
    let server = Arc::new(Server {
        options,
        port: listener.local_addr()?.port(),
        jobs: TaskTracker::new(),
        active: Mutex::new(None),
        stop: stop.clone(),
        restart: CancellationToken::new(),
    });
    if let Some(interval) = server.options.update_interval {
        let worker = server.clone();
        server.jobs.spawn(async move {
            tokio::select! {
                ()=worker.stop.cancelled()=>{},
                ()=worker.auto_update(interval)=>{},
            }
        });
    }
    let result = axum::serve(listener, routes::router(server.clone()))
        .with_graceful_shutdown(stop.clone().cancelled_owned())
        .await;
    stop.cancel();
    server.jobs.close();
    server.jobs.wait().await;
    result.map(|()| server.restart.is_cancelled())
}
