//! A managed Pi branch can omit a short run of hidden, non-persisted context
//! items immediately before the last assistant reply. Keep exact in-memory
//! digests for that branch only. Ordinary session hashes intentionally
//! normalize more than is safe for this match (including tool-call IDs and
//! whitespace).

use std::{io::Write, num::NonZeroU8, ops::Range};

use liftgate_types::{
    canonical::{
        CanonicalMessage, CanonicalPart, CanonicalRole, NormalizedTurnRequest, PiHiddenTail,
        PiReplayMarker,
    },
    openai::{CreateResponseRequest, ResponseInput, ResponseMessageContent},
    telemetry::{CacheMissDetails, CacheMissReason, DiffRole, NoticeDelta, PriorSessionState},
};
use serde::Serialize;
use sha2::{Digest, Sha256};

const MARKER: &str = "liftgate_pi_replay";
/// The managed extension marks no more items than this.
const MAX_HIDDEN: u8 = 4;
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
    let hidden_tail = match NonZeroU8::new(parts.next()?.parse().ok()?) {
        None if step > 1 => None,
        Some(len) if step > 0 && len.get() <= MAX_HIDDEN => Some(PiHiddenTail {
            len,
            digest: fingerprint(&hidden_items(request, turn, len)?)?,
        }),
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

/// The last `len` messages, if each one is a user text item on the wire and a
/// user message or tool result comes before them.
fn hidden_items<'a>(
    request: &CreateResponseRequest,
    turn: &'a NormalizedTurnRequest,
    len: NonZeroU8,
) -> Option<&'a [CanonicalMessage]> {
    let len = usize::from(len.get());
    let Some(ResponseInput::Items(items)) = &request.input else {
        return None;
    };
    let items = items.get(items.len().checked_sub(len)?..)?;
    let (before, tail) = turn
        .messages
        .split_at_checked(turn.messages.len().checked_sub(len)?)?;
    let sent = items.iter().zip(tail).all(|(item, message)| {
        let Some(ResponseMessageContent::Parts(parts)) = &item.content else {
            return false;
        };
        let ([part], [CanonicalPart::Text(text)]) = (parts.as_slice(), message.parts.as_slice())
        else {
            return false;
        };
        item.role.as_deref() == Some("user")
            && item.item_type.as_deref().is_none_or(|ty| ty == "message")
            && part.part_type == "input_text"
            && message.role == CanonicalRole::User
            && !text.trim().is_empty()
            && part.text.as_ref() == Some(text)
    });
    (sent && before.last()?.role == CanonicalRole::User).then_some(tail)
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
    /// Where the marked items sit, right before the reply they led to.
    hidden: Option<Range<usize>>,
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
        let hidden = marker.hidden_tail.and_then(|tail| {
            let end = messages.len().checked_sub(1)?;
            let run = end.checked_sub(usize::from(tail.len.get()))?..end;
            (fingerprint(&prefix.get(run.clone())?)? == tail.digest).then_some(run)
        });
        Some(Self {
            marker,
            settings,
            has_pending_calls: prefix.last().is_some_and(|m| {
                m.parts
                    .iter()
                    .any(|p| matches!(p, CanonicalPart::ToolCall { .. }))
            }),
            messages,
            hidden,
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
    /// The sole permitted edit is omission of the prior marked items. Both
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
        // Either all marked items disappear or none of them.
        let dropped = prior.hidden.as_ref().is_some_and(|run| {
            old.len() == new.len() + run.len()
                && old.get(..run.start) == new.get(..run.start)
                && old.get(run.end..) == new.get(run.start..)
        });
        let in_run = |i| prior.hidden.as_ref().is_some_and(|run| run.contains(&i));
        let delta = if dropped {
            NoticeDelta::Dropped
        } else if diff.is_some_and(in_run) {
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
