//! The one install the gateway runs at a time.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::run::{self, Run};
use crate::{Blocked, CliTool, Host, InstallMethod, InstallProxy, InstallSnapshot, install_plans};

/// Why an install did not start.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum StartError {
    #[error("another install is still running")]
    Busy,
    #[error("{tool} has no {method:?} install", tool = .0.program(), method = .1)]
    NoSuchMethod(CliTool, InstallMethod),
    #[error("this host cannot run that install: {0:?}")]
    Blocked(Blocked),
    #[error("this host has no shell to run the install in")]
    NoShell,
}

struct Job {
    snapshot: watch::Receiver<InstallSnapshot>,
    cancel: CancellationToken,
    task: JoinHandle<()>,
}

/// Holds the current or last install.
pub struct InstallSlot {
    job: Mutex<Option<Job>>,
    next_id: AtomicU64,
}

impl Default for InstallSlot {
    fn default() -> Self {
        Self::new()
    }
}

impl InstallSlot {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            job: Mutex::new(None),
            next_id: AtomicU64::new(1),
        }
    }

    /// Starts installing `tool` by `method` on a Tokio runtime, unless an install is running.
    ///
    /// # Errors
    ///
    /// [`StartError`] when one is running, `tool` has no such method, or `host` can't run it.
    pub fn start(
        &self,
        tool: CliTool,
        method: InstallMethod,
        host: &Host,
        proxy: InstallProxy,
    ) -> Result<InstallSnapshot, StartError> {
        let plan = install_plans(tool, host)
            .into_iter()
            .find(|plan| plan.method == method)
            .ok_or(StartError::NoSuchMethod(tool, method))?;
        if let Some(blocked) = plan.blocked {
            return Err(StartError::Blocked(blocked));
        }
        let shell = host.shell.clone().ok_or(StartError::NoShell)?;
        let mut job = self.job.lock().unwrap_or_else(PoisonError::into_inner);
        if job.as_ref().is_some_and(|job| !job.task.is_finished()) {
            return Err(StartError::Busy);
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let first = InstallSnapshot::starting(id, tool, method, plan.command, &proxy);
        let (tx, rx) = watch::channel(first.clone());
        let cancel = CancellationToken::new();
        let task = tokio::spawn(run::run(
            Run {
                tool,
                command: plan.command,
                shell,
                proxy,
            },
            tx,
            cancel.clone(),
        ));
        *job = Some(Job {
            snapshot: rx,
            cancel,
            task,
        });
        Ok(first)
    }

    /// The current or last install, if any.
    #[must_use]
    pub fn snapshot(&self) -> Option<InstallSnapshot> {
        let job = self.job.lock().unwrap_or_else(PoisonError::into_inner);
        job.as_ref().map(|job| job.snapshot.borrow().clone())
    }

    /// Stops the running install, if any (`false`: none was running).
    pub fn cancel(&self) -> bool {
        let job = self.job.lock().unwrap_or_else(PoisonError::into_inner);
        match job.as_ref() {
            Some(job) if !job.task.is_finished() => {
                job.cancel.cancel();
                true
            }
            _ => false,
        }
    }
}
