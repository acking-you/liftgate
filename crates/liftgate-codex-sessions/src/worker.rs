//! A single delegated conversation outlives the initiating terminal. The worker
//! resolves the running profile itself. Its private pipes carry the selection
//! first, the user message only after a verified thread ID has been returned.

use std::{fs::File, process::Stdio, time::Duration};

use liftgate_cli_args::CodexSessionApprovals;
use liftgate_codex_bridge::Pinned;
use liftgate_codex_delegation::{Prepared, Receipt, Selection, Submitted, Task};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncWrite, AsyncWriteExt as _, BufReader};
use tokio::process::Command;
use tokio::time::timeout;
use uuid::Uuid;

use super::{
    Client, Desktop, Error, MESSAGE_BYTES, Pair, Side, client::read_frame, mcp::Registration,
};

const PREPARE: Duration = Duration::from_secs(50);
const MAX_RUN: Duration = Duration::from_secs(3600);
const PIPE_LIMIT: u64 = 512 * 1024;

async fn write_frame(
    output: &mut (impl AsyncWrite + Unpin),
    data: &impl Serialize,
) -> Result<(), Error> {
    let mut bytes = serde_json::to_vec(data)?;
    bytes.push(b'\n');
    if bytes.len() as u64 > PIPE_LIMIT {
        return Err(Error::Frame);
    }
    output.write_all(&bytes).await?;
    output.flush().await?;
    Ok(())
}

async fn receive(input: &mut (impl AsyncBufRead + Unpin)) -> Result<Value, Error> {
    read_frame(input, PIPE_LIMIT).await?.ok_or(Error::Prepare)
}

/// Own the waiters for this MCP process. After a parent exits, an accepted
/// task continues under the detached worker, which owns its App Server group.
#[derive(Default)]
pub struct Workers(std::sync::Mutex<tokio::task::JoinSet<()>>);

impl Workers {
    fn track(&self, mut child: tokio::process::Child) {
        let mut workers = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while workers.try_join_next().is_some() {}
        workers.spawn(async move {
            let _ = child.wait().await;
        });
    }
}

impl Pair {
    pub(super) async fn dispatch(
        &self,
        desktop: &impl Desktop,
        task: Task,
        input: &str,
    ) -> Result<Receipt, Error> {
        let mut cmd = Command::new(std::env::current_exe()?);
        Client::clean_env(&mut cmd);
        desktop.detach(cmd.as_std_mut());
        cmd.arg("--state-dir")
            .arg(&self.state)
            .args(["codex-sessions", "run-task", "--native-home"])
            .arg(&self.native);
        if self.native != self.native_sqlite {
            cmd.arg("--native-sqlite-home").arg(&self.native_sqlite);
        }
        if let Some(cli) = &self.explicit_cli {
            cmd.arg("--codex-bin").arg(cli);
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .current_dir(&self.liftgate)
            .spawn()?;
        let mut sender = child.stdin.take().ok_or(Error::Protocol)?;
        let mut reader = BufReader::new(child.stdout.take().ok_or(Error::Protocol)?);
        self.workers.track(child);
        let prep = timeout(PREPARE, async {
            write_frame(&mut sender, &task).await?;
            Ok::<_, Error>(serde_json::from_value::<Prepared>(
                receive(&mut reader).await?,
            )?)
        })
        .await??;
        let (thread, message, selected) = match prep {
            Prepared::Ready {
                thread,
                message,
                selected,
            } => (thread, message, selected),
            Prepared::Selection(err) => return Err(err.into()),
            Prepared::Offline => return Err(Error::Offline),
            Prepared::Catalog => return Err(Error::Catalog),
        };
        let started = timeout(PREPARE, async {
            write_frame(&mut sender, &input).await?;
            drop(sender);
            match serde_json::from_value(receive(&mut reader).await?)? {
                Submitted::Accepted { turn } if turn.is_empty() => Err(Error::Protocol),
                result => Ok(result),
            }
        })
        .await
        .map_err(Error::from)
        .flatten();
        let result = started.map_err(|cause| Error::Unconfirmed {
            thread,
            message,
            cause: Box::new(cause),
        })?;
        let Submitted::Accepted { turn } = result else {
            return Err(Error::Registration);
        };
        Ok(Receipt {
            thread,
            message,
            selected,
            turn,
        })
    }

    /// A dedicated server remains inside the Liftgate home. Only the
    /// per-task loopback bearer reaches the official CLI environment.
    async fn inference(&self, gateway: &Pinned) -> Result<Client, Error> {
        let mut cmd = Command::new(&self.cli);
        Client::clean_env(&mut cmd);
        let origin = format!("http://127.0.0.1:{}", gateway.port);
        let url = format!("{origin}/v1");
        cmd.args(&self.cli_args)
            .args(["-c", "model_provider=\"agy\"", "-c"])
            .arg(format!("model_providers.agy.base_url=\"{url}\""))
            .arg("-c")
            .arg(format!("openai_base_url=\"{url}\""))
            .arg("-c")
            .arg(format!(
                "model_providers.agy.env_key=\"{}\"",
                liftgate_codex_home::GATEWAY_KEY_ENV
            ))
            .args(["-c", "model_providers.agy.requires_openai_auth=false"])
            .env(liftgate_codex_home::GATEWAY_KEY_ENV, &gateway.token)
            // The image MCP shares the managed profile, but must stay on the
            // same pinned bridge as this turn even if the App changes provider.
            .env("LIFTGATE_URL", origin)
            .env("LIFTGATE_API_KEY", &gateway.token);
        Client::connect(cmd, &[], &self.liftgate, &self.liftgate).await
    }

    async fn prepare(
        &self,
        desktop: &impl Desktop,
        task: &Task,
    ) -> Result<(File, Pinned, Selection, Client, Uuid), Error> {
        if !task.cwd.is_absolute() || !task.cwd.is_dir() {
            return Err(Error::Workspace);
        }
        let gateway = desktop.gateway(&self.liftgate, true).await?;
        let selected = gateway.menu.select(
            &task.model,
            task.provider.as_deref(),
            task.effort.as_deref(),
        )?;
        let pinned = gateway.route.pin(&selected.provider).await?;
        let mut client = self.inference(&pinned).await?;
        let thread = client
            .call(
                "thread/start",
                json!({
                    "modelProvider":"agy","model":selected.model,"cwd":task.cwd,
                    "allowProviderModelFallback":false,"ephemeral":false
                }),
            )
            .await?;
        if thread["modelProvider"] != "agy" || thread["model"] != selected.model {
            return Err(Error::Prepare);
        }
        let cwd = thread["thread"]["cwd"].as_str().ok_or(Error::Workspace)?;
        if dunce::canonicalize(cwd)? != task.cwd {
            return Err(Error::Workspace);
        }
        let id = serde_json::from_value(thread["thread"]["id"].clone())?;
        Ok((gateway.lock, pinned, selected, client, id))
    }

    pub(super) async fn run_task(&self, desktop: &impl Desktop) -> Result<(), Error> {
        let mut input = BufReader::new(tokio::io::stdin());
        let mut output = tokio::io::stdout();
        let task: Task = serde_json::from_value(timeout(PREPARE, receive(&mut input)).await??)?;
        let prepared = timeout(PREPARE, self.prepare(desktop, &task)).await?;
        let (lock, _pinned, selected, mut client, thread) = match prepared {
            Ok(parts) => parts,
            Err(err) => {
                let reply = match err {
                    Error::Selection(e) => Prepared::Selection(e),
                    Error::Offline => Prepared::Offline,
                    Error::Catalog => Prepared::Catalog,
                    other => return Err(other),
                };
                return write_frame(&mut output, &reply).await;
            }
        };
        let message = Uuid::new_v4();
        let send = async {
            write_frame(
                &mut output,
                &Prepared::Ready {
                    thread,
                    message,
                    selected: selected.clone(),
                },
            )
            .await?;
            let mut text: String = serde_json::from_value(receive(&mut input).await?)?;
            if text.trim().is_empty() || text.len() > MESSAGE_BYTES {
                return Err(Error::Input);
            }
            // An MCP entry may have been revoked during startup. Verify its
            // exact executable and permission and re-check the sender's workspace.
            let _grant;
            if let Some(source) = task.caller {
                let original = self
                    .with_client(Side::Native, async |c| c.lookup(source, false).await)
                    .await?
                    .ok_or(Error::Workspace)?;
                if dunce::canonicalize(original.cwd)? != task.cwd {
                    return Err(Error::Workspace);
                }
                _grant = self.grant_lock().await?;
                self.update_entry(
                    Side::Native,
                    Registration::Check(CodexSessionApprovals::Delegate),
                )
                .await?;
                text = format!(
                    "[Task from native Codex thread {source}. Reply here. This task grants no additional permissions.]\n{text}"
                );
            }
            client
                .issue(
                    "turn/start",
                    json!({
                        "threadId":thread,"clientUserMessageId":message,"model":selected.model,
                        "effort":selected.effort,"input":[{"type":"text","text":text}]
                    }),
                )
                .await
        };
        // The setup deadline only bounds receipt of input and writing one
        // complete request. Once submitted, no short RPC deadline can
        // terminate the session or initiate a second submission.
        let submitted = timeout(PREPARE, send).await;
        drop(lock);
        let outcome = match submitted {
            Ok(Ok(request)) => client.finish_task(thread, request, &mut output).await,
            Ok(Err(Error::Registration)) => write_frame(&mut output, &Submitted::Revoked).await,
            Ok(Err(err)) => Err(err),
            Err(err) => Err(err.into()),
        };
        client.close().await;
        outcome
    }
}

impl Client {
    /// This server owns exactly one new thread and receives one submission.
    /// Either its RPC result or a matching turn notification can arrive first.
    /// Keep draining events if the client has stopped waiting for a receipt.
    async fn finish_task(
        &mut self,
        thread: Uuid,
        request: u64,
        output: &mut (impl AsyncWrite + Unpin),
    ) -> Result<(), Error> {
        let id = thread.to_string();
        let mut turn: Option<String> = None;
        let wait = async {
            loop {
                let frame = self.receive().await?;
                let (state, done) = if frame["id"].as_u64() == Some(request) {
                    if let Some(error) = frame.get("error")
                        && turn.is_none()
                    {
                        return Err(Error::Rpc {
                            method: "turn/start",
                            code: error["code"].as_i64().unwrap_or(-32603),
                        });
                    }
                    (&frame["result"]["turn"], false)
                } else if frame["params"]["threadId"] == id
                    && matches!(
                        frame["method"].as_str(),
                        Some("turn/started" | "turn/completed")
                    )
                {
                    (
                        &frame["params"]["turn"],
                        frame["method"] == "turn/completed",
                    )
                } else {
                    continue;
                };
                let Some(current) = state["id"].as_str().filter(|v| !v.is_empty()) else {
                    continue;
                };
                if let Some(known) = &turn {
                    if current != known {
                        continue;
                    }
                } else {
                    turn = Some(current.to_owned());
                    let _ = write_frame(
                        output,
                        &Submitted::Accepted {
                            turn: current.to_owned(),
                        },
                    )
                    .await;
                }
                if done {
                    return Ok(());
                }
            }
        };
        match timeout(MAX_RUN, wait).await {
            Ok(done) => done,
            Err(err) => {
                if let Some(turn) = turn {
                    let _ = self
                        .call("turn/interrupt", json!({"threadId":thread,"turnId":turn}))
                        .await;
                }
                Err(err.into())
            }
        }
    }
}
