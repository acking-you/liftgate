//! The instances' clients, conversations and running turns.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use liftgate_gemini_app_proto::ORIGIN;
use liftgate_types::provider::ProviderId;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::{
    GeminiAppTurnRequest, GeminiAppTurnStream, client::Client, config::GeminiAppInstanceConfig,
    conversations::Conversations, error::GeminiAppRuntimeError, turn::Turn,
};

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One instance at one configuration.
pub(crate) struct Instance {
    pub(crate) client: Client,
    pub(crate) conversations: Mutex<Conversations>,
}

/// The runtime of every Gemini App instance.
#[derive(Default)]
pub struct GeminiAppInstancePool {
    instances: Mutex<HashMap<ProviderId, Arc<Instance>>>,
    turns: TaskTracker,
    stop: CancellationToken,
    #[cfg(any(test, feature = "test-support"))]
    peer: std::sync::OnceLock<String>,
}

impl GeminiAppInstancePool {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sends every request to the fake peer at `url` instead of Google.
    #[cfg(any(test, feature = "test-support"))]
    pub fn use_test_peer(&self, url: &str) {
        self.peer
            .set(url.to_owned())
            .expect("the test peer is set once");
    }

    fn origin(&self) -> Cow<'static, str> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(peer) = self.peer.get() {
            return Cow::Owned(peer.clone());
        }
        Cow::Borrowed(ORIGIN)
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
            client: Client::new(cfg.clone(), self.origin()),
            conversations: Mutex::default(),
        });
        instances.insert(cfg.instance_id.clone(), Arc::clone(&instance));
        instance
    }

    /// Starts a turn. Failures arrive on its stream.
    pub fn execute_turn(
        &self,
        cfg: &GeminiAppInstanceConfig,
        req: GeminiAppTurnRequest,
    ) -> GeminiAppTurnStream {
        let cancel = self.stop.child_token();
        let (turn, stream) = Turn::new(self.instance(cfg), req, cancel.clone());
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
