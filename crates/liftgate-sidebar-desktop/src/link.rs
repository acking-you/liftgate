//! The local user chooses when device connections are enabled. The old
//! installation's lock is the only file shared with standalone Isthmus.
use super::{Failure, Result, legacy};
use isthmus_clipboard::{
    Access, Contents, Pasteboard, SystemPasteboard, Watcher,
    borrow::{Borrowed, COPY_PATIENCE},
};
use isthmus_core::instance::InstanceLock;
use isthmus_link::{DeviceId, LinkOptions, LinkService};
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

#[derive(Default)]
struct Clipboard {
    watcher: Option<Watcher<super::privacy::Filtered>>,
    problem: bool,
}
impl Clipboard {
    fn write(&mut self, text: &str) -> Result<()> {
        let result = match &self.watcher {
            Some(w) => w.put(text),
            None => SystemPasteboard.write(text),
        };
        self.problem = result.is_err();
        result.map_err(|_| Failure::Clipboard)
    }
}

pub struct Link {
    pub service: Arc<LinkService>,
    board: Arc<Mutex<Clipboard>>,
    _legacy: Option<InstanceLock>,
}
/// Only a fresh copy from the application checked by the shortcut may be
/// imported. The watcher must not publish the temporary copy or its restore.
pub(super) fn copy_selection(
    link: Option<&Link>,
    pid: u32,
    excluded: Vec<String>,
) -> Option<String> {
    use super::privacy::{Filtered, selection_source};
    use isthmus_keystroke::{Keystroke, press};

    let filter = Filtered(excluded);
    let same_app = || selection_source(&filter.0) == Some(pid);
    let copy = |lent: &Borrowed<'_, Filtered>| {
        lent.copy_selection(
            || same_app() && press(Keystroke::Copy).is_ok(),
            COPY_PATIENCE,
        )
    };
    let board = link.map(|l| super::guard(&l.board));
    let contents = match board.as_ref().and_then(|b| b.watcher.as_ref()) {
        Some(watcher) => watcher.quietly(copy),
        None => copy(&Borrowed::new(&filter)),
    };
    match contents {
        Ok(Some(Contents::Text(text))) if same_app() && text.chars().count() <= 8000 => Some(text),
        _ => None,
    }
}

impl Link {
    pub fn start(dir: &Path, loopback: bool) -> Result<Self> {
        let guard = if loopback {
            None
        } else {
            Some(legacy("link.lock")?)
        };
        let mut options = LinkOptions::new(dir.to_owned(), Some(Arc::new(super::signal)));
        if loopback {
            options.discovery = false;
            options.loopback = true;
            options.port = Some(0);
            let dest = dir.join("inbox");
            std::fs::create_dir_all(&dest).map_err(|_| Failure::Source)?;
            options.receive_dir = Some(dest);
        }
        let board = Arc::new(Mutex::new(Clipboard::default()));
        let sink = Arc::clone(&board);
        options.on_clipboard = Some(Arc::new(move |_, text, authorized| {
            let mut board = super::guard(&sink);
            authorized() && board.write(&text).is_ok()
        }));
        let service = Arc::new(LinkService::start(options).map_err(|_| Failure::Network)?);
        Ok(Self {
            service,
            board,
            _legacy: guard,
        })
    }
    pub fn copy(&self, text: &str) -> Result<()> {
        super::guard(&self.board).write(text)
    }
    pub fn policy(
        &self,
        peer: &DeviceId,
        send: bool,
        receive: bool,
        excluded: Vec<String>,
    ) -> Result<()> {
        self.service.grant(peer, false, false)?;
        let sending = send || self.service.sharing().iter().any(|(_, s, _)| *s);
        self.watch(sending, excluded)?;
        self.service.grant(peer, send, receive)?;
        Ok(())
    }

    fn watch(&self, sending: bool, excluded: Vec<String>) -> Result<()> {
        let mut board = super::guard(&self.board);
        // Restart the counter baseline so a newly authorized peer never gets
        // a copy that predates its grant.
        if let Some(old) = board.watcher.take() {
            old.stop()
        }
        if sending {
            let weak = Arc::downgrade(&self.service);
            let watcher =
                Watcher::start(Arc::new(super::privacy::Filtered(excluded)), move |text| {
                    if let Some(s) = weak.upgrade() {
                        s.share_clipboard(&text)
                    }
                })
                .map_err(|_| {
                    // An older sender must not remain enabled without a watcher.
                    self.service.pause_clipboard();
                    Failure::Clipboard
                })?;
            board.watcher = Some(watcher);
        }
        Ok(())
    }

    pub fn restore(&self, excluded: &[String], clipboard: bool) -> Result<()> {
        let saved = self.service.permissions();
        for (peer, grant) in &saved {
            if grant.inbox {
                self.service.set_inbox(peer, true)?;
            }
        }
        if clipboard {
            // A single fresh baseline for the whole device set. Do not read
            // or forward the clipboard that was present while locked.
            self.watch(saved.iter().any(|(_, grant)| grant.send), excluded.to_vec())?;
            for (peer, grant) in saved {
                if grant.send || grant.receive {
                    self.service.grant(&peer, grant.send, grant.receive)?;
                }
            }
        }
        Ok(())
    }

    pub fn request_access(&self) -> Result<()> {
        let board = super::guard(&self.board);
        board
            .watcher
            .as_ref()
            .ok_or(Failure::Clipboard)?
            .request_access();
        Ok(())
    }
    pub fn pause(&self) {
        self.service.pause_clipboard();
        if let Some(w) = super::guard(&self.board).watcher.take() {
            w.stop()
        }
    }
    pub fn snapshot(&self) -> Value {
        let mut state = self.service.status();
        // Never pass arbitrary saved paths or low level diagnostics to the UI.
        for t in &mut state.transfers {
            t.saved_to = None;
            if let Some(r) = &mut t.retry {
                r.detail = None
            }
        }
        let sharing = self.service.sharing();
        let mut board = super::guard(&self.board);
        if !sharing.iter().any(|(_, s, _)| *s)
            && let Some(w) = board.watcher.take()
        {
            w.stop()
        }
        let access = board.watcher.as_ref().map(|w| match w.access() {
            Access::Allowed => "allowed",
            Access::Denied => "denied",
            Access::Ask => "ask",
        });
        json!({"status":state,"inbox":self.service.inbox_peers(),"sharing":sharing,"access":access,"writeError":board.problem})
    }
}
impl Drop for Link {
    fn drop(&mut self) {
        self.pause();
        self.service.shutdown()
    }
}
