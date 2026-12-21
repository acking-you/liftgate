//! Process groups are scoped to a single action. An aborted future also kills descendants.
use crate::{Error, Result};
use liftgate_process_group::{ProcessGroupGuard, configure_command_group};
use std::{
    path::Path,
    process::{Output, Stdio},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::{Child, Command},
    time::timeout,
};

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(180);
const LIMIT: usize = 4 * 1024 * 1024;

async fn read_bounded(pipe: impl AsyncRead + Unpin) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    pipe.take((LIMIT + 1) as u64).read_to_end(&mut data).await?;
    if data.len() > LIMIT {
        return Err(Error::OutputLimit);
    }
    Ok(data)
}
/// Keep the returned guard alive for the entire child lifetime.
pub fn spawn(cmd: &mut Command) -> Result<(Child, ProcessGroupGuard)> {
    configure_command_group(cmd);
    let child = cmd.stdin(Stdio::null()).spawn()?;
    let guard = ProcessGroupGuard::attach(&child)?;
    Ok((child, guard))
}
pub(crate) async fn execute(cmd: &mut Command, limit: Duration) -> Result<Output> {
    let (mut child, _guard) = spawn(cmd.stdout(Stdio::piped()).stderr(Stdio::piped()))?;
    let stdout = child.stdout.take().ok_or(Error::Pipe)?;
    let stderr = child.stderr.take().ok_or(Error::Pipe)?;
    timeout(limit, async {
        let (status, stdout, stderr) = tokio::try_join!(
            async { Ok::<_, Error>(child.wait().await?) },
            read_bounded(stdout),
            read_bounded(stderr)
        )?;
        Ok(Output {
            status,
            stdout,
            stderr,
        })
    })
    .await
    .map_err(|_| Error::Timeout)?
}

pub(crate) async fn checked(cmd: &mut Command, deadline: Duration) -> Result<Vec<u8>> {
    let output = execute(cmd, deadline).await?;
    if !output.status.success() {
        return Err(Error::Process {
            name: Path::new(cmd.as_std().get_program())
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            code: output.status.code(),
        });
    }
    Ok(output.stdout)
}
pub(crate) fn git(root: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_PAGER", "cat")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-C",
        ])
        .arg(root);
    for key in [
        "GIT_DIR",
        "GIT_INDEX_FILE",
        "GIT_WORK_TREE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        cmd.env_remove(key);
    }
    cmd
}
/// Keep provider credentials and user shell configuration out of both clients and verifiers.
pub fn isolate(cmd: &mut Command, home: &Path, vendor: &Path) -> Result<()> {
    use std::{env, fs};
    let cargo = home.join("tmp/cargo");
    fs::create_dir_all(&cargo)?;
    fs::create_dir_all(home.join(".codex"))?;
    if vendor.is_dir() {
        let path = toml::Value::String(vendor.to_string_lossy().into_owned());
        fs::write(
            cargo.join("config.toml"),
            format!(
                "[source.crates-io]\nreplace-with = \"vendored\"\n[source.vendored]\ndirectory = {path}\n"
            ),
        )?;
    }
    cmd.env_clear();
    for var in [
        "PATH",
        "LANG",
        "SHELL",
        "USER",
        "LC_ALL",
        "SystemRoot",
        "PATHEXT",
    ] {
        if let Some(value) = env::var_os(var) {
            cmd.env(var, value);
        }
    }
    if let Some(rustup) = env::var_os("RUSTUP_HOME")
        .map(Into::into)
        .or_else(|| env::home_dir().map(|d| d.join(".rustup")))
    {
        cmd.env("RUSTUP_HOME", rustup);
    }
    cmd.env("HOME", home)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_PAGER", "cat")
        .env("TMPDIR", home.join("tmp/"))
        .env("CODEX_HOME", home.join(".codex"))
        .env("CARGO_HOME", cargo)
        .env("CARGO_NET_OFFLINE", "true")
        .env("CARGO_BUILD_JOBS", "3")
        .env("CARGO_PROFILE_DEV_DEBUG", "0")
        .env("CARGO_INCREMENTAL", "0");
    Ok(())
}
