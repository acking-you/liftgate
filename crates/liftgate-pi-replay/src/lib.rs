//! A managed Pi branch can omit one hidden, non-persisted context item
//! immediately before the last assistant reply. Keep exact in-memory digests
//! for that branch only. Ordinary session hashes intentionally normalize more
//! than is safe for this match (including tool-call IDs and whitespace).

use std::io::Write;

use liftgate_types::{
    canonical::{
        CanonicalMessage, CanonicalPart, CanonicalRole, NormalizedTurnRequest, PiReplayMarker,
    },
    openai::{CreateResponseRequest, ResponseInput, ResponseMessageContent},
    telemetry::{CacheMissDetails, CacheMissReason, DiffRole, NoticeDelta, PriorSessionState},
};
use serde::Serialize;
use sha2::{Digest, Sha256};

const MARKER: &str = "liftgate_pi_replay";
type Fingerprint = [u8; 32];

/// Consume the extension's private metadata before rendering or forwarding
/// the request. A client-generated scope changes with the Pi process, session
/// and tree branch. Bind it to the launch and the wire session as well.
pub fn take_marker(
    request: &mut CreateResponseRequest,
    turn: &NormalizedTurnRequest,
    launch: Option<&str>,
    session_keys: &[String],
) -> Option<PiReplayMarker> {
    let raw = request.metadata.as_mut()?.remove(MARKER)?;
    if session_keys.is_empty()
        || request.store != Some(false)
        || request.previous_response_id.is_some()
        || turn.auxiliary_task.is_some()
        || turn.codex_thread.is_some()
    {
        return None;
    }
    let mut parts = raw.as_str()?.split('.');
    if parts.next()? != "v1" {
        return None;
    }
    let token = parts.next()?;
    if token.len() != 32 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let step = parts.next()?.parse::<u64>().ok()?;
    let hidden_tail = match parts.next()? {
        "0" if step > 1 => None,
        "1" if step > 0 && valid_tail(request, turn) => Some(fingerprint(turn.messages.last()?)?),
        _ => return None,
    };
    if parts.next().is_some() {
        return None;
    }
    let branch = fingerprint(&(
        token,
        launch,
        session_keys,
        request.prompt_cache_key.as_deref(),
    ))?;
    Some(PiReplayMarker {
        branch,
        step,
        hidden_tail,
    })
}

fn valid_tail(request: &CreateResponseRequest, turn: &NormalizedTurnRequest) -> bool {
    let Some(ResponseInput::Items(items)) = &request.input else {
        return false;
    };
    let Some(item) = items.last() else {
        return false;
    };
    let Some(ResponseMessageContent::Parts(parts)) = item.content.as_ref() else {
        return false;
    };
    let [part] = parts.as_slice() else {
        return false;
    };
    let [.., prior, tail] = turn.messages.as_slice() else {
        return false;
    };
    item.role.as_deref() == Some("user")
        && item.item_type.as_deref().is_none_or(|ty| ty == "message")
        && part.part_type == "input_text"
        && prior.role == CanonicalRole::User
        && tail.role == CanonicalRole::User
        && matches!(tail.parts.as_slice(), [CanonicalPart::Text(text)]
            if !text.trim().is_empty() && part.text.as_ref() == Some(text))
}

// Avoid building JSON copies of tool output, schemas or base64 images.
struct Sink(Sha256);

impl Write for Sink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.update(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn fingerprint(value: &impl Serialize) -> Option<Fingerprint> {
    let mut sink = Sink(Sha256::new());
    serde_json::to_writer(&mut sink, value).ok()?;
    Some(sink.0.finalize().into())
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Message {
    role: CanonicalRole,
    digest: Fingerprint,
}

#[derive(Clone)]
pub struct Replay {
    marker: PiReplayMarker,
    settings: Option<Fingerprint>,
    has_pending_calls: bool,
    messages: Box<[Message]>,
}

impl std::fmt::Debug for Replay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Replay").finish_non_exhaustive()
    }
}

impl Replay {
    /// Capture the canonical prefix through the assistant reply. Never retain
    /// a second copy of the messages, even for stateless Responses requests.
    #[must_use]
    pub fn capture(req: &NormalizedTurnRequest, prefix: &[CanonicalMessage]) -> Option<Self> {
        let marker = req.pi_replay?;
        let settings = fingerprint(&(
            req.system_instructions.as_deref(),
            &req.developer_slots,
            &req.client_tools,
            req.allow_prompt_distillation,
            req.enable_native_web_search,
            req.force_native_web_search,
            req.enable_native_web_fetch,
            req.force_native_web_fetch,
        ));
        // An oversized or unserializable proof stays isolated and cannot match.
        let messages = (prefix.len() <= 4096)
            .then(|| {
                prefix
                    .iter()
                    .map(|m| {
                        Some(Message {
                            role: m.role,
                            digest: fingerprint(m)?,
                        })
                    })
                    .collect::<Option<Box<[_]>>>()
            })
            .flatten()
            .unwrap_or_default();
        Some(Self {
            marker,
            settings,
            has_pending_calls: prefix.last().is_some_and(|m| {
                m.parts
                    .iter()
                    .any(|p| matches!(p, CanonicalPart::ToolCall { .. }))
            }),
            messages,
        })
    }

    #[must_use]
    pub const fn retained_bytes(&self) -> usize {
        std::mem::size_of_val(&*self.messages)
    }

    #[must_use]
    pub fn follows(&self, prior: &Self) -> bool {
        prior.precedes(&self.marker)
    }

    /// Identify a possible owner before the gateway pins an ACP worker.
    /// Full transcript and configuration checks still run at checkout.
    #[must_use]
    pub fn precedes(&self, next: &PiReplayMarker) -> bool {
        self.marker.branch == next.branch && self.marker.step.checked_add(1) == Some(next.step)
    }

    /// Compare the previous completed transcript with this request's prefix.
    /// The sole permitted edit is omission of the prior marked tail. Both
    /// sides still include the previous assistant reply, including call IDs.
    pub fn check(
        &self,
        prior: &Self,
        state: PriorSessionState,
        same_config: bool,
        pending_match: bool,
    ) -> Result<NoticeDelta, CacheMissDetails> {
        let old = &*prior.messages;
        let new = &*self.messages;
        let diff = old
            .iter()
            .zip(new)
            .position(|(a, b)| a != b)
            .or_else(|| (old.len() != new.len()).then_some(old.len().min(new.len())));
        let tail = old.len().checked_sub(2).filter(|&i| {
            old.get(i).is_some_and(|m| {
                m.role == CanonicalRole::User && prior.marker.hidden_tail == Some(m.digest)
            })
        });
        let dropped = tail.is_some_and(|i| {
            old.len() == new.len() + 1
                && old.get(..i) == new.get(..i)
                && old.get(i + 1..) == new.get(i..)
        });
        let delta = if dropped {
            NoticeDelta::Dropped
        } else if tail.is_some() && diff == tail {
            NoticeDelta::Changed
        } else if self.marker.hidden_tail.is_some() {
            NoticeDelta::Added
        } else {
            NoticeDelta::None
        };
        let close_reason = if !self.follows(prior)
            || !same_config
            || self.settings.is_none()
            || self.settings != prior.settings
        {
            CacheMissReason::ConfigurationChanged
        } else if !pending_match {
            CacheMissReason::PendingCallsMismatch
        } else if old
            .last()
            .is_none_or(|msg| msg.role != CanonicalRole::Assistant)
            || (diff.is_some() && !dropped)
        {
            CacheMissReason::PrefixMismatch
        } else {
            return Ok(delta);
        };
        Err(CacheMissDetails {
            prior_session_state: state,
            has_pending_calls: Some(
                prior.has_pending_calls || state == PriorSessionState::Suspended,
            ),
            first_diff_index: diff,
            first_diff_role: diff
                .and_then(|i| old.get(i).or_else(|| new.get(i)))
                .map(|m| match m.role {
                    CanonicalRole::User => DiffRole::User,
                    CanonicalRole::Assistant => DiffRole::Assistant,
                }),
            ephemeral_notice_delta: delta,
            close_reason,
        })
    }
}
