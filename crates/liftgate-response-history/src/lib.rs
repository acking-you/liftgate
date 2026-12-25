//! The conversations that Responses clients continue with `previous_response_id`.
//!
//! Such a client may send only what is new and name the answer that it goes on from, the last one
//! or an earlier one. [`ResponseHistory`] keeps the conversation of every answer, whichever
//! provider gave it, and puts it in front of the request. The recent ones are also in
//! `continuations.json`, for after a restart.

#![forbid(unsafe_code)]

mod exchange;
mod store;

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use liftgate_state_file::write_compact_json_private;
use liftgate_types::canonical::{
    CanonicalPart, CanonicalToolSpec, NormalizedTurnRequest, ProtocolDeveloperSlot,
    ProtocolDeveloperSlotKind,
};
use thiserror::Error;
use tokio::runtime::Handle;
use tokio::task::JoinHandle;

pub use store::Conversation;
use store::Store;

/// The file in the state directory.
pub const FILE: &str = "continuations.json";

/// A request names an answer that is not stored.
#[derive(Debug, Error, PartialEq, Eq)]
#[error("previous response `{response_id}` not found")]
pub struct UnknownResponse {
    pub response_id: String,
}

/// What a request got from the stored conversation of the answer that it names.
#[derive(Debug, Default)]
pub struct Restored {
    /// How many messages stand in front of those that the client sent.
    pub messages: usize,
    pub client_tools: Vec<CanonicalToolSpec>,
}

#[derive(Debug, Default)]
pub struct ResponseHistory {
    store: Arc<Mutex<Store>>,
    /// The last task that wrote the file.
    writer: Mutex<Option<JoinHandle<()>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl ResponseHistory {
    /// Goes on with what an earlier run left in `file`.
    #[must_use]
    pub fn open(file: PathBuf) -> Self {
        Self {
            store: Arc::new(Mutex::new(Store::open(file))),
            writer: Mutex::default(),
        }
    }

    /// Puts the stored conversation of the answer that `req.previous_response_id` names in front of
    /// what the client sent. A request that brings its whole conversation is treated like any
    /// other instead, and loses the name.
    pub fn restore(&self, req: &mut NormalizedTurnRequest) -> Result<Restored, UnknownResponse> {
        let Some(named) = req.previous_response_id.as_deref() else {
            return Ok(Restored::default());
        };
        let stored = lock(&self.store).get(named);
        if exchange::is_whole(&req.messages, stored.as_ref().map(|c| &c.messages[..])) {
            req.previous_response_id = None;
            return Ok(Restored {
                messages: 0,
                client_tools: stored.map(|c| c.client_tools).unwrap_or_default(),
            });
        }
        let Some(stored) = stored else {
            return Err(UnknownResponse {
                response_id: named.to_owned(),
            });
        };
        if stored.developer_slots.iter().any(is_base) || begins_with_a_result(req) {
            req.drop_base_instructions();
        }
        let messages = stored.messages.len();
        req.prepend_history_with_slots(stored.messages, stored.developer_slots);
        if req.detected_harness.is_none() {
            req.detected_harness = stored.detected_harness;
        }
        Ok(Restored {
            messages,
            client_tools: stored.client_tools,
        })
    }

    /// Stores the conversation of an answer, for a request that names it. `named` is the answer that
    /// this one's request named. The file is written in the background, so that no request waits
    /// for the disk.
    pub fn save(&self, response_id: String, named: Option<&str>, mut conversation: Conversation) {
        conversation.answer_hosted_image();
        // The slot keeps the order of the writers, so `flush` waits for the last one.
        let mut writer = lock(&self.writer);
        if !lock(&self.store).insert(response_id, named, conversation) {
            return;
        }
        let store = Arc::clone(&self.store);
        let write = move || {
            // In a statement of its own the lock is not held while the file is written.
            while let Some((path, file)) = { lock(&store).next_write() } {
                // The copy in memory serves this process. The file only helps after a restart.
                let _ = write_compact_json_private(&path, &file);
            }
        };
        match Handle::try_current() {
            Ok(runtime) => *writer = Some(runtime.spawn_blocking(write)),
            Err(_) => write(),
        }
    }

    /// Waits until the file has every answer that is stored now.
    pub async fn flush(&self) {
        let writer = lock(&self.writer).take();
        if let Some(writer) = writer {
            let _ = writer.await;
        }
    }

    /// Bounds the memory of the stored conversations.
    pub fn limit_bytes(&self, max_bytes: usize) {
        lock(&self.store).limit_bytes(max_bytes);
    }

    /// The memory that the stored conversations hold.
    #[must_use]
    pub fn retained_bytes(&self) -> usize {
        lock(&self.store).retained_bytes()
    }
}

/// Whether this is where the `instructions` of a request stand.
const fn is_base(slot: &ProtocolDeveloperSlot) -> bool {
    matches!(slot.kind, ProtocolDeveloperSlotKind::PrimaryBase)
}

/// Whether the client first sends the result of a call. Nothing may stand between the two, so new
/// `instructions` wait for the next question.
fn begins_with_a_result(req: &NormalizedTurnRequest) -> bool {
    let instructions = usize::from(req.developer_slots.iter().any(is_base));
    let mut parts = req.messages.iter().flat_map(|msg| &msg.parts);
    matches!(
        parts.nth(instructions),
        Some(CanonicalPart::ToolResult { .. })
    )
}
