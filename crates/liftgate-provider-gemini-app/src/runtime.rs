//! What the gateway asks of the chat: turns, whether it is signed in, and its usage limits.

use std::sync::Arc;
use std::time::Duration;

use liftgate_browser_bridge::BrowserBridge;
use liftgate_provider_chat::{ChatTurnRequest, ChatTurnStream};
use liftgate_types::quota::QuotaSnapshot;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{Mutex, mpsc};
use tokio::time::{Instant, timeout};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::{SITE, error::GeminiAppError, pace::Pace, quota, turn::Turn, usage::Usage};

const EVENT_QUEUE: usize = 64;
/// How long the limits are good for. Looking them up can take opening the page.
const LIMITS_KEPT: Duration = Duration::from_secs(5 * 60);
/// How long the page may take for anything but a message.
const PATIENCE: Duration = Duration::from_secs(120);

/// A thinking level of the chat's menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Low,
    Medium,
    High,
}

impl Level {
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

/// What answers a turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mode {
    /// A model by its name in the menu, in lower case, such as `carbon`.
    pub model: String,
    pub level: Level,
}

/// The chat, as the account the person's browser is signed in to.
pub struct GeminiAppRuntime {
    bridge: Arc<BrowserBridge>,
    pace: Arc<Pace>,
    limits: Mutex<Option<(Instant, QuotaSnapshot)>>,
    turns: TaskTracker,
    stop: CancellationToken,
}

impl GeminiAppRuntime {
    #[must_use]
    pub fn new(bridge: Arc<BrowserBridge>) -> Self {
        Self {
            bridge,
            pace: Arc::new(Pace::new()),
            limits: Mutex::default(),
            turns: TaskTracker::new(),
            stop: CancellationToken::new(),
        }
    }

    /// Starts a turn. Failures arrive on its stream.
    pub fn execute_turn(
        &self,
        mode: Mode,
        request: ChatTurnRequest,
    ) -> ChatTurnStream<GeminiAppError> {
        let cancel = self.stop.child_token();
        let (events, events_rx) = mpsc::channel(EVENT_QUEUE);
        let turn = Turn::new(
            Arc::clone(&self.bridge),
            Arc::clone(&self.pace),
            mode,
            request,
            events,
        );
        let stream =
            ChatTurnStream::new(turn.chat_session(), events_rx, cancel.clone().drop_guard());
        self.turns.spawn(turn.run(cancel));
        stream
    }

    /// The models the chat offers the account, by name. An error when it is not signed in. This is
    /// how a person tests an instance, so it also tells whether they have answered Google's check.
    pub async fn models(&self) -> Result<Vec<String>, GeminiAppError> {
        #[derive(Deserialize)]
        struct Menu {
            models: Vec<Model>,
        }
        #[derive(Deserialize)]
        struct Model {
            name: String,
        }
        let menu = self.pace.test(self.ask("check")).await?;
        // It may be another browser with another account now.
        *self.limits.lock().await = None;
        let menu: Menu =
            serde_json::from_value(menu).map_err(|_| GeminiAppError::UnreadableAnswer)?;
        Ok(menu.models.into_iter().map(|model| model.name).collect())
    }

    /// The account's plan quota. It reads a page and sends no message.
    pub async fn read_plan_quota(&self) -> Result<QuotaSnapshot, GeminiAppError> {
        let mut limits = self.limits.lock().await;
        if let Some((read_at, snapshot)) = &*limits
            && read_at.elapsed() < LIMITS_KEPT
        {
            return Ok(snapshot.clone());
        }
        let usage = self.pace.read(self.ask("usage")).await?;
        let snapshot = serde_json::from_value::<Usage>(usage)
            .ok()
            .and_then(|usage| quota::snapshot(&usage))
            .ok_or(GeminiAppError::UnreadableAnswer)?;
        *limits = Some((Instant::now(), snapshot.clone()));
        Ok(snapshot)
    }

    async fn ask(&self, call: &'static str) -> Result<Value, GeminiAppError> {
        let answer = self.bridge.call(SITE, call, json!({}))?.result();
        timeout(PATIENCE, answer)
            .await
            .map_err(|_| GeminiAppError::Silent)?
            .map_err(Into::into)
    }

    /// Cancels every running turn and waits for them.
    pub async fn shutdown(&self) {
        self.stop.cancel();
        self.turns.close();
        self.turns.wait().await;
    }
}
