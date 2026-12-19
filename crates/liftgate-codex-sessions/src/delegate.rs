//! Explicit delegation from the original account. The managed profile owns
//! the new thread. The sender receives IDs, never its peer's route credentials.

use std::fs::File;
use std::time::Duration;

use liftgate_codex_delegation::{Menu, Task};
use serde_json::{Value, json};
use tokio::time::{Instant, sleep_until, timeout_at};
use uuid::Uuid;

use super::{Desktop, Error, MESSAGE_BYTES, Pair, Side};

/// Short-lived capability for an already running managed profile. No Debug,
/// cloning, serialization, endpoint overrides or raw upstream credentials.
pub struct Gateway {
    _lock: File,
    pub(super) port: u16,
    pub(super) token: String,
    pub(super) menu: Menu,
    notified: Option<bool>,
}

impl Gateway {
    pub fn new(
        lock: File,
        port: u16,
        token: String,
        data: &[u8],
        notified: Option<bool>,
    ) -> Result<Self, Error> {
        let menu = serde_json::from_slice(data).map_err(|_| Error::Catalog)?;
        Ok(Self {
            _lock: lock,
            port,
            token,
            menu,
            notified,
        })
    }
}

impl Pair {
    pub(super) async fn models(
        &self,
        desktop: &impl Desktop,
        provider: Option<&str>,
        search: Option<&str>,
        refresh: bool,
        offset: Option<u32>,
    ) -> Result<Value, Error> {
        let gateway = desktop.gateway(&self.liftgate, refresh).await?;
        let skip = offset.unwrap_or(0) as usize;
        let limit = if offset.is_some() { 40 } else { usize::MAX };
        let mut items = gateway.menu.items(provider, search).skip(skip);
        let models: Vec<_> = items.by_ref().take(limit).collect();
        let next = items.next().map(|_| skip + models.len());
        Ok(
            json!({"side":"liftgate","models":models,"nextOffset":next,"appNotified":gateway.notified}),
        )
    }

    pub(super) async fn delegate(
        &self,
        desktop: &impl Desktop,
        mut task: Task,
        message: &str,
        wait: u64,
    ) -> Result<Value, Error> {
        if message.trim().is_empty() || message.len() > MESSAGE_BYTES {
            return Err(Error::Input);
        }
        task.cwd = dunce::canonicalize(&task.cwd).map_err(|_| Error::Workspace)?;
        if !task.cwd.is_dir() {
            return Err(Error::Workspace);
        }
        let receipt = self.dispatch(desktop, task, message).await?;
        let mut result = json!({"side":"liftgate","threadId":receipt.thread,"messageId":receipt.message,
            "turnId":receipt.turn,"model":receipt.selected.model,"provider":receipt.selected.provider,
            "effort":receipt.selected.effort,"status":"started"});
        // Never lose a dispatch receipt on a read timeout or replay failure.
        if wait > 0
            && let Ok(state) = self.wait_task(receipt.thread, receipt.message, wait).await
            && state["turnId"] == result["turnId"]
        {
            result["status"] = state["status"].clone();
            result["answer"] = state["answer"].clone();
            result["truncated"] = state["truncated"].clone();
        }
        Ok(result)
    }

    /// Correlate the requested client ID, never the newest assistant message.
    /// Replay only visible, redacted answer text from the matching completed turn.
    pub(super) async fn wait_task(
        &self,
        id: Uuid,
        message: Uuid,
        seconds: u64,
    ) -> Result<Value, Error> {
        self.with_client(Side::Liftgate, async |client| {
            let end = Instant::now() + Duration::from_secs(seconds);
            let mut result =
                json!({"side":"liftgate","threadId":id,"messageId":message,"status":"unknown"});
            loop {
                // The desktop indexes a newly persisted thread asynchronously.
                let deadline = if seconds == 0 {
                    Instant::now() + Duration::from_secs(15)
                } else {
                    end
                };
                let turn = timeout_at(deadline, async {
                    if client.lookup(id, false).await?.is_none() {
                        return Ok(None);
                    }
                    client.find_turn(id, message).await
                })
                .await;
                let Ok(turn) = turn else {
                    break;
                };
                if let Some(turn) = turn? {
                    result["status"] = json!(turn.status);
                    result["turnId"] = json!(turn.id);
                    if turn.status == "completed" {
                        if let Some(msg) = turn
                            .messages
                            .iter()
                            .rev()
                            .find(|m| m.role == "assistant" && m.phase != Some("commentary"))
                        {
                            let len = msg
                                .text
                                .floor_char_boundary(MESSAGE_BYTES.min(msg.text.len()));
                            result["answer"] = json!(&msg.text[..len]);
                            result["truncated"] = json!(len != msg.text.len());
                        }
                        break;
                    }
                    if matches!(turn.status.as_str(), "failed" | "interrupted") {
                        break;
                    }
                }
                if Instant::now() >= end {
                    break;
                }
                sleep_until(end.min(Instant::now() + Duration::from_secs(1))).await;
            }
            Ok(result)
        })
        .await
    }
}
