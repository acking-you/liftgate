//! The paired devices: pinning one after a pairing, forgetting one that
//! unpaired, keeping its name and addresses current, and what discovery
//! says is on the network. Every change to `peers.json` goes through here.

use std::net::SocketAddr;
use std::sync::Arc;

use tokio::sync::mpsc;
use tracing::{info, warn};

use super::{Core, LinkService, Seen, SessionCommand, State, now_seconds};
use crate::discovery::{DiscoveryEvent, Sighting};
use crate::error::Error;
use crate::identity::{DeviceId, PublicKey};
use crate::store::{self, PEERS_FILE, PairedPeer, PeerOs, SETTINGS_FILE};

/// How many seconds the news of a pairing may take to reach both sides.
const PAIRING_SETTLES: u64 = 10;

// Store consent with the pinned peer so both local and remote unpair
// remove it in the very same peers.json write. Live grants stay ephemeral.
const INBOX: &str = "sidebarInbox";
const SEND: &str = "sidebarSend";
const RECEIVE: &str = "sidebarReceive";

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Permissions {
    pub inbox: bool,
    pub send: bool,
    pub receive: bool,
}
impl Permissions {
    fn read(peer: &PairedPeer) -> Self {
        let allowed = |key: &str| peer.unknown.get(key).and_then(|v| v.as_bool()) == Some(true);
        Self {
            inbox: allowed(INBOX),
            send: allowed(SEND),
            receive: allowed(RECEIVE),
        }
    }
    fn write(self, peer: &mut PairedPeer) {
        for (key, enabled) in [
            (INBOX, self.inbox),
            (SEND, self.send),
            (RECEIVE, self.receive),
        ] {
            if enabled {
                peer.unknown.insert(key.to_owned(), true.into());
            } else {
                peer.unknown.remove(key);
            }
        }
    }
}

impl LinkService {
    pub fn permissions(&self) -> Vec<(DeviceId, Permissions)> {
        self.core
            .state
            .lock()
            .peers
            .peers
            .iter()
            .filter_map(|peer| {
                let consent = Permissions::read(peer);
                (consent != Permissions::default()).then(|| (peer.id.clone(), consent))
            })
            .collect()
    }

    /// None targets all paired peers for a single atomic revocation.
    pub fn remember(
        &self,
        id: Option<&DeviceId>,
        edit: impl Fn(&mut Permissions),
    ) -> Result<(), Error> {
        let mut state = self.core.state.lock();
        if let Some(id) = id
            && state.paired(id).is_none()
        {
            return Err(Error::NotPaired { id: id.to_string() });
        }
        let mut next = state.peers.clone();
        for peer in &mut next.peers {
            if id.is_none_or(|id| id == &peer.id) {
                let mut saved = Permissions::read(peer);
                edit(&mut saved);
                saved.write(peer);
            }
        }
        if state.peers != next {
            store::write(&self.core.data_dir.join(PEERS_FILE), &next)?;
            state.peers = next;
        }
        Ok(())
    }

    /// A pairing authenticates the peer. Auto-receive requires a separate,
    /// in-memory grant which ends with this service or the pairing.
    pub fn set_inbox(&self, peer: &DeviceId, allow: bool) -> Result<(), Error> {
        let mut state = self.core.state.lock();
        if state.paired(peer).is_none() {
            return Err(Error::NotPaired {
                id: peer.to_string(),
            });
        }
        if allow {
            state
                .inbox
                .entry(peer.clone())
                .or_insert_with(|| self.core.next_serial());
        } else {
            state.inbox.remove(peer);
        }
        let cancel: Vec<_> = state
            .transfers
            .iter()
            .filter(|t| {
                !allow
                    && &t.peer == peer
                    && t.direction == crate::status::Direction::Receive
                    && !t.state.is_finished()
            })
            .map(|t| t.id.clone())
            .collect();
        drop(state);
        for id in cancel {
            let _ = self.cancel_transfer(&id);
        }
        self.core.changed();
        Ok(())
    }

    pub fn inbox_peers(&self) -> Vec<DeviceId> {
        self.core.state.lock().inbox.keys().cloned().collect()
    }

    /// Unpairs `peer` here and, if it is connected, there too.
    pub fn unpair(&self, peer: &DeviceId) -> Result<(), Error> {
        let mut state = self.core.state.lock();
        let before = state.peers.peers.len();
        state.grants.remove(peer);
        state.inbox.remove(peer);
        state.peers.peers.retain(|paired| &paired.id != peer);
        if state.peers.peers.len() == before {
            return Err(Error::NotPaired {
                id: peer.to_string(),
            });
        }
        if let Some(session) = state.sessions.remove(peer) {
            let _ = session.tx.send(SessionCommand::Unpair);
        }
        state.retry.remove(peer);
        let saved = self.core.save_peers(&state);
        drop(state);
        self.core.cancel_transfers_for(peer);
        self.core.changed();
        saved
    }

    /// Renames this device everywhere: the settings file, the announcement
    /// and every session.
    pub fn rename(&self, name: &str) -> Result<(), Error> {
        let name = store::valid_name(name).ok_or(Error::InvalidName {
            max: store::MAX_NAME_CHARS,
        })?;
        let mut state = self.core.state.lock();
        let mut settings = state.settings.clone();
        settings.name = (name != self.core.computer_name).then(|| name.clone());
        store::write(&self.core.data_dir.join(SETTINGS_FILE), &settings)?;
        state.settings = settings;
        for session in state.sessions.values() {
            let _ = session.tx.send(SessionCommand::Rename(name.clone()));
        }
        drop(state);
        if let Some(discovery) = self.core.discovery.lock().as_ref()
            && let Err(error) = discovery.announce(&self.core.announcement())
        {
            warn!(%error, "could not announce the new name");
        }
        self.core.changed();
        Ok(())
    }
}

impl Core {
    /// The pinned key of `peer`, if paired.
    pub(super) fn pinned_key(&self, peer: &DeviceId) -> Option<PublicKey> {
        self.state
            .lock()
            .paired(peer)
            .map(|paired| paired.public_key)
    }

    /// Whether `key` is `peer`'s pinned key.
    pub(super) fn is_pinned(&self, peer: &DeviceId, key: &PublicKey) -> bool {
        self.pinned_key(peer).as_ref() == Some(key)
    }

    /// Writes `peers.json`; a failure is logged and reported, and the
    /// state in memory stands.
    pub(super) fn save_peers(&self, state: &State) -> Result<(), Error> {
        let result = store::write(&self.data_dir.join(PEERS_FILE), &state.peers);
        if let Err(error) = &result {
            warn!(%error, "could not save the paired devices");
        }
        Ok(result?)
    }

    /// Pins `peer` after a pairing.
    pub(super) fn pin(
        &self,
        peer: &DeviceId,
        key: PublicKey,
        name: &str,
        os: PeerOs,
        addr: Option<SocketAddr>,
    ) {
        let mut state = self.state.lock();
        let known = state.peers.peers.iter().position(|p| &p.id == peer);
        let known = known.map(|position| state.peers.peers.remove(position));
        // Paired once more, by its address say: where else it answers and
        // what a later version wrote about it still hold.
        let (addresses, unknown) = known
            .filter(|known| known.public_key == key)
            .map(|known| (known.addresses, known.unknown))
            .unwrap_or_default();
        let mut paired = PairedPeer {
            id: peer.clone(),
            public_key: key,
            name: store::valid_name(name).unwrap_or_else(|| peer.to_string()),
            os,
            paired_at: now_seconds(),
            addresses,
            unknown,
        };
        // A fresh handshake must not revive old access, even for the same key.
        Permissions::default().write(&mut paired);
        state.grants.remove(peer);
        state.inbox.remove(peer);
        if let Some(addr) = addr {
            paired.remember(addr);
        }
        state.peers.peers.push(paired);
        state.retry.remove(peer);
        let _ = self.save_peers(&state);
        drop(state);
        info!(%peer, "paired");
        self.wake.notify_one();
        self.changed();
    }

    /// Forgets `peer`, which refused this device as not paired, unless the
    /// two paired just now: it may still be about to hear that they did.
    pub(super) fn refused_by(&self, peer: &DeviceId) {
        // None for a time to come: the clock was set back since.
        let since = |paired: &PairedPeer| now_seconds().checked_sub(paired.paired_at);
        let state = self.state.lock();
        let settled = state
            .paired(peer)
            .is_some_and(|it| since(it).is_none_or(|it| it > PAIRING_SETTLES));
        drop(state);
        if settled {
            self.forget(peer);
        }
    }

    /// Forgets `peer` because it no longer pairs with this device: it said
    /// so in a session, or refused one.
    pub(super) fn forget(&self, peer: &DeviceId) {
        let mut state = self.state.lock();
        let before = state.peers.peers.len();
        state.grants.remove(peer);
        state.inbox.remove(peer);
        state.peers.peers.retain(|paired| &paired.id != peer);
        if state.peers.peers.len() == before {
            return;
        }
        if let Some(session) = state.sessions.remove(peer) {
            let _ = session.tx.send(SessionCommand::Close);
        }
        state.retry.remove(peer);
        let _ = self.save_peers(&state);
        drop(state);
        self.cancel_transfers_for(peer);
        info!(%peer, "the other device unpaired");
        self.changed();
    }

    /// A paired device's new name, said in a session.
    pub(super) fn peer_renamed(&self, peer: &DeviceId, name: &str) {
        let Some(name) = store::valid_name(name) else {
            return;
        };
        let mut state = self.state.lock();
        let Some(paired) = state.paired_mut(peer) else {
            return;
        };
        if paired.name == name {
            return;
        }
        paired.name = name;
        let _ = self.save_peers(&state);
        drop(state);
        self.changed();
    }

    /// mDNS saw a device.
    pub(super) fn seen(&self, sighting: Sighting) {
        let mut state = self.state.lock();
        let paired = state.paired(&sighting.id).is_some();
        state.seen.insert(
            sighting.id.clone(),
            Seen {
                name: sighting.name,
                os: sighting.os,
                addrs: sighting.addrs,
            },
        );
        if paired {
            // News of a paired device: dial it now rather than at the end
            // of its backoff.
            state.retry.remove(&sighting.id);
            self.wake.notify_one();
        }
        drop(state);
        self.changed();
    }

    /// mDNS lost a device.
    pub(super) fn gone(&self, id: &DeviceId) {
        if self.state.lock().seen.remove(id).is_some() {
            self.changed();
        }
    }
}

/// Feeds discovery's events into the state.
pub(super) async fn discovered(
    core: Arc<Core>,
    mut events: mpsc::UnboundedReceiver<DiscoveryEvent>,
) {
    let mut shutdown = core.shutdown_signal();
    loop {
        tokio::select! {
            biased;
            _ = shutdown.changed() => break,
            event = events.recv() => match event {
                Some(DiscoveryEvent::Seen(sighting)) => core.seen(sighting),
                Some(DiscoveryEvent::Gone(id)) => core.gone(&id),
                None => break,
            },
        }
    }
}
