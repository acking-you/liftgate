//! Bounded warm session pool for non-`agy` stateful stdio dialects (`codex app-server` & `grok-acp`).
//!
//! Preserves live child OS processes, native `threadId` / `sessionId` KV caches, and in-flight
//! suspended tool-call continuations (`item/tool/call` and loopback MCP) across HTTP turns.

use std::any::Any;
use std::collections::{HashSet, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

use liftgate_types::canonical::{
    CanonicalMessage, CanonicalPart, CanonicalRole, NormalizedTurnRequest, normalize_tool_call_stem,
};
use liftgate_types::session_key::{CodexWait, McpWireTool, ResentHistory};

use crate::adapters::{
    DialectSessionHandle, DialectTurnOutcome, StatefulClientToolSpec, StatefulDialect,
};
use crate::shared::{ProcessKey, Processes};
use crate::stdio_rpc::StdioRpcPeer;

/// Default cap on resident non-`agy` stateful sessions across providers.
pub const DEFAULT_MAX_POOLED_STATEFUL_SESSIONS: usize = 16;
/// Default idle TTL (`45 minutes`) before an untouched stateful session is reaped.
pub const DEFAULT_STATEFUL_IDLE_TTL: Duration = Duration::from_secs(45 * 60);

static NEXT_POOL_SLOT_ID: AtomicU64 = AtomicU64::new(1);

/// Live session checked out from or parked in [`StatefulSessionPool`].
pub struct PooledDialectSession {
    pub slot_id: u64,
    pub session_label: String,
    pub provider_id: String,
    /// A late check-in from an earlier sign-in must never match a new one
    /// that reused the same provider ID.
    pub account_generation: u64,
    pub dialect: StatefulDialect,
    pub peer: StdioRpcPeer,
    pub handle: DialectSessionHandle,
    pub system_fingerprint: u64,
    pub tools_fingerprint: u64,
    pub custom_tool_names: HashSet<String>,
    /// How many messages the session holds, as [`ConversationHashes`] counts them.
    pub conversation_len: usize,
    pub conversation_hash: u64,
    pub turn_count: u64,
    pub last_response_id: Option<String>,
    pub pending_tool_call_ids: Vec<String>,
    pub codex_wait: Option<CodexWait>,
    pub codex_thread: Option<Arc<str>>,
    /// Bounded list of local history files issued to this live session.
    pub history_refs: Vec<String>,
    pub suspension: DialectTurnOutcome,
    /// Opaque carrier allowing `liftgate-server` to keep `Arc<McpSessionHandle>` and parked
    /// loopback MCP `oneshot::Sender`s alive across turns without crate-cycle coupling.
    pub attached_state: Option<Box<dyn Any + Send + Sync>>,
    pub created_at: Instant,
    pub last_active: Instant,
}

impl PooledDialectSession {
    /// Constructs a newly initialized pooled session wrapper before running its first turn.
    #[must_use]
    #[expect(
        clippy::too_many_arguments,
        reason = "session constructor initializes all invariant fields once"
    )]
    pub fn new(
        provider_id: String,
        account_generation: u64,
        dialect: StatefulDialect,
        peer: StdioRpcPeer,
        handle: DialectSessionHandle,
        system_fingerprint: u64,
        tools_fingerprint: u64,
        custom_tool_names: HashSet<String>,
        attached_state: Option<Box<dyn Any + Send + Sync>>,
    ) -> Self {
        let slot_id = NEXT_POOL_SLOT_ID.fetch_add(1, Ordering::Relaxed);
        let dialect_tag = match dialect {
            StatefulDialect::CodexAppServer => "codex",
            StatefulDialect::GrokAcp => "grok-acp",
            StatefulDialect::CodeBuddyAcp => "codebuddy-acp",
            StatefulDialect::PiRpc => "pi-rpc",
            StatefulDialect::OmpRpc => "omp-rpc",
        };
        let session_label = format!(
            "{dialect_tag}:{provider_id}:{}:#{slot_id}",
            handle.remote_id()
        );
        let now = Instant::now();
        Self {
            slot_id,
            session_label,
            provider_id,
            account_generation,
            dialect,
            peer,
            handle,
            system_fingerprint,
            tools_fingerprint,
            custom_tool_names,
            conversation_len: 0,
            conversation_hash: 0,
            turn_count: 0,
            last_response_id: None,
            pending_tool_call_ids: Vec::new(),
            codex_wait: None,
            codex_thread: None,
            history_refs: Vec::new(),
            suspension: DialectTurnOutcome::CompletedIdle,
            attached_state,
            created_at: now,
            last_active: now,
        }
    }

    #[must_use]
    pub const fn is_suspended(&self) -> bool {
        !matches!(self.suspension, DialectTurnOutcome::CompletedIdle)
    }
}

/// Identity and rendered conversation used to look up a stateful session.
pub struct StatefulLookup<'a> {
    pub provider_id: &'a str,
    pub account_generation: u64,
    pub dialect: StatefulDialect,
    pub model: &'a str,
    pub request: &'a NormalizedTurnRequest,
    pub conv_msgs: &'a [CanonicalMessage],
    pub system_fingerprint: u64,
    pub tools_fingerprint: u64,
    /// The model can only use the tools its session opened with: the CLI takes no others later,
    /// and there is no dispatcher that calls them by name.
    pub tools_fixed: bool,
}

/// Result of matching an incoming conversation turn against [`StatefulSessionPool`].
pub enum StatefulCheckout {
    /// Resumes an in-flight turn paused on `item/tool/call` or loopback MCP tool execution.
    ResumedSuspended {
        session: Box<PooledDialectSession>,
        mail_reply: Option<CanonicalMessage>,
        delta_start: usize,
    },
    /// Reuses an idle warm session at a turn boundary, sending only new messages from `delta_start`.
    WarmIdle {
        session: Box<PooledDialectSession>,
        delta_start: usize,
    },
    /// No matching warm session exists; caller should spawn and initialize a new session.
    ColdNew,
}

#[derive(Default)]
struct PoolInner {
    entries: VecDeque<Box<PooledDialectSession>>,
    processes: Processes,
}

impl PoolInner {
    /// Ends the sessions whose process is gone or that nobody used for `idle_ttl`.
    fn evict_expired(&mut self, now: Instant, idle_ttl: Duration) {
        self.entries.retain(|entry| {
            !entry.peer.is_closed() && now.saturating_duration_since(entry.last_active) <= idle_ttl
        });
        self.processes.drop_stale();
    }

    /// Takes out the suspended session that waits for this request. Branches can wait for the same
    /// calls: one that can go on comes first, then the newest.
    fn take_waiting(
        &mut self,
        waits: impl Fn(&PooledDialectSession) -> bool,
        fits: impl Fn(&PooledDialectSession) -> bool,
    ) -> Option<Box<PooledDialectSession>> {
        let (idx, _) = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.is_suspended() && waits(entry))
            .max_by_key(|(idx, entry)| (fits(entry), *idx))?;
        self.entries.remove(idx)
    }
}

/// Bounded LRU session pool for `codex app-server` and `grok-acp` child processes.
#[derive(Clone)]
pub struct StatefulSessionPool {
    inner: Arc<Mutex<PoolInner>>,
    max_sessions: usize,
    idle_ttl: Duration,
}

impl std::fmt::Debug for StatefulSessionPool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let len = match self.inner.lock() {
            Ok(g) => g.entries.len(),
            Err(p) => p.into_inner().entries.len(),
        };
        f.debug_struct("StatefulSessionPool")
            .field("cached_sessions", &len)
            .field("max_sessions", &self.max_sessions)
            .finish()
    }
}

impl Default for StatefulSessionPool {
    fn default() -> Self {
        Self::new(
            DEFAULT_MAX_POOLED_STATEFUL_SESSIONS,
            DEFAULT_STATEFUL_IDLE_TTL,
        )
    }
}

impl StatefulSessionPool {
    #[must_use]
    pub fn new(max_sessions: usize, idle_ttl: Duration) -> Self {
        Self {
            inner: Arc::new(Mutex::new(PoolInner::default())),
            max_sessions: max_sessions.max(1),
            idle_ttl,
        }
    }

    pub(crate) fn with_processes<T>(&self, act: impl FnOnce(&mut Processes) -> T) -> T {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        act(&mut guard.processes)
    }

    /// Checks out either a suspended tool-continuation session or an idle prefix-matched warm session.
    /// The hashes of `conv_msgs` come back with it, for the turn to add its reply to.
    #[must_use]
    pub fn checkout(&self, lookup: StatefulLookup<'_>) -> (StatefulCheckout, ConversationHashes) {
        // A history can run to megabytes: read it before the pool is locked.
        let hashes = ConversationHashes::new(
            ResentHistory::of(&lookup.request.messages),
            lookup.conv_msgs,
        );
        (self.take(lookup, &hashes), hashes)
    }

    fn take(
        &self,
        lookup: StatefulLookup<'_>,
        conv_hashes: &ConversationHashes,
    ) -> StatefulCheckout {
        let StatefulLookup {
            provider_id,
            account_generation,
            dialect,
            model,
            request,
            conv_msgs,
            system_fingerprint,
            tools_fingerprint,
            tools_fixed,
        } = lookup;
        let previous_response_id = request.previous_response_id.as_deref();
        let delivery = CodexWait::delivery(request, model);
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };

        guard.evict_expired(Instant::now(), self.idle_ttl);

        let same_provider = |entry: &PooledDialectSession| {
            entry.provider_id == provider_id
                && entry.account_generation == account_generation
                && entry.dialect == dialect
        };
        // Whether a session can go on with the current instructions and tools.
        let fits = |entry: &PooledDialectSession| {
            entry.system_fingerprint == system_fingerprint
                && (!tools_fixed || entry.tools_fingerprint == tools_fingerprint)
        };

        // 1. Priority match: suspended session awaiting tool results for its open turn.
        // The request answers its calls, so nobody else will come for it. If it does not fit, it
        // ends here, and a new session gets the whole history.
        if let Some(session) = guard.take_waiting(
            |entry| {
                same_provider(entry)
                    && entry.codex_thread == request.codex_thread
                    && matches_suspended_entry(entry, previous_response_id, conv_msgs, conv_hashes)
            },
            fits,
        ) && fits(&session)
        {
            let delta_start = conv_hashes.end(session.conversation_len);
            return StatefulCheckout::ResumedSuspended {
                session,
                delta_start,
                mail_reply: None,
            };
        }

        // A typed Codex mailbox notification can replace a single wait_agent
        // round trip. Do not manufacture a tool call in the client's history.
        if let Some(mail) = delivery
            && let Some(delta_start) = conv_msgs.len().checked_sub(mail.message_count())
            && let Some(session) = guard.take_waiting(
                |entry| {
                    same_provider(entry)
                        && entry.codex_wait.as_ref() == Some(&mail.key)
                        && entry.pending_tool_call_ids.len() == 1
                },
                fits,
            )
            && fits(&session)
            && let [id] = session.pending_tool_call_ids.as_slice()
        {
            drop(guard);
            return StatefulCheckout::ResumedSuspended {
                mail_reply: Some(mail.reply(id)),
                session,
                delta_start,
            };
        }

        // 2. Prefix match: warm idle session at a completed turn boundary.
        if let Some(idx) = guard.entries.iter().rposition(|entry| {
            same_provider(entry)
                && entry.codex_thread == request.codex_thread
                && !entry.is_suspended()
                && entry.system_fingerprint == system_fingerprint
                && entry.tools_fingerprint == tools_fingerprint
                && matches_idle_prefix(entry, previous_response_id, conv_hashes)
        }) && let Some(session) = guard.entries.remove(idx)
        {
            let delta_start = conv_hashes.end(session.conversation_len);
            return StatefulCheckout::WarmIdle {
                session,
                delta_start,
            };
        }

        StatefulCheckout::ColdNew
    }

    /// Parks a live session back into the bounded LRU pool after a completed or suspended step.
    pub fn checkin(&self, mut session: Box<PooledDialectSession>) {
        if session.peer.is_closed() {
            return;
        }
        session.last_active = Instant::now();
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        guard.evict_expired(session.last_active, self.idle_ttl);
        while guard.entries.len() >= self.max_sessions {
            if let Some(idle_pos) = guard.entries.iter().position(|e| !e.is_suspended()) {
                guard.entries.remove(idle_pos);
            } else {
                guard.entries.pop_front();
            }
        }
        guard.entries.push_back(session);
    }

    /// Hand a small machine's idle CLI capacity to the next provider, and return how many
    /// processes end. The one for `keep` stays with its sessions, which cost little beside it.
    /// Checked-out peers are outside the pool. Never drop a live tool call.
    pub fn retire_idle(&self, keep: Option<&ProcessKey>) -> usize {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let PoolInner { entries, processes } = &mut *guard;
        let kept = keep.and_then(|key| processes.next(key));
        let (stay, end): (VecDeque<_>, VecDeque<_>) = entries.drain(..).partition(|entry| {
            entry.is_suspended()
                || !entry.pending_tool_call_ids.is_empty()
                || kept
                    .as_ref()
                    .is_some_and(|kept| entry.peer.is_with(&kept.peer))
        });
        *entries = stay;
        let mut ended = 0;
        for session in end {
            // The last session of a process that takes no more takes the process with it.
            ended += usize::from(session.peer.is_alone());
        }
        ended + processes.retire_unused(kept.as_ref())
    }

    /// Ends the sessions past their idle time, returning the number removed. Every lookup does this
    /// too, but the last sessions of a day may not see another one.
    pub fn evict_expired(&self) -> usize {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let before = guard.entries.len();
        guard.evict_expired(Instant::now(), self.idle_ttl);
        before - guard.entries.len()
    }

    /// Evicts all pooled sessions belonging to `provider_id`, returning the number removed.
    pub fn evict_provider(&self, provider_id: &str) -> usize {
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let before = guard.entries.len();
        guard
            .entries
            .retain(|entry| entry.provider_id != provider_id);
        guard.processes.evict_provider(provider_id);
        before.saturating_sub(guard.entries.len())
    }

    /// Evicts all pooled sessions across every provider, returning the number removed.
    pub fn evict_all(&self) -> usize {
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let count = guard.entries.len();
        guard.entries.clear();
        guard.processes.clear();
        count
    }
}

fn matches_suspended_entry(
    entry: &PooledDialectSession,
    previous_response_id: Option<&str>,
    conv_msgs: &[CanonicalMessage],
    conv_hashes: &ConversationHashes,
) -> bool {
    if entry.pending_tool_call_ids.is_empty() {
        return false;
    }
    let delta_slice = conv_msgs
        .get(conv_hashes.end(entry.conversation_len)..)
        .unwrap_or(&[]);
    let supplied_results: Vec<&str> = delta_slice
        .iter()
        .flat_map(|m| m.parts.iter())
        .filter_map(|p| match p {
            CanonicalPart::ToolResult { call_id, .. } => Some(normalize_tool_call_stem(call_id)),
            _ => None,
        })
        .collect();
    if supplied_results.is_empty() {
        return false;
    }
    let all_pending_present = entry
        .pending_tool_call_ids
        .iter()
        .all(|cid| supplied_results.contains(&normalize_tool_call_stem(cid)));
    if !all_pending_present {
        return false;
    }
    // In a tool loop some clients name the answer before the loop at each step.
    (previous_response_id.is_some() && entry.last_response_id.as_deref() == previous_response_id)
        || conv_hashes
            .after(entry.conversation_len, entry.conversation_hash)
            .is_some()
}

fn matches_idle_prefix(
    entry: &PooledDialectSession,
    previous_response_id: Option<&str>,
    conv_hashes: &ConversationHashes,
) -> bool {
    if entry.conversation_len == 0
        || conv_hashes.end(entry.conversation_len) == conv_hashes.messages
    {
        return false;
    }
    if let Some(prev_id) = previous_response_id
        && entry.last_response_id.as_deref() == Some(prev_id)
    {
        return true;
    }
    conv_hashes
        .after(entry.conversation_len, entry.conversation_hash)
        .is_some()
}

/// The hash of every prefix of a conversation, by which a request finds the session it continues.
///
/// Each message is read once: comparing another session is a lookup, and the reply that ends the
/// turn only adds to what is already hashed. Sessions keep these hashes in memory alone, so how
/// they are computed may change between versions.
///
/// A message that holds nothing but live state is not counted: the harness may repeat it in the
/// next request or not.
#[derive(Clone, Debug, Default)]
pub struct ConversationHashes {
    hasher: DefaultHasher,
    /// Item `n` covers the first `n + 1` counted messages, and says where they end.
    prefixes: Vec<(u64, usize)>,
    /// How many messages there are, counted or not.
    messages: usize,
    history: ResentHistory,
    /// Where a side question stands that nothing but its answer follows.
    side_question: Option<usize>,
}

impl ConversationHashes {
    #[must_use]
    pub fn new(history: ResentHistory, messages: &[CanonicalMessage]) -> Self {
        let mut hashes = Self {
            history,
            ..Self::default()
        };
        for message in messages {
            hashes.push(message);
        }
        hashes
    }

    /// Adds the conversation's next message.
    pub fn push(&mut self, message: &CanonicalMessage) {
        self.messages += 1;
        if self.history.is_live_only(message) {
            return;
        }
        let at = self.len();
        let answers = message.role == CanonicalRole::Assistant
            && self
                .side_question
                .is_some_and(|question| question + 1 == at)
            && !message
                .parts
                .iter()
                .any(|part| matches!(part, CanonicalPart::ToolCall { .. }));
        if !answers {
            self.side_question = (at > 0 && self.history.is_side_question(message)).then_some(at);
        }
        hash_message(self.history, message, &mut self.hasher);
        self.prefixes.push((self.hasher.finish(), self.messages));
    }

    /// How many messages are counted.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.prefixes.len()
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.prefixes.is_empty()
    }

    /// The index of the message after the first `len` counted ones, when `hash` is theirs.
    #[must_use]
    pub fn after(&self, len: usize, hash: u64) -> Option<usize> {
        let &(prefix, end) = self.prefixes.get(len.checked_sub(1)?)?;
        (prefix == hash).then_some(end)
    }

    /// The index of the message after the first `len` counted ones, whatever they are.
    fn end(&self, len: usize) -> usize {
        len.checked_sub(1).map_or(0, |last| {
            self.prefixes
                .get(last)
                .map_or(self.messages, |&(_, end)| end)
        })
    }

    /// How much of the conversation the harness resends, and its hash: all of it, except a side
    /// question and its answer.
    #[must_use]
    pub fn resent(&self) -> (usize, u64) {
        self.side_question
            .and_then(|at| Some((at, self.prefixes.get(at.checked_sub(1)?)?.0)))
            .unwrap_or_else(|| (self.len(), self.whole()))
    }

    /// Whether the conversation stands at a side question, or at its answer.
    #[must_use]
    pub const fn ends_aside(&self) -> bool {
        self.side_question.is_some()
    }

    /// The hash of all of them.
    #[must_use]
    pub fn whole(&self) -> u64 {
        self.hasher.finish()
    }
}

/// Tool results and images count in full: two branches can hold different ones of equal length.
/// Only text loses the clocks and counters a harness stamps on it again with every request, and
/// what it does not resend. In a tool result they are data.
fn hash_message(history: ResentHistory, message: &CanonicalMessage, hasher: &mut DefaultHasher) {
    message.role.hash(hasher);
    let is_answer = message.role == CanonicalRole::Assistant;
    let parts = history.lasting_parts(message);
    // The id of a call already names the answer. Some clients leave out what was said before it.
    let calls = is_answer
        && parts
            .iter()
            .any(|part| matches!(part, CanonicalPart::ToolCall { .. }));
    for part in parts {
        match part {
            CanonicalPart::Text(_) if calls => {}
            CanonicalPart::Text(t) => {
                let stable = history.stable_text(message.role, t);
                if is_answer {
                    // The client can have one text where the CLI wrote several.
                    for word in stable.split_whitespace() {
                        hasher.write(word.as_bytes());
                    }
                } else if !stable.trim().is_empty() {
                    // A harness drops a part that it leaves nothing of.
                    10u8.hash(hasher);
                    stable.trim().hash(hasher);
                }
            }
            CanonicalPart::ImageBase64 {
                media_type, data, ..
            } => {
                11u8.hash(hasher);
                media_type.hash(hasher);
                data.hash(hasher);
            }
            // The arguments stay out: the id already names one call, and harnesses edit the copy
            // they keep. Claude Code 2.1.332 adds `replace_all: false` to an `Edit` and trims
            // trailing whitespace from a `Write`, so comparing them would start a new session
            // after every edit.
            CanonicalPart::ToolCall {
                call_id,
                name,
                arguments: _,
                is_custom: _,
            } => {
                12u8.hash(hasher);
                normalize_tool_call_stem(call_id).hash(hasher);
                name.hash(hasher);
            }
            CanonicalPart::ToolResult {
                call_id,
                output,
                is_error,
            } => {
                13u8.hash(hasher);
                normalize_tool_call_stem(call_id).hash(hasher);
                output.hash(hasher);
                is_error.hash(hasher);
            }
            CanonicalPart::Reasoning(_)
            | CanonicalPart::SignedThinking { .. }
            | CanonicalPart::RedactedThinking { .. } => {}
        }
    }
}

/// Computes a stable 64-bit fingerprint for system instructions.
#[must_use]
pub fn hash_system_instructions(sys: Option<&str>, hosted_web: bool) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    // CLI web access is set when starting the thread, not on individual prompts. An
    // otherwise identical prompt must not reuse a process with a different permission.
    hosted_web.hash(&mut hasher);
    if let Some(s) = sys {
        let stable = liftgate_types::session_key::strip_unstable_harness_noise(s);
        stable.trim().hash(&mut hasher);
    }
    hasher.finish()
}

/// Computes a 64-bit fingerprint for the tools a CLI is given, natively or over loopback MCP, with
/// their descriptions and schemas.
#[must_use]
pub fn hash_tool_specs(tools: &[StatefulClientToolSpec], mcp_tools: &[McpWireTool]) -> u64 {
    let mut hasher = DefaultHasher::new();
    (tools, mcp_tools).hash(&mut hasher);
    hasher.finish()
}
