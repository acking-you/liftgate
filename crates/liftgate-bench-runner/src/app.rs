//! The desktop CLI is launched by lg cxa. Its App Server receives one ephemeral turn.
use super::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json, value::RawValue};
use std::{
    env,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    fs,
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{ChildStdin, Command},
};

const BRIDGE: &str = "lg-bench-cxa";
const LINE_LIMIT: u64 = 4 * 1024 * 1024;

pub(super) fn binary() -> Result<PathBuf> {
    let path = env::var_os("BENCH_APP_CLI")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            "/Applications/ChatGPT.app/Contents/Resources/codex-cli/bin/codex".into()
        });
    if !path.is_absolute() || !path.is_file() {
        return Err(Error::App);
    }
    Ok(path)
}
#[derive(Serialize, Deserialize)]
struct Job {
    cwd: PathBuf,
    cli: PathBuf,
    instruction: String,
    effort: String,
}
pub(super) async fn configure(
    cmd: &mut Command,
    home: &Path,
    cwd: &Path,
    prompt: &str,
    effort: &str,
) -> Result<()> {
    let bridge = home.join(format!("{BRIDGE}{}", env::consts::EXE_SUFFIX));
    fs::copy(env::current_exe()?, &bridge).await?;
    let job = Job {
        cwd: cwd.to_owned(),
        cli: binary()?,
        instruction: prompt.into(),
        effort: effort.into(),
    };
    liftgate_state_file::write_json_private(&home.join("job.json"), &job)?;
    cmd.arg("--codex-app-bin")
        .arg(bridge)
        .arg("--codex-bin")
        .arg(job.cli)
        .args(["--wait", "--ephemeral"]);
    Ok(())
}
// Notifications can include megabytes of tool output. Only decode the two control payloads.
#[derive(Deserialize)]
struct Message<'a> {
    #[serde(borrow)]
    id: Option<&'a RawValue>,
    method: Option<String>,
    error: Option<serde::de::IgnoredAny>,
    #[serde(borrow)]
    result: Option<&'a RawValue>,
    #[serde(borrow)]
    params: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct Started {
    thread: Thread,
}
#[derive(Deserialize)]
struct Thread {
    id: String,
}
#[derive(Deserialize)]
struct Completed {
    turn: Turn,
}
#[derive(Deserialize)]
struct Turn {
    status: String,
}

async fn send(pipe: &mut ChildStdin, v: Value) -> Result<()> {
    let mut line = serde_json::to_vec(&v)?;
    line.push(b'\n');
    pipe.write_all(&line).await?;
    Ok(())
}

/// This path is only selected by the isolated copy configured above.
pub async fn bridge() -> Result<bool> {
    let exe = env::current_exe()?;
    if exe.file_stem().is_none_or(|s| s != BRIDGE) {
        return Ok(false);
    }
    let root = exe.parent().ok_or(Error::App)?;
    let j: Job = liftgate_state_file::read_json_bounded(&root.join("job.json"), 64 * 1024)?
        .ok_or(Error::App)?;
    let cli = env::var_os("CODEX_CLI_PATH")
        .map(PathBuf::from)
        .unwrap_or(j.cli);
    // Remain in the supervised parent process group, including if the outer deadline expires.
    let mut child = Command::new(cli)
        .args(["app-server", "--listen", "stdio://"])
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut input = child.stdin.take().ok_or(Error::App)?;
    let mut output = BufReader::new(child.stdout.take().ok_or(Error::App)?);
    send(&mut input,json!({"id":1,"method":"initialize","params":{
        "clientInfo":{"name":"liftgate-bench","version":"1"},"capabilities":{"experimentalApi":true}
    }})).await?;
    let mut line = Vec::new();
    loop {
        line.clear();
        let count = (&mut output)
            .take(LINE_LIMIT)
            .read_until(b'\n', &mut line)
            .await?;
        if count == 0 || count as u64 == LINE_LIMIT {
            return Err(Error::App);
        }
        let msg: Message<'_> = serde_json::from_slice(&line)?;
        if msg.error.is_some() {
            return Err(Error::App);
        }
        let id = msg.id.map(RawValue::get);
        if msg.id.is_some() && msg.method.is_some() {
            send(
                &mut input,
                json!({"id":msg.id,"error":{"code":-32601,"message":"Non-interactive run"}}),
            )
            .await?;
        } else if id == Some("1") {
            send(&mut input, json!({"method":"initialized","params":{}})).await?;
            send(&mut input,json!({"id":2,"method":"thread/start","params":{
                "cwd":j.cwd,"approvalPolicy":"never","sandbox":"workspace-write","ephemeral":true,
                "config":{"web_search":"disabled","model_reasoning_effort":j.effort}
            }})).await?;
        } else if id == Some("2") {
            let started: Started = serde_json::from_str(msg.result.ok_or(Error::App)?.get())?;
            send(&mut input,json!({"id":3,"method":"turn/start","params":{
                "threadId":started.thread.id,"effort":j.effort,"input":[{"type":"text","text":j.instruction}]
            }})).await?;
        } else if msg.method.as_deref() == Some("turn/completed") {
            let done: Completed = serde_json::from_str(msg.params.ok_or(Error::App)?.get())?;
            if done.turn.status != "completed" {
                return Err(Error::App);
            }
            fs::write(root.join("completed"), []).await?;
            break;
        }
    }
    drop(input);
    if tokio::time::timeout(Duration::from_secs(4), child.wait())
        .await
        .is_err()
    {
        child.kill().await?;
    }
    Ok(true)
}
