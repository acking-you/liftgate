//! Sidebar grants exist only in memory. Revoking a grant invalidates copies
//! already queued on a slow link. There is at most one pending copy per peer.
use std::sync::Arc;

use super::{Core, LinkService, SessionCommand};
use crate::{
    DeviceId, Error,
    status::{ClipboardEvent, Direction},
    wire::CONFIRM_VERSION,
};

pub(super) struct Grant {
    pub(super) generation: u64,
    send: bool,
    receive: bool,
    pub(super) pending: bool,
}

impl LinkService {
    pub fn grant(&self, id: &DeviceId, send: bool, receive: bool) -> Result<(), Error> {
        let mut state = self.core.state.lock();
        state.grants.remove(id);
        if send || receive {
            if state.paired(id).is_none() {
                return Err(Error::NotPaired { id: id.to_string() });
            }
            state.grants.insert(
                id.clone(),
                Grant {
                    generation: self.core.next_serial(),
                    send,
                    receive,
                    pending: false,
                },
            );
        }
        drop(state);
        self.core.changed();
        Ok(())
    }

    pub fn pause_clipboard(&self) {
        self.core.state.lock().grants.clear();
        self.core.changed();
    }

    pub fn sharing(&self) -> Vec<(DeviceId, bool, bool)> {
        self.core
            .state
            .lock()
            .grants
            .iter()
            .map(|(id, g)| (id.clone(), g.send, g.receive))
            .collect()
    }

    pub fn share_clipboard(&self, text: &str) {
        if text.len() > 4 * 1024 * 1024 {
            return;
        }
        let mut lock = self.core.state.lock();
        let state = &mut *lock;
        let shared: Arc<str> = text.into();
        let mut sent = false;
        for (id, grant) in &mut state.grants {
            if grant.send
                && !grant.pending
                && let Some(session) = state.sessions.get(id)
                && session.version >= CONFIRM_VERSION
                && session
                    .tx
                    .send(SessionCommand::Clipboard(shared.clone(), grant.generation))
                    .is_ok()
            {
                grant.pending = true;
                sent = true;
            }
        }
        if sent {
            state.clipboard = Some(notice(self.core.next_serial(), Direction::Send));
            drop(lock);
            self.core.changed();
        }
    }
}

impl Core {
    pub(super) fn authorize_copy(&self, peer: &DeviceId, generation: u64) -> bool {
        let mut state = self.state.lock();
        if let Some(g) = state.grants.get_mut(peer)
            && g.send
            && g.generation == generation
        {
            g.pending = false;
            return true;
        }
        false
    }

    pub(super) fn receive_grant(&self, peer: &DeviceId) -> Option<u64> {
        self.state
            .lock()
            .grants
            .get(peer)
            .filter(|g| g.receive)
            .map(|g| g.generation)
    }

    pub(super) fn clipboard_received(&self, peer: &DeviceId, text: String, generation: u64) {
        if text.len() > 4 * 1024 * 1024 || self.receive_grant(peer) != Some(generation) {
            return;
        }
        // The consumer can be blocked behind a local clipboard write. Check the
        // original grant after acquiring its write lock, without holding State.
        if let Some(sink) = &self.on_clipboard
            && sink(peer, text, &|| self.receive_grant(peer) == Some(generation))
        {
            self.state.lock().clipboard = Some(notice(self.next_serial(), Direction::Receive));
            self.changed();
        }
    }
}

fn notice(serial: u64, direction: Direction) -> ClipboardEvent {
    ClipboardEvent {
        serial,
        direction,
        peers: vec![],
        chars: 0,
        preview: String::new(),
    }
}
