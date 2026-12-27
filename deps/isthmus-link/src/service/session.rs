//! A session with a paired device: one long-lived connection that says the
//! device is there, carries renames and unpairings, and ends when either
//! side goes quiet for too long.
//!
//! The reader runs in a task of its own and hands messages over a channel,
//! so the loop can wait on messages, commands, the ping timer and shutdown
//! at once without ever dropping a half-read frame.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;
use tracing::info;

use super::{Core, Session, SessionCommand};
use crate::identity::DeviceId;
use crate::path::PathKind;
use crate::store::{self, PeerOs};
use crate::wire::{
    ClipboardText, ClipboardTextRef, MAX_CLIPBOARD_BLOB, Message, SecureReader, SecureWriter,
};

/// How often each side pings.
const PING_EVERY: Duration = Duration::from_secs(5);

/// Silence this long ends the session: three pings missed.
const SILENCE_LIMIT: Duration = Duration::from_secs(16);

const _: () = assert!(
    SILENCE_LIMIT.as_secs() > 3 * PING_EVERY.as_secs(),
    "a session ends only after three pings went unanswered"
);

/// How a session runs.
#[derive(Debug, Clone)]
pub(crate) struct Link {
    pub kind: PathKind,
    pub interface: Option<String>,
    /// Where the peer listens.
    pub addr: SocketAddr,
    pub dialed_by_me: bool,
    /// The protocol version the peer said it speaks.
    pub version: u32,
}

/// What the reader task hands the loop.
enum Incoming {
    Message(Message),
    /// The other device's clipboard text.
    Clipboard(String, u64),
}

/// Runs a session until it ends, if the service takes it.
pub(crate) async fn run<R, W>(
    core: Arc<Core>,
    peer: DeviceId,
    link: Link,
    mut reader: SecureReader<R>,
    mut writer: SecureWriter<W>,
    name: String,
    os: PeerOs,
) where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin,
{
    let conn = core.next_serial();
    // Unbounded: only this process sends, a command per act of the user or
    // copy, and the session's end closes it.
    let (tx, mut commands) = mpsc::unbounded_channel();
    if !core.adopt(&peer, conn, &link, tx, &name, os) {
        writer.close().await;
        return;
    }

    let (message_tx, mut messages) = mpsc::channel(16);
    let policy = Arc::downgrade(&core);
    let origin = peer.clone();
    let reading = core.handle.spawn(async move {
        while let Ok(message) = reader.message().await {
            let incoming = match message {
                Message::Clipboard => {
                    let grant = policy
                        .upgrade()
                        .and_then(|core| core.receive_grant(&origin, conn));
                    match reader.blob::<ClipboardText>(MAX_CLIPBOARD_BLOB).await {
                        Ok(clipboard) => match grant {
                            Some(generation) => Incoming::Clipboard(clipboard.text, generation),
                            None => continue,
                        },
                        Err(_) => break,
                    }
                }
                message => Incoming::Message(message),
            };
            if message_tx.send(incoming).await.is_err() {
                break;
            }
        }
    });

    let mut shutdown = core.shutdown_signal();
    let mut ping = tokio::time::interval(PING_EVERY);
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut heard = Instant::now();
    loop {
        tokio::select! {
            biased;
            _ = shutdown.changed() => break,
            command = commands.recv() => match command {
                None | Some(SessionCommand::Close) => break,
                Some(SessionCommand::Unpair) => {
                    let _ = writer.send(&Message::Unpair).await;
                    break;
                }
                Some(SessionCommand::Rename(name)) => {
                    if writer.send(&Message::Renamed { name }).await.is_err() {
                        break;
                    }
                }
                Some(SessionCommand::Clipboard(generation)) => {
                    let Some(text) = core.take_copy(&peer, generation) else { continue };
                    let send = async {
                        writer.send(&Message::Clipboard).await?;
                        writer.send_blob(&ClipboardTextRef { text: &text }).await
                    };
                    // On timeout abandon the whole connection, never reuse a partial frame.
                    if !matches!(tokio::time::timeout(SILENCE_LIMIT, send).await, Ok(Ok(()))) {
                        break;
                    }
                    core.copy_sent(&peer, generation);
                }
            },
            incoming = messages.recv() => {
                let Some(incoming) = incoming else { break };
                heard = Instant::now();
                let message = match incoming {
                    Incoming::Clipboard(text, generation) => {
                        core.clipboard_received(&peer, conn, text, generation);
                        continue;
                    }
                    Incoming::Message(message) => message,
                };
                match message {
                    Message::Ping => {
                        if writer.send(&Message::Pong).await.is_err() {
                            break;
                        }
                    }
                    Message::Unpair => {
                        core.forget(&peer);
                        break;
                    }
                    Message::Renamed { name } => core.peer_renamed(&peer, &name),
                    // Pongs only keep `heard` fresh.
                    Message::Pong => {}
                    // A later version's news, which this one ignores.
                    Message::Unknown => {}
                    // What a pairing or a transfer says has no place in a
                    // session and is ignored the same way. A new message
                    // gets its decision here.
                    Message::Hello { .. }
                    | Message::Welcome { .. }
                    | Message::Refused { .. }
                    | Message::PairCodeShown
                    | Message::PairSpake { .. }
                    | Message::PairConfirm { .. }
                    | Message::PairResult { .. }
                    | Message::PairCommit { .. }
                    | Message::PairNonce { .. }
                    | Message::PairReveal { .. }
                    | Message::Offer { .. }
                    | Message::Accept
                    | Message::FileStart { .. }
                    | Message::Done
                    | Message::Finished
                    | Message::Cancel
                    | Message::Blob { .. }
                    | Message::Clipboard => {}
                }
            }
            _ = ping.tick() => {
                if heard.elapsed() > SILENCE_LIMIT
                    || writer.send(&Message::Ping).await.is_err()
                {
                    break;
                }
            }
        }
    }
    reading.abort();
    writer.close().await;
    core.session_ended(&peer, conn);
}

impl Core {
    /// Takes a new session with `peer`, unless the one already up is
    /// better; answers whether it was taken. The one it replaces is told to
    /// close.
    pub(super) fn adopt(
        &self,
        peer: &DeviceId,
        conn: u64,
        link: &Link,
        tx: mpsc::UnboundedSender<SessionCommand>,
        name: &str,
        os: PeerOs,
    ) -> bool {
        let mut state = self.state.lock();
        let Some(paired) = state.paired_mut(peer) else {
            return false;
        };
        if let Some(name) = store::valid_name(name) {
            paired.name = name;
        }
        paired.os = os;
        let remembered = paired.remember(link.addr);
        let me = self.identity.id();
        let dialed_by_lower = if link.dialed_by_me {
            me < peer
        } else {
            peer < me
        };
        let rank = Session::rank(link.kind, dialed_by_lower);
        if let Some(old) = state.sessions.get(peer) {
            if rank > Session::rank(old.kind, old.dialed_by_lower) {
                return false;
            }
            let _ = old.tx.send(SessionCommand::Close);
        }
        if let Some(grant) = state.grants.get_mut(peer) {
            grant.pending = None;
            grant.generation = self.next_serial();
        }
        state.sessions.insert(
            peer.clone(),
            Session {
                conn,
                kind: link.kind,
                interface: link.interface.clone(),
                addr: link.addr,
                dialed_by_lower,
                version: link.version,
                tx,
            },
        );
        state.retry.remove(peer);
        if remembered {
            let _ = self.save_peers(&state);
        }
        drop(state);
        info!(%peer, kind = ?link.kind, addr = %link.addr, "session up");
        self.changed();
        true
    }

    /// A session ended; it is dropped from the map only if it is still the
    /// one there (a replaced session ends after its successor took over).
    pub(super) fn session_ended(&self, peer: &DeviceId, conn: u64) {
        let mut state = self.state.lock();
        if state
            .sessions
            .get(peer)
            .is_some_and(|session| session.conn == conn)
        {
            state.sessions.remove(peer);
            if let Some(grant) = state.grants.get_mut(peer) {
                grant.pending = None;
            }
            drop(state);
            info!(%peer, "session down");
            self.wake.notify_one();
            self.changed();
        }
    }
}
