//! A running call, as the one who made it sees it.

use std::time::Duration;

use serde_json::Value;
use tokio::sync::mpsc;
use tokio::time::timeout;

use crate::{BridgeError, BrowserBridge, News};

/// How often a silent call checks that the browser is still there.
const CHECK: Duration = Duration::from_secs(5);

/// What a call says next.
#[derive(Debug)]
pub enum Answer {
    Event(Value),
    /// Its result. Nothing follows.
    Done(Value),
}

/// A call that runs in the browser until its result, or until this is dropped.
pub struct Call<'a> {
    bridge: &'a BrowserBridge,
    id: String,
    heard: mpsc::UnboundedReceiver<News>,
}

impl<'a> Call<'a> {
    pub(crate) const fn new(
        bridge: &'a BrowserBridge,
        id: String,
        heard: mpsc::UnboundedReceiver<News>,
    ) -> Self {
        Self { bridge, id, heard }
    }

    pub async fn next(&mut self) -> Result<Answer, BridgeError> {
        loop {
            match timeout(CHECK, self.heard.recv()).await {
                Ok(Some(News::Event(event))) => return Ok(Answer::Event(event)),
                Ok(Some(News::Result(result))) => return Ok(Answer::Done(result)),
                Ok(Some(News::Failure(failure))) => return Err(failure.into()),
                Ok(None) => return Err(BridgeError::Gone),
                Err(_) if self.bridge.connected().is_none() => return Err(BridgeError::Gone),
                Err(_) => {}
            }
        }
    }

    /// Waits for the result alone.
    pub async fn result(mut self) -> Result<Value, BridgeError> {
        loop {
            if let Answer::Done(result) = self.next().await? {
                return Ok(result);
            }
        }
    }
}

impl Drop for Call<'_> {
    fn drop(&mut self) {
        self.bridge.forget(&self.id);
    }
}
