//! The channel from the instance's two upstream streams to one running turn.

use std::sync::{Arc, Mutex, PoisonError};

use liftgate_grok_bot_proto::messages::{AgentLiveState, ReplyPreview, TranscriptRows, TurnFailed};
use liftgate_provider_chat::{ClientToolCall, ToolBridge};
use liftgate_tool_virtualizer::LocalReplyKind;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::error::GrokBotRuntimeError;

/// Events queued per turn. Previews are dropped first, so they never take the last half.
pub(crate) const ROUTE_QUEUE: usize = 256;

/// Something upstream did for the turn's bot.
#[derive(Debug)]
pub(crate) enum RouteEvent {
    Preview(ReplyPreview),
    Rows(TranscriptRows),
    Live(AgentLiveState),
    TurnFailed(TurnFailed),
    /// The bot called a harness tool and waits for its result.
    ToolCall {
        request_id: String,
        call: ClientToolCall,
    },
    /// A tool call was answered locally.
    LocalTool(LocalReplyKind),
    /// Upstream withdrew a tool request.
    Cancelled {
        request_id: String,
    },
}

/// One running turn as the multiplexers see it.
pub(crate) struct Route {
    pub(crate) agent_id: String,
    pub(crate) session_id: String,
    pub(crate) tools: Arc<ToolBridge>,
    tx: mpsc::Sender<RouteEvent>,
    failed: CancellationToken,
    failure: Mutex<Option<GrokBotRuntimeError>>,
}

impl Route {
    pub(crate) fn new(
        agent_id: String,
        session_id: String,
        tools: Arc<ToolBridge>,
    ) -> (Arc<Self>, mpsc::Receiver<RouteEvent>) {
        let (tx, rx) = mpsc::channel(ROUTE_QUEUE);
        let route = Arc::new(Self {
            agent_id,
            session_id,
            tools,
            tx,
            failed: CancellationToken::new(),
            failure: Mutex::new(None),
        });
        (route, rx)
    }

    /// Queues an event the turn needs; a full queue fails the turn rather than block the
    /// multiplexer that serves every turn. Returns whether it was queued.
    pub(crate) fn deliver(&self, event: RouteEvent) -> bool {
        match self.tx.try_send(event) {
            Ok(()) => true,
            Err(mpsc::error::TrySendError::Full(_)) => {
                self.fail(GrokBotRuntimeError::Backpressure);
                false
            }
            Err(mpsc::error::TrySendError::Closed(_)) => false,
        }
    }

    /// Queues an event the turn can do without (a cumulative preview, a telemetry note),
    /// keeping half the queue for the rest.
    pub(crate) fn offer(&self, event: RouteEvent) {
        if self.tx.capacity() > ROUTE_QUEUE / 2 {
            let _ = self.tx.try_send(event);
        }
    }

    /// Ends the turn with `error`; the first failure wins.
    pub(crate) fn fail(&self, error: GrokBotRuntimeError) {
        self.failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert(error);
        self.failed.cancel();
    }

    pub(crate) fn failed(&self) -> &CancellationToken {
        &self.failed
    }

    pub(crate) fn take_failure(&self) -> Option<GrokBotRuntimeError> {
        self.failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
}
