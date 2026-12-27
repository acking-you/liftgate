//! The status snapshot: the service's state as the window shows it.

use std::sync::atomic::Ordering;

use super::{Core, State};
use crate::identity::DeviceId;
use crate::path::PathKind;
use crate::status::{
    ClipboardView, ConnectionView, LinkStatus, LocalPath, Me, PairStage, PairingView, PeerView,
    TransferView,
};

impl Core {
    pub(super) fn status(&self) -> LinkStatus {
        let state = self.state.lock();
        let paths = state
            .locals
            .iter()
            .flat_map(|local| {
                local.v4.iter().map(move |(ip, _)| LocalPath {
                    interface: local.name.clone(),
                    address: ip.to_string(),
                    kind: local.kind(),
                })
            })
            .collect();
        let me = Me {
            id: self.identity.id().clone(),
            name: self.name(&state.settings),
            os: self.os,
            port: self.port,
            paths,
        };
        let mut peers: Vec<PeerView> = Vec::new();
        for paired in &state.peers.peers {
            let session = state.sessions.get(&paired.id);
            peers.push(PeerView {
                id: paired.id.clone(),
                name: paired.name.clone(),
                os: paired.os,
                paired: true,
                online: session.is_some(),
                connection: session.map(|session| ConnectionView {
                    kind: session.kind,
                    interface: session.interface.clone(),
                    address: session.addr.ip().to_string(),
                }),
                routes: self.routes(&state, &paired.id),
            });
        }
        for (id, seen) in &state.seen {
            if state.paired(id).is_some() {
                continue;
            }
            peers.push(PeerView {
                id: id.clone(),
                name: seen.name.clone(),
                os: seen.os,
                paired: false,
                online: true,
                connection: None,
                routes: self.routes(&state, id),
            });
        }
        // The key is made once for each device, not at every comparison.
        peers.sort_by_cached_key(|peer| {
            (
                !peer.paired,
                !peer.online,
                peer.name.to_lowercase(),
                peer.id.clone(),
            )
        });
        let pairing = state.pairing.as_ref().map(|pairing| PairingView {
            serial: pairing.serial,
            role: pairing.role,
            peer_id: pairing.peer.clone(),
            peer_name: pairing.peer_name.clone(),
            peer_os: pairing.peer_os,
            address: pairing.address.clone(),
            code: pairing
                .code
                .as_ref()
                .filter(|_| match pairing.stage {
                    // While verifying one accepted here, the user who asked
                    // may still be comparing.
                    PairStage::Code | PairStage::Confirm | PairStage::Verifying => true,
                    PairStage::Connecting | PairStage::Paired | PairStage::Failed => false,
                })
                .map(|code| code.as_str().to_owned()),
            needs_accept: pairing.accept_tx.is_some(),
            stage: pairing.stage,
            failure: pairing.failure,
        });
        let transfers = state
            .transfers
            .iter()
            .map(|transfer| TransferView {
                id: transfer.id.clone(),
                peer_id: transfer.peer.clone(),
                peer_name: transfer.peer_name.clone(),
                direction: transfer.direction,
                name: transfer.name.clone(),
                files: transfer.files,
                total_bytes: transfer.total,
                done_bytes: transfer.done.load(Ordering::Relaxed).min(transfer.total),
                bytes_per_second: transfer.speed,
                state: transfer.state,
                path: transfer.path,
                interface: transfer.interface.clone(),
                failure: transfer.failure,
                retry: transfer.retry.clone(),
                saved_to: transfer
                    .saved_to
                    .as_ref()
                    .map(|path| path.display().to_string()),
                started_at: transfer.started_at,
            })
            .collect();
        LinkStatus {
            me,
            receive_dir: self.receive_dir_in(&state.settings).display().to_string(),
            receive_dir_chosen: state.settings.receive_dir.is_some(),
            peers,
            pairing,
            transfers,
            clipboard: ClipboardView {
                enabled: !state.grants.is_empty(),
                last: state.clipboard.clone(),
            },
        }
    }

    /// The kinds of path `peer` can be reached on, best first.
    pub(super) fn routes(&self, state: &State, peer: &DeviceId) -> Vec<PathKind> {
        let mut kinds: Vec<PathKind> = self
            .candidates_in(state, peer)
            .into_iter()
            .map(|candidate| candidate.kind)
            .collect();
        kinds.dedup();
        kinds
    }
}
