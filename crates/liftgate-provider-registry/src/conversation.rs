//! Conversation identity for stateless HTTP providers.
//!
//! Native APIs keep no server-side session, but a harness conversation still continues across
//! HTTP turns (and stays warm in the provider's prompt cache). This bounded tracker maps every
//! caller key of a conversation (session headers, `resp:` response ids, first-message anchors)
//! to one stable short id, so telemetry shows one session with increasing turns instead of a
//! "new" session per request.

use std::collections::{HashMap, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};

/// Keys remembered across all conversations (oldest evicted first).
pub const MAX_TRACKED_CONVERSATION_KEYS: usize = 8_192;

/// Result of recording one turn of a conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConversationTurn {
    /// Stable short id of the conversation (16 hex chars).
    pub conversation_id: String,
    /// 1-based turn number within the conversation.
    pub turn_index: u64,
    /// `true` when an earlier turn of this conversation was seen.
    pub continued: bool,
}

#[derive(Debug, Default)]
pub(crate) struct ConversationTracker {
    key_to_conversation: HashMap<String, String>,
    key_order: VecDeque<String>,
    turns: HashMap<String, u64>,
}

impl ConversationTracker {
    /// Records a turn whose identifying keys are `keys` (most specific first) and binds them all.
    pub(crate) fn record_turn(&mut self, keys: &[String]) -> ConversationTurn {
        let existing = keys
            .iter()
            .find_map(|k| self.key_to_conversation.get(k).cloned());
        let continued = existing.is_some();
        let conversation_id = existing.unwrap_or_else(|| short_id(keys));
        for key in keys.iter().filter(|k| !k.is_empty()) {
            if self
                .key_to_conversation
                .insert(key.clone(), conversation_id.clone())
                .is_none()
            {
                self.key_order.push_back(key.clone());
            }
        }
        while self.key_order.len() > MAX_TRACKED_CONVERSATION_KEYS {
            if let Some(old) = self.key_order.pop_front()
                && let Some(conv) = self.key_to_conversation.remove(&old)
                && !self.key_to_conversation.values().any(|c| c == &conv)
            {
                self.turns.remove(&conv);
            }
        }
        let turn = self.turns.entry(conversation_id.clone()).or_insert(0);
        *turn = turn.saturating_add(1);
        ConversationTurn {
            conversation_id,
            turn_index: *turn,
            continued,
        }
    }
}

fn short_id(keys: &[String]) -> String {
    let mut hasher = DefaultHasher::new();
    match keys.first() {
        Some(first) => first.hash(&mut hasher),
        None => uuid::Uuid::new_v4().hash(&mut hasher),
    }
    format!("{:016x}", hasher.finish())
}
