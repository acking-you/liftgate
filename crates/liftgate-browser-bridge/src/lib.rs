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

use liftgate_state_file::{StateFileError, read_json_lenient, write_json_private};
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
}

/// Something to do on a page of `site`.
#[derive(Clone, Debug, Serialize)]
pub struct Job {
    pub id: u64,
    pub site: &'static str,
    pub call: &'static str,
    pub args: Value,
}

/// What came of a job so far.
#[derive(Debug, Deserialize)]
pub struct Report {
    pub id: u64,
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

/// The gateway's end. One extension at a time works for it.
pub struct BrowserBridge {
    key: String,
    /// Where the extension's files are kept for the browser to load, which updates it.
    extension: Option<PathBuf>,
    state: Mutex<State>,
    queued: Notify,
}

#[derive(Default)]
struct State {
    seen: Option<(Instant, Browser)>,
    /// The build that was last told to load newer files.
    outdated: Option<String>,
    last_id: u64,
    queue: VecDeque<Job>,
    calls: HashMap<u64, mpsc::UnboundedSender<News>>,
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
            key: format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple()),
            extension: None,
            state: Mutex::default(),
            queued: Notify::new(),
        }
    }

    /// The bridge of the gateway whose state is in `root`, if it has a root. It keeps its key
    /// there, so a browser stays paired.
    pub fn open(root: Option<&Path>) -> Result<Self, StateFileError> {
        let mut bridge = Self::unsaved();
        if let Some(root) = root {
            let file = root.join("browser.json");
            if let Some(pairing) = read_json_lenient::<Pairing>(&file) {
                bridge.key = pairing.key;
            } else {
                let key = bridge.key.clone();
                write_json_private(&file, &Pairing { key })?;
            }
            bridge.extension = Some(root.join("browser-extension"));
        }
        Ok(bridge)
    }

    /// What the extension proves itself with. The dashboard hands it over.
    #[must_use]
    pub fn key(&self) -> &str {
        &self.key
    }

    #[must_use]
    pub fn is_paired(&self, key: &str) -> bool {
        // The key is random and as long as a hash, so its digest gives nothing away.
        extension::digest(key) == extension::digest(&self.key)
    }

    /// The browser that works for this gateway now.
    #[must_use]
    pub fn connected(&self) -> Option<Browser> {
        let state = self.lock();
        let (seen, browser) = state.seen.as_ref()?;
        (seen.elapsed() < GONE).then(|| browser.clone())
    }

    /// Writes the extension's files and says where. A browser that runs older ones loads these.
    pub fn install(&self) -> std::io::Result<Option<&Path>> {
        let Some(dir) = self.extension.as_deref() else {
            return Ok(None);
        };
        extension::write(dir)?;
        Ok(Some(dir))
    }

    /// Hands `browser` the next job. `None` when there was none for a while: it is to ask again.
    pub async fn next(&self, browser: Browser) -> Option<Job> {
        if let Some(reload) = self.update(&browser) {
            return Some(reload);
        }
        let until = Instant::now() + HOLD;
        loop {
            let queued = self.queued.notified();
            {
                let mut state = self.lock();
                state.seen = Some((Instant::now(), browser.clone()));
                if let Some(job) = state.queue.pop_front() {
                    return Some(job);
                }
            }
            timeout_at(until, queued).await.ok()?;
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
            id: 0,
            site: "",
            call: "reload",
            args: Value::Null,
        })
    }

    /// Takes what the extension reports. `false` when nobody waits for that job any more.
    pub fn report(&self, report: Report) -> bool {
        let mut state = self.lock();
        if let Some((seen, _)) = state.seen.as_mut() {
            *seen = Instant::now();
        }
        let last = !matches!(report.news, News::Event(_));
        let heard = state
            .calls
            .get(&report.id)
            .is_some_and(|call| call.send(report.news).is_ok());
        if last || !heard {
            state.calls.remove(&report.id);
        }
        heard
    }

    /// Starts `call` of the script for `site`. Dropping it stops the script.
    pub fn call(
        &self,
        site: &'static str,
        call: &'static str,
        args: Value,
    ) -> Result<Call<'_>, BridgeError> {
        if self.connected().is_none() {
            return Err(BridgeError::NotConnected);
        }
        let (news, heard) = mpsc::unbounded_channel();
        let mut state = self.lock();
        state.last_id += 1;
        let id = state.last_id;
        state.calls.insert(id, news);
        state.queue.push_back(Job {
            id,
            site,
            call,
            args,
        });
        drop(state);
        self.queued.notify_one();
        Ok(Call::new(self, id, heard))
    }

    fn forget(&self, id: u64) {
        let mut state = self.lock();
        state.calls.remove(&id);
        state.queue.retain(|job| job.id != id);
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
