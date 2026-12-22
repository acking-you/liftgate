//! Sessions between turns: which one a request goes on from, and what its conversation knows.

use std::time::Duration;

use liftgate_gemini_app_proto::Conversation;
use liftgate_provider_chat::{ClientToolCall, ToolBridge, XmlFraming, message};
use liftgate_tool_virtualizer::strip_call_prefix;
use liftgate_types::canonical::{CanonicalMessage, CanonicalPart, CanonicalRole};
use liftgate_types::session_key::{
    ConversationHash, hash_conversation_prefixes, strip_unstable_harness_noise,
};
use tokio::time::Instant;
use uuid::Uuid;

/// How many sessions one instance keeps, and for how long.
const MAX_SESSIONS: usize = 64;
const SESSION_TTL: Duration = Duration::from_secs(2 * 60 * 60);
/// Tools past this much of the list keep only their names.
const MAX_TOOL_LIST_BYTES: usize = 128 * 1024;
const HOST_RULE: &str =
    "Do NOT use built-in code execution, Canvas, image generation or connected-app tools instead.";

/// One session: a Google conversation, and what it was told so far.
#[derive(Clone, Debug)]
pub(crate) struct Session {
    /// liftgate's id for it, which also frames its tool calls.
    pub(crate) id: String,
    /// Where its next message goes on from.
    pub(crate) conversation: Conversation,
    tools: KnownTools,
    /// Answers to tool calls served here that go out ahead of the next message.
    pub(crate) unsent: String,
    /// References to cut messages, which only this session may read.
    pub(crate) history_refs: Vec<String>,
    /// The text in the conversation, both sides.
    pub(crate) context_bytes: usize,
    /// Its finished turns.
    pub(crate) turns: u64,
}

/// What a conversation was last told about the harness's tools.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KnownTools {
    /// Nothing, so there are no calls in its replies.
    Never,
    /// The list with this [`ToolBridge::fingerprint`].
    Listed(u64),
    /// That none are left. The model may still call one from memory.
    Withdrawn,
}

impl Session {
    pub(crate) fn new() -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            conversation: Conversation::default(),
            tools: KnownTools::Never,
            unsent: String::new(),
            history_refs: Vec::new(),
            context_bytes: 0,
            turns: 0,
        }
    }

    pub(crate) fn framing(&self) -> XmlFraming {
        XmlFraming::of_session(&self.id)
    }

    /// Whether the model may call a tool, one withdrawn since included.
    pub(crate) fn knows_tools(&self) -> bool {
        self.tools != KnownTools::Never
    }

    /// What goes out ahead of the harness's next messages: `tools` and its instructions in a new
    /// conversation, later only what changed.
    pub(crate) fn preamble(&mut self, tools: &ToolBridge, system: Option<&str>) -> String {
        let known = if !tools.is_empty() {
            KnownTools::Listed(tools.fingerprint())
        } else if self.knows_tools() {
            KnownTools::Withdrawn
        } else {
            KnownTools::Never
        };
        let changed = std::mem::replace(&mut self.tools, known) != known;
        let framing = self.framing();
        let list = || {
            (!tools.is_empty()).then(|| framing.tool_list(tools, HOST_RULE, MAX_TOOL_LIST_BYTES))
        };
        if self.turns == 0 {
            return message::opening(list().as_deref(), system);
        }
        let mut preamble = std::mem::take(&mut self.unsent);
        if changed {
            preamble.push_str(&message::tools_changed(list().as_deref()));
        }
        preamble
    }
}

/// The instructions and messages of a request, hashed for comparison with earlier turns.
pub(crate) struct History {
    /// Item `n` covers the instructions and the first `n` messages, by their content.
    prefixes: Vec<ConversationHash>,
}

impl History {
    pub(crate) fn of(system: Option<&str>, messages: &[CanonicalMessage]) -> Self {
        Self {
            prefixes: hash_conversation_prefixes(system, messages).collect(),
        }
    }
}

/// A finished turn as the harness's next request shows it: what it had sent, then the reply.
#[derive(Debug)]
struct Exchange {
    /// How many messages the harness had sent, and their hash.
    sent: usize,
    sent_hash: ConversationHash,
    reply: String,
    /// The ids its calls were given, without the prefix each protocol adds.
    call_ids: Vec<String>,
}

impl Exchange {
    /// Whether `messages` hold this turn and something after it.
    ///
    /// What the harness sent comes back unchanged, so all of it is compared: the same call with
    /// another result is another history. The reply comes back as the harness keeps it, and it
    /// may edit the arguments (Claude Code fills in defaults and trims what it writes). So the
    /// reply's words are compared, and its calls are known by the ids they were given here, which
    /// no other conversation has.
    fn precedes(&self, history: &History, messages: &[CanonicalMessage]) -> bool {
        messages.len() > self.sent + 1
            && history.prefixes.get(self.sent) == Some(&self.sent_hash)
            && messages
                .get(self.sent)
                .is_some_and(|echo| self.is_reply(echo))
    }

    fn is_reply(&self, echo: &CanonicalMessage) -> bool {
        let mut text = String::new();
        let mut call_ids = Vec::new();
        for part in &echo.parts {
            match part {
                CanonicalPart::Text(part) => {
                    text.push_str(part);
                    text.push('\n');
                }
                CanonicalPart::ToolCall { call_id, .. } => {
                    call_ids.push(strip_call_prefix(call_id));
                }
                CanonicalPart::Reasoning(_)
                | CanonicalPart::SignedThinking { .. }
                | CanonicalPart::RedactedThinking { .. } => {}
                CanonicalPart::ImageBase64 { .. } | CanonicalPart::ToolResult { .. } => {
                    return false;
                }
            }
        }
        echo.role == CanonicalRole::Assistant
            && call_ids == self.call_ids
            && strip_unstable_harness_noise(&text)
                .split_whitespace()
                .eq(self.reply.split_whitespace())
    }
}

/// Recently used sessions, the latest last.
#[derive(Debug, Default)]
pub(crate) struct Sessions(Vec<Kept>);

#[derive(Debug)]
struct Kept {
    session: Session,
    last: Exchange,
    used: Instant,
}

impl Sessions {
    /// The session `messages` go on from, and where what is new to it starts: the longest match,
    /// then the latest. It stays here, so a turn that fails on the way can be tried again from the
    /// same place.
    pub(crate) fn find(
        &mut self,
        history: &History,
        messages: &[CanonicalMessage],
    ) -> Option<(Session, usize)> {
        self.0.retain(|kept| kept.used.elapsed() < SESSION_TTL);
        self.0
            .iter()
            .filter(|kept| kept.last.precedes(history, messages))
            .max_by_key(|kept| kept.last.sent)
            .map(|kept| (kept.session.clone(), kept.last.sent + 1))
    }

    /// Keeps `session` as it is after the turn that answered all of `history` with `reply` and
    /// `calls`, in place of what was kept of it.
    pub(crate) fn keep(
        &mut self,
        session: Session,
        history: &History,
        reply: &str,
        calls: &[ClientToolCall],
    ) {
        let Some((&sent_hash, sent)) = history.prefixes.split_last() else {
            return;
        };
        self.forget(&session.id);
        if self.0.len() >= MAX_SESSIONS {
            self.0.remove(0);
        }
        self.0.push(Kept {
            session,
            last: Exchange {
                sent: sent.len(),
                sent_hash,
                reply: strip_unstable_harness_noise(reply),
                call_ids: calls
                    .iter()
                    .map(|call| strip_call_prefix(&call.call_id).to_owned())
                    .collect(),
            },
            used: Instant::now(),
        });
    }

    pub(crate) fn forget(&mut self, session_id: &str) {
        self.0.retain(|kept| kept.session.id != session_id);
    }
}
