//! Loopback-only, versioned Bench API. All launches use the operator's fixed local gateway.
mod routes;

use liftgate_bench_core::{HISTORY, Invalid, PlanRequest, Report, Run, Summary};
use liftgate_bench_runner::Job;
use liftgate_bench_store::Store;
use liftgate_bench_tasks::Settings;
use std::{
    num::NonZeroU16,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use thiserror::Error;
use tokio::{net::TcpListener, sync::oneshot};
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
    Runner(#[from] liftgate_bench_runner::Error),
    #[error("Malformed JSON or unsupported fields. See /openapi.json")]
    Body,
    #[error("Specify --lg-port for a dedicated local lg gateway to access models or launch runs")]
    Disabled,
    #[error("No matching run or trace")]
    Missing,
    #[error("A benchmark is already running")]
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

pub struct Options {
    pub store: Arc<Store>,
    pub settings: Settings,
    pub state_dir: PathBuf,
    pub gateway: Option<NonZeroU16>,
    pub html: &'static str,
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
        let job = Job::create(
            self.options.store.clone(),
            self.options.settings.clone(),
            &self.options.state_dir,
            port,
            params.plan()?,
        )?;
        let token = self.stop.child_token();
        let guard = self.reserve(job.id(), token.clone())?;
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
) -> std::io::Result<()> {
    let server = Arc::new(Server {
        options,
        port: listener.local_addr()?.port(),
        jobs: TaskTracker::new(),
        active: Mutex::new(None),
        stop: stop.clone(),
    });
    let result = axum::serve(listener, routes::router(server.clone()))
        .with_graceful_shutdown(stop.clone().cancelled_owned())
        .await;
    stop.cancel();
    server.jobs.close();
    server.jobs.wait().await;
    result
}
