//! One worker per instance, replaced when the instance's revision changes.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use liftgate_grok_bot_auth::GrokBotAuthCache;
use liftgate_provider_chat::{ChatStartError, ChatTurnStream};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::{
    GrokBotTurnRequest,
    client::RpcClient,
    config::GrokBotInstanceConfig,
    error::GrokBotRuntimeError,
    probe::{self, GrokBotProbeReport},
    quota,
    worker::{Worker, lock},
};

/// The Grok Bot runtime of every configured instance.
pub struct GrokBotInstancePool {
    client: RpcClient,
    workers: Mutex<HashMap<String, Arc<Worker>>>,
    /// Workers retiring in the background; shutdown waits for them.
    retiring: TaskTracker,
    /// Stops every worker, retiring ones included.
    stop: CancellationToken,
}

impl GrokBotInstancePool {
    #[must_use]
    pub fn new(auth: Arc<GrokBotAuthCache>) -> Self {
        Self {
            client: RpcClient::new(auth),
            workers: Mutex::new(HashMap::new()),
            retiring: TaskTracker::new(),
            stop: CancellationToken::new(),
        }
    }

    fn worker(&self, cfg: &GrokBotInstanceConfig) -> Arc<Worker> {
        let revision = cfg.revision();
        let mut workers = lock(&self.workers);
        if let Some(worker) = workers.get(cfg.instance_id.as_str())
            && worker.revision == revision
        {
            worker.take_newer(cfg);
            return Arc::clone(worker);
        }
        let worker = Worker::new(cfg.clone(), self.client.clone(), self.stop.child_token());
        if let Some(old) = workers.insert(cfg.instance_id.as_str().to_owned(), Arc::clone(&worker))
        {
            self.retiring.spawn(old.retire());
        }
        worker
    }

    /// Starts a turn on the instance.
    pub async fn execute_turn(
        &self,
        cfg: &GrokBotInstanceConfig,
        turn: GrokBotTurnRequest,
    ) -> Result<ChatTurnStream<GrokBotRuntimeError>, ChatStartError<GrokBotRuntimeError>> {
        self.worker(cfg).execute_turn(turn).await
    }

    /// The connection test behind `lg provider test`.
    pub async fn probe(
        &self,
        cfg: &GrokBotInstanceConfig,
    ) -> Result<GrokBotProbeReport, GrokBotRuntimeError> {
        probe::probe(&self.client, cfg).await
    }

    /// The instance's plan quota.
    pub async fn read_plan_quota(
        &self,
        cfg: &GrokBotInstanceConfig,
    ) -> Result<liftgate_types::quota::QuotaSnapshot, GrokBotRuntimeError> {
        quota::read(&self.client, cfg).await
    }

    /// Keeps the workers of the `live` instances whose revision is unchanged, handing them
    /// the newest configuration; the rest finish their running turns and stop in the
    /// background. Forgets the sign-ins of other instances.
    pub fn retain(&self, live: &[GrokBotInstanceConfig]) {
        let live: HashMap<&str, &GrokBotInstanceConfig> = live
            .iter()
            .map(|cfg| (cfg.instance_id.as_str(), cfg))
            .collect();
        let mut workers = lock(&self.workers);
        workers.retain(|id, worker| {
            let newest = live
                .get(id.as_str())
                .filter(|cfg| cfg.revision() == worker.revision);
            match newest {
                Some(cfg) => worker.take_newer(cfg),
                None => {
                    self.retiring.spawn(Arc::clone(worker).retire());
                }
            }
            newest.is_some()
        });
        drop(workers);
        self.client.auth().retain(|id| live.contains_key(id));
    }

    /// Stops every worker now, waiting a bounded time for their cleanup.
    pub async fn shutdown(&self) {
        self.stop.cancel();
        let workers: Vec<_> = lock(&self.workers).drain().map(|(_, w)| w).collect();
        for worker in workers {
            worker.shutdown().await;
        }
        self.retiring.close();
        self.retiring.wait().await;
        // A refresh token rotated during cleanup is stored before the runtime stops.
        self.client
            .auth()
            .finish_renewals(std::time::Duration::from_secs(5))
            .await;
    }
}
