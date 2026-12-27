//! What Responses clients name instead of sending it again.
//!
//! With `previous_response_id` a client may send only what is new and name the answer that it goes
//! on from, the last one or an earlier one. [`ResponseHistory`] keeps the conversation of every
//! answer, whichever provider gave it, and puts it in front of the request. It also keeps the
//! output items, for a client that sends the whole conversation but only refers to what it got.
//! The recent ones of both are in `continuations.json`, too, for after a restart.

#![forbid(unsafe_code)]

mod exchange;
mod items;
mod store;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use liftgate_state_file::write_compact_json_private;
use liftgate_types::canonical::{
    CanonicalToolSpec, HistoryScope, NormalizedTurnRequest, ProtocolDeveloperSlot,
};
use liftgate_types::openai::{ResponseInputItem, ResponseOutputItem};
use serde_json::value::to_raw_value;
use thiserror::Error;
use tokio::runtime::Handle;
use tokio::task::JoinHandle;

pub use store::Conversation;
use store::Store;

/// The file in the state directory.
pub const FILE: &str = "continuations.json";
/// The items of an answer are stored right after its conversation, so one write can serve both.
const WRITE_AFTER: Duration = Duration::from_millis(100);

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
    /// what is new in the request. If nobody knows the answer, a request that has a past of its own
    /// only loses the name.
    pub fn restore(&self, req: &mut NormalizedTurnRequest) -> Result<Restored, UnknownResponse> {
        self.restore_for(req, &HistoryScope::Shared)
    }

    pub fn restore_for(
        &self,
        req: &mut NormalizedTurnRequest,
        scope: &HistoryScope,
    ) -> Result<Restored, UnknownResponse> {
        let Some(named) = req.previous_response_id.as_deref() else {
            return Ok(Restored::default());
        };
        let stored = lock(&self.store).get(named, scope)?;
        let Some(stored) = stored else {
            // Never turn an explicit session ID into an ambiguous prefix
            // match for an account-bound or unverified request.
            if scope.shared() && exchange::has_a_past(&req.messages) {
                req.previous_response_id = None;
                return Ok(Restored::default());
            }
            return Err(UnknownResponse {
                response_id: named.to_owned(),
            });
        };
        let base = req.take_base_instructions();
        req.drop_first_messages(exchange::repeated(&req.messages, &stored));
        // The first `instructions` of a conversation stay. New ones wait for the next question,
        // because nothing may stand between a call and its result.
        let mut slots = stored.developer_slots.iter();
        let mut messages = req.messages.iter();
        if let Some(base) = base
            && !slots.any(ProtocolDeveloperSlot::is_base)
            && let Some(at) = messages.position(|msg| !exchange::has_result(msg))
        {
            req.insert_base_instructions(at, base);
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

    /// Find the first stored reference's required scope without expanding
    /// any content. All references must agree when we resolve them.
    /// Only shared drivers can use the legacy note for a missing item.
    pub fn required_scope(&self, input: &[ResponseInputItem]) -> Option<HistoryScope> {
        let mut ids = input.iter().filter_map(ResponseInputItem::reference);
        let first = ids.next()?;
        let store = lock(&self.store);
        store
            .items
            .scope(first)
            .or_else(|| ids.find_map(|id| store.items.scope(id)))
            .or(Some(HistoryScope::Shared))
    }

    /// Scope and fetch each wire item under the same lock. A mixed-account
    /// request is rejected, even when the client supplied additional history.
    pub fn resolve_for(
        &self,
        input: &mut Vec<ResponseInputItem>,
        scope: HistoryScope,
    ) -> Result<usize, UnknownResponse> {
        let mut seen = HashSet::new();
        let mut missing = 0;
        let mut rejected = None;
        input.retain_mut(|item| {
            let Some(id) = item.reference() else {
                return true;
            };
            if !seen.insert(id.to_owned()) {
                return false;
            }
            let stored = {
                let mut store = lock(&self.store);
                if store.items.scope(id).is_some_and(|owner| owner != scope) {
                    rejected = Some(UnknownResponse {
                        response_id: id.to_owned(),
                    });
                    return true;
                }
                store.items.get(id)
            };
            match stored.and_then(|wire| serde_json::from_str(wire.get()).ok()) {
                Some(stored) => *item = stored,
                None if scope.shared() => missing += 1,
                None => {
                    rejected = Some(UnknownResponse {
                        response_id: id.to_owned(),
                    })
                }
            }
            true
        });
        rejected.map_or(Ok(missing), Err)
    }

    /// Stores what the client got of an answer, for a request that refers to it.
    pub fn save_items(&self, output: &[ResponseOutputItem]) {
        self.save_items_for(output, HistoryScope::Shared);
    }

    pub fn save_items_for(&self, output: &[ResponseOutputItem], scope: HistoryScope) {
        if scope == HistoryScope::Unverified {
            return;
        }
        let items: Vec<_> = output
            .iter()
            .filter_map(|item| Some((item.replayed_id()?.into(), to_raw_value(item).ok()?.into())))
            .collect();
        if !items.is_empty() {
            self.change(|store| {
                for (id, wire) in items {
                    store.items.put(id, wire, scope.clone());
                }
            });
        }
    }

    /// Stores the conversation of an answer, for a request that names it. `named` is the answer that
    /// this one's request named.
    pub fn save(&self, response_id: String, named: Option<&str>, conversation: Conversation) {
        self.save_for(response_id, named, conversation, HistoryScope::Shared);
    }

    pub fn save_for(
        &self,
        response_id: String,
        named: Option<&str>,
        mut conversation: Conversation,
        scope: HistoryScope,
    ) {
        if scope == HistoryScope::Unverified {
            return;
        }
        conversation.answer_hosted_image();
        self.change(|store| store.put(response_id, named, conversation, scope));
    }

    /// Changes what is stored. The file follows in the background, so that no request waits for the
    /// disk.
    fn change(&self, edit: impl FnOnce(&mut Store)) {
        // The slot keeps the order of the writers, so `flush` waits for the last one.
        let mut writer = lock(&self.writer);
        if !lock(&self.store).change(edit) {
            return;
        }
        let store = Arc::clone(&self.store);
        let write = move |pause| {
            thread::sleep(pause);
            loop {
                // In a statement of its own the lock is not held while the file is written.
                let next = lock(&store).next_write();
                let Some((path, file)) = next else { break };
                // The copy in memory serves this process. The file only helps after a restart.
                let _ = write_compact_json_private(&path, &file);
            }
        };
        match Handle::try_current() {
            Ok(runtime) => *writer = Some(runtime.spawn_blocking(move || write(WRITE_AFTER))),
            Err(_) => write(Duration::ZERO),
        }
    }

    /// Waits until the file has all that is stored now.
    pub async fn flush(&self) {
        let writer = lock(&self.writer).take();
        if let Some(writer) = writer {
            let _ = writer.await;
        }
    }

    /// Bounds the memory of the stored conversations and items.
    pub fn limit_bytes(&self, max_bytes: usize) {
        lock(&self.store).limit_bytes(max_bytes);
    }

    /// The memory that the stored conversations and items hold.
    #[must_use]
    pub fn retained_bytes(&self) -> usize {
        lock(&self.store).retained_bytes()
    }
}
