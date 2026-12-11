//! Live conversations: the dashboard's chat view of running turns.
//!
//! The store itself lives in `liftgate-live-conversations`; this module renews the dashboard's
//! watch, copies new turns while it lasts and drops everything once it lapses. The watch's
//! expiry is only acted on under the telemetry lock (when a turn begins and when the watch is
//! renewed), so a lapsed watch's turns are cleared before a new watch can show them.

use liftgate_live_conversations::{
    LiveConversation, LiveConversationList, LiveHistory, WATCH_WINDOW_MS,
};

use super::*;

impl TelemetryHub {
    /// Whether a dashboard watched within the last [`WATCH_WINDOW_MS`].
    pub(super) fn live_watching(&self, now_ms: u64) -> bool {
        self.live_watch_until_ms.load(Ordering::Relaxed) > now_ms
    }

    /// Renews the watch under the telemetry lock. A watch that had lapsed starts again with an
    /// empty store, so turns kept before it never come back.
    fn renew_live_watch(&self, inner: &mut TelemetryInner, now_ms: u64) -> u64 {
        if !self.live_watching(now_ms) {
            inner.live_conversations.clear();
        }
        let until = now_ms.saturating_add(WATCH_WINDOW_MS);
        self.live_watch_until_ms.fetch_max(until, Ordering::Relaxed);
        until
    }

    /// Starts keeping a new turn while watched; once the watch lapsed, drops every kept turn.
    pub(super) fn sync_live_conversation(
        &self,
        inner: &mut TelemetryInner,
        task_id: &str,
        history: Option<LiveHistory>,
        now_ms: u64,
    ) {
        if !self.live_watching(now_ms) {
            if !inner.live_conversations.is_empty() {
                inner.live_conversations.clear();
            }
            return;
        }
        if let Some(history) = history {
            inner.live_conversations.begin(task_id, history);
        }
    }

    /// Renews the dashboard's watch and lists the kept turns, newest first.
    #[must_use]
    pub fn watch_live_conversations(&self) -> LiveConversationList {
        let mut guard = self.lock_inner();
        let until = self.renew_live_watch(&mut guard, unix_timestamp_ms());
        guard.live_conversations.list(until)
    }

    /// The kept turn `task_id` (with its messages when `with_history`), renewing the watch.
    #[must_use]
    pub fn live_conversation(&self, task_id: &str, with_history: bool) -> Option<LiveConversation> {
        let mut guard = self.lock_inner();
        let _ = self.renew_live_watch(&mut guard, unix_timestamp_ms());
        guard.live_conversations.conversation(task_id, with_history)
    }
}

impl ActiveTaskGuard {
    /// Replaces the kept history once the turn's full conversation is known: a pooled session's
    /// `earlier` messages followed by what the request sent.
    pub fn refresh_live_history(&self, earlier: &[CanonicalMessage], request: &[CanonicalMessage]) {
        let now_ms = unix_timestamp_ms();
        if !self.hub.live_watching(now_ms) {
            return;
        }
        {
            let guard = self.hub.lock_inner();
            if guard.owned_task(&self.task_id, self.owner).is_none()
                || !guard.live_conversations.is_kept(&self.task_id)
            {
                return;
            }
        }
        let history = LiveHistory::from_messages(earlier, request);
        let replaced = {
            let mut guard = self.hub.lock_inner();
            guard.owned_task(&self.task_id, self.owner).is_some()
                && guard
                    .live_conversations
                    .replace_history(&self.task_id, history)
        };
        if replaced {
            self.hub.notify_change();
        }
    }
}
