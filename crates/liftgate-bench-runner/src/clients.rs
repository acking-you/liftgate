use super::{Error, Result, app};
use liftgate_bench_core::{Entry, Side, Status, harness, task};
use liftgate_bench_tasks::process::{isolate, spawn};
use std::{
    num::NonZeroU16,
    path::Path,
    process::Stdio,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    process::{ChildStdout, Command},
    time::timeout,
};

// Only the small completion event matters. Drain arbitrary tool output without
// buffering an entire transcript or treating the tail of a long line as an event.
async fn completed(stdout: Option<ChildStdout>) -> std::io::Result<bool> {
    #[derive(serde::Deserialize)]
    struct Event {
        r#type: String,
    }
    let Some(pipe) = stdout else { return Ok(true) };
    let mut pipe = BufReader::new(pipe);
    let mut line = Vec::new();
    let mut continued = false;
    let mut done = false;
    loop {
        line.clear();
        let n = (&mut pipe).take(65536).read_until(b'\n', &mut line).await?;
        if n == 0 {
            return Ok(done);
        }
        if !done
            && !continued
            && serde_json::from_slice::<Event>(&line).is_ok_and(|e| e.r#type == "turn.completed")
        {
            done = true;
        }
        continued = !line.ends_with(b"\n");
    }
}

pub(crate) struct Client<'a> {
    pub lg: &'a Path,
    pub port: NonZeroU16,
    pub vendor: &'a Path,
    pub strict: bool,
    pub limit: Duration,
}

impl Client<'_> {
    pub async fn run(
        &self,
        entry: &Entry,
        side: Side,
        home: &Path,
        cwd: &Path,
    ) -> Result<(Status, f64)> {
        let client = harness(&entry.harness)?;
        let app = entry.client == "app";
        let prompt = &task(&entry.task)?.instruction;
        let mut cmd = Command::new(self.lg);
        isolate(&mut cmd, home, self.vendor)?;
        cmd.current_dir(cwd)
            .env("LIFTGATE_HOME", home.join("liftgate"))
            .env("NO_PROXY", "127.0.0.1,localhost")
            .env("TERM", "dumb")
            .env("PI_OFFLINE", "1")
            .env("PI_SKIP_VERSION_CHECK", "1")
            .env("NPM_CONFIG_OFFLINE", "true")
            .env("DISABLE_TELEMETRY", "1")
            .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
            .env("DISABLE_AUTOUPDATER", "1")
            .env("OPENCODE_DISABLE_AUTOUPDATE", "1")
            .env("OPENCODE_DISABLE_MODELS_FETCH", "1")
            .env("OPENCODE_DISABLE_LSP_DOWNLOAD", "1")
            .env("LG_AUTO_UPDATE", "false")
            .env("LIFTGATE_IMAGES", "off");
        cmd.arg(if app { "cxa" } else { &client.command })
            .arg("--state-dir")
            .arg(home.join("liftgate"))
            .arg("--remote")
            .arg(format!("http://127.0.0.1:{}", self.port))
            .args(["--no-bypass", "-m", &entry.model]);
        if side == Side::Off {
            cmd.arg("--no-code-mode");
        } else if client.id == "codex" {
            cmd.arg(if self.strict {
                "--code-mode-only"
            } else {
                "--code-mode"
            });
        }
        if app {
            app::configure(&mut cmd, home, cwd, prompt, &entry.effort).await?;
        } else {
            cmd.arg("--");
            match client.id.as_str() {
                "codex" => {
                    cmd.args([
                        "exec",
                        "--ephemeral",
                        "--json",
                        "-s",
                        "workspace-write",
                        "-c",
                    ])
                    .arg(format!("model_reasoning_effort=\"{}\"", entry.effort))
                    .args(["-c", "web_search=\"disabled\""]);
                }
                "claude" => {
                    cmd.args([
                        "-p",
                        "--no-session-persistence",
                        "--permission-mode",
                        "acceptEdits",
                    ]);
                }
                "opencode" => {
                    cmd.args(["run", "--format", "json"]);
                }
                "pi" | "omp" => {
                    cmd.args(["-p", "--no-session"]);
                }
                "dsh" => {
                    cmd.args(["headless", "-p"]);
                }
                _ => return Err(Error::Client),
            };
            cmd.arg(prompt);
        }
        let events = client.id == "codex" && !app;
        cmd.stderr(Stdio::null()).stdout(if events {
            Stdio::piped()
        } else {
            Stdio::null()
        });
        let start = Instant::now();
        let (mut child, _guard) = spawn(&mut cmd)?;
        let stdout = child.stdout.take();
        let output = timeout(self.limit, async {
            tokio::try_join!(child.wait(), completed(stdout))
        })
        .await;
        let seconds = start.elapsed().as_secs_f64().max(0.001);
        let Ok(output) = output else {
            return Ok((Status::Timeout, seconds));
        };
        let (status, completed) = output?;
        let done = status.success() && completed && (!app || home.join("completed").is_file());
        Ok((if done { Status::Valid } else { Status::Failed }, seconds))
    }
}
