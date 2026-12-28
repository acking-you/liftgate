//! The link service: one per process, owning the listener, discovery, the
//! sessions with paired devices, pairings and transfers.
//!
//! Everything runs on a small tokio runtime the service owns, so its
//! callers (the FFI's worker isolate, the tests) stay synchronous. State
//! lives in one `parking_lot` mutex that is never held across an `.await`;
//! tasks read it, act, and write their outcome back. Every visible change
//! calls the change sink, except transfer progress, which a ticker folds
//! into at most four hints a second.
//!
//! Connections, by purpose:
//!
//! - **Session**: one long-lived connection per paired device, for presence
//!   and for news (a rename, an unpairing). Both sides dial when none is up;
//!   when two meet, both keep the better one by the same rule (a direct
//!   path over the LAN, then the one the lower id dialled), so neither side
//!   ever drops the one the other kept. A session on the LAN keeps looking
//!   for the cable and moves to it when it answers.
//! - **Pair**: a pairing with a code (`pair.rs`).
//! - **Transfer**: one connection per transfer (`send.rs`, `receive.rs`),
//!   dialled over the best path at that moment, and again over the next
//!   one when it drops.
//!
//! This file holds the service's state and how it starts and stops. Each
//! responsibility has a file of its own, with the operations the window
//! calls and the state changes behind them: `peers.rs` (who is paired and
//! who is seen), `dial.rs` and `session.rs` (keeping sessions up),
//! `connect.rs` (candidates and the race), `listen.rs` (incoming
//! connections), `pair.rs`, `transfers.rs` with `send.rs` and `receive.rs`,
//! `clipboard.rs`, and `view.rs` (the status snapshot).

mod clipboard;
mod connect;
mod dial;
mod listen;
mod pair;
mod peers;
pub use peers::Permissions;
mod receive;
mod send;
mod session;
mod transfers;
pub use transfers::Prepared;
mod view;

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use isthmus_core::instance::InstanceLock;
use parking_lot::Mutex;
use snafu::ResultExt;
use tokio::runtime::{Handle, Runtime};
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tracing::{info, warn};

use crate::discovery::{Announcement, Discovery};
use crate::error::{Error, ListenSnafu, LockSnafu, RuntimeSnafu};
use crate::files;
use crate::identity::{DeviceId, Identity};
use crate::pairing::PairCode;
use crate::path::{self, LocalInterface, PathKind};
use crate::platform;
use crate::status::{
    ClipboardEvent, Direction, LinkStatus, PairFailure, PairRole, PairStage, RetryView,
    TransferFailure, TransferState,
};
use crate::store::{
    self, IDENTITY_FILE, LOCK_FILE, LinkSettings, PEERS_FILE, PairedPeer, PeerOs, PeersFile,
    SETTINGS_FILE,
};
use crate::wire::{Message, PROTOCOL_VERSION, Purpose};

/// The port Isthmus listens on when it is free; any free port otherwise.
/// A fixed port lets a remembered address work after a restart and lets a
/// firewall rule name it.
pub const DEFAULT_PORT: u16 = 47821;

/// The first and the longest wait before dialling a paired device again.
const RETRY_FIRST: Duration = Duration::from_secs(1);
const RETRY_MAX: Duration = Duration::from_secs(30);

/// A staging folder untouched this long belongs to a transfer that will not
/// come back.
const STALE_STAGING: Duration = Duration::from_secs(3 * 24 * 60 * 60);

/// Called after every change the window should show.
///
/// A stored callback whose type only the caller knows, hence `dyn`.
pub type ChangeSink = Arc<dyn Fn() + Send + Sync>;

/// How to start the service.
pub struct LinkOptions {
    /// The data directory (`isthmus_core::paths::data_dir`).
    pub data_dir: PathBuf,
    pub on_change: Option<ChangeSink>,
    /// Announce and browse with mDNS. Tests turn it off and introduce
    /// devices to each other by hand.
    pub discovery: bool,
    /// The port to listen on; `None` for [`DEFAULT_PORT`], falling back to
    /// any free one.
    pub port: Option<u16>,
    /// Where received files go when the settings do not say; `None` for the
    /// Downloads folder.
    pub receive_dir: Option<PathBuf>,
    /// Listen on loopback only and accept loopback addresses as a path:
    /// two services in one test process.
    pub loopback: bool,
    /// The protocol version this device says it speaks
    /// ([`crate::wire::PROTOCOL_VERSION`]); lower only to stand in for an
    /// older device in a test.
    pub protocol_version: u32,
    /// Where text another device copied goes, to be put on this
    /// computer's clipboard; `None` drops it.
    pub on_clipboard: Option<ClipboardSink>,
}

/// Puts text a paired device copied onto this computer's clipboard.
///
/// A stored callback whose type only the caller knows, hence `dyn`.
pub type ClipboardSink = Arc<dyn Fn(&DeviceId, String, &dyn Fn() -> bool) -> bool + Send + Sync>;

impl LinkOptions {
    /// The options the app uses: the real network, the default port.
    pub fn new(data_dir: PathBuf, on_change: Option<ChangeSink>) -> Self {
        Self {
            data_dir,
            on_change,
            discovery: true,
            port: None,
            receive_dir: None,
            loopback: false,
            protocol_version: PROTOCOL_VERSION,
            on_clipboard: None,
        }
    }
}

/// File sharing, running.
pub struct LinkService {
    core: Arc<Core>,
    runtime: Mutex<Option<Runtime>>,
}

/// What every task shares.
pub(crate) struct Core {
    identity: Identity,
    data_dir: PathBuf,
    default_receive_dir: PathBuf,
    computer_name: String,
    os: PeerOs,
    port: u16,
    loopback: bool,
    /// What hellos and welcomes say ([`LinkOptions::protocol_version`]).
    protocol_version: u32,
    state: Mutex<State>,
    /// Per receive under way, by sender and transfer id, which connection has it.
    receive_gates: Mutex<HashMap<(DeviceId, String), Arc<receive::Gate>>>,
    /// Per receive folder, held while a receive moves into place there.
    placing: Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>,
    on_change: Option<ChangeSink>,
    on_clipboard: Option<ClipboardSink>,
    progress_dirty: AtomicBool,
    discovery: Mutex<Option<Discovery>>,
    shutdown: watch::Sender<bool>,
    handle: Handle,
    wake: Notify,
    serial: AtomicU64,
    _lock: InstanceLock,
}

/// Everything that changes.
#[derive(Default)]
struct State {
    settings: LinkSettings,
    peers: PeersFile,
    seen: HashMap<DeviceId, Seen>,
    sessions: HashMap<DeviceId, Session>,
    dialing: HashSet<DeviceId>,
    retry: HashMap<DeviceId, Retry>,
    pairing: Option<Pairing>,
    last_incoming_pair: Option<Instant>,
    /// The latest copy that crossed, either way.
    clipboard: Option<ClipboardEvent>,
    grants: HashMap<DeviceId, clipboard::Grant>,
    inbox: HashMap<DeviceId, u64>,
    transfers: Vec<Transfer>,
    /// The choice of a receive folder now in use, by serial.
    receive_choice: u64,
    /// Receives the user canceled, refused when their sender tries again
    /// even once they are cleared from the list.
    canceled: HashMap<String, Instant>,
    /// Receives that arrived whole, could not be saved or were canceled by
    /// their sender, so one that missed the news and tries again is told,
    /// also once they are cleared from the list.
    received: HashMap<String, (receive::Prior, Instant)>,
    /// Transfers with partial files at the start, and their receive folder:
    /// a sender still trying carries on there, whichever is in use now.
    resumable: HashMap<String, PathBuf>,
    /// This computer's interfaces as last read. Replaced whole, so a dial
    /// takes a snapshot without copying them.
    locals: Arc<[LocalInterface]>,
}

/// A device mDNS sees.
struct Seen {
    name: String,
    os: PeerOs,
    addrs: Vec<(SocketAddr, Option<u32>)>,
}

/// A live session.
struct Session {
    conn: u64,
    kind: PathKind,
    interface: Option<String>,
    addr: SocketAddr,
    dialed_by_lower: bool,
    /// The protocol version the peer said it speaks.
    version: u32,
    tx: mpsc::UnboundedSender<SessionCommand>,
}

impl Session {
    /// The keep-order: lower is better. The path first, then whether the
    /// lower id dialled; both sides compute the same for one connection.
    fn rank(kind: PathKind, dialed_by_lower: bool) -> (PathKind, bool) {
        (kind, !dialed_by_lower)
    }
}

/// What a session task is told.
pub(crate) enum SessionCommand {
    Close,
    Unpair,
    Rename(String),
    /// Wake the sender. The newest text is held by the grant, not this queue.
    Clipboard(u64),
}

/// When to dial a paired device again.
struct Retry {
    next: Instant,
    delay: Duration,
    last_upgrade: Option<Instant>,
}

impl Default for Retry {
    fn default() -> Self {
        Self {
            next: Instant::now(),
            delay: RETRY_FIRST,
            last_upgrade: None,
        }
    }
}

/// A pairing in progress or just finished.
struct Pairing {
    serial: u64,
    role: PairRole,
    /// Not known yet while reaching a device by its address.
    peer: Option<DeviceId>,
    peer_name: String,
    peer_os: PeerOs,
    /// The address the user typed, to try again with.
    address: Option<String>,
    /// The code shown: by confirmation on both sides, by code on the
    /// incoming one.
    code: Option<PairCode>,
    stage: PairStage,
    failure: Option<PairFailure>,
    /// Outgoing, by code: where the typed code goes, until it is used.
    code_tx: Option<oneshot::Sender<PairCode>>,
    /// By confirmation, where the user's acceptance goes: incoming, or
    /// outgoing to an address.
    accept_tx: Option<oneshot::Sender<()>>,
    cancel: watch::Sender<bool>,
}

impl Pairing {
    fn is_active(&self) -> bool {
        match self.stage {
            PairStage::Connecting | PairStage::Code | PairStage::Confirm | PairStage::Verifying => {
                true
            }
            PairStage::Paired | PairStage::Failed => false,
        }
    }
}

/// One transfer, either way.
struct Transfer {
    id: String,
    peer: DeviceId,
    peer_name: String,
    direction: Direction,
    name: String,
    files: u32,
    total: u64,
    done: Arc<AtomicU64>,
    state: TransferState,
    path: Option<PathKind>,
    /// The path's interface on this computer.
    interface: Option<String>,
    failure: Option<TransferFailure>,
    /// Why it is retrying, or why its last attempt stopped.
    retry: Option<RetryView>,
    saved_to: Option<PathBuf>,
    /// Receiving: the folder it was started in, where it also resumes and
    /// lands when the user picks another one meanwhile.
    receive_dir: Option<PathBuf>,
    started_at: u64,
    cancel: watch::Sender<bool>,
    speed: u64,
    sample: (Instant, u64),
    /// Receiving: how many connections it took so far.
    attempt: u64,
}

/// How a transfer ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    Done,
    Canceled,
    Failed(TransferFailure),
}

impl LinkService {
    /// Starts file sharing on `options.data_dir`: takes the link lock,
    /// reads the identity and state files, listens, and (unless turned off)
    /// announces and browses.
    pub fn start(options: LinkOptions) -> Result<Self, Error> {
        let data_dir = options.data_dir;
        let lock = InstanceLock::try_acquire(&data_dir.join(LOCK_FILE))
            .context(LockSnafu)?
            .ok_or(Error::AnotherInstance)?;
        let identity = Identity::load_or_create(&data_dir.join(IDENTITY_FILE))?;
        let settings: LinkSettings = store::read(&data_dir.join(SETTINGS_FILE))?;
        let peers: PeersFile = store::read(&data_dir.join(PEERS_FILE))?;
        let default_receive_dir = options
            .receive_dir
            .or_else(platform::downloads_dir)
            .unwrap_or_else(|| data_dir.join("Received"));

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("isthmus-link")
            .enable_all()
            .build()
            .context(RuntimeSnafu)?;
        let (listeners, port) = runtime
            .block_on(listen::listen(
                options.port.unwrap_or(DEFAULT_PORT),
                options.loopback,
            ))
            .context(ListenSnafu)?;

        let (shutdown, _) = watch::channel(false);
        let core = Arc::new(Core {
            computer_name: platform::computer_name()
                .and_then(|name| store::valid_name(&name))
                .unwrap_or_else(|| identity.id().to_string()),
            identity,
            data_dir,
            default_receive_dir,
            os: platform::this_os(),
            port,
            loopback: options.loopback,
            protocol_version: options.protocol_version,
            state: Mutex::new(State {
                settings,
                peers,
                locals: path::local_interfaces().into(),
                ..State::default()
            }),
            receive_gates: Mutex::default(),
            placing: Mutex::default(),
            on_change: options.on_change,
            on_clipboard: options.on_clipboard,
            progress_dirty: AtomicBool::new(false),
            discovery: Mutex::new(None),
            shutdown,
            handle: runtime.handle().clone(),
            wake: Notify::new(),
            serial: AtomicU64::new(1),
            _lock: lock,
        });
        info!(id = %core.identity.id(), port, "file sharing listening");

        runtime.spawn(dial::connector(core.clone()));
        runtime.spawn(transfers::progress(core.clone()));

        if options.discovery {
            // Unbounded: the sender is mdns-sd's thread, which must not wait
            // here, and its cache and 30-second schedule already limit what
            // the network can put in. Dropping an event would lose a device.
            let (tx, rx) = mpsc::unbounded_channel();
            let discovery = Discovery::start(&core.announcement(), move |event| {
                let _ = tx.send(event);
            })?;
            *core.discovery.lock() = Some(discovery);
            runtime.spawn(peers::discovered(core.clone(), rx));
        }
        // Last, as dropping the runtime on a failure above would wait for a
        // folder that does not answer.
        let mut receive_dirs = vec![core.receive_dir()];
        receive_dirs.extend(core.state.lock().settings.former_receive_dirs.clone());
        // One task each: a server that is gone holds up no other folder.
        // Listing the current one also makes macOS ask for access to it now,
        // while the user is at this computer, not when a file arrives.
        for (position, dir) in receive_dirs.iter().cloned().enumerate() {
            let core = core.clone();
            runtime.spawn_blocking(move || match position {
                0 => {
                    if let Err(error) = core.make_default_dir(&dir) {
                        warn!(dir = %dir.display(), %error, "the receive folder cannot be created");
                    } else if !dir.is_dir() {
                        warn!(dir = %dir.display(), "the receive folder is gone");
                    }
                    files::sweep_staging(&dir, STALE_STAGING);
                }
                _ => files::sweep_staging(&dir, STALE_STAGING),
            });
        }
        let accepting = core.clone();
        runtime.spawn(async move {
            // Connections queue meanwhile, so a sender that is still trying
            // carries on where its files are.
            accepting.find_resumable(receive_dirs).await;
            for listener in listeners {
                accepting
                    .handle
                    .spawn(listen::accept(accepting.clone(), listener));
            }
        });
        Ok(Self {
            core,
            runtime: Mutex::new(Some(runtime)),
        })
    }

    /// What the window shows.
    pub fn status(&self) -> LinkStatus {
        self.core.status()
    }

    /// Says goodbye on the network and stops every task; in-flight
    /// transfers keep their staging folders for a later resume. Idempotent.
    pub fn shutdown(&self) {
        let Some(runtime) = self.runtime.lock().take() else {
            return;
        };
        let _ = self.core.shutdown.send(true);
        if let Some(discovery) = self.core.discovery.lock().take() {
            discovery.shutdown(self.core.identity.id());
        }
        runtime.shutdown_timeout(Duration::from_secs(1));
    }

    /// Tells this service where `other` listens, as discovery would.
    #[cfg(test)]
    pub(crate) fn introduce(&self, other: &LinkService) {
        let me = other.status().me;
        self.core.seen(crate::discovery::Sighting {
            id: me.id,
            name: me.name,
            os: me.os,
            version: PROTOCOL_VERSION,
            addrs: vec![(
                SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, me.port)),
                None,
            )],
        });
    }

    /// Forgets where `other` was seen, as when it leaves the network.
    #[cfg(test)]
    pub(crate) fn lose_sight_of(&self, other: &DeviceId) {
        self.core.gone(other);
    }
}

impl Drop for LinkService {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl State {
    fn paired(&self, id: &DeviceId) -> Option<&PairedPeer> {
        self.peers.peers.iter().find(|peer| &peer.id == id)
    }

    fn paired_mut(&mut self, id: &DeviceId) -> Option<&mut PairedPeer> {
        self.peers.peers.iter_mut().find(|peer| &peer.id == id)
    }
}

impl Core {
    fn next_serial(&self) -> u64 {
        self.serial.fetch_add(1, Ordering::Relaxed)
    }

    /// Tells the window something changed.
    fn changed(&self) {
        if let Some(sink) = &self.on_change {
            sink();
        }
    }

    /// Notes progress for the ticker to report.
    fn progressed(&self) {
        self.progress_dirty.store(true, Ordering::Relaxed);
    }

    fn shutdown_signal(&self) -> watch::Receiver<bool> {
        self.shutdown.subscribe()
    }

    /// The name others see.
    fn name(&self, settings: &LinkSettings) -> String {
        settings
            .name
            .clone()
            .unwrap_or_else(|| self.computer_name.clone())
    }

    fn announcement(&self) -> Announcement {
        Announcement {
            id: self.identity.id().clone(),
            name: self.name(&self.state.lock().settings),
            os: self.os,
            port: self.port,
        }
    }

    fn hello(&self, purpose: Purpose) -> Message {
        Message::Hello {
            purpose,
            name: self.name(&self.state.lock().settings),
            os: self.os,
            version: self.protocol_version,
            port: self.port,
        }
    }

    fn welcome(&self) -> Message {
        Message::Welcome {
            name: self.name(&self.state.lock().settings),
            os: self.os,
            version: self.protocol_version,
            port: self.port,
        }
    }
}

/// Seconds since 1970, 0 for a clock before it.
fn now_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}
