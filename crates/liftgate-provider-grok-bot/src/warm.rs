//! Finished sessions kept for their next turn, and the reply-preview state a session carries
//! across turns.

use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use liftgate_provider_stateful::pool::hash_conversation_prefix;
use liftgate_types::canonical::{CanonicalMessage, CanonicalRole};
use tokio::time::Instant;

/// How many finished sessions one instance keeps, and for how long.
pub(crate) const MAX_WARM_SESSIONS: usize = 64;
pub(crate) const WARM_SESSION_TTL: Duration = Duration::from_secs(45 * 60);

/// The upstream transcript is distinct from Liftgate's MCP session. Row creation
/// order, not the watch's update cursor, is the boundary between assistant turns.
#[derive(Clone, Debug, Default)]
pub(crate) struct TranscriptPosition {
    pub(crate) session_id: String,
    pub(crate) seq: u64,
}

/// The desktop plugin is attached once, so a warm turn inherits the
/// original reason even if another bot has since attached successfully.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Bridge {
    DesktopMcp,
    WithoutPlugin(liftgate_xml_tools::FallbackReason),
}

impl Bridge {
    pub(crate) fn native(self) -> bool {
        matches!(self, Self::DesktopMcp)
    }

    pub(crate) fn transport(
        self,
        has_tools: bool,
    ) -> liftgate_types::telemetry::ClientToolTransport {
        use liftgate_types::telemetry::ClientToolTransport;
        if !has_tools {
            return ClientToolTransport::None;
        }
        match self {
            Self::DesktopMcp => ClientToolTransport::Mcp,
            Self::WithoutPlugin(reason) => ClientToolTransport::XmlFallback { reason },
        }
    }
}

/// A session's bot between turns.
#[derive(Debug)]
pub(crate) struct WarmSession {
    pub(crate) agent_id: String,
    /// liftgate's id for the session, which routes its desktop MCP calls.
    pub(crate) session_id: String,
    pub(crate) bridge: Bridge,
    /// System instructions, native chat and the tool-id protocol the bot was set up with.
    pub(crate) fingerprint: u64,
    pub(crate) tools_fingerprint: u64,
    /// The history the bot has seen, assistant reply included.
    pub(crate) conversation_len: usize,
    pub(crate) conversation_hash: u64,
    /// After a settled, undispatched XML failure the caller may echo the
    /// streamed prose or retry with just the input it originally sent.
    pub(crate) retry_input: Option<(usize, u64)>,
    /// History references only this bot is allowed to read.
    pub(crate) history_refs: Vec<String>,
    /// The id of the last message sent, which the bot's turn settlement echoes.
    pub(crate) message_id: String,
    /// The newest transcript row the session has seen.
    pub(crate) transcript: TranscriptPosition,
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
        bridge: Bridge,
        fingerprint: u64,
        tools_fingerprint: u64,
        conversation: &[CanonicalMessage],
        message_id: String,
        transcript: TranscriptPosition,
        suspended: Vec<SuspendedCall>,
        unsent: String,
        previews: Previews,
        turns: u64,
    ) -> Self {
        Self {
            agent_id,
            session_id,
            bridge,
            fingerprint,
            tools_fingerprint,
            conversation_len: conversation.len(),
            conversation_hash: hash_conversation_prefix(conversation),
            retry_input: None,
            history_refs: Vec::new(),
            message_id,
            transcript,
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
            .filter(|(_, e)| e.fingerprint == fingerprint)
            .filter_map(|(i, e)| {
                let mut matches = |len, expected| {
                    let prefix = messages.get(..len)?;
                    let actual = hashes
                        .entry(len)
                        .or_insert_with(|| hash_conversation_prefix(prefix));
                    (len > 0 && *actual == expected).then_some((len, i))
                };
                if (messages.len() > e.conversation_len || e.retry_input.is_some())
                    && (e.retry_input.is_none()
                        || messages
                            .get(e.conversation_len)
                            .is_none_or(|m| m.role == CanonicalRole::User))
                    && let Some(found) = matches(e.conversation_len, e.conversation_hash)
                {
                    return Some(found);
                }
                let (len, hash) = e.retry_input?;
                // Never reuse a failed bot across a different assistant reply.
                if messages
                    .get(len)
                    .is_some_and(|m| m.role != CanonicalRole::User)
                {
                    return None;
                }
                matches(len, hash)
            })
            .max();
        let taken = found.map(|(start, i)| (self.entries.remove(i), start));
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
    seq: Option<u32>,
    sent: String,
    /// The preview includes a call whose arguments must come from a final row.
    held_tool: bool,
    /// A later preview may follow a different, already finalized entry.
    awaiting_text: bool,
}

/// Entries kept: a withdrawn or unfinished entry is forgotten once this many are newer.
const MAX_OPEN_ENTRIES: usize = 16;
// A readback can replay 32 rows with both entry ids and message ids.
const MAX_CLOSED_ENTRIES: usize = 64;

impl Previews {
    /// The new text of a cumulative preview, if any.
    pub(crate) fn preview(
        &mut self,
        entry_id: &str,
        seq: u32,
        text: &str,
        suffix: &str,
        withdrawn: bool,
    ) -> Option<String> {
        if self.closed.iter().any(|id| id == entry_id) {
            return None;
        }
        let entry = self.open_entry(entry_id)?;
        if entry
            .seq
            .is_some_and(|prev| seq < prev || (seq == prev && !withdrawn))
        {
            return None;
        }
        entry.seq = Some(seq);
        entry.held_tool = suffix.starts_with("<agy_tool_call_") && !withdrawn;
        entry.awaiting_text = !withdrawn && !text.trim().is_empty();
        if withdrawn {
            return None;
        }
        advance(&mut entry.sent, text)
    }

    pub(crate) fn awaiting_text(&self) -> bool {
        self.open.iter().any(|entry| entry.awaiting_text)
    }

    pub(crate) fn awaiting_tool(&self) -> bool {
        self.open.iter().any(|entry| entry.held_tool)
    }

    /// A watch preview may use the row id while its body has a separate message id.
    /// Reconcile only prose by length. A rewritten final row must contribute its
    /// complete tool suffix even when the final prose is shorter than the preview.
    pub(crate) fn row(
        &mut self,
        entry_id: &str,
        message_id: &str,
        prose: &str,
        suffix: &str,
        streaming: bool,
    ) -> Option<String> {
        let matches_id = |id: &str| id == entry_id || (!message_id.is_empty() && id == message_id);
        if self.closed.iter().any(|id| matches_id(id)) {
            return None;
        }
        let at = self
            .open
            .iter()
            .position(|e| matches_id(&e.id))
            .or_else(|| {
                self.open.iter().position(|e| {
                    e.id.is_empty()
                        && (!e.sent.is_empty() || e.held_tool)
                        && prose.starts_with(e.sent.as_str())
                })
            });
        if let Some(entry) = at.and_then(|at| self.open.get_mut(at)) {
            entry_id.clone_into(&mut entry.id);
        }
        let entry = self.open_entry(entry_id)?;
        let mut delta = advance(&mut entry.sent, prose).unwrap_or_default();
        if streaming {
            entry.held_tool |= suffix.starts_with("<agy_tool_call_");
            entry.awaiting_text |= !prose.trim().is_empty();
        } else {
            delta.push_str(suffix);
            self.open.retain(|e| !matches_id(&e.id));
            for id in [entry_id, message_id] {
                if id.is_empty() || self.closed.back().is_some_and(|last| last == id) {
                    continue;
                }
                if self.closed.len() >= MAX_CLOSED_ENTRIES {
                    self.closed.pop_front();
                }
                self.closed.push_back(id.to_owned());
            }
        }
        (!delta.is_empty()).then_some(delta)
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
    if sent.starts_with(text) {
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
