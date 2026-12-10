//! Runs scheduled jobs as Tokio tasks. The scheduler decides when and how many;
//! the runner owns the futures. Dropping the runner aborts all outstanding work.
#![forbid(unsafe_code)]

use liftgate_scheduler::{Completion, Run, Scheduler};
use std::{collections::HashMap, pin::Pin, sync::Arc};
use tokio::task::{Id, JoinSet};

/// What one run of a job receives.
pub struct Invocation {
    pub id: Arc<str>,
    pub revision: Arc<str>,
}

type Work = Pin<Box<dyn Future<Output = Completion> + Send>>;
type Handler = Arc<dyn Fn(Invocation) -> Work + Send + Sync>;

#[derive(Default)]
pub struct Runner {
    handlers: HashMap<&'static str, Handler>,
    workers: JoinSet<Completion>,
    /// Reused buffer of runs admitted by the scheduler.
    admitted: Vec<Run>,
    in_flight: HashMap<Id, Run>,
}

impl Runner {
    /// Binds a job group to a closure returning the future for one run.
    pub fn register<F, Fut>(&mut self, group: &'static str, callback: F)
    where
        F: Fn(Invocation) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Completion> + Send + 'static,
    {
        self.handlers
            .insert(group, Arc::new(move |args| Box::pin(callback(args))));
    }

    /// Advances the scheduler to `now` and spawns every run it admits. A run of
    /// an unregistered group fails and says so.
    pub fn advance_to(&mut self, scheduler: &mut Scheduler, now: u64) {
        scheduler.advance(now, &mut self.admitted);
        for run in self.admitted.drain(..) {
            let handler = self.handlers.get(&*run.group).cloned();
            let args = Invocation {
                id: Arc::clone(&run.id),
                revision: Arc::clone(&run.revision),
            };
            let worker = self.workers.spawn(async move {
                match handler {
                    Some(handler) => handler(args).await,
                    None => Completion::failed("no executor is registered for this job's group"),
                }
            });
            self.in_flight.insert(worker.id(), run);
        }
    }

    /// The next finished run, for [`Scheduler::finish`]. Cancel-safe; a panicked
    /// worker fails with that reason, so its slot is always returned.
    pub async fn next(&mut self) -> Option<(Run, Completion)> {
        let (id, result) = match self.workers.join_next_with_id().await? {
            Ok(done) => done,
            Err(err) => {
                let why = if err.is_panic() {
                    "the job panicked"
                } else {
                    "the job was cancelled"
                };
                (err.id(), Completion::failed(why))
            }
        };
        self.in_flight.remove(&id).map(|run| (run, result))
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.workers.is_empty()
    }
}
