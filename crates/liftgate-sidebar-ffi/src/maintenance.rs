//! Only the installed CLI knows release selection and proxy policy.
//! Keep raw stdout, stderr and command arguments off the UI channel.
use liftgate_sidebar_core::{SidebarConfig, cli_executable};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::process::Command;

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Operation {
    About,
    Login(bool),
    Check,
}

async fn cli(path: &Path, dir: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let mut cmd = Command::new(path);
    cmd.arg("--state-dir")
        .arg(dir)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    let output = tokio::time::timeout(Duration::from_secs(30), cmd.output())
        .await
        .ok()?
        .ok()?;
    output.status.success().then_some(output.stdout)
}
pub(super) async fn run(config: &SidebarConfig, op: Operation) -> Option<Value> {
    let root = liftgate_sidebar_core::sidebar_directory(config).ok()?;
    let state = root.parent()?;
    let executable = cli_executable();
    match op {
        Operation::Login(on) => {
            if !liftgate_sidebar_desktop::owns_desktop() {
                return None;
            }
            if on {
                liftgate_sidebar_startup::enable(&root, &executable?).ok()?
            } else {
                liftgate_sidebar_startup::disable(&root).ok()?
            }
            Some(json!({"login":liftgate_sidebar_startup::enabled(&root).ok()?}))
        }
        Operation::About => {
            let version = if let Some(exe) = executable {
                let bytes = cli(&exe, state, &["--version"]).await.unwrap_or_default();
                std::str::from_utf8(&bytes)
                    .ok()?
                    .split_whitespace()
                    .find(|s| {
                        s.contains('.')
                            && s.len() <= 32
                            && s.chars()
                                .all(|c| c.is_ascii_alphanumeric() || ".-+".contains(c))
                    })
                    .map(str::to_owned)
            } else {
                None
            };
            Some(json!({"version":version,"login":liftgate_sidebar_startup::enabled(&root).ok()?}))
        }
        Operation::Check => {
            let bytes = cli(
                &executable?,
                state,
                &["sidebar", "update", "--check", "--json"],
            )
            .await?;
            let value: Value = serde_json::from_slice(&bytes).ok()?;
            Some(
                json!({"available":value.get("update_available")?.as_bool()?,
             "target":value.get("target_version")?.as_str()?}),
            )
        }
    }
}
