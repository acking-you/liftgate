//! What a send and a receive share: the list of transfers, where received
//! files go, how a transfer's end is recorded and the progress the window
//! is told of. The two directions themselves are `send.rs` and `receive.rs`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use snafu::ResultExt;
use tokio::sync::watch;

use super::{Core, LinkService, Outcome, State, Transfer, now_seconds, receive, send};
use crate::error::{Error, ReceiveDirSnafu, RevealSnafu};
use crate::files;
use crate::identity::DeviceId;
use crate::platform;
use crate::status::{Direction, TransferFailure, TransferState};
use crate::store::{self, LinkSettings, SETTINGS_FILE};
use crate::wire::Refusal;

/// How often progress may reach the window.
const PROGRESS_TICK: Duration = Duration::from_millis(250);

/// How many finished transfers the list keeps.
const KEEP_FINISHED: usize = 50;

/// How long an ended receive is remembered: well past the time a sender
/// keeps trying.
const REMEMBER_ENDED: Duration = Duration::from_secs(10 * 60);

const _: () = assert!(
    REMEMBER_ENDED.as_secs() > send::RESUME_FOR.as_secs(),
    "an ended receive is remembered past the time its sender keeps trying"
);

/// How long incoming connections wait at the start for the partial files of
/// the last run to be found.
const FIND_STAGING: Duration = Duration::from_secs(2);

/// Keep the local source identity beside the wire manifest. A resume must
/// never append bytes from a different revision of a same-sized file.
#[derive(Default)]
pub struct Prepared {
    pub(super) collected: files::Collected,
    pub(super) stamps: Vec<Option<SourceStamp>>,
}

#[derive(PartialEq)]
pub(super) struct SourceStamp {
    modified: Option<std::time::SystemTime>,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
    #[cfg(windows)]
    created: u64,
}

impl SourceStamp {
    pub(super) fn new(m: &std::fs::Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        #[cfg(windows)]
        use std::os::windows::fs::MetadataExt;
        Self {
            modified: m.modified().ok(),
            #[cfg(unix)]
            identity: (m.dev(), m.ino(), m.ctime(), m.ctime_nsec()),
            #[cfg(windows)]
            created: m.creation_time(),
        }
    }
}

impl Prepared {
    pub fn entries(&self) -> &[files::Entry] {
        &self.collected.entries
    }

    pub fn push(&mut self, entry: files::Entry, path: &Path, metadata: &std::fs::Metadata) {
        self.stamps
            .push((!entry.dir).then(|| SourceStamp::new(metadata)));
        self.collected
            .sources
            .push((!entry.dir).then(|| path.to_owned()));
        self.collected.entries.push(entry);
    }
}

impl LinkService {
    /// Sends `paths` (files and folders) to the paired `peer`; answers the
    /// transfer's id. The transfer runs on, and is retried over the next
    /// path when one drops.
    pub fn send(&self, peer: &DeviceId, paths: Vec<PathBuf>) -> Result<String, Error> {
        let collected = files::collect(&paths)?;
        let stamps = collected
            .sources
            .iter()
            .map(|source| {
                let Some(path) = source else { return Ok(None) };
                std::fs::metadata(path)
                    .map(|m| Some(SourceStamp::new(&m)))
                    .map_err(|source| Error::Source {
                        path: path.clone(),
                        source,
                    })
            })
            .collect::<Result<_, _>>()?;
        self.send_prepared(peer, Prepared { collected, stamps })
    }

    /// Schedule a validated manifest without rescanning it on the caller thread.
    pub fn send_prepared(&self, peer: &DeviceId, prepared: Prepared) -> Result<String, Error> {
        let collected = &prepared.collected;
        if collected.entries.is_empty() {
            return Err(Error::NothingToSend);
        }
        let core = &self.core;
        let peer_name = core
            .state
            .lock()
            .paired(peer)
            .map(|paired| paired.name.clone())
            .ok_or_else(|| Error::NotPaired {
                id: peer.to_string(),
            })?;
        let id = files::new_transfer_id()?;
        let (cancel, cancel_rx) = watch::channel(false);
        let transfer = Transfer {
            id: id.clone(),
            peer: peer.clone(),
            peer_name,
            direction: Direction::Send,
            name: files::summary_name(&collected.entries),
            files: collected.files(),
            total: collected.total(),
            done: Arc::new(AtomicU64::new(0)),
            state: TransferState::Connecting,
            path: None,
            interface: None,
            failure: None,
            retry: None,
            saved_to: None,
            receive_dir: None,
            started_at: now_seconds(),
            cancel,
            speed: 0,
            sample: (Instant::now(), 0),
            attempt: 0,
        };
        let done = transfer.done.clone();
        // The peer may have unpaired during preparation. Publish while
        // holding the same lock as revocation so cleanup sees every send.
        {
            let mut state = core.state.lock();
            if state.paired(peer).is_none() {
                return Err(Error::NotPaired {
                    id: peer.to_string(),
                });
            }
            state.add_transfer(transfer);
        }
        core.changed();
        core.handle.spawn(send::run(
            core.clone(),
            id.clone(),
            peer.clone(),
            prepared,
            done,
            cancel_rx,
        ));
        Ok(id)
    }

    /// Stops a transfer; the other side is told.
    pub fn cancel_transfer(&self, id: &str) -> Result<(), Error> {
        self.core.cancel_transfer(id)
    }

    /// Puts received files in `dir` from now on, or back in the Downloads
    /// folder for `None`, and remembers it in `link.json`. A folder that
    /// cannot be written is refused here, while the user is choosing,
    /// rather than when the first file arrives. A transfer already coming
    /// in finishes in the folder it started in. Blocking: macOS may ask the
    /// user for access to the folder first.
    pub fn set_receive_dir(&self, dir: Option<PathBuf>) -> Result<(), Error> {
        let core = &self.core;
        let choice = core.next_serial();
        let dir = dir.filter(|dir| dir != &core.default_receive_dir);
        match &dir {
            Some(dir) => files::check_receive_dir(dir)?,
            None => {
                let path = &core.default_receive_dir;
                std::fs::create_dir_all(path).context(ReceiveDirSnafu { path })?;
                files::check_receive_dir(path)?;
            }
        }
        let mut state = core.state.lock();
        if state.receive_choice > choice {
            // A folder chosen after this one, slow to answer, is in use.
            return Ok(());
        }
        let before = core.receive_dir_in(&state.settings);
        let mut settings = state.settings.clone();
        settings.receive_dir = dir;
        let now = core.receive_dir_in(&settings);
        settings.leave_receive_dir(before, &now);
        store::write(&core.data_dir.join(SETTINGS_FILE), &settings)?;
        state.settings = settings;
        state.receive_choice = choice;
        drop(state);
        core.changed();
        Ok(())
    }

    /// Drops every finished transfer from the list.
    pub fn clear_transfers(&self) {
        self.core
            .state
            .lock()
            .transfers
            .retain(|transfer| !transfer.state.is_finished());
        self.core.changed();
    }

    /// Shows a received transfer's files in the file manager, or the
    /// receive folder when `id` is `None`.
    pub fn reveal(&self, id: Option<&str>) -> Result<(), Error> {
        let mut receive_dir = self.core.receive_dir();
        let target = match id {
            None => None,
            Some(id) => {
                let state = self.core.state.lock();
                let transfer = state
                    .transfers
                    .iter()
                    .find(|transfer| transfer.id == id)
                    .ok_or_else(|| Error::UnknownTransfer { id: id.to_owned() })?;
                // Several items land in the folder itself, which may not be
                // the one in use now.
                if let Some(started_in) = &transfer.receive_dir {
                    receive_dir.clone_from(started_in);
                }
                transfer.saved_to.clone()
            }
        };
        match &target {
            Some(path) if path != &receive_dir => Ok(platform::reveal(path)?),
            _ => {
                let _ = self.core.make_default_dir(&receive_dir);
                // The file manager itself would not say that it is gone.
                std::fs::metadata(&receive_dir).context(RevealSnafu { path: &receive_dir })?;
                Ok(platform::open_folder(&receive_dir)?)
            }
        }
    }
}

impl State {
    /// Drops what is remembered of receives that ended so long before `now`
    /// that no sender still asks.
    pub(super) fn forget_ended(&mut self, now: Instant) {
        let recent = |ended: Instant| now.duration_since(ended) < REMEMBER_ENDED;
        self.canceled.retain(|_, ended| recent(*ended));
        self.received.retain(|_, (_, ended)| recent(*ended));
    }

    pub(super) fn transfer_mut(&mut self, id: &str) -> Option<&mut Transfer> {
        self.transfers.iter_mut().find(|transfer| transfer.id == id)
    }

    /// Adds a transfer at the top, dropping the oldest finished ones past
    /// the limit.
    pub(super) fn add_transfer(&mut self, transfer: Transfer) {
        self.transfers.insert(0, transfer);
        let mut finished = 0;
        self.transfers.retain(|transfer| {
            if transfer.state.is_finished() {
                finished += 1;
                finished <= KEEP_FINISHED
            } else {
                true
            }
        });
    }
}

impl Core {
    pub(super) fn cancel_transfers_for(&self, peer: &DeviceId) {
        let pending: Vec<_> = self
            .state
            .lock()
            .transfers
            .iter()
            .filter(|t| &t.peer == peer && !t.state.is_finished())
            .map(|t| t.id.clone())
            .collect();
        for id in pending {
            let _ = self.cancel_transfer(&id);
        }
    }

    fn cancel_transfer(&self, id: &str) -> Result<(), Error> {
        let mut state = self.state.lock();
        let transfer = state
            .transfers
            .iter()
            .find(|transfer| transfer.id == id)
            .ok_or_else(|| Error::UnknownTransfer { id: id.to_owned() })?;
        let _ = transfer.cancel.send(true);
        let receiving = transfer.direction == Direction::Receive && !transfer.state.is_finished();
        // A receive waiting for its sender to come back has no task to hear
        // the cancel: it ends here, and its partial files go.
        let waiting = receiving && transfer.state == TransferState::Retrying;
        if receiving {
            let now = Instant::now();
            state.canceled.insert(id.to_owned(), now);
            state.forget_ended(now);
        }
        drop(state);
        if waiting {
            self.finish_transfer(id, Outcome::Canceled, None);
        }
        Ok(())
    }

    pub(super) fn receive_dir(&self) -> PathBuf {
        self.receive_dir_in(&self.state.lock().settings)
    }

    /// Where received files go by `settings`.
    pub(super) fn receive_dir_in(&self, settings: &LinkSettings) -> PathBuf {
        settings
            .receive_dir
            .clone()
            .unwrap_or_else(|| self.default_receive_dir.clone())
    }

    /// Creates `dir` if it is the default receive folder. One the user chose
    /// is theirs to bring back when it is gone: made here, it could end up
    /// under the mount point of a drive that is away.
    pub(super) fn make_default_dir(&self, dir: &Path) -> std::io::Result<()> {
        if dir != self.default_receive_dir {
            return Ok(());
        }
        std::fs::create_dir_all(dir)
    }

    /// Where transfer `id` stages and lands: the folder it started in, or
    /// the current one for a new transfer.
    pub(super) fn receive_dir_of(&self, id: &str) -> PathBuf {
        let state = self.state.lock();
        let listed = state.transfers.iter().find(|transfer| transfer.id == id);
        listed
            .and_then(|transfer| transfer.receive_dir.clone())
            .or_else(|| state.resumable.get(id).cloned())
            .unwrap_or_else(|| self.receive_dir_in(&state.settings))
    }

    /// Notes which of `dirs`, the one in use first, holds the partial files
    /// of each transfer the last run left. Returns after [`FIND_STAGING`] at
    /// the latest; a slower folder still adds its own when it answers.
    pub(super) async fn find_resumable(self: &Arc<Self>, dirs: Vec<PathBuf>) {
        let deadline = tokio::time::Instant::now() + FIND_STAGING;
        let scan = |(position, dir): (usize, PathBuf)| {
            let core = self.clone();
            self.handle.spawn_blocking(move || {
                let staged = files::staging_in(&dir);
                let resumable = &mut core.state.lock().resumable;
                for (id, _) in staged {
                    if position == 0 {
                        resumable.insert(id, dir.clone());
                    } else {
                        resumable.entry(id).or_insert_with(|| dir.clone());
                    }
                }
            })
        };
        let scans: Vec<_> = dirs.into_iter().enumerate().map(scan).collect();
        for scan in scans {
            let _ = tokio::time::timeout_at(deadline, scan).await;
        }
    }

    /// Updates transfer `id` in place.
    pub(super) fn update_transfer(&self, id: &str, update: impl FnOnce(&mut Transfer)) {
        let mut state = self.state.lock();
        if let Some(transfer) = state.transfer_mut(id) {
            update(transfer);
            drop(state);
            self.changed();
        }
    }

    /// Records how transfer `id` ended. A receive the user canceled ends as
    /// that whatever broke meanwhile, and its partial files go, unless they
    /// had all arrived. Answers what was recorded.
    pub(super) fn finish_transfer(
        &self,
        id: &str,
        outcome: Outcome,
        saved_to: Option<PathBuf>,
    ) -> Option<Outcome> {
        self.finish_if(id, |_| true, outcome, saved_to)
    }

    /// [`Self::finish_transfer`], if the transfer is as `expected` when it
    /// is recorded.
    pub(super) fn finish_if(
        &self,
        id: &str,
        expected: impl FnOnce(&Transfer) -> bool,
        outcome: Outcome,
        saved_to: Option<PathBuf>,
    ) -> Option<Outcome> {
        // One lock throughout, so a cancel comes before this or finds the
        // transfer finished.
        let mut state = self.state.lock();
        if !state.transfer_mut(id).is_some_and(|it| expected(it)) {
            return None;
        }
        let outcome = match outcome {
            Outcome::Failed(_) if state.canceled.contains_key(id) => Outcome::Canceled,
            outcome => outcome,
        };
        if outcome == Outcome::Done {
            state.canceled.remove(id);
        }
        let transfer = state.transfer_mut(id)?;
        let answer = match outcome {
            _ if transfer.direction == Direction::Send => None,
            Outcome::Done => Some(receive::Prior::AlreadyDone),
            Outcome::Failed(TransferFailure::CanceledByPeer) => {
                Some(receive::Prior::Refuse(Refusal::Canceled))
            }
            Outcome::Failed(TransferFailure::Disk) => Some(receive::Prior::Refuse(Refusal::Disk)),
            Outcome::Failed(_) | Outcome::Canceled => None,
        };
        if let (Outcome::Canceled, Some(dir)) = (outcome, &transfer.receive_dir) {
            let staging = files::staging_dir(dir, id);
            self.handle
                .spawn_blocking(move || std::fs::remove_dir_all(staging));
        }
        transfer.speed = 0;
        match outcome {
            Outcome::Done => {
                transfer.state = TransferState::Done;
                transfer.done.store(transfer.total, Ordering::Relaxed);
            }
            Outcome::Canceled => transfer.state = TransferState::Canceled,
            Outcome::Failed(failure) => {
                transfer.state = TransferState::Failed;
                transfer.failure = Some(failure);
            }
        }
        if saved_to.is_some() {
            transfer.saved_to = saved_to;
        }
        if let Some(answer) = answer {
            let now = Instant::now();
            state.received.insert(id.to_owned(), (answer, now));
            state.forget_ended(now);
        }
        drop(state);
        self.changed();
        Some(outcome)
    }

    /// Refreshes each running transfer's speed about once a second;
    /// answers whether any is running.
    pub(super) fn sample_speeds(&self) -> bool {
        let mut state = self.state.lock();
        let now = Instant::now();
        let mut running = false;
        for transfer in &mut state.transfers {
            if transfer.state != TransferState::Running {
                continue;
            }
            running = true;
            let elapsed = now.duration_since(transfer.sample.0);
            if elapsed < Duration::from_millis(900) {
                continue;
            }
            let done = transfer.done.load(Ordering::Relaxed);
            let moved = done.saturating_sub(transfer.sample.1);
            let rate = (moved as f64 / elapsed.as_secs_f64()) as u64;
            // A light smoothing, so the figure does not jump every second.
            transfer.speed = if transfer.speed == 0 {
                rate
            } else {
                (transfer.speed + rate * 3) / 4
            };
            transfer.sample = (now, done);
        }
        running
    }
}

/// Folds transfer progress into a hint at most every [`PROGRESS_TICK`].
pub(super) async fn progress(core: Arc<Core>) {
    let mut shutdown = core.shutdown_signal();
    let mut tick = tokio::time::interval(PROGRESS_TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            _ = shutdown.changed() => break,
            _ = tick.tick() => {}
        }
        let running = core.sample_speeds();
        if core.progress_dirty.swap(false, Ordering::Relaxed) || running {
            core.changed();
        }
    }
}
