//! Only the signed-in gh client contacts GitHub. No model-supplied programs,
//! arguments, paths, URLs or repositories. POST bodies go over stdin.
use std::{process::Stdio, time::Duration};

use liftgate_process_group::{ProcessGroupGuard, configure_command_group};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    time::timeout,
};

const ISSUES: &str = "repos/acking-you/liftgate/issues";
const MAX_OUTPUT: u64 = 1024 * 1024;
const FILE: &str = "liftgate-diagnostics.md";

#[derive(Debug, thiserror::Error)]
pub(super) enum Failure {
    #[error("could not run GitHub CLI")]
    Io(#[from] std::io::Error),
    #[error("could not supervise GitHub CLI")]
    Group(#[from] liftgate_process_group::ProcessGroupError),
    #[error("unexpected GitHub response")]
    Json(#[from] serde_json::Error),
    #[error("GitHub CLI timed out")]
    Timeout(#[from] tokio::time::error::Elapsed),
    #[error("GitHub operation failed")]
    Failed,
}

async fn run<T: DeserializeOwned>(args: &[&str], input: Option<Value>) -> Result<T, Failure> {
    let mut command = Command::new("gh");
    command
        .args(args)
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_PAGER", "cat")
        .env("GH_PAGER", "cat")
        .env_remove("LIFTGATE_API_KEY")
        .env_remove("AGY_GATEWAY_API_KEY")
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    configure_command_group(&mut command);
    let mut child = command.spawn()?;
    let _group = ProcessGroupGuard::attach(&child)?;
    let stdin = child.stdin.take();
    let stdout = child.stdout.take().ok_or(Failure::Failed)?;
    let exchange = async move {
        let send = async move {
            if let (Some(mut stream), Some(body)) = (stdin, input) {
                stream.write_all(&serde_json::to_vec(&body)?).await?;
                stream.shutdown().await?;
            }
            Ok::<_, Failure>(())
        };
        let receive = async move {
            let mut bytes = Vec::new();
            stdout.take(MAX_OUTPUT + 1).read_to_end(&mut bytes).await?;
            if bytes.len() as u64 > MAX_OUTPUT || !child.wait().await?.success() {
                return Err(Failure::Failed);
            }
            Ok::<_, Failure>(bytes)
        };
        let ((), bytes) = tokio::try_join!(send, receive)?;
        Ok::<_, Failure>(bytes)
    };
    let bytes = timeout(Duration::from_secs(25), exchange).await??;
    Ok(serde_json::from_slice(&bytes)?)
}

async fn api<T: DeserializeOwned>(path: &str, body: Option<Value>) -> Result<T, Failure> {
    let mut args = vec![
        "api",
        "--hostname",
        "github.com",
        "-H",
        "X-GitHub-Api-Version: 2026-03-10",
        path,
    ];
    if body.is_some() {
        args.extend(["--method", "POST", "--input", "-"]);
    }
    run(&args, body).await
}

#[derive(Deserialize)]
struct Issue {
    number: u64,
    title: String,
    body: Option<String>,
}

#[derive(Deserialize)]
struct Artifact {
    number: u64,
    name: String,
    body: String,
    #[serde(rename = "type")]
    kind: String,
}

// GET returns a versioned envelope. POST returns the artifact itself.
#[derive(Deserialize)]
struct Detail {
    artifact: Artifact,
}

// The agent checks semantically similar issues. Also catch exact resubmissions,
// including an earlier POST which may have succeeded despite a lost response.
pub(super) async fn existing(title: &str) -> Result<Option<u64>, Failure> {
    let recent: Vec<Issue> = run(
        &[
            "issue",
            "list",
            "--repo",
            "github.com/acking-you/liftgate",
            "--state",
            "all",
            "--limit",
            "100",
            "--json",
            "number,title",
        ],
        None,
    )
    .await?;
    Ok(recent
        .into_iter()
        .find(|issue| issue.number != 0 && issue.title.trim().eq_ignore_ascii_case(title))
        .map(|issue| issue.number))
}

pub(super) async fn create(title: &str, body: &str) -> Result<u64, Failure> {
    let issue: Issue = api(ISSUES, Some(json!({"title":title,"body":body}))).await?;
    if issue.number == 0 || issue.title.trim() != title {
        return Err(Failure::Failed);
    }
    Ok(issue.number)
}

// A title match alone is never permission to attach a file to someone
// else's report. Recover only the issue containing this submission's nonce.
pub(super) async fn confirm(number: u64, title: &str, body: &str) -> Result<(), Failure> {
    let issue: Issue = api(&format!("{ISSUES}/{number}"), None).await?;
    if issue.number == number
        && issue.title.trim() == title
        && issue
            .body
            .is_some_and(|text| text.replace("\r\n", "\n").trim() == body)
    {
        Ok(())
    } else {
        Err(Failure::Failed)
    }
}

pub(super) async fn attach(number: u64, document: &str) -> Result<u64, Failure> {
    let path = format!("{ISSUES}/{number}/artifacts");
    let payload = json!({"name":FILE,"type":"generic","body":document});
    let artifact: Artifact = api(&path, Some(payload)).await?;
    Ok(artifact.number)
}

pub(super) async fn verify(
    number: u64,
    title: &str,
    artifact: Option<u64>,
    document: &str,
) -> Result<u64, Failure> {
    let path = format!("{ISSUES}/{number}");
    let issue: Issue = api(&path, None).await?;
    if issue.number != number || issue.title.trim() != title {
        return Err(Failure::Failed);
    }
    let matches = |file: &Artifact| {
        file.number > 0
            && file.name == FILE
            && file.kind == "generic"
            && file.body.replace("\r\n", "\n").trim() == document.trim()
    };
    if let Some(id) = artifact {
        let Detail { artifact: file } =
            api(&format!("{path}/artifacts/{id}?per_page=1"), None).await?;
        if file.number == id && matches(&file) {
            return Ok(id);
        }
    } else {
        // A lost response must never trigger a second POST.
        let files: Vec<Artifact> = api(&format!("{path}/artifacts?per_page=5"), None).await?;
        if let Some(file) = files.iter().find(|file| matches(file)) {
            return Ok(file.number);
        }
    }
    Err(Failure::Failed)
}
