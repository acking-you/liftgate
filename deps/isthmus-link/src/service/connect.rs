//! Reaching a peer: racing its candidate addresses best first, then the
//! handshake and the hello that say who answered and why we came.
//!
//! Candidates start a quarter second apart in rank order and the first to
//! connect wins, the rest are dropped. A working cable connects in a
//! millisecond, long before the LAN attempt starts, so it wins whenever it
//! works; a cable that is unplugged or whose other end is off costs the
//! LAN a quarter second, not a timeout.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::{TcpSocket, TcpStream};
use tokio::task::JoinSet;

use super::{Core, State};
use crate::identity::{DeviceId, PublicKey};
use crate::path::{self, Candidate, LocalInterface, PathKind};
use crate::platform;
use crate::store::{PairedPeer, PeerOs};
use crate::wire::{self, Message, Purpose, Refusal, Remote, SecureReader, SecureWriter, WireError};

/// How long after one candidate the next one starts.
const STAGGER: Duration = Duration::from_millis(250);

/// How long one connect attempt may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);

/// How long the answerer has to reply to a hello.
pub(super) const HELLO_TIMEOUT: Duration = Duration::from_secs(10);

/// The halves of a connection over TCP.
pub(super) type Reader = SecureReader<tokio::io::ReadHalf<TcpStream>>;
pub(super) type Writer = SecureWriter<tokio::io::WriteHalf<TcpStream>>;

/// A connection to a peer that accepted our hello.
pub(super) struct Opened {
    pub reader: Reader,
    pub writer: Writer,
    pub remote: Remote,
    /// The path it took and the interface, from the local address.
    pub kind: PathKind,
    pub interface: Option<String>,
    /// Where the peer listens (the candidate that won).
    pub addr: SocketAddr,
    /// The peer's name and system from its welcome.
    pub name: String,
    pub os: PeerOs,
    /// The protocol version its welcome said it speaks.
    pub version: u32,
}

/// Why a connection could not be opened.
#[derive(Debug)]
pub(super) enum OpenError {
    /// No candidate connected.
    Unreachable,
    /// Whoever answered does not hold the key we expected.
    Mismatch,
    /// The peer refused the hello.
    Refused(Refusal),
    /// Whoever answered did not complete the handshake: another program,
    /// most likely.
    Handshake(WireError),
    /// The connection failed after that.
    Lost(WireError),
}

/// Which of a peer's paths a connection may take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Paths {
    /// Every path, best first.
    Any,
    /// That kind alone (moving a LAN session to the cable).
    Only(PathKind),
    /// Every other kind first, then that one: the path that just stalled
    /// is tried last, though it may still be the only one.
    AvoidFirst(PathKind),
}

/// Opens a connection to `peer` for `purpose` over the candidates `paths`
/// allows. The key is checked against the pinned one, or for a pairing
/// against the id (an unpaired device has no pin yet).
pub(super) async fn open(
    core: &Arc<Core>,
    peer: &DeviceId,
    purpose: Purpose,
    paths: Paths,
) -> Result<Opened, OpenError> {
    let mut candidates = core.candidates(peer);
    match paths {
        Paths::Any => {}
        Paths::Only(only) => candidates.retain(|candidate| candidate.kind == only),
        // A stable sort keeps the rank within each group.
        Paths::AvoidFirst(avoid) => candidates.sort_by_key(|candidate| candidate.kind == avoid),
    }
    let expected = |key: &PublicKey| match purpose {
        Purpose::Pair => DeviceId::of(key) == *peer,
        Purpose::Session | Purpose::Transfer | Purpose::Unknown => {
            core.pinned_key(peer).as_ref() == Some(key)
        }
    };
    open_among(core, candidates, purpose, expected).await
}

/// Opens a connection for pairing with whichever device answers at `addr`.
/// Nothing says yet which key to expect there (the digits the two users
/// compare do), except that this device's own is a [`OpenError::Mismatch`].
pub(super) async fn open_at(core: &Arc<Core>, addr: SocketAddr) -> Result<Opened, OpenError> {
    let locals = core.locals();
    let own = locals.iter().any(|local| local.owns(addr.ip()));
    let candidates = core.candidates_at(addr, &locals);
    let another = |key: &PublicKey| DeviceId::of(key) != *core.identity.id();
    match open_among(core, candidates, Purpose::Pair, another).await {
        // This device listens on another port, or cannot dial itself there.
        Err(OpenError::Unreachable | OpenError::Handshake(_)) if own => Err(OpenError::Mismatch),
        opened => opened,
    }
}

/// Opens a connection for `purpose` to the first of `candidates` that
/// answers with a key `expected` holds for. Another device or program may
/// answer first: a self-assigned address is unique only on its own cable,
/// and a remembered one may have passed on.
async fn open_among(
    core: &Arc<Core>,
    mut candidates: Vec<Candidate>,
    purpose: Purpose,
    expected: impl Fn(&PublicKey) -> bool,
) -> Result<Opened, OpenError> {
    let locals = core.locals();
    let mut nobody = OpenError::Unreachable;
    let (mut reader, mut writer, remote, won, kind, interface) = loop {
        let Some((stream, won)) = race(&candidates, locals.clone()).await else {
            return Err(nobody);
        };
        let (kind, interface) = match (stream.local_addr(), stream.peer_addr()) {
            (Ok(local), Ok(remote)) => core.path_of(local, remote),
            _ => (won.kind, won.interface.clone()),
        };
        match wire::initiate(stream, &core.identity).await {
            Ok((reader, writer, remote)) if expected(&remote.public_key) => {
                break (reader, writer, remote, won, kind, interface);
            }
            Ok((_, mut writer, _)) => {
                writer.close().await;
                nobody = OpenError::Mismatch;
            }
            Err(error) => nobody = OpenError::Handshake(error),
        }
        candidates.retain(|candidate| {
            (candidate.addr, candidate.interface_index) != (won.addr, won.interface_index)
        });
    };
    writer
        .send(&core.hello(purpose))
        .await
        .map_err(OpenError::Lost)?;
    match reader.message_within(HELLO_TIMEOUT).await {
        Ok(Message::Welcome {
            name, os, version, ..
        }) => Ok(Opened {
            reader,
            writer,
            remote,
            kind,
            interface,
            addr: won.addr,
            name,
            os,
            version,
        }),
        Ok(Message::Refused { reason }) => Err(OpenError::Refused(reason)),
        Ok(other) => Err(OpenError::Lost(WireError::Unexpected { got: other.name() })),
        Err(error) => Err(OpenError::Lost(error)),
    }
}

/// Races `candidates` (best first, staggered); the first connection wins.
/// One address tried through several interfaces takes one turn, so a desk
/// with spare adapters reaches its other addresses no later.
pub(super) async fn race(
    candidates: &[Candidate],
    locals: Arc<[LocalInterface]>,
) -> Option<(TcpStream, Candidate)> {
    let mut attempts = JoinSet::new();
    let mut turns: Vec<SocketAddr> = Vec::new();
    for candidate in candidates.iter().cloned() {
        let turn = turns.iter().position(|addr| *addr == candidate.addr);
        let turn = turn.unwrap_or_else(|| {
            turns.push(candidate.addr);
            turns.len() - 1
        });
        let locals = locals.clone();
        let delay = STAGGER.saturating_mul(u32::try_from(turn).unwrap_or(u32::MAX));
        attempts.spawn(async move {
            tokio::time::sleep(delay).await;
            let stream = tokio::time::timeout(CONNECT_TIMEOUT, connect(&candidate, &locals))
                .await
                .ok()?
                .ok()?;
            Some((stream, candidate))
        });
    }
    while let Some(attempt) = attempts.join_next().await {
        if let Ok(Some(won)) = attempt {
            // Dropping the set aborts the attempts still running.
            return Some(won);
        }
    }
    None
}

/// One connect. A tied candidate's socket is pinned to the interface that
/// saw it: every cable shares 169.254/16, and the routing table would send
/// them all down one.
async fn connect(candidate: &Candidate, locals: &[LocalInterface]) -> std::io::Result<TcpStream> {
    let socket = match candidate.addr {
        SocketAddr::V4(_) => TcpSocket::new_v4()?,
        SocketAddr::V6(_) => TcpSocket::new_v6()?,
    };
    if candidate.is_tied()
        && let Some(interface) = candidate
            .interface_index
            .and_then(|index| locals.iter().find(|local| local.index == index))
    {
        let pinned = socket2::SockRef::from(&socket);
        // Best effort: unpinned, the connect still works on a desk with one
        // cable.
        let _ = platform::bind_to_interface(&pinned, interface, candidate.addr.ip());
    }
    let stream = socket.connect(candidate.addr).await?;
    stream.set_nodelay(true)?;
    Ok(stream)
}

impl Core {
    pub(super) fn locals(&self) -> Arc<[LocalInterface]> {
        self.state.lock().locals.clone()
    }

    /// Every address to try for `peer`, best first.
    pub(super) fn candidates(&self, peer: &DeviceId) -> Vec<Candidate> {
        let state = self.state.lock();
        self.candidates_in(&state, peer)
    }

    pub(super) fn candidates_in(&self, state: &State, peer: &DeviceId) -> Vec<Candidate> {
        let seen = state.seen.get(peer).into_iter();
        let seen = seen.flat_map(|seen| seen.addrs.iter().copied());
        let mut found: Vec<Candidate> = Vec::new();
        for (addr, via) in seen {
            // The adapter it was seen through may be unplugged since.
            let via = via.filter(|index| state.locals.iter().any(|it| it.index == *index));
            match via {
                Some(_) => found.extend(self.candidate(addr, via, &state.locals)),
                None => found.extend(self.candidates_at(addr, &state.locals)),
            }
        }
        let paired = state.paired(peer).into_iter();
        for addr in paired.flat_map(PairedPeer::remembered) {
            // Seen now, it is known which interface leads there.
            if !found.iter().any(|candidate| candidate.addr == addr) {
                found.extend(self.candidates_at(addr, &state.locals));
            }
        }
        path::rank(&mut found);
        found
    }

    /// The ways to reach a device at `addr` when nothing says which
    /// interface leads there.
    pub(super) fn candidates_at(
        &self,
        addr: SocketAddr,
        locals: &[LocalInterface],
    ) -> Vec<Candidate> {
        path::through_each(addr, locals)
            .into_iter()
            .filter_map(|via| self.candidate(addr, via, locals))
            .collect()
    }

    /// `addr` as a way to reach a device, seen through the interface `via`
    /// if mDNS said which, or `None` for one that cannot be dialled.
    pub(super) fn candidate(
        &self,
        addr: SocketAddr,
        via: Option<u32>,
        locals: &[LocalInterface],
    ) -> Option<Candidate> {
        if self.loopback && addr.ip().is_loopback() {
            return Some(Candidate {
                addr,
                kind: PathKind::Lan,
                interface: None,
                interface_index: None,
            });
        }
        path::classify(addr, via, locals)
    }

    /// The kind of an established connection, by its local address.
    pub(super) fn path_of(
        &self,
        local: SocketAddr,
        remote: SocketAddr,
    ) -> (PathKind, Option<String>) {
        if local.ip().is_loopback() {
            return (PathKind::Lan, None);
        }
        path::kind_of_local(local.ip(), remote.ip(), &self.state.lock().locals)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(addr: SocketAddr, kind: PathKind) -> Candidate {
        Candidate {
            addr,
            kind,
            interface: None,
            interface_index: None,
        }
    }

    /// When the best path does not answer (the cable unplugged, its port
    /// closed), the race falls back to the next candidate.
    #[tokio::test]
    async fn the_race_falls_back_when_the_best_path_is_down() {
        let live = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dead = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dead_addr = dead.local_addr().unwrap();
        drop(dead);
        let candidates = vec![
            candidate(dead_addr, PathKind::Direct),
            candidate(live.local_addr().unwrap(), PathKind::Lan),
        ];
        let (_, won) = race(&candidates, Arc::from([])).await.unwrap();
        assert_eq!(won.kind, PathKind::Lan);
    }

    /// When both answer, the best path wins: the next one has not even
    /// started when the first connects.
    #[tokio::test]
    async fn the_best_path_wins_when_both_answer() {
        let direct = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let lan = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let candidates = vec![
            candidate(direct.local_addr().unwrap(), PathKind::Direct),
            candidate(lan.local_addr().unwrap(), PathKind::Lan),
        ];
        let (_, won) = race(&candidates, Arc::from([])).await.unwrap();
        assert_eq!(won.kind, PathKind::Direct);
    }

    /// No candidate at all is no connection, not a hang.
    #[tokio::test]
    async fn no_candidates_is_unreachable() {
        assert!(race(&[], Arc::from([])).await.is_none());
    }
}
