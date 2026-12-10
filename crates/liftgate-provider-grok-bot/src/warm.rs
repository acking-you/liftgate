//! Finished sessions kept for their next turn, and the reply-preview state a session carries
//! across turns.

use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use liftgate_provider_stateful::pool::hash_conversation_prefix;
use liftgate_types::canonical::CanonicalMessage;
use tokio::time::Instant;

/// How many finished sessions one instance keeps, and for how long.
pub(crate) const MAX_WARM_SESSIONS: usize = 64;
pub(crate) const WARM_SESSION_TTL: Duration = Duration::from_secs(45 * 60);

/// A session's bot between turns.
#[derive(Debug)]
pub(crate) struct WarmSession {
    pub(crate) agent_id: String,
    /// liftgate's id for the session, which routes its desktop MCP calls.
    pub(crate) session_id: String,
    pub(crate) native_mcp: bool,
    /// System instructions, native chat and the tool-id protocol the bot was set up with.
    pub(crate) fingerprint: u64,
    pub(crate) tools_fingerprint: u64,
    /// The history the bot has seen, assistant reply included.
    pub(crate) conversation_len: usize,
    pub(crate) conversation_hash: u64,
    /// The id of the last message sent, which the bot's turn settlement echoes.
    pub(crate) message_id: String,
    /// The newest transcript row the session has seen.
    pub(crate) transcript_seq: u64,
    /// Tool calls the bot is still waiting on, in the order it made them.
    pub(crate) suspended: Vec<SuspendedCall>,
    /// Answers to tool calls served here that the bot has yet to see, sent ahead of the next
    /// message.
    pub(crate) unsent: String,
    pub(crate) previews: Previews,
    pub(crate) turns: u64,
    last_active: Instant,
}

impl WarmSession {
    #[expect(
        clippy::too_many_arguments,
        reason = "plain constructor of the cached fields"
    )]
    pub(crate) fn new(
        agent_id: String,
        session_id: String,
        native_mcp: bool,
        fingerprint: u64,
        tools_fingerprint: u64,
        conversation: &[CanonicalMessage],
        message_id: String,
        transcript_seq: u64,
        suspended: Vec<SuspendedCall>,
        unsent: String,
        previews: Previews,
        turns: u64,
    ) -> Self {
        Self {
            agent_id,
            session_id,
            native_mcp,
            fingerprint,
            tools_fingerprint,
            conversation_len: conversation.len(),
            conversation_hash: hash_conversation_prefix(conversation),
            message_id,
            transcript_seq,
            suspended,
            unsent,
            previews,
            turns,
            last_active: Instant::now(),
        }
    }
}

/// A desktop MCP call the harness has yet to answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SuspendedCall {
    pub(crate) request_id: String,
    /// The bot's id for the call, before any Anthropic encoding.
    pub(crate) call_id: String,
    pub(crate) suspended_at: Instant,
}

/// Bounded recently finished sessions, newest last.
#[derive(Debug, Default)]
pub(crate) struct WarmCache {
    entries: Vec<WarmSession>,
}

impl WarmCache {
    /// Takes the session whose history `messages` continues — the longest match, then the
    /// newest — with the index where the new messages start. Also returns expired sessions.
    pub(crate) fn take(
        &mut self,
        fingerprint: u64,
        messages: &[CanonicalMessage],
    ) -> (Option<(WarmSession, usize)>, Vec<WarmSession>) {
        let expired = self.prune();
        let mut hashes: HashMap<usize, u64> = HashMap::new();
        let found = self
            .entries
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, e)| {
                e.fingerprint == fingerprint
                    && e.conversation_len > 0
                    && messages.len() > e.conversation_len
            })
            .filter(|(_, e)| {
                let hash = *hashes.entry(e.conversation_len).or_insert_with(|| {
                    messages
                        .get(..e.conversation_len)
                        .map_or(0, hash_conversation_prefix)
                });
                hash == e.conversation_hash
            })
            .max_by_key(|(i, e)| (e.conversation_len, *i))
            .map(|(i, _)| i);
        let taken = found.map(|i| {
            let session = self.entries.remove(i);
            let start = session.conversation_len;
            (session, start)
        });
        (taken, expired)
    }

    /// Keeps `session`, returning the sessions it pushed out: expired ones, then the oldest
    /// idle one (or the oldest) when full.
    pub(crate) fn put(&mut self, mut session: WarmSession) -> Vec<WarmSession> {
        session.last_active = Instant::now();
        let mut evicted = self.prune();
        if self.entries.len() >= MAX_WARM_SESSIONS {
            let at = self
                .entries
                .iter()
                .position(|e| e.suspended.is_empty())
                .unwrap_or(0);
            if at < self.entries.len() {
                evicted.push(self.entries.remove(at));
            }
        }
        self.entries.push(session);
        evicted
    }

    /// Removes the sessions on `agent_id` (its transcript was cleared upstream).
    pub(crate) fn remove_agent(&mut self, agent_id: &str) -> Vec<WarmSession> {
        let (gone, kept) = std::mem::take(&mut self.entries)
            .into_iter()
            .partition(|e| e.agent_id == agent_id);
        self.entries = kept;
        gone
    }

    pub(crate) fn drain(&mut self) -> Vec<WarmSession> {
        std::mem::take(&mut self.entries)
    }

    fn prune(&mut self) -> Vec<WarmSession> {
        let now = Instant::now();
        let (expired, kept) = std::mem::take(&mut self.entries)
            .into_iter()
            .partition(|e| now.saturating_duration_since(e.last_active) > WARM_SESSION_TTL);
        self.entries = kept;
        expired
    }
}

/// How much of each reply entry the client has been sent, so cumulative previews and final
/// rows only ever add the rest. Carried across turns, so text that arrives after a suspension
/// is not sent twice.
#[derive(Clone, Debug, Default)]
pub(crate) struct Previews {
    /// Entries still being written, oldest first.
    open: VecDeque<OpenEntry>,
    /// Entries whose final row was sent; late previews of them are ignored.
    closed: VecDeque<String>,
}

/// An entry still being written: the last preview sequence and the text sent.
#[derive(Clone, Debug, Default)]
struct OpenEntry {
    id: String,
    seq: u32,
    sent: String,
}

/// Entries kept: a withdrawn or unfinished entry is forgotten once this many are newer.
const MAX_OPEN_ENTRIES: usize = 16;
const MAX_CLOSED_ENTRIES: usize = 32;

impl Previews {
    /// The new text of a cumulative preview, if any.
    pub(crate) fn preview(
        &mut self,
        entry_id: &str,
        seq: u32,
        text: &str,
        withdrawn: bool,
    ) -> Option<String> {
        if self.closed.iter().any(|id| id == entry_id) {
            return None;
        }
        let entry = self.open_entry(entry_id)?;
        if !entry.sent.is_empty() && seq <= entry.seq {
            return None;
        }
        entry.seq = seq;
        if withdrawn {
            return None;
        }
        advance(&mut entry.sent, text)
    }

    /// The rest of an entry's text from its transcript row; a final row closes the entry.
    pub(crate) fn row(&mut self, entry_id: &str, text: &str, last: bool) -> Option<String> {
        if self.closed.iter().any(|id| id == entry_id) {
            return None;
        }
        // A preview without an entry id belongs to the row that continues its text.
        if !self.open.iter().any(|e| e.id == entry_id)
            && let Some(at) = self.open.iter().position(|e| {
                e.id.is_empty() && !e.sent.is_empty() && text.starts_with(e.sent.as_str())
            })
            && let Some(mut unnamed) = self.open.remove(at)
        {
            entry_id.clone_into(&mut unnamed.id);
            self.open.push_back(unnamed);
        }
        let delta = advance(&mut self.open_entry(entry_id)?.sent, text);
        if last {
            self.open.retain(|e| e.id != entry_id);
            if self.closed.len() >= MAX_CLOSED_ENTRIES {
                self.closed.pop_front();
            }
            self.closed.push_back(entry_id.to_owned());
        }
        delta
    }

    /// `entry_id`'s open entry, made (forgetting the oldest when full) if new.
    fn open_entry(&mut self, entry_id: &str) -> Option<&mut OpenEntry> {
        if !self.open.iter().any(|e| e.id == entry_id) {
            if self.open.len() >= MAX_OPEN_ENTRIES {
                self.open.pop_front();
            }
            self.open.push_back(OpenEntry {
                id: entry_id.to_owned(),
                ..OpenEntry::default()
            });
        }
        self.open.iter_mut().rev().find(|e| e.id == entry_id)
    }
}

/// Extends `sent` to `text`. A rewrite only adds the characters past what was already shown.
fn advance(sent: &mut String, text: &str) -> Option<String> {
    if text.is_empty() {
        return None;
    }
    let delta = match text.strip_prefix(sent.as_str()) {
        Some(rest) => rest.to_owned(),
        None => text.chars().skip(sent.chars().count()).collect(),
    };
    sent.clear();
    sent.push_str(text);
    (!delta.is_empty()).then_some(delta)
}

#[cfg(test)]
mod tests {
    use liftgate_types::canonical::{CanonicalPart, CanonicalRole};

    use super::*;

    fn msg(role: CanonicalRole, text: &str) -> CanonicalMessage {
        CanonicalMessage {
            role,
            parts: vec![CanonicalPart::Text(text.to_owned())],
        }
    }

    #[test]
    fn reuses_a_bot_only_for_the_history_it_has_seen() {
        let seen = [
            msg(CanonicalRole::User, "hi"),
            msg(CanonicalRole::Assistant, "hello"),
        ];
        let session = WarmSession::new(
            "a".into(),
            "s".into(),
            true,
            7,
            0,
            &seen,
            "m".into(),
            3,
            Vec::new(),
            String::new(),
            Previews::default(),
            1,
        );
        let mut cache = WarmCache::default();
        assert!(cache.put(session).is_empty());

        let mut rewritten = seen.to_vec();
        rewritten[1] = msg(CanonicalRole::Assistant, "edited");
        rewritten.push(msg(CanonicalRole::User, "next"));
        assert!(cache.take(7, &rewritten).0.is_none());
        let mut next = seen.to_vec();
        next.push(msg(CanonicalRole::User, "next"));
        assert!(cache.take(8, &next).0.is_none(), "other instructions");
        let (found, _) = cache.take(7, &next);
        assert_eq!(
            found.map(|(s, start)| (s.agent_id, start)),
            Some(("a".into(), 2))
        );
    }

    #[test]
    fn previews_and_rows_only_send_new_text() {
        let mut p = Previews::default();
        assert_eq!(p.preview("e", 1, "Hel", false).as_deref(), Some("Hel"));
        assert_eq!(p.preview("e", 1, "Hello", false), None, "stale sequence");
        assert_eq!(p.preview("e", 2, "Hello", false).as_deref(), Some("lo"));
        assert_eq!(p.row("e", "Hello world", true).as_deref(), Some(" world"));
        assert_eq!(
            p.preview("e", 3, "Hello world!", false),
            None,
            "closed entry"
        );
    }
}
