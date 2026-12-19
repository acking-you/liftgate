//! Opt-in local interop between two Codex App profiles. Every operation goes
//! through their official App Servers. Only a user-selected text conversation
//! crosses the boundary. Neither profile opens the other's SQLite database.
#![forbid(unsafe_code)]
mod client;
mod delegate;
mod worker;
pub use delegate::Gateway;
pub use worker::Workers;
mod history;
mod mcp;
mod transfer;

use std::path::{Path, PathBuf};
use std::time::Duration;

use client::Client;
use liftgate_cli_args::{CodexSessionAction as Action, CodexSide as Side};
use liftgate_home_links::is_redirected;
use serde_json::{Value, json};
use thiserror::Error;
use tokio::io::AsyncReadExt as _;
use tokio::time::Instant;
use uuid::Uuid;

const MESSAGE_BYTES: usize = 64 * 1024;

#[derive(Debug, Error)]
pub enum Error {
    #[error("Codex profile or App Server I/O failed")]
    Io(#[from] std::io::Error),
    #[error("could not check Codex storage configuration")]
    Profile(#[from] liftgate_codex_home::CodexHomeError),
    #[error("cannot isolate Codex App Server")]
    Process(#[from] liftgate_process_group::ProcessGroupError),
    #[error("invalid Codex session data")]
    Json(#[from] serde_json::Error),
    #[error("session state could not be saved")]
    State(#[from] liftgate_state_file::StateFileError),
    #[error("Codex App Server timed out. Check the recipient before retrying a send")]
    Timeout(#[from] tokio::time::error::Elapsed),
    #[error("Codex App Server rejected {method} (RPC {code})")]
    Rpc { method: &'static str, code: i64 },
    #[error("Codex returned an invalid response")]
    Protocol,
    #[error("frame too large or incomplete. Select fewer turns")]
    Frame,
    #[error("send could not be confirmed. Check lg cxs status {thread} {message} before retrying")]
    Unconfirmed {
        thread: Uuid,
        message: Uuid,
        #[source]
        cause: Box<Error>,
    },
    #[error("the selected session is unavailable for the current account")]
    NotFound,
    #[error(
        "the selected session is unavailable for the current account. For a subagent, list the parent's subagents again or specify its direct parent ID"
    )]
    HistoryUnavailable,
    #[error("the two profiles must have separate physical homes and session stores")]
    Overlap,
    #[error("the selected profile is unavailable. Start its desktop first")]
    Offline,
    #[error("the selected session is archived or cannot accept direct user messages")]
    ReadOnly,
    #[error("the message must be 1 to 65536 UTF-8 bytes")]
    Input,
    #[error("the session has no completed text turns to transfer")]
    Empty,
    #[error("history exceeded the local transfer bound. Use --last to select a smaller range")]
    Large,
    #[error("the source changed during transfer. Retry when it is idle")]
    Changed,
    #[error("a continuation for this source is already being prepared")]
    Busy,
    #[error("another session registration or submission is in progress. Retry when it finishes")]
    GrantBusy,
    #[error(
        "the session tool registration has changed, been revoked or belongs to another installation"
    )]
    Registration,
    #[error(
        "the active Liftgate catalog is unavailable. Check lg cxa and run lg cxs models --refresh"
    )]
    Catalog,
    #[error(transparent)]
    Selection(#[from] liftgate_codex_delegation::SelectionError),
    #[error("the delegate could not prepare the requested model in the running Liftgate App")]
    Prepare,
    #[error("the task workspace is not a local directory or cannot be verified")]
    Workspace,
    #[error("invalid session tool or arguments")]
    Arguments,
    #[error("could not open the selected desktop")]
    Open,
}

/// The launcher owns desktop selection. A service running over stdio cannot
/// accept a remote program name or a caller-supplied home from a tool request.
pub trait Desktop {
    /// Hold the launcher's profile lock against restart and cleanup during
    /// a configuration refresh. A closed or busy profile defers to launch.
    fn lock_running_profile(&self, home: &Path) -> Option<std::fs::File>;
    /// Isolate a background task from the lifetime of its initiating terminal.
    fn detach(&self, command: &mut std::process::Command);
    /// Only the locked running launch can supply a catalog and bridge capability.
    fn gateway(&self, home: &Path, refresh: bool) -> impl Future<Output = Result<Gateway, Error>>;

    fn open(&self, side: Side, thread: Option<Uuid>) -> impl Future<Output = Result<(), Error>>;
}

pub struct Pair {
    pub workers: Workers,
    pub cli: PathBuf,
    pub cli_args: Vec<PathBuf>,
    pub explicit_cli: Option<PathBuf>,
    pub native: PathBuf,
    pub native_sqlite: PathBuf,
    pub liftgate: PathBuf,
    pub state: PathBuf,
}

impl Pair {
    fn home(&self, side: Side) -> &Path {
        match side {
            Side::Native => &self.native,
            Side::Liftgate => &self.liftgate,
        }
    }

    async fn with_client<T>(
        &self,
        side: Side,
        operation: impl AsyncFnOnce(&mut Client) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let home = self.home(side);
        if !home.is_dir() {
            return Err(Error::Offline);
        }
        let sqlite = match side {
            Side::Native => &self.native_sqlite,
            Side::Liftgate => &self.liftgate,
        };
        let mut client = Client::start(&self.cli, &self.cli_args, home, sqlite).await?;
        let result = operation(&mut client).await;
        client.close().await;
        result
    }

    fn validate(&self) -> Result<(), Error> {
        if self.native == self.liftgate
            || self
                .liftgate
                .ancestors()
                .take_while(|p| *p != self.state)
                .any(|path| is_redirected(&[path]))
            || [&self.native, &self.liftgate].iter().any(|home| {
                is_redirected(&[
                    &home.join("sessions"),
                    &home.join("archived_sessions"),
                    &home.join("config.toml"),
                ])
            })
            || (self.liftgate.exists()
                && self.native.exists()
                && dunce::canonicalize(&self.native)? == dunce::canonicalize(&self.liftgate)?)
        {
            return Err(Error::Overlap);
        }
        // The config can change during a long-lived MCP session. Check again
        // before opening either account's database, even for UUID lookups.
        let native = liftgate_codex_home::profile_sqlite_home(&self.native, &self.native_sqlite)?;
        let managed = liftgate_codex_home::profile_sqlite_home(&self.liftgate, &self.liftgate)?;
        let overlaps = |path: &Path| {
            if cfg!(any(windows, target_os = "macos")) {
                let mut parts = path.components();
                self.liftgate.components().all(|base| {
                    parts
                        .next()
                        .is_some_and(|part| base.as_os_str().eq_ignore_ascii_case(part.as_os_str()))
                })
            } else {
                path.starts_with(&self.liftgate)
            }
        };
        if managed != self.liftgate
            || overlaps(&native)
            || overlaps(&self.native)
            || overlaps(&self.native_sqlite)
        {
            return Err(Error::Overlap);
        }
        Ok(())
    }

    async fn locate(&self, id: Uuid, archived: bool) -> Result<Side, Error> {
        for side in [Side::Liftgate, Side::Native] {
            if !self.home(side).is_dir() {
                continue;
            }
            let found = self
                .with_client(side, async |c| {
                    Ok(c.lookup(id, false).await?.is_some()
                        || (archived && c.lookup(id, true).await?.is_some()))
                })
                .await?;
            if found {
                return Ok(side);
            }
        }
        Err(Error::NotFound)
    }

    fn view(&self, side: Side) -> history::View<'_> {
        history::View { pair: self, side }
    }

    async fn list(
        &self,
        side: Side,
        parent: Option<Uuid>,
        search: Option<&str>,
        limit: u32,
        cursor: Option<&str>,
        archived: bool,
    ) -> Result<Value, Error> {
        if !self.home(side).is_dir() {
            return Ok(json!({"side":side.label(),"available":false,"sessions":[]}));
        }
        self.with_client(side, async |client| {
            client
                .list(self.view(side), parent, search, limit, cursor, archived)
                .await
        })
        .await
    }

    async fn read(
        &self,
        side: Option<Side>,
        id: Uuid,
        parent: Option<Uuid>,
        limit: u32,
        cursor: Option<&str>,
    ) -> Result<Value, Error> {
        let sides: &[Side] = match side.as_ref() {
            Some(s) => std::slice::from_ref(s),
            None => &[Side::Liftgate, Side::Native],
        };
        for &s in sides {
            if !self.home(s).is_dir() {
                continue;
            }
            let result = self
                .with_client(s, async |c| {
                    c.read(self.view(s), id, parent, limit, cursor).await
                })
                .await;
            if !matches!(result, Err(Error::NotFound)) {
                return result;
            }
        }
        if parent.is_none() {
            return Err(Error::HistoryUnavailable);
        }
        Err(Error::NotFound)
    }

    async fn status(&self, side: Side, id: Uuid, message_id: Uuid) -> Result<Value, Error> {
        self.with_client(side, async |c| {
            c.require_active(id).await?;
            c.status(side, id, message_id).await
        })
        .await
    }

    async fn send(
        &self,
        desktop: &impl Desktop,
        side: Side,
        id: Uuid,
        message: &str,
        wake: bool,
        wait: u64,
    ) -> Result<Value, Error> {
        if message.trim().is_empty() || message.len() > MESSAGE_BYTES {
            return Err(Error::Input);
        }
        let message_id = Uuid::new_v4();
        self.with_client(side, async |client| {
            client.require_active(id).await?;
            let unconfirmed = |cause| Error::Unconfirmed {
                thread: id,
                message: message_id,
                cause: Box::new(cause),
            };
            let res = client
                .call(
                    "thread/queue/add",
                    json!({
                        "threadId":id,"clientUserMessageId":message_id,
                        "input":[{"type":"text","text":message}]
                    }),
                )
                .await
                .map_err(unconfirmed)?;
            let submission = &res["queuedSubmission"];
            if submission["clientUserMessageId"] != message_id.to_string()
                || !submission["id"].is_string()
            {
                return Err(unconfirmed(Error::Protocol));
            }
            // Never retry or lose the receipt if bringing the window forward fails.
            let opened = if wake {
                Some(desktop.open(side, Some(id)).await.is_ok())
            } else {
                None
            };
            let mut receipt = json!({"side":side.label(),"threadId":id,"messageId":message_id,
                "queuedId":submission["id"],"status":"queued","opened":opened});
            let end = Instant::now() + Duration::from_secs(wait);
            while Instant::now() < end {
                let Ok(Ok(state)) =
                    tokio::time::timeout_at(end, client.status(side, id, message_id)).await
                else {
                    receipt["status"] = json!("unknown");
                    break;
                };
                receipt["status"] = state["status"].clone();
                if !state["turnId"].is_null() {
                    receipt["turnId"] = state["turnId"].clone();
                    if matches!(
                        state["status"].as_str(),
                        Some("completed" | "failed" | "interrupted")
                    ) {
                        break;
                    }
                }
                tokio::time::sleep_until(end.min(Instant::now() + Duration::from_secs(1))).await;
            }
            Ok(receipt)
        })
        .await
    }

    /// Run the CLI or serve one authenticated local desktop's stdio transport.
    pub async fn run(&self, desktop: &impl Desktop, action: Action) -> Result<(), Error> {
        self.validate()?;
        transfer::reap_snapshots(&self.state);
        let result = match action {
            Action::Models {
                provider,
                search,
                refresh,
            } => {
                self.models(
                    desktop,
                    provider.as_deref(),
                    search.as_deref(),
                    refresh,
                    None,
                )
                .await?
            }
            Action::Start {
                model,
                provider,
                effort,
                cwd,
                wait,
            } => {
                let task = liftgate_codex_delegation::Task::new(
                    model,
                    provider,
                    effort,
                    cwd.unwrap_or(std::env::current_dir()?),
                    None,
                );
                self.delegate(desktop, task, &message_input().await?, wait)
                    .await?
            }
            Action::Wait {
                id,
                message_id,
                timeout,
            } => self.wait_task(id, message_id, timeout, None).await?,
            Action::RunTask { .. } => return self.run_task(desktop).await,
            Action::List {
                side,
                parent,
                search,
                limit,
                cursor,
                archived,
            } => {
                let sides: &[Side] = match side.as_ref() {
                    Some(s) => std::slice::from_ref(s),
                    None => &[Side::Native, Side::Liftgate],
                };
                let mut pages = Vec::with_capacity(sides.len());
                for &s in sides {
                    pages.push(
                        self.list(
                            s,
                            parent,
                            search.as_deref(),
                            limit,
                            cursor.as_deref(),
                            archived,
                        )
                        .await?,
                    );
                }
                json!({"profiles":pages})
            }
            Action::Read {
                id,
                parent,
                limit,
                cursor,
            } => {
                self.read(None, id, parent, limit, cursor.as_deref())
                    .await?
            }
            Action::Open { id } => {
                let side = self.locate(id, false).await?;
                desktop.open(side, Some(id)).await?;
                json!({"side":side.label(),"threadId":id,"opened":true})
            }
            Action::Continue {
                id,
                fresh,
                no_open,
                last,
            } => {
                let side = self.locate(id, true).await?;
                self.handoff(desktop, side, id, fresh || last.is_some(), !no_open, last)
                    .await?
            }
            Action::Send {
                id,
                queue_only,
                wait,
            } => {
                let msg = message_input().await?;
                let side = self.locate(id, false).await?;
                self.send(desktop, side, id, &msg, !queue_only, wait)
                    .await?
            }
            Action::Status { id, message_id } => {
                let side = self.locate(id, false).await?;
                self.status(side, id, message_id).await?
            }
            Action::Link { approvals } => {
                self.registration(desktop, mcp::Registration::Link(approvals))
                    .await?
            }
            Action::Unlink => {
                self.registration(desktop, mcp::Registration::Unlink)
                    .await?
            }
            Action::Mcp {
                client,
                direct,
                delegate,
                ..
            } => return self.serve(desktop, client, direct, delegate).await,
        };
        use std::io::Write as _;
        writeln!(
            std::io::stdout().lock(),
            "{}",
            serde_json::to_string_pretty(&result)?
        )?;
        Ok(())
    }
}

async fn message_input() -> Result<String, Error> {
    let mut input = String::new();
    tokio::io::stdin()
        .take(MESSAGE_BYTES as u64 + 1)
        .read_to_string(&mut input)
        .await?;
    if input.trim().is_empty() || input.len() > MESSAGE_BYTES {
        return Err(Error::Input);
    }
    Ok(input)
}
