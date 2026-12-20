//! Per-instance state pool for Gemini App: bootstrap cache, warm conversations, and
//! running turn cancellation.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use liftgate_gemini_app_proto::error::AccountStatus;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::client::GeminiAppClient;
use crate::config::GeminiAppInstanceConfig;
use crate::error::GeminiAppRuntimeError;
use crate::turn::{WarmEntry, prepare_turn, run_turn};
use crate::{GeminiAppProbeReport, GeminiAppTurnRequest, GeminiAppTurnStream};

const EVENT_CHANNEL_CAPACITY: usize = 64;

struct Instance {
    revision: String,
    client: Arc<GeminiAppClient>,
    warm: Arc<Mutex<Vec<WarmEntry>>>,
}

/// Pool of per-instance Gemini App state and active turn tasks.
pub struct GeminiAppInstancePool {
    instances: Mutex<HashMap<String, Arc<Instance>>>,
    tracker: TaskTracker,
    shutdown: CancellationToken,
}

impl GeminiAppInstancePool {
    #[must_use]
    pub fn new() -> Self {
        Self {
            instances: Mutex::new(HashMap::new()),
            tracker: TaskTracker::new(),
            shutdown: CancellationToken::new(),
        }
    }

    fn instance(&self, cfg: &GeminiAppInstanceConfig) -> Arc<Instance> {
        let rev = cfg.revision();
        let key = cfg.instance_id.as_str().to_owned();
        let mut guard = self
            .instances
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = guard.get(&key)
            && existing.revision == rev
        {
            return Arc::clone(existing);
        }
        let inst = Arc::new(Instance {
            revision: rev,
            client: Arc::new(GeminiAppClient::new()),
            warm: Arc::new(Mutex::new(Vec::new())),
        });
        guard.insert(key, Arc::clone(&inst));
        inst
    }

    /// Start one Gemini App turn and return its event stream.
    pub async fn execute_turn(
        &self,
        cfg: &GeminiAppInstanceConfig,
        req: GeminiAppTurnRequest,
    ) -> Result<GeminiAppTurnStream, GeminiAppRuntimeError> {
        let inst = self.instance(cfg);
        let prep = prepare_turn(&inst.warm, &req);
        let session_id = prep.session_id.clone();
        let reused_conversation = prep.reused_conversation;
        let turn_index = prep.turn_index;
        let delta_start_index = prep.delta_start_index;

        let (tx, events_rx) = mpsc::channel(EVENT_CHANNEL_CAPACITY);
        let cancel = self.shutdown.child_token();
        let guard = cancel.clone().drop_guard();

        let cfg = cfg.clone();
        let client = Arc::clone(&inst.client);
        let warm = Arc::clone(&inst.warm);
        self.tracker.spawn(async move {
            run_turn(cfg, client, warm, req, prep, tx, cancel).await;
        });

        Ok(GeminiAppTurnStream {
            events_rx,
            session_id,
            reused_conversation,
            turn_index,
            delta_start_index,
            _cancel: guard,
        })
    }

    /// Probe the instance: bootstrap + `GetUserStatus` must report `Available`.
    pub async fn probe(
        &self,
        cfg: &GeminiAppInstanceConfig,
    ) -> Result<GeminiAppProbeReport, GeminiAppRuntimeError> {
        let inst = self.instance(cfg);
        let cookie = cfg.cookie_header()?;
        let boot = inst.client.bootstrap(cfg, &cookie).await?;
        let status = inst.client.user_status(cfg, &cookie, &boot).await?;
        if status != AccountStatus::Available {
            return Err(GeminiAppRuntimeError::AccountUnavailable { status });
        }
        Ok(GeminiAppProbeReport {
            account_status: status,
            build_label: boot.build_label,
        })
    }

    /// Keeps state of the live instances whose revision is unchanged; forgets the rest.
    pub fn retain(&self, live: &[GeminiAppInstanceConfig]) {
        let mut guard = self
            .instances
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.retain(|id, inst| {
            live.iter()
                .any(|cfg| cfg.instance_id.as_str() == id && cfg.revision() == inst.revision)
        });
    }

    /// Cancels every running turn and waits for them.
    pub async fn shutdown(&self) {
        self.shutdown.cancel();
        self.tracker.close();
        self.tracker.wait().await;
    }
}

impl Default for GeminiAppInstancePool {
    fn default() -> Self {
        Self::new()
    }
}
