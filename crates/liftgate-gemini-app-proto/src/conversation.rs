//! Where a message continues from.

use serde_json::{Value, json};

const DRAFT_SLOT: usize = 2;
const CONTEXT_SLOT: usize = 9;

/// The place in a conversation the next message goes on from: the server's ids for the
/// conversation, its last reply and that reply's draft, and the context it saved. Sent back as
/// received, since it means something only to the server. The default starts a conversation.
#[derive(Clone, Debug, PartialEq)]
pub struct Conversation([Value; 10]);

impl Default for Conversation {
    fn default() -> Self {
        let mut slots = [const { Value::Null }; 10];
        for id in [0, 1, DRAFT_SLOT, CONTEXT_SLOT] {
            slots[id] = json!("");
        }
        Self(slots)
    }
}

impl Conversation {
    pub(crate) const fn slots(&self) -> &[Value; 10] {
        &self.0
    }

    /// Takes the ids in `update`. Replies send them piecemeal, so an empty slot keeps its value.
    pub(crate) fn merge(&mut self, update: &[Value]) {
        for (slot, value) in self.0.iter_mut().zip(update) {
            if !value.is_null() && value.as_str() != Some("") {
                slot.clone_from(value);
            }
        }
    }

    pub(crate) fn set_draft(&mut self, id: &str) {
        self.0[DRAFT_SLOT] = json!(id);
    }

    pub(crate) fn set_context(&mut self, context: &str) {
        self.0[CONTEXT_SLOT] = json!(context);
    }
}
