//! The instances' clients, sessions and running turns.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use liftgate_gemini_app_auth::ORIGIN;
use liftgate_provider_chat::{ChatTurnRequest, ChatTurnStream};
use liftgate_types::provider::ProviderId;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::{
    client::Client, config::GeminiAppInstanceConfig, error::GeminiAppRuntimeError,
    sessions::Sessions, turn::Turn,
};

const EVENT_QUEUE: usize = 64;

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One instance at one configuration.
pub(crate) struct Instance {
    pub(crate) client: Client,
    pub(crate) sessions: Mutex<Sessions>,
}

/// The runtime of every Gemini App instance.
pub struct GeminiAppInstancePool {
    origin: Cow<'static, str>,
    instances: Mutex<HashMap<ProviderId, Arc<Instance>>>,
    turns: TaskTracker,
    stop: CancellationToken,
}

impl Default for GeminiAppInstancePool {
    fn default() -> Self {
        Self::at(Cow::Borrowed(ORIGIN))
    }
}

impl GeminiAppInstancePool {
    /// A pool that talks to the loopback peer at `url` instead of Google.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_test_peer(url: &str) -> Self {
        Self::at(Cow::Owned(url.to_owned()))
    }

    fn at(origin: Cow<'static, str>) -> Self {
        Self {
            origin,
            instances: Mutex::default(),
            turns: TaskTracker::new(),
            stop: CancellationToken::new(),
        }
    }

    /// The instance's runtime, new when its configuration changed.
    fn instance(&self, cfg: &GeminiAppInstanceConfig) -> Arc<Instance> {
        let mut instances = lock(&self.instances);
        if let Some(instance) = instances.get(&cfg.instance_id)
            && instance.client.cfg() == cfg
        {
            return Arc::clone(instance);
        }
        let instance = Arc::new(Instance {
            client: Client::new(cfg.clone(), self.origin.clone()),
            sessions: Mutex::default(),
        });
        instances.insert(cfg.instance_id.clone(), Arc::clone(&instance));
        instance
    }

    /// Starts a turn. Failures arrive on its stream.
    pub fn execute_turn(
        &self,
        cfg: &GeminiAppInstanceConfig,
        request: ChatTurnRequest,
    ) -> ChatTurnStream<GeminiAppRuntimeError> {
        let cancel = self.stop.child_token();
        let (events, events_rx) = mpsc::channel(EVENT_QUEUE);
        let turn = Turn::new(self.instance(cfg), request, events);
        let stream =
            ChatTurnStream::new(turn.chat_session(), events_rx, cancel.clone().drop_guard());
        self.turns.spawn(turn.run(cancel));
        stream
    }

    /// Checks that the instance is signed in.
    pub async fn probe(&self, cfg: &GeminiAppInstanceConfig) -> Result<(), GeminiAppRuntimeError> {
        self.instance(cfg).client.check_sign_in().await
    }

    /// Keeps the runtimes of the `live` instances whose configuration is unchanged. Running
    /// turns of the others finish.
    pub fn retain(&self, live: &[GeminiAppInstanceConfig]) {
        lock(&self.instances).retain(|_, instance| live.contains(instance.client.cfg()));
    }

    /// Cancels every running turn and waits for them.
    pub async fn shutdown(&self) {
        self.stop.cancel();
        self.turns.close();
        self.turns.wait().await;
    }
}
