use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
    time::{SystemTime, UNIX_EPOCH},
};

use constant_time_eq::constant_time_eq_32;
use liftgate_state_file::{read_json_bounded, write_json_private};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use super::{AccessError, DEVICES, key};

type Digest = [u8; 32];

pub(crate) const TRUST_SECONDS: u64 = 30 * 24 * 3600;
const SESSION_SECONDS: u64 = 12 * 3600;
const LIMIT: usize = 32;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Browser {
    #[serde(default)]
    cli: bool,
    id: Uuid,
    name: String,
    pub trusted: bool,
    signed_in: u64,
    expires: u64,
}

#[derive(Clone, Serialize, Deserialize)]
struct Session {
    browser: Browser,
    digest: Digest,
}

#[derive(Serialize)]
pub(crate) struct Status {
    mode: &'static str,
    cli_pairing: bool,
    pub current: Option<Browser>,
    devices: Vec<Browser>,
}

pub(crate) struct Devices {
    path: PathBuf,
    binding: Digest,
    sessions: RwLock<Vec<Session>>,
    writer: Mutex<()>,
}

pub(crate) enum Change {
    Login { name: String, trust: bool },
    Pair { name: String, fingerprint: Digest },
    Trust,
    Logout,
    Revoke(Uuid),
}

pub(crate) struct Updated {
    pub status: Status,
    pub token: Option<String>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn find(sessions: &[Session], digest: Option<&Digest>, at: u64) -> Option<usize> {
    digest.and_then(|digest| {
        sessions
            .iter()
            .position(|s| s.browser.expires > at && constant_time_eq_32(&s.digest, digest))
    })
}

impl Devices {
    pub fn load(dir: &Path, key: &Digest, origin: &str) -> Result<Self, AccessError> {
        let path = dir.join(DEVICES);
        let mut sessions: Vec<Session> = read_json_bounded(&path, 64 * 1024)?.unwrap_or_default();
        let at = now();
        sessions.retain(|session| session.browser.trusted && session.browser.expires > at);
        sessions.truncate(LIMIT);
        let binding = Sha256::new()
            .chain_update(key)
            .chain_update(origin)
            .finalize()
            .into();
        Ok(Self {
            path,
            binding,
            sessions: RwLock::new(sessions),
            writer: Mutex::new(()),
        })
    }

    /// Bind the cookie to both this installation and its exact HTTPS origin.
    pub fn digest(&self, token: &str) -> Digest {
        Sha256::new()
            .chain_update(self.binding)
            .chain_update(token)
            .finalize()
            .into()
    }

    // CLI tokens and Web cookies have disjoint domains. The client generates
    // the token and sends only its fingerprint in the HTTPS pairing request.
    pub fn cli_digest(&self, fingerprint: &Digest) -> Digest {
        Sha256::new()
            .chain_update(self.binding)
            .chain_update(b"lg-remote-v1")
            .chain_update(fingerprint)
            .finalize()
            .into()
    }

    pub fn active(&self, digest: &Digest) -> bool {
        self.sessions
            .read()
            .is_ok_and(|list| find(&list, Some(digest), now()).is_some())
    }

    pub fn status(&self, digest: Option<&Digest>) -> Status {
        let mut status = Status {
            mode: "remote",
            cli_pairing: true,
            current: None,
            devices: Vec::new(),
        };
        let at = now();
        if let Ok(list) = self.sessions.read()
            && let Some(index) = find(&list, digest, at)
            && let Some(session) = list.get(index)
        {
            status.current = Some(session.browser.clone());
            status.devices = list
                .iter()
                .filter(|s| s.browser.expires > at)
                .map(|s| s.browser.clone())
                .collect();
        }
        status
    }

    /// Serialize edits off the runtime workers. A disconnected request cannot
    /// leave the file committed while the gateway still accepts a revoked cookie.
    pub async fn change(
        self: &Arc<Self>,
        digest: Option<Digest>,
        change: Change,
    ) -> Result<Updated, AccessError> {
        let devices = Arc::clone(self);
        tokio::task::spawn_blocking(move || devices.commit(digest, change))
            .await
            .map_err(|_| AccessError::Store)?
    }

    fn commit(&self, mut digest: Option<Digest>, change: Change) -> Result<Updated, AccessError> {
        let _writer = self.writer.lock().map_err(|_| AccessError::Store)?;
        let mut list = self
            .sessions
            .read()
            .map_err(|_| AccessError::Store)?
            .clone();
        let at = now();
        list.retain(|s| s.browser.expires > at);
        let current = find(&list, digest.as_ref(), at);
        let mut token = None;
        let mut persist = false;
        match change {
            Change::Login { name, trust } => {
                if let Some(i) = current {
                    persist = list.remove(i).browser.trusted;
                }
                let fresh = key::random_secret()?;
                let hash = self.digest(&fresh);
                let browser = Browser {
                    cli: false,
                    id: Uuid::new_v4(),
                    name,
                    trusted: trust,
                    signed_in: at,
                    expires: at
                        + if trust {
                            TRUST_SECONDS
                        } else {
                            SESSION_SECONDS
                        },
                };
                list.push(Session {
                    browser,
                    digest: hash,
                });
                persist |= trust;
                digest = Some(hash);
                token = Some(fresh);
            }
            Change::Pair { name, fingerprint } => {
                let hash = self.cli_digest(&fingerprint);
                if find(&list, Some(&hash), at).is_none() {
                    list.push(Session {
                        browser: Browser {
                            cli: true,
                            id: Uuid::new_v4(),
                            name,
                            trusted: true,
                            signed_in: at,
                            // CLI devices last until revoked or the machine key rotates.
                            expires: u64::MAX,
                        },
                        digest: hash,
                    });
                    persist = true;
                }
            }
            Change::Trust => {
                let session = current
                    .and_then(|i| list.get_mut(i))
                    .ok_or(AccessError::Unauthorized)?;
                let fresh = key::random_secret()?;
                session.digest = self.digest(&fresh);
                session.browser.trusted = true;
                session.browser.expires = at + TRUST_SECONDS;
                persist = true;
                digest = Some(session.digest);
                token = Some(fresh);
            }
            Change::Logout => {
                if let Some(i) = current {
                    persist = list.remove(i).browser.trusted;
                }
            }
            Change::Revoke(id) => {
                current.ok_or(AccessError::Unauthorized)?;
                if let Some(i) = list.iter().position(|s| s.browser.id == id) {
                    persist = list.remove(i).browser.trusted;
                }
            }
        }
        if list.len() > LIMIT {
            let evict = list
                .iter()
                .take(LIMIT)
                .position(|s| !s.browser.trusted)
                .unwrap_or(0);
            persist |= list.remove(evict).browser.trusted;
        }
        if persist {
            let trusted: Vec<_> = list.iter().filter(|s| s.browser.trusted).collect();
            write_json_private(&self.path, &trusted)?;
        }
        *self.sessions.write().map_err(|_| AccessError::Store)? = list;
        Ok(Updated {
            status: self.status(digest.as_ref()),
            token,
        })
    }
}
