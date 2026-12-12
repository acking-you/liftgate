//! The one install the gateway runs at a time.

use std::sync::{Mutex, PoisonError};

use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::run::{self, Run};
use crate::{
    Blocked, CliTool, Host, InstallMethod, InstallProxy, InstallSnapshot, InstallState,
    install_plans,
};

/// Why an install did not start.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum StartError {
    #[error("another install is still running")]
    Busy,
    #[error("{tool} has no {method:?} install", tool = .0.program(), method = .1)]
    NoSuchMethod(CliTool, InstallMethod),
    #[error("this host cannot run that install: {0}")]
    Blocked(Blocked),
    #[error("this host has no shell to run the install in")]
    NoShell,
}

struct Job {
    snapshot: watch::Receiver<InstallSnapshot>,
    cancel: CancellationToken,
    task: JoinHandle<()>,
    started: std::time::Instant,
}

impl Job {
    /// Whether it still runs: it says so, and its task is alive to change that.
    fn running(&self) -> bool {
        self.snapshot.borrow().state == InstallState::Running && !self.task.is_finished()
    }
}

/// Holds the current or last install.
pub struct InstallSlot {
    job: Mutex<Option<Job>>,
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
        }
    }

    /// Starts installing `tool` by `method` on a Tokio runtime, unless an install is running,
    /// with the variables named in `scrub` (keys) taken from its environment.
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
        scrub: Vec<String>,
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
        if job.as_ref().is_some_and(Job::running) {
            return Err(StartError::Busy);
        }
        // Not a counter: one a restarted gateway would count again, so a Cancel meant for the
        // last process's install could stop this one.
        let id = uuid::Uuid::new_v4().to_string();
        let first = InstallSnapshot::starting(id, tool, method, plan.command, &proxy);
        let (tx, rx) = watch::channel(first.clone());
        let cancel = CancellationToken::new();
        let task = tokio::spawn(run::run(
            Run {
                tool,
                method,
                command: plan.command,
                shell,
                proxy,
                scrub,
            },
            tx,
            cancel.clone(),
        ));
        *job = Some(Job {
            snapshot: rx,
            cancel,
            task,
            started: std::time::Instant::now(),
        });
        Ok(first)
    }

    /// The current or last install, if any.
    #[must_use]
    pub fn snapshot(&self) -> Option<InstallSnapshot> {
        let job = self.job.lock().unwrap_or_else(PoisonError::into_inner);
        job.as_ref().map(|job| {
            let mut snapshot = job.snapshot.borrow().clone();
            if snapshot.state == InstallState::Running && job.task.is_finished() {
                // Its task ended without saying how (a panic).
                snapshot.state = InstallState::Failed;
                snapshot.failure = Some(crate::InstallFailure::Lost);
            } else if snapshot.state == InstallState::Running {
                snapshot.elapsed_ms =
                    u64::try_from(job.started.elapsed().as_millis()).unwrap_or(u64::MAX);
            }
            snapshot
        })
    }

    /// Stops install `id` if it is the one running (`false`: it is not, as when it ended and
    /// another started before the request came).
    pub fn cancel(&self, id: &str) -> bool {
        let job = self.job.lock().unwrap_or_else(PoisonError::into_inner);
        match job.as_ref() {
            Some(job) if job.running() && job.snapshot.borrow().id == id => {
                job.cancel.cancel();
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancel_stops_only_the_install_it_names() {
        let slot = InstallSlot::new();
        let replacement = InstallSnapshot::starting(
            "run-b".to_owned(),
            CliTool::Codex,
            InstallMethod::Npm,
            "npm install -g @openai/codex",
            &InstallProxy::Direct,
        );
        let (_tx, snapshot) = watch::channel(replacement);
        let cancel = CancellationToken::new();
        *slot.job.lock().unwrap_or_else(PoisonError::into_inner) = Some(Job {
            snapshot,
            cancel: cancel.clone(),
            task: tokio::spawn(std::future::pending()),
            started: std::time::Instant::now(),
        });

        // A late Cancel for install A, which ended before install B started.
        assert!(!slot.cancel("run-a"));
        assert!(!cancel.is_cancelled());
        assert!(slot.cancel("run-b"));
        assert!(cancel.is_cancelled());
    }
}
