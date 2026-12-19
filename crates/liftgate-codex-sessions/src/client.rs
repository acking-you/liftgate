//! Short-lived, local App Server clients. Only the official CLI opens a profile's
//! account state. No RPC response, token or message goes to a log or command line.
use std::io;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use liftgate_process_group::{ProcessGroupGuard, configure_command_group};
use serde_json::{Value, json};
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader,
};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::time::timeout;

use super::Error;

const FRAME_LIMIT: u64 = 32 * 1024 * 1024;
const RPC_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) async fn read_frame(
    reader: &mut (impl AsyncBufRead + Unpin),
    limit: u64,
) -> Result<Option<Value>, Error> {
    let mut data = Vec::new();
    if reader.take(limit + 1).read_until(b'\n', &mut data).await? == 0 {
        return Ok(None);
    }
    if data.len() as u64 > limit || !data.ends_with(b"\n") {
        return Err(Error::Frame);
    }
    Ok(Some(serde_json::from_slice(&data)?))
}

pub(super) struct Client {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
    _group: ProcessGroupGuard,
    sequence: u64,
}

impl Client {
    pub(super) async fn start(
        binary: &Path,
        prefix: &[std::path::PathBuf],
        home: &Path,
        sqlite: &Path,
    ) -> Result<Self, Error> {
        let mut cmd = Command::new(binary);
        Self::clean_env(&mut cmd);
        Self::connect(cmd, prefix, home, sqlite).await
    }

    pub(super) fn clean_env(cmd: &mut Command) {
        // Do not forward either launcher's gateway credentials, CODEX_* overrides,
        // desktop pipes or caller identity into the other account's server.
        cmd.env_clear();
        for key in [
            "HOME",
            "USER",
            "LOGNAME",
            "PATH",
            "TMPDIR",
            "TEMP",
            "TMP",
            "LANG",
            "USERPROFILE",
            "APPDATA",
            "LOCALAPPDATA",
            "SYSTEMROOT",
            "SystemDrive",
            "ComSpec",
            "PATHEXT",
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "XDG_RUNTIME_DIR",
        ] {
            if let Some(v) = std::env::var_os(key) {
                cmd.env(key, v);
            }
        }
    }

    pub(super) async fn connect(
        mut cmd: Command,
        prefix: &[std::path::PathBuf],
        home: &Path,
        sqlite: &Path,
    ) -> Result<Self, Error> {
        cmd.args(prefix)
            .args(["app-server", "--listen", "stdio://"])
            .current_dir(home)
            .env("CODEX_HOME", home)
            .env("CODEX_SQLITE_HOME", sqlite)
            .env("NO_PROXY", "127.0.0.1,localhost,::1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        configure_command_group(&mut cmd);
        let mut child = cmd.spawn()?;
        let group = ProcessGroupGuard::attach(&child)?;
        let input = child.stdin.take().ok_or(Error::Protocol)?;
        let output = child.stdout.take().ok_or(Error::Protocol)?;
        let mut client = Self {
            child,
            input: Some(input),
            output: BufReader::new(output),
            _group: group,
            sequence: 0,
        };
        client.call("initialize",json!({
            "clientInfo":{"name":"liftgate_sessions","title":"Liftgate sessions","version":env!("CARGO_PKG_VERSION")},
            "capabilities":{"experimentalApi":true}
        })).await?;
        timeout(RPC_TIMEOUT, client.write(&json!({"method":"initialized"}))).await??;
        Ok(client)
    }

    async fn write(&mut self, value: &Value) -> Result<(), Error> {
        let mut bytes = serde_json::to_vec(value)?;
        bytes.push(b'\n');
        let writer = self.input.as_mut().ok_or(Error::Protocol)?;
        writer.write_all(&bytes).await?;
        writer.flush().await?;
        Ok(())
    }

    pub(super) async fn call(
        &mut self,
        method: &'static str,
        params: Value,
    ) -> Result<Value, Error> {
        timeout(RPC_TIMEOUT, self.exchange(method, params)).await?
    }

    pub(super) async fn issue(
        &mut self,
        method: &'static str,
        params: Value,
    ) -> Result<u64, Error> {
        self.sequence += 1;
        self.write(&json!({"method":method,"params":params,"id":self.sequence}))
            .await?;
        Ok(self.sequence)
    }

    async fn exchange(&mut self, method: &'static str, params: Value) -> Result<Value, Error> {
        let request = self.issue(method, params).await?;
        loop {
            let mut response = self.receive().await?;
            let Some(id) = response.get("id") else {
                continue;
            };
            if id.as_u64() != Some(request) {
                return Err(Error::Protocol);
            }
            if let Some(error) = response.get("error") {
                return Err(Error::Rpc {
                    method,
                    code: error.get("code").and_then(Value::as_i64).unwrap_or(-32603),
                });
            }
            return response
                .get_mut("result")
                .map(Value::take)
                .ok_or(Error::Protocol);
        }
    }

    pub(super) async fn receive(&mut self) -> Result<Value, Error> {
        loop {
            let response = read_frame(&mut self.output, FRAME_LIMIT)
                .await?
                .ok_or_else(|| io::Error::from(io::ErrorKind::UnexpectedEof))?;
            if let Some(id) = response.get("id")
                && response.get("method").is_some()
            {
                // Never approve actions or answer questions on behalf of the desktop.
                self.write(&json!({"id":id,"error":{"code":-32601,"message":"Requires the desktop client"}})).await?;
                continue;
            }
            return Ok(response);
        }
    }

    pub(super) async fn close(mut self) {
        drop(self.input.take());
        if timeout(Duration::from_secs(2), self.child.wait())
            .await
            .is_err()
        {
            self._group.terminate_now();
            let _ = self.child.wait().await;
        }
    }
}
