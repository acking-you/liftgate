//! State that native (stateless HTTP) providers need across HTTP turns: Gemini thought signatures
//! and Anthropic signed thinking.

use std::collections::{HashMap, VecDeque};

use liftgate_types::canonical::{
    CanonicalMessage, CanonicalPart, CanonicalRole, normalize_tool_call_stem,
};

use crate::registry::SignatureScope;

/// Gemini thought signatures / Anthropic thinking blocks kept per cache.
pub const MAX_CACHED_THOUGHT_SIGNATURES: usize = 2_048;

/// Looks `call_id` up verbatim, then by stem, then under either harness prefix.
#[must_use]
pub fn lookup_by_call_id_or_stem<'a, V>(
    map: &'a HashMap<String, V>,
    call_id: &str,
) -> Option<&'a V> {
    if let Some(v) = map.get(call_id) {
        return Some(v);
    }
    let stem = normalize_tool_call_stem(call_id);
    map.get(stem)
        .or_else(|| map.get(&format!("call_{stem}")))
        .or_else(|| map.get(&format!("toolu_{stem}")))
}

/// Bounded FIFO map keyed by provider tool-call id.
#[derive(Debug)]
pub(crate) struct CallIdCache<V> {
    order: VecDeque<(SignatureScope, String)>,
    scopes: HashMap<SignatureScope, HashMap<String, V>>,
}

impl<V> Default for CallIdCache<V> {
    fn default() -> Self {
        Self {
            order: VecDeque::new(),
            scopes: HashMap::new(),
        }
    }
}

impl<V> CallIdCache<V> {
    pub(crate) fn insert(&mut self, scope: SignatureScope, call_id: String, value: V) {
        if call_id.is_empty() {
            return;
        }
        if let Some(existing) = self
            .scopes
            .get_mut(&scope)
            .and_then(|calls| calls.get_mut(&call_id))
        {
            *existing = value;
            return;
        }
        if self.order.len() >= MAX_CACHED_THOUGHT_SIGNATURES
            && let Some((old_scope, oldest)) = self.order.pop_front()
            && let Some(calls) = self.scopes.get_mut(&old_scope)
        {
            calls.remove(&oldest);
            if calls.is_empty() {
                self.scopes.remove(&old_scope);
            }
        }
        self.order.push_back((scope, call_id.clone()));
        self.scopes.entry(scope).or_default().insert(call_id, value);
    }

    fn lookup(&self, scope: SignatureScope, call_id: &str) -> Option<&V> {
        lookup_by_call_id_or_stem(self.scopes.get(&scope)?, call_id)
    }
}

pub(crate) type ThoughtSignatureCache = CallIdCache<String>;

/// Collects the cached signature of every tool call in `messages`.
pub(crate) fn collect_signatures_for(
    cache: &ThoughtSignatureCache,
    scope: SignatureScope,
    messages: &[CanonicalMessage],
) -> HashMap<String, String> {
    messages
        .iter()
        .flat_map(|msg| msg.parts.iter())
        .filter_map(|part| match part {
            CanonicalPart::ToolCall { call_id, .. } => cache
                .lookup(scope, call_id)
                .map(|sig| (call_id.clone(), sig.clone())),
            _ => None,
        })
        .collect()
}

/// Anthropic signed / redacted thinking blocks keyed by the first tool call of their turn.
pub(crate) type AnthropicThinkingCache = CallIdCache<Vec<CanonicalPart>>;

/// Re-inserts cached signed thinking ahead of assistant tool calls that lost it.
pub(crate) fn restore_thinking_into(
    cache: &AnthropicThinkingCache,
    scope: SignatureScope,
    messages: &mut [CanonicalMessage],
) {
    for msg in messages
        .iter_mut()
        .filter(|m| m.role == CanonicalRole::Assistant)
    {
        let already_signed = msg.parts.iter().any(|p| {
            matches!(
                p,
                CanonicalPart::SignedThinking { .. } | CanonicalPart::RedactedThinking { .. }
            )
        });
        if already_signed {
            continue;
        }
        let found = msg.parts.iter().find_map(|p| match p {
            CanonicalPart::ToolCall { call_id, .. } => cache.lookup(scope, call_id).cloned(),
            _ => None,
        });
        if let Some(mut blocks) = found {
            blocks.append(&mut msg.parts);
            msg.parts = blocks;
        }
    }
}
