use std::{io, path::PathBuf, process::Stdio};

use liftgate_process_group::{ProcessGroupGuard, configure_command_group};
use liftgate_types::config::GatewayEndpoint;
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    process::{Child, Command},
};
use tokio_util::either::Either;

/// An OpenSSH host alias. Only the gateway on the remote loopback is reachable.
/// The optional config belongs to this profile, never a key supplied on argv.
#[derive(Clone, Serialize, Deserialize)]
pub struct SshTarget {
    pub host: String,
    pub config: Option<PathBuf>,
}

impl SshTarget {
    #[must_use]
    pub fn valid_host(host: &str) -> bool {
        !host.is_empty()
            && host.len() <= 128
            && !host.starts_with(['-', '.'])
            && host
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
    }

    fn spawn(&self) -> io::Result<Child> {
        if !Self::valid_host(&self.host) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected an SSH host alias",
            ));
        }
        let mut cmd = Command::new("ssh");
        configure_command_group(&mut cmd);
        cmd.args([
            "-T",
            "-oBatchMode=yes",
            "-oStrictHostKeyChecking=yes",
            "-oConnectTimeout=8",
            "-oServerAliveInterval=20",
            "-oServerAliveCountMax=3",
            "-oClearAllForwardings=yes",
            "-oControlMaster=no",
            "-oControlPath=none",
        ]);
        if let Some(config) = &self.config {
            cmd.arg("-F").arg(config);
        }
        cmd.args(["-W", "127.0.0.1:8787", "--", &self.host])
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
    }
}

/// Keep the SSH process group alive exactly as long as the request, including
/// a streaming response. Dropping the connection future also cancels OpenSSH.
pub struct Tunnel {
    _group: ProcessGroupGuard,
    _child: Child,
}

/// Both readiness probes and the actual request must take the same path.
pub async fn connect(
    endpoint: &GatewayEndpoint,
    ssh: Option<&SshTarget>,
) -> io::Result<(impl AsyncRead + AsyncWrite + Unpin + use<>, Option<Tunnel>)> {
    let Some(ssh) = ssh else {
        return Ok((
            Either::Left(liftgate_remotes::connect(endpoint).await?),
            None,
        ));
    };
    if endpoint.base_url() != "http://127.0.0.1:8787" {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid SSH destination",
        ));
    }
    let mut child = ssh.spawn()?;
    let group = ProcessGroupGuard::attach(&child).map_err(io::Error::other)?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("missing SSH stdout"))?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("missing SSH stdin"))?;
    Ok((
        Either::Right(tokio::io::join(stdout, stdin)),
        Some(Tunnel {
            _group: group,
            _child: child,
        }),
    ))
}
