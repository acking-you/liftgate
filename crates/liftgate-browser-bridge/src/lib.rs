//! Works with a web page in the browser a person already uses, through Liftgate's own extension.
//! For a service whose official client is its website: the site's own page makes every request, in
//! a browser that is signed in, and no credential leaves it.
//!
//! The gateway cannot call an extension, so the extension asks for [`Job`]s and reports on them,
//! with the key it was paired with. What a job does on a page is the business of a script of the
//! site in `extension/sites`. Nothing here knows a site.

#![forbid(unsafe_code)]

mod calls;
mod extension;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use liftgate_state_file::{
    StateFileError, read_json_lenient, remove_if_exists, write_json_private,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{Notify, mpsc};
use tokio::time::{Instant, timeout_at};
use uuid::Uuid;

pub use calls::{Answer, Call};
pub use extension::EXTENSION_ID;

/// How long a request for a job is held open. An extension's script ends after 30 idle seconds.
const HOLD: Duration = Duration::from_secs(20);
/// An extension that has not asked for this long is gone.
const GONE: Duration = Duration::from_secs(45);

/// What an extension says about itself with every request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Browser {
    /// Which files it runs, as [`BrowserBridge::install`] marked them.
    pub build: String,
    /// The browser's name.
    pub name: String,
    /// Names this run of the extension's script. Browsers end and start it as they see fit.
    #[serde(default)]
    pub run: String,
}

/// Something to do on a page of `site`.
#[derive(Clone, Debug, Serialize)]
pub struct Job {
    /// Unique to the gateway's run, so that a report of an earlier run completes nothing.
    pub id: String,
    pub site: &'static str,
    pub call: &'static str,
    pub args: Value,
}

/// What came of a job so far.
#[derive(Debug, Deserialize)]
pub struct Report {
    pub id: String,
    #[serde(flatten)]
    pub news: News,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum News {
    /// It goes on.
    Event(Value),
    /// It is done.
    Result(Value),
    Failure(Failure),
}

/// Why a script gave up.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, thiserror::Error)]
#[error("{message}")]
pub struct Failure {
    /// A word the script and its caller agree on, such as `signed_out`.
    #[serde(default)]
    pub kind: String,
    pub message: String,
}

#[derive(Debug, thiserror::Error)]
pub enum BridgeError {
    #[error("no browser with the Liftgate extension is connected; connect one in the dashboard")]
    NotConnected,
    #[error("the browser was closed or its Liftgate extension stopped")]
    Gone,
    #[error(transparent)]
    Failed(#[from] Failure),
}

/// The request of an extension that is not the one paired with this gateway, or not paired at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the browser is not paired with this gateway")]
pub struct Unauthorized;

/// The gateway's end. One extension at a time works for it.
pub struct BrowserBridge {
    /// Names this run of the gateway in the ids of its jobs.
    instance_id: String,
    /// Where the pairing is kept, if it is.
    state_file: Option<PathBuf>,
    /// Where the extension's files are kept for the browser to load, which updates it.
    extension: Option<PathBuf>,
    state: Mutex<State>,
    queued: Notify,
}

#[derive(Default)]
struct State {
    /// What the extension that works for the gateway proves itself with.
    active_key: Option<String>,
    /// Handed to the dashboard, and the extension that asks with it takes over from the active one.
    pending_key: Option<String>,
    seen: Option<(Instant, Browser)>,
    /// The build that was last told to load newer files.
    outdated: Option<String>,
    last_id: u64,
    queue: VecDeque<Job>,
    calls: HashMap<String, Pending>,
}

struct Pending {
    news: mpsc::UnboundedSender<News>,
    /// Whether the extension has the job.
    handed_over: bool,
}

impl State {
    fn is_active(&self, key: &str) -> bool {
        same(self.active_key.as_deref(), key)
    }

    /// The browser that works for the gateway now.
    fn browser(&self) -> Option<&Browser> {
        let (seen, browser) = self.seen.as_ref()?;
        (seen.elapsed() < GONE).then_some(browser)
    }

    /// Notes that `browser` asks. What another run of its script was doing is lost, and its callers
    /// hear of it.
    fn see(&mut self, browser: &Browser) {
        if let Some((_, before)) = &self.seen
            && before.run != browser.run
        {
            self.calls.retain(|_, call| !call.handed_over);
        }
        self.seen = Some((Instant::now(), browser.clone()));
    }

    /// What one extension was doing must not reach another one.
    fn drop_work(&mut self) {
        self.seen = None;
        self.outdated = None;
        self.queue.clear();
        self.calls.clear();
    }
}

/// Whether `key` is `stored`. The keys are random and as long as a hash, so digests give nothing away.
fn same(stored: Option<&str>, key: &str) -> bool {
    stored.is_some_and(|stored| extension::digest(stored) == extension::digest(key))
}

#[derive(Serialize, Deserialize)]
struct Pairing {
    key: String,
}

impl BrowserBridge {
    /// A bridge that browsers pair with anew after each start.
    #[must_use]
    pub fn unsaved() -> Self {
        Self {
            instance_id: Uuid::new_v4().simple().to_string(),
            state_file: None,
            extension: None,
            state: Mutex::default(),
            queued: Notify::new(),
        }
    }

    /// The bridge of the gateway whose state is in `root`, if it has a root. It keeps the key of
    /// the paired extension there, so that browser stays paired.
    pub fn open(root: Option<&Path>) -> Result<Self, StateFileError> {
        let mut bridge = Self::unsaved();
        if let Some(root) = root {
            let file = root.join("browser.json");
            if let Some(pairing) = read_json_lenient::<Pairing>(&file) {
                bridge.lock().active_key = Some(pairing.key);
            }
            bridge.state_file = Some(file);
            bridge.extension = Some(root.join("browser-extension"));
        }
        Ok(bridge)
    }

    /// Whether a browser is paired, connected or not.
    #[must_use]
    pub fn has_pairing(&self) -> bool {
        self.lock().active_key.is_some()
    }

    /// A key for a new extension, which the dashboard hands over. The extension that works now
    /// goes on until the new one asks for its first job with it, and then it is replaced.
    #[must_use]
    pub fn issue_pairing(&self) -> String {
        let key = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        self.lock().pending_key = Some(key.clone());
        key
    }

    /// Whether `key` is the key of the extension that works now, or of the one about to.
    #[must_use]
    pub fn is_paired(&self, key: &str) -> bool {
        let state = self.lock();
        state.is_active(key) || same(state.pending_key.as_deref(), key)
    }

    /// Ends the pairing: no extension works for this gateway until the dashboard pairs one.
    pub fn revoke(&self) -> Result<(), StateFileError> {
        {
            let mut state = self.lock();
            state.active_key = None;
            state.pending_key = None;
            state.drop_work();
        }
        // Those who wait for a job find out that they are no longer paired.
        self.queued.notify_waiters();
        match &self.state_file {
            Some(file) => remove_if_exists(file),
            None => Ok(()),
        }
    }

    /// Lets `browser` in if it works for the gateway, or if it is the one that was just paired:
    /// that one replaces the other, whose calls end. Whether it is new.
    fn admit(&self, key: &str, browser: &Browser) -> Result<bool, Unauthorized> {
        let mut state = self.lock();
        if state.is_active(key) {
            return Ok(false);
        }
        if !same(state.pending_key.as_deref(), key) {
            return Err(Unauthorized);
        }
        if let Some(file) = &self.state_file {
            // Not kept, the replaced extension would work again after a restart: it is not let in.
            write_json_private(
                file,
                &Pairing {
                    key: key.to_owned(),
                },
            )
            .map_err(|_| Unauthorized)?;
        }
        state.active_key = state.pending_key.take();
        state.drop_work();
        state.see(browser);
        drop(state);
        self.queued.notify_waiters();
        Ok(true)
    }

    /// The browser that works for this gateway now.
    #[must_use]
    pub fn connected(&self) -> Option<Browser> {
        self.lock().browser().cloned()
    }

    /// Writes the extension's files and says where. A browser that runs older ones loads these.
    pub fn install(&self) -> std::io::Result<Option<&Path>> {
        let Some(dir) = self.extension.as_deref() else {
            return Ok(None);
        };
        extension::write(dir)?;
        Ok(Some(dir))
    }

    /// Hands `browser`, the extension of `key`, the next job. `None` when there was none for a
    /// while, and at once when it is new and wants to know whether it is let in: it is to ask
    /// again. It is not to when it is not, or no longer, the one that works for the gateway.
    pub async fn next(&self, key: &str, browser: Browser) -> Result<Option<Job>, Unauthorized> {
        if self.admit(key, &browser)? {
            return Ok(None);
        }
        if let Some(reload) = self.update(&browser) {
            return Ok(Some(reload));
        }
        let until = Instant::now() + HOLD;
        loop {
            let queued = self.queued.notified();
            {
                let mut state = self.lock();
                // It may have been replaced or revoked while it waited.
                if !state.is_active(key) {
                    return Err(Unauthorized);
                }
                state.see(&browser);
                if let Some(job) = state.queue.pop_front() {
                    if let Some(call) = state.calls.get_mut(&job.id) {
                        call.handed_over = true;
                    }
                    return Ok(Some(job));
                }
            }
            if timeout_at(until, queued).await.is_err() {
                return Ok(None);
            }
        }
    }

    /// The job that makes an extension of another build load the files of this one.
    fn update(&self, browser: &Browser) -> Option<Job> {
        if browser.build == extension::build() {
            return None;
        }
        let mut state = self.lock();
        // It may have been loaded from elsewhere, and then stays as it is.
        if state.outdated.as_ref() == Some(&browser.build) {
            return None;
        }
        state.outdated = Some(browser.build.clone());
        drop(state);
        self.install().ok()??;
        Some(Job {
            id: String::new(),
            site: "",
            call: "reload",
            args: Value::Null,
        })
    }

    /// Takes what the extension of `key` reports. `false` when nobody waits for that job any more.
    pub fn report(&self, key: &str, report: Report) -> Result<bool, Unauthorized> {
        let mut state = self.lock();
        if !state.is_active(key) {
            return Err(Unauthorized);
        }
        if let Some((seen, _)) = state.seen.as_mut() {
            *seen = Instant::now();
        }
        let last = !matches!(report.news, News::Event(_));
        let heard = state
            .calls
            .get(&report.id)
            .is_some_and(|call| call.news.send(report.news).is_ok());
        if last || !heard {
            state.calls.remove(&report.id);
        }
        Ok(heard)
    }

    /// Starts `call` of the script for `site`. Dropping it stops the script.
    pub fn call(
        &self,
        site: &'static str,
        call: &'static str,
        args: Value,
    ) -> Result<Call<'_>, BridgeError> {
        let (news, heard) = mpsc::unbounded_channel();
        // One lock for all of it: the browser that is connected is the one that gets the job.
        let mut state = self.lock();
        if state.browser().is_none() {
            return Err(BridgeError::NotConnected);
        }
        state.last_id += 1;
        let id = format!("{}-{}", self.instance_id, state.last_id);
        state.calls.insert(
            id.clone(),
            Pending {
                news,
                handed_over: false,
            },
        );
        state.queue.push_back(Job {
            id: id.clone(),
            site,
            call,
            args,
        });
        drop(state);
        self.queued.notify_one();
        Ok(Call::new(self, id, heard))
    }

    fn forget(&self, id: &str) {
        let mut state = self.lock();
        state.calls.remove(id);
        state.queue.retain(|job| job.id != id);
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
