//! The conversations of finished turns, kept so that a session's next turn sends only what is new.

use std::collections::HashMap;
use std::time::Duration;

use liftgate_gemini_app_proto::Conversation;
use liftgate_types::canonical::CanonicalMessage;
use liftgate_types::session_key::hash_conversation_prefix;
use tokio::time::Instant;

/// How many sessions one instance keeps, and for how long.
const MAX_SESSIONS: usize = 64;
const SESSION_TTL: Duration = Duration::from_secs(2 * 60 * 60);

/// One session's conversation after its latest turn.
#[derive(Clone, Debug)]
pub(crate) struct Kept {
    /// liftgate's id for the session, which also frames its tool calls.
    pub(crate) session_id: String,
    pub(crate) conversation: Conversation,
    /// The system instructions the conversation started with.
    pub(crate) instructions: u64,
    /// The tools it was last told about.
    pub(crate) tools: u64,
    /// Whether it was ever told about any, and so may call one.
    pub(crate) knows_tools: bool,
    /// How much of the harness's history it has seen, its own replies included.
    pub(crate) seen: usize,
    pub(crate) seen_hash: u64,
    /// The text in the conversation, both sides.
    pub(crate) context_bytes: usize,
    /// History references only this session may read.
    pub(crate) history_refs: Vec<String>,
    /// Answers to tool calls served here that go out ahead of the next message.
    pub(crate) unsent: String,
    pub(crate) turns: u64,
    pub(crate) last_used: Instant,
}

/// Recently used sessions, the latest last.
#[derive(Debug, Default)]
pub(crate) struct Conversations(Vec<Kept>);

impl Conversations {
    /// The conversation that `messages` goes on from: the longest match, then the latest. It
    /// stays here, so a turn that fails on the way can be tried again from the same place.
    pub(crate) fn find(
        &mut self,
        instructions: u64,
        messages: &[CanonicalMessage],
    ) -> Option<Kept> {
        self.0.retain(|kept| kept.last_used.elapsed() < SESSION_TTL);
        let mut hashes: HashMap<usize, u64> = HashMap::new();
        self.0
            .iter()
            .filter(|kept| {
                kept.instructions == instructions
                    && messages.len() > kept.seen
                    && messages.get(..kept.seen).is_some_and(|prefix| {
                        *hashes
                            .entry(kept.seen)
                            .or_insert_with(|| hash_conversation_prefix(prefix))
                            == kept.seen_hash
                    })
            })
            .max_by_key(|kept| kept.seen)
            .cloned()
    }

    /// Keeps a session's latest conversation in place of its earlier one.
    pub(crate) fn keep(&mut self, kept: Kept) {
        self.forget(&kept.session_id);
        if self.0.len() >= MAX_SESSIONS {
            self.0.remove(0);
        }
        self.0.push(kept);
    }

    pub(crate) fn forget(&mut self, session_id: &str) {
        self.0.retain(|kept| kept.session_id != session_id);
    }
}
