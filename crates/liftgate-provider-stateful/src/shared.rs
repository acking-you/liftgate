//! The CLI processes that conversations of one account share.
//!
//! A running CLI keeps the account it started with, whatever is signed in later. So a process
//! belongs to one sign-in of one provider instance, and its sessions keep the conversations apart.

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use serde_json::Value;

use crate::adapters::{SessionCredentials, StatefulDialect, initialize_process};
use crate::sessions::SessionKind;
use crate::stdio_rpc::{StatefulRpcError, StdioRpcPeer, StdioSpawnConfig};

/// How long a process takes new sessions. A sign-in or setting that changed outside Liftgate
/// reaches the conversations that start after that.
const TAKES_SESSIONS_FOR: Duration = Duration::from_secs(30 * 60);
/// How long a CLI may take to start.
const START_TIMEOUT: Duration = Duration::from_secs(60);

/// What a process runs, and for whom.
#[derive(Clone, PartialEq, Eq)]
pub struct ProcessKey {
    pub provider_id: String,
    pub account_generation: u64,
    pub launch: StdioSpawnConfig,
}

/// A peer for one more session in a shared process.
pub struct SharedPeer {
    pub peer: StdioRpcPeer,
    /// What the CLI answered when it started.
    pub init: Value,
    /// Another request started the process. It may be stale where a new one is not.
    pub was_running: bool,
}

pub(crate) struct Process {
    /// Keeps the process while no session runs in it.
    pub(crate) peer: StdioRpcPeer,
    started: Instant,
    /// The CLI's answer once it has started. Whoever holds the lock starts it.
    init: tokio::sync::Mutex<Option<Value>>,
}

impl Process {
    fn takes_sessions(&self) -> bool {
        self.peer.takes_sessions() && self.started.elapsed() < TAKES_SESSIONS_FOR
    }
}

/// Size and time of a program file: an updated CLI is another program.
type Program = Option<(u64, SystemTime)>;

fn program(launch: &StdioSpawnConfig) -> Program {
    let file = std::fs::metadata(&launch.program).ok()?;
    Some((file.len(), file.modified().ok()?))
}

struct Entry {
    key: ProcessKey,
    program: Program,
    /// `None` for a CLI that gives each session a process of its own.
    process: Option<Arc<Process>>,
}

/// The processes that take new sessions. One that is no longer listed ends with its last session.
#[derive(Default)]
pub(crate) struct Processes {
    entries: Vec<Entry>,
}

impl Processes {
    /// The process for `key`, started if there is none. `None` when this CLI does not share.
    fn get(
        &mut self,
        key: &ProcessKey,
        program: Program,
        kind: SessionKind,
    ) -> Result<Option<Arc<Process>>, StatefulRpcError> {
        self.drop_stale();
        self.entries
            .retain(|entry| entry.key != *key || entry.program == program);
        if let Some(entry) = self.entries.iter().find(|entry| entry.key == *key) {
            return Ok(entry.process.clone());
        }
        let process = Arc::new(Process {
            peer: StdioRpcPeer::spawn_shared(&key.launch, kind)?,
            started: Instant::now(),
            init: tokio::sync::Mutex::default(),
        });
        self.entries.push(Entry {
            key: key.clone(),
            program,
            process: Some(Arc::clone(&process)),
        });
        Ok(Some(process))
    }

    fn do_not_share(&mut self, process: &Arc<Process>) {
        for entry in &mut self.entries {
            if entry
                .process
                .as_ref()
                .is_some_and(|p| Arc::ptr_eq(p, process))
            {
                entry.process = None;
            }
        }
    }

    /// The process that the next session for `key` opens in.
    pub(crate) fn next(&self, key: &ProcessKey) -> Option<Arc<Process>> {
        let program = program(&key.launch);
        let mut entries = self.entries.iter();
        let entry = entries.find(|entry| entry.key == *key && entry.program == program)?;
        entry
            .process
            .clone()
            .filter(|process| process.takes_sessions())
    }

    pub(crate) fn drop_stale(&mut self) {
        self.entries.retain(|entry| {
            entry
                .process
                .as_ref()
                .is_none_or(|process| process.takes_sessions())
        });
    }

    pub(crate) fn runs(&self, provider_id: &str) -> bool {
        self.entries.iter().any(|entry| {
            entry.key.provider_id == provider_id
                && entry.process.as_ref().is_some_and(|p| !p.peer.is_closed())
        })
    }

    pub(crate) fn evict_provider(&mut self, provider_id: &str) {
        self.entries
            .retain(|entry| entry.key.provider_id != provider_id);
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }

    /// Ends the processes without a session, except `kept`, and returns how many.
    pub(crate) fn retire_unused(&mut self, kept: Option<&Arc<Process>>) -> usize {
        let before = self.entries.len();
        self.entries.retain(|entry| {
            entry.process.as_ref().is_none_or(|process| {
                !process.peer.is_alone() || kept.is_some_and(|kept| Arc::ptr_eq(kept, process))
            })
        });
        before - self.entries.len()
    }
}

/// Retires a process whose start did not finish, so that a request given up halfway leaves the
/// others a process that works.
struct Starting<'a>(Option<&'a StdioRpcPeer>);

impl Drop for Starting<'_> {
    fn drop(&mut self) {
        if let Some(peer) = self.0 {
            peer.retire();
        }
    }
}

impl crate::pool::StatefulSessionPool {
    /// Adds a session to the process for `key`, starting it when there is none. `None` when this
    /// CLI gives each session a process of its own.
    pub async fn share_process(
        &self,
        key: &ProcessKey,
        dialect: StatefulDialect,
        credentials: SessionCredentials<'_>,
    ) -> Result<Option<SharedPeer>, StatefulRpcError> {
        let Some(kind) = dialect.session_kind() else {
            return Ok(None);
        };
        // Those of a process that turned out to be broken would keep it.
        self.evict_expired();
        let program = program(&key.launch);
        loop {
            let Some(process) = self.with_processes(|all| all.get(key, program, kind))? else {
                return Ok(None);
            };
            let mut ready = process.init.lock().await;
            if let Some(init) = &*ready {
                return Ok(Some(SharedPeer {
                    peer: process.peer.share(),
                    init: init.clone(),
                    was_running: true,
                }));
            }
            if !process.takes_sessions() {
                // Whoever started it gave up.
                continue;
            }
            let mut starting = Starting(Some(&process.peer));
            let start = initialize_process(&process.peer, dialect, true, None, credentials);
            let init = tokio::time::timeout(START_TIMEOUT, start)
                .await
                .map_err(|_| StatefulRpcError::timeout(START_TIMEOUT))??;
            if !kind.can_share(&init) {
                self.with_processes(|all| all.do_not_share(&process));
                return Ok(None);
            }
            starting.0 = None;
            *ready = Some(init.clone());
            return Ok(Some(SharedPeer {
                peer: process.peer.share(),
                init,
                was_running: false,
            }));
        }
    }
}
