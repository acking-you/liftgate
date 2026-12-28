//! Per-user, process-local desktop capabilities. This entry point is called
//! synchronously by a Dart worker isolate, never by the gateway HTTP router.
mod draft;
#[cfg(target_os = "macos")]
mod input;
mod link;
mod privacy;
#[cfg(test)]
mod tests;

use draft::Item;
use isthmus_awake::KeepAwake;
use isthmus_clipboard::{Pasteboard, SystemPasteboard};
use isthmus_core::instance::InstanceLock;
use isthmus_link::{DeviceId, status::Direction};
use liftgate_sidebar_resume::Services;
use link::Link;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

#[derive(Serialize, Debug)]
#[serde(rename_all = "snake_case")]
enum Failure {
    Owner,
    Occupied,
    Source,
    Changed,
    Overlap,
    Size,
    Network,
    Offline,
    Busy,
    Cancelled,
    Stale,
    Clipboard,
    #[cfg(target_os = "macos")]
    Restore,
    Unsupported,
    PauseWrite,
    Write,
    Closed,
}
impl From<isthmus_link::Error> for Failure {
    fn from(_: isthmus_link::Error) -> Self {
        Self::Network
    }
}
type Result<T> = std::result::Result<T, Failure>;

fn guard<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
static CHANGES: (Mutex<u64>, Condvar) = (Mutex::new(0), Condvar::new());
fn signal() {
    *guard(&CHANGES.0) += 1;
    CHANGES.1.notify_all();
}
fn acquire(path: &Path) -> Result<InstanceLock> {
    InstanceLock::try_acquire(path)
        .map_err(|_| Failure::Write)?
        .ok_or(Failure::Occupied)
}
fn legacy(file: &str) -> Result<InstanceLock> {
    let root = isthmus_core::paths::data_dir().map_err(|_| Failure::Occupied)?;
    acquire(&root.join(file))
}
fn root() -> Result<PathBuf> {
    let home = |var| {
        std::env::var_os(var)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or(Failure::Write)
    };
    #[cfg(windows)]
    let base = home("LOCALAPPDATA")?;
    #[cfg(target_os = "macos")]
    let base = home("HOME")?.join("Library/Application Support");
    #[cfg(not(any(windows, target_os = "macos")))]
    let base = home("HOME")?.join(".local/share");
    Ok(base.join("Liftgate/Sidebar"))
}
fn ensure(path: &Path) -> Result<()> {
    let mut dir = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        dir.mode(0o700);
    }
    dir.recursive(true)
        .create(path)
        .map_err(|_| Failure::Write)?;
    if path.is_symlink() {
        return Err(Failure::Write);
    }
    Ok(())
}
#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    Status,
    Claim,
    Wait(u64),
    Detect(String),
    SelectionAllowed(Vec<String>),
    CopySelection {
        pid: u32,
        excluded: Vec<String>,
    },
    Copy(String),
    Quit,
    Add(Vec<PathBuf>),
    Remove(String),
    Clear,
    Preview {
        id: String,
        text: bool,
    },
    Save {
        path: PathBuf,
        text: String,
    },
    Enable,
    Disable,
    Rename(String),
    Pair(DeviceId),
    Address(String),
    Accept(u64),
    Decline,
    Forget(DeviceId),
    Send {
        peer: DeviceId,
        revision: u64,
    },
    Cancel(String),
    Retry(String),
    ClearHistory,
    Reveal(Option<String>),
    Folder(Option<PathBuf>),
    Inbox {
        peer: DeviceId,
        allow: bool,
    },
    Sharing {
        peer: DeviceId,
        send: bool,
        receive: bool,
        excluded: Vec<String>,
    },
    ClipboardAccess,
    PauseSharing,
    Pause,
    Resume,
    Suspend,
    Unlock,
    Awake(bool),
    #[cfg(target_os = "macos")]
    Input {
        action: String,
        id: Option<String>,
    },
    #[cfg(target_os = "macos")]
    InputPreset {
        target: isthmus_input::PresetTarget,
        preset: isthmus_input::Preset,
    },
    #[cfg(target_os = "macos")]
    Apply(Box<isthmus_input::Settings>),
    ResetDevices,
}

struct Batch {
    items: Vec<Item>,
    peer: DeviceId,
    cancel: Arc<AtomicBool>,
}
#[derive(Default)]
struct Desktop {
    owner: Option<InstanceLock>,
    services: Services,
    suspended: bool,
    link: Option<Link>,
    awake: Option<KeepAwake>,
    #[cfg(target_os = "macos")]
    input: Option<input::Input>,
    recovery: bool,
    draft: Vec<Item>,
    revision: u64,
    preparing: Option<Batch>,
    sent: HashMap<String, Vec<Item>>,
    closed: bool,
}
static HOST: OnceLock<Mutex<Desktop>> = OnceLock::new();
fn host() -> MutexGuard<'static, Desktop> {
    guard(HOST.get_or_init(Mutex::default))
}
impl Desktop {
    fn claim(&mut self, root: &Path) -> Result<()> {
        if self.owner.is_some() {
            return Ok(());
        }
        ensure(root)?;
        let guard = acquire(&root.join("desktop.lock")).map_err(|_| Failure::Owner)?;
        self.services = Services::load(root).map_err(|_| Failure::Write)?;
        self.owner = Some(guard);
        #[cfg(target_os = "macos")]
        {
            self.recovery = input::recover(root).is_err();
        }
        // A login item can start on a locked or disconnected desktop. The
        // shell confirms the current session after acquiring ownership.
        self.suspended = true;
        Ok(())
    }

    fn paused(&self) -> bool {
        self.suspended || self.services.paused
    }

    fn connect(&mut self, root: &Path, loopback: bool) -> Result<()> {
        if self.link.is_none() {
            if !cfg!(any(target_os = "macos", windows)) && !loopback {
                return Err(Failure::Unsupported);
            }
            let dir = root.join("link");
            ensure(&dir)?;
            self.link = Some(Link::start(&dir, loopback)?);
        }
        self.linked()?
            .restore(&self.services.excluded, !self.paused())
    }

    fn awake(&mut self, root: &Path, enable: bool) -> Result<()> {
        if enable && self.awake.is_none() {
            self.awake = Some(KeepAwake::start(root).map_err(|_| Failure::Unsupported)?)
        }
        if let Some(a) = &self.awake {
            let state = a.set(enable).map_err(|_| Failure::Unsupported)?;
            if state.active != enable {
                return Err(Failure::Unsupported);
            }
        }
        Ok(())
    }

    fn restore(&mut self, root: &Path, loopback: bool) -> Result<()> {
        // Service failures are independent. A busy port must not prevent
        // restoring a keyboard or the user's keep-awake setting.
        let mut result = Ok(());
        if self.services.network {
            result = self.connect(root, loopback);
        }
        if !self.paused() {
            if self.services.awake {
                result = result.and(self.awake(root, true));
            }
            #[cfg(target_os = "macos")]
            if self.services.input && self.input.is_none() {
                match input::Input::start(root, true) {
                    Ok(input) => {
                        self.input = Some(input);
                        self.recovery = false;
                    }
                    Err(e) => result = result.and(Err(e)),
                }
            }
        }
        result
    }
    fn linked(&self) -> Result<&Link> {
        self.link.as_ref().ok_or(Failure::Offline)
    }
    fn online(&self, id: &DeviceId) -> Result<()> {
        if self
            .linked()?
            .service
            .status()
            .peers
            .iter()
            .any(|p| p.paired && p.online && p.id == *id)
        {
            Ok(())
        } else {
            Err(Failure::Offline)
        }
    }
    // During a scan the batch still owns its places in the draft. Reserve
    // them for cancellation, including when restoring a previous transfer.
    fn add(&mut self, items: Vec<Item>) -> Result<()> {
        if let Some(batch) = &self.preparing {
            if batch.items.len() + self.draft.len() + items.len() > 256 {
                return Err(Failure::Size);
            }
            if items
                .iter()
                .any(|item| batch.items.iter().any(|old| old.overlaps(item)))
            {
                return Err(Failure::Busy);
            }
        }
        self.revision += 1;
        draft::add(&mut self.draft, items)
    }
    fn stop(&mut self) {
        if let Some(batch) = &self.preparing {
            batch.cancel.store(true, Ordering::Release)
        }
        self.link = None;
        self.sent.clear();
    }
    fn pause(&mut self) {
        if let Some(s) = &self.link {
            s.pause()
        }
        if let Some(a) = self.awake.take() {
            a.shutdown()
        }
        #[cfg(target_os = "macos")]
        {
            self.input = None;
        }
    }
    fn state(&mut self) -> Value {
        let seq = *guard(&CHANGES.0);
        let link = self.link.as_ref().map(Link::snapshot);
        if let Some(s) = &link
            && let Some(transfers) = s["status"]["transfers"].as_array()
        {
            self.sent.retain(|id, _| {
                transfers
                    .iter()
                    .any(|t| t["id"] == *id && t["state"] != "done")
            });
        }
        #[cfg(target_os = "macos")]
        let input = self.input.as_ref().map(input::Input::snapshot);
        #[cfg(not(target_os = "macos"))]
        let input: Option<Value> = None;
        json!({"seq":seq,"revision":self.revision,"draft":self.draft,"link":link,
        "owner":self.owner.is_some(),"paused":self.services.paused,"preparing":self.preparing.is_some(),
        "awake":self.awake.as_ref().map(|a|a.status().active).unwrap_or(false),
        "input":input,"recovery":self.recovery,"retry":self.sent.keys().collect::<Vec<_>>()})
    }
    fn change(&mut self, c: Command, root: &Path, loopback: bool) -> Result<()> {
        use Command::*;
        if self.closed {
            return Err(Failure::Closed);
        }
        match c {
            Claim => return self.claim(root),
            Remove(id) => {
                self.draft.retain(|i| i.id != id);
                self.revision += 1;
                return Ok(());
            }
            Clear => {
                self.draft.clear();
                self.revision += 1;
                return Ok(());
            }
            Quit => {
                self.closed = true;
                self.pause();
                self.stop();
                self.draft.clear();
                self.owner = None;
                return Ok(());
            }
            Status
            | Wait(_)
            | SelectionAllowed(_)
            | CopySelection { .. }
            | Detect(_)
            | Copy(_)
            | Save { .. }
            | Add(_)
            | Preview { .. }
            | Send { .. } => return Err(Failure::Unsupported),
            _ if self.owner.is_none() => return Err(Failure::Owner),
            Enable => {
                self.connect(root, loopback)?;
                if self.services.update(root, |s| s.network = true).is_err() {
                    self.stop();
                    return Err(Failure::Write);
                }
            }
            Disable => {
                if let Some(link) = &self.link {
                    link.service.remember(None, |p| *p = Default::default())?;
                }
                self.services
                    .update(root, |s| s.network = false)
                    .map_err(|_| Failure::Write)?;
                self.stop();
            }
            Suspend => {
                self.suspended = true;
                self.pause();
            }
            Unlock => {
                if self.suspended {
                    self.suspended = false;
                    self.restore(root, loopback)?;
                }
            }
            Pause => {
                self.pause();
                self.services.pause(root).map_err(|_| Failure::PauseWrite)?;
            }
            Resume => {
                self.services
                    .update(root, |s| s.paused = false)
                    .map_err(|_| Failure::Write)?;
                self.restore(root, loopback)?;
            }
            Awake(enable) => {
                if enable && self.paused() {
                    return Err(Failure::Busy);
                }
                self.awake(root, enable)?;
                if self.services.update(root, |s| s.awake = enable).is_err() {
                    self.awake(root, !enable)?;
                    return Err(Failure::Write);
                }
            }
            #[cfg(target_os = "macos")]
            Input { action, id } => {
                if action == "start" {
                    if self.paused() {
                        return Err(Failure::Busy);
                    }
                    if self.input.is_none() {
                        let input = input::Input::start(root, false)?;
                        self.services
                            .update(root, |s| s.input = true)
                            .map_err(|_| Failure::Write)?;
                        self.input = Some(input);
                        self.recovery = false
                    }
                } else if action == "stop" {
                    self.services
                        .update(root, |s| s.input = false)
                        .map_err(|_| Failure::Write)?;
                    self.input = None
                } else {
                    self.input
                        .as_ref()
                        .ok_or(Failure::Stale)?
                        .action(&action, id.as_deref())?
                }
            }
            #[cfg(target_os = "macos")]
            InputPreset { target, preset } => self
                .input
                .as_ref()
                .ok_or(Failure::Stale)?
                .preset(preset, target)?,
            #[cfg(target_os = "macos")]
            Apply(settings) => self
                .input
                .as_ref()
                .ok_or(Failure::Stale)?
                .apply(*settings)?,
            Rename(name) => self.linked()?.service.rename(&name)?,
            Pair(id) => self.linked()?.service.pair(&id)?,
            Address(address) => self.linked()?.service.pair_address(address.trim())?,
            Accept(serial) => self.linked()?.service.accept_pairing(serial)?,
            Decline => self.linked()?.service.cancel_pairing(),
            Forget(id) => {
                if let Some(b) = &self.preparing
                    && b.peer == id
                {
                    b.cancel.store(true, Ordering::Release)
                }
                self.linked()?.service.unpair(&id)?;
            }
            Cancel(id) if id == "scan" => self
                .preparing
                .as_ref()
                .ok_or(Failure::Stale)?
                .cancel
                .store(true, Ordering::Release),
            Cancel(id) => self.linked()?.service.cancel_transfer(&id)?,
            Retry(id) => {
                let status = self.linked()?.service.status();
                if !status
                    .transfers
                    .iter()
                    .any(|t| t.id == id && t.state.is_finished() && t.direction == Direction::Send)
                {
                    return Err(Failure::Stale);
                }
                let mut items = self.sent.get(&id).ok_or(Failure::Stale)?.clone();
                for item in &mut items {
                    item.id = uuid::Uuid::new_v4().to_string()
                }
                self.add(items)?;
            }
            ClearHistory => self.linked()?.service.clear_transfers(),
            Folder(folder) => self.linked()?.service.set_receive_dir(folder)?,
            Reveal(id) => self.linked()?.service.reveal(id.as_deref())?,
            Sharing {
                peer,
                send,
                receive,
                excluded,
            } => {
                if self.paused() && (send || receive) {
                    return Err(Failure::Busy);
                }
                self.linked()?;
                self.services
                    .update(root, |s| s.excluded = excluded)
                    .map_err(|_| Failure::Write)?;
                let link = self.linked()?;
                link.policy(&peer, send, receive, self.services.excluded.clone())?;
                if link
                    .service
                    .remember(Some(&peer), |p| {
                        p.send = send;
                        p.receive = receive;
                    })
                    .is_err()
                {
                    link.pause();
                    return Err(Failure::Write);
                }
            }
            Inbox { peer, allow } => {
                let service = &self.linked()?.service;
                service.remember(Some(&peer), |p| p.inbox = allow)?;
                service.set_inbox(&peer, allow)?;
            }
            PauseSharing => {
                let link = self.linked()?;
                link.pause();
                link.service.remember(None, |p| {
                    p.send = false;
                    p.receive = false;
                })?;
            }
            ClipboardAccess => self.linked()?.request_access()?,
            ResetDevices => {
                self.services.reset(root).map_err(|_| Failure::Write)?;
                self.pause();
                self.stop();
                #[cfg(target_os = "macos")]
                {
                    input::recover(root)?;
                    self.recovery = false;
                }
                let dir = root.join("link");
                ensure(&dir)?;
                let _lock = acquire(&dir.join("link.lock"))?;
                for path in [
                    dir.join("link.json"),
                    dir.join("peers.json"),
                    dir.join("link-identity.json"),
                    root.join("settings.json"),
                ] {
                    if path.try_exists().map_err(|_| Failure::Write)? {
                        std::fs::remove_file(path).map_err(|_| Failure::Write)?
                    }
                }
            }
        }
        Ok(())
    }
}

fn send(peer: DeviceId, revision: u64) -> Result<()> {
    let (items, stop) = {
        let mut d = host();
        if d.preparing.is_some() {
            return Err(Failure::Busy);
        }
        if d.revision != revision || d.draft.is_empty() {
            return Err(Failure::Stale);
        }
        d.online(&peer)?;
        let items = std::mem::take(&mut d.draft);
        d.revision += 1;
        let stop = Arc::new(AtomicBool::new(false));
        d.preparing = Some(Batch {
            items: items.clone(),
            peer: peer.clone(),
            cancel: stop.clone(),
        });
        (items, stop)
    };
    signal();
    let manifest = draft::scan(&items, &stop);
    let mut d = host();
    let batch = d.preparing.take().ok_or(Failure::Stale)?;
    let result = (|| {
        if stop.load(Ordering::Acquire) {
            return Err(Failure::Cancelled);
        }
        let prepared = manifest?;
        d.online(&peer)?;
        let id = d.linked()?.service.send_prepared(&peer, prepared)?;
        d.sent.insert(id, batch.items);
        Ok(())
    })();
    if result.is_err() && !d.closed {
        d.revision += 1;
        d.draft.splice(..0, items);
    }
    result
}

fn dispatch(c: Command) -> Result<Value> {
    let mut failure = None;
    match c {
        Command::SelectionAllowed(excluded) => {
            return Ok(json!({"pid":privacy::selection_source(&excluded)}));
        }
        Command::CopySelection { pid, excluded } => {
            let desktop = host();
            if desktop.owner.is_none() || desktop.suspended || desktop.closed {
                return Err(Failure::Owner);
            }
            return Ok(json!({"text":link::copy_selection(desktop.link.as_ref(), pid, excluded)}));
        }
        Command::Detect(text) => {
            return Ok(json!({"language":isthmus_language::detect(&text).language}));
        }
        Command::Copy(text) => {
            if let Some(link) = &host().link {
                link.copy(&text)?
            } else {
                SystemPasteboard
                    .write(&text)
                    .map_err(|_| Failure::Clipboard)?;
            }
            return Ok(json!({"ok":true}));
        }
        Command::Wait(last) => {
            let _wait =
                CHANGES
                    .1
                    .wait_timeout_while(guard(&CHANGES.0), Duration::from_secs(3), |seq| {
                        *seq == last
                    });
        }
        Command::Status => {}
        Command::Preview { id, text } => {
            let item = host()
                .draft
                .iter()
                .find(|i| i.id == id)
                .cloned()
                .ok_or(Failure::Stale)?;
            return Ok(json!({"data":item.preview(text)?}));
        }
        Command::Save { path, text } => {
            use std::io::Write;
            let mut file = tempfile::NamedTempFile::new_in(path.parent().ok_or(Failure::Write)?)
                .map_err(|_| Failure::Write)?;
            file.write_all(text.as_bytes())
                .and_then(|()| file.as_file().sync_all())
                .map_err(|_| Failure::Write)?;
            file.persist_noclobber(path).map_err(|_| Failure::Write)?;
            return Ok(json!({"ok":true}));
        }
        Command::Add(paths) => {
            if paths.is_empty() || paths.len() > 256 {
                return Err(Failure::Size);
            }
            let items = paths
                .iter()
                .map(|p| Item::new(p))
                .collect::<Result<Vec<_>>>()?;
            let mut d = host();
            if d.closed {
                return Err(Failure::Closed);
            }
            failure = d.add(items).err();
            signal()
        }
        Command::Send { peer, revision } => {
            failure = send(peer, revision).err();
            signal()
        }
        other => {
            let dir = root()?;
            failure = host().change(other, &dir, false).err();
            signal()
        }
    }
    let mut state = host().state();
    if let Some(err) = failure {
        state["failure"] = json!(err)
    }
    Ok(state)
}
pub fn request(input: &[u8]) -> String {
    let result = serde_json::from_slice(input)
        .map_err(|_| Failure::Unsupported)
        .and_then(dispatch);
    result.unwrap_or_else(|f| json!({"failure":f})).to_string()
}
pub fn owns_desktop() -> bool {
    host().owner.is_some()
}

pub fn shutdown() {
    if HOST.get().is_some() {
        let _ = dispatch(Command::Quit);
    }
}
