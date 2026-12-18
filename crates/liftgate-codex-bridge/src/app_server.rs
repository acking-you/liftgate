//! The desktop App uses stdio. Its App Server caches the catalog even when
//! config.toml has changed. Keep the original transport and send one public
//! provider refresh RPC when the owner changes the selection. The local
//! socket accepts no payload or arbitrary RPCs.
use std::{
    cell::Cell,
    ffi::OsString,
    io,
    os::fd::OwnedFd,
    os::unix::{fs::FileTypeExt as _, process::CommandExt as _},
    path::Path,
    time::Duration,
};

use serde::Deserialize;
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader},
    net::{UnixListener, UnixStream},
    process::Command,
    sync::oneshot,
    time::{Instant, sleep_until, timeout},
};

const REFRESH_TIMEOUT: Duration = Duration::from_secs(4);

/// An absent control socket means a custom launcher or an older App.
pub async fn refresh(socket: &Path) -> bool {
    let query = async {
        let mut channel = UnixStream::connect(socket).await?;
        channel.read_u8().await
    };
    matches!(timeout(REFRESH_TIMEOUT, query).await, Ok(Ok(1)))
}

struct Pending {
    channel: UnixStream,
    reply: oneshot::Receiver<bool>,
    deadline: Instant,
}

// Each branch is cancellation safe when an ordinary App frame arrives.
// Keep the original deadline even if the App never stops sending frames.
async fn await_refresh(active: &mut Option<Pending>) -> Option<bool> {
    let pending = active.as_mut()?;
    tokio::select! {
        _ = sleep_until(pending.deadline) => None,
        _ = pending.channel.read_u8() => None,
        reply = &mut pending.reply => reply.ok(),
    }
}

/// Match only the reply for our random ID. All other RPCs, including
/// approval requests and experimental notifications, pass through intact.
#[derive(Deserialize)]
struct Reply<'a> {
    id: &'a str,
    error: Option<serde::de::IgnoredAny>,
}

async fn read_frame(
    reader: &mut (impl AsyncBufRead + Unpin),
    buf: &mut Vec<u8>,
) -> io::Result<usize> {
    const MAX: usize = 128 * 1024 * 1024;
    let left = MAX.saturating_sub(buf.len());
    let count = reader.take(left as u64 + 1).read_until(b'\n', buf).await?;
    if count > left {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Codex RPC exceeded the frame limit",
        ));
    }
    Ok(count)
}

fn reset_frame(frame: &mut Vec<u8>) {
    frame.clear();
    if frame.capacity() > 1024 * 1024 {
        *frame = Vec::new();
    }
}

/// A server killed by a signal may leave its socket behind. Lock the
/// per-session shim before binding. A second App Server must neither unlink
/// a live socket nor send a spurious refresh to its owner.
fn listen(path: &Path) -> io::Result<(UnixListener, std::fs::File)> {
    let guard = std::fs::File::open(path.with_extension("cli"))?;
    guard.try_lock().map_err(io::Error::from)?;
    if path
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_socket())
    {
        std::fs::remove_file(path)?;
    }
    Ok((UnixListener::bind(path)?, guard))
}

/// The desktop host owns the App Server and its tool connection. Keep the
/// official CLI as its direct child, including its PID and process group.
/// Only the byte pump runs as a helper. It inherits the two App pipes and
/// gets a private, full-duplex stream for the server, with no App credentials.
async fn handoff(socket: &Path) -> io::Result<std::os::unix::net::UnixStream> {
    let nonce = super::app_token()?;
    let rendezvous = socket.with_file_name(nonce.get(..20).unwrap_or(&nonce));
    let listener = UnixListener::bind(&rendezvous)?;
    let result = async {
        let mut helper = Command::new(std::env::current_exe()?)
            .arg("__codex-app-stdio")
            .env_clear()
            .env("LIFTGATE_APP_SYNC", socket)
            .env("LIFTGATE_APP_PIPE", &rendezvous)
            .spawn()?;
        let expected = helper.id();
        let accept = async {
            let (stream, _) = listener.accept().await?;
            if stream.peer_cred()?.pid().is_some_and(|pid| u32::try_from(pid).ok() != expected) {
                return Err(io::Error::other("unexpected App Server relay"));
            }
            let stream = stream.into_std()?;
            stream.set_nonblocking(false)?;
            Ok(stream)
        };
        let connected = tokio::select! {
            status = helper.wait() => status.and_then(|_| Err(io::Error::other("App Server relay exited"))),
            result = timeout(Duration::from_secs(2), accept) => result.unwrap_or_else(|err| Err(err.into())),
        };
        if connected.is_err() {
            let _ = helper.kill().await;
        }
        connected
    }.await;
    let _ = std::fs::remove_file(rendezvous);
    result
}

pub async fn launch(program: &Path, args: &[OsString], socket: &Path) -> io::Result<i32> {
    let mut cmd = std::process::Command::new(program);
    cmd.args(args)
        .env("CODEX_CLI_PATH", program)
        .env_remove("LIFTGATE_APP_HOST")
        .env_remove("LIFTGATE_APP_CLI")
        .env_remove("LIFTGATE_APP_SYNC");
    // Refresh is optional. If another App Server owns the profile or the
    // platform cannot supply a private socket, keep the CLI's original stdio.
    if let Ok(stream) = handoff(socket).await {
        cmd.stdin(OwnedFd::from(stream.try_clone()?))
            .stdout(OwnedFd::from(stream));
    }
    Err(cmd.exec())
}

pub async fn relay(socket: &Path, rendezvous: &Path) -> io::Result<i32> {
    let (control, _guard) = listen(socket)?;
    let result = async {
        let stream = UnixStream::connect(rendezvous).await?;
        forward(stream, control).await
    }
    .await;
    let _ = std::fs::remove_file(socket);
    result.map(|()| 0)
}

async fn forward(stream: UnixStream, control: UnixListener) -> io::Result<()> {
    let (read, mut to_server) = stream.into_split();
    let mut from_server = BufReader::new(read);
    // The two directions must drain concurrently: screenshots or long histories
    // can fill both pipes at once. Both futures run on this one task. The slot
    // is never held across an await. A private ID prefix lets us discard
    // delayed replies without keeping an unbounded list of expired IDs.
    let prefix = super::app_token()?;
    let namespace = prefix.as_str();
    let slot = Cell::new(None::<(String, oneshot::Sender<bool>)>);
    let pending = &slot;
    let outstanding = Cell::new(0_u64);
    let replies = &outstanding;
    let input = async move {
        let mut from_app = BufReader::new(tokio::io::stdin());
        let mut request = Vec::new();
        let mut active = None;
        let mut sequence = 0_u64;
        loop {
            tokio::select! {
                read = read_frame(&mut from_app, &mut request) => {
                    if read? == 0 { return Ok::<_, io::Error>(()); }
                    to_server.write_all(&request).await?;
                    reset_frame(&mut request);
                }
                result = await_refresh(&mut active), if active.is_some() => {
                    pending.take();
                    if let Some(mut wait) = active.take()
                        && let Some(ok) = result
                    {
                        let _ = wait.channel.write_u8(u8::from(ok)).await;
                    }
                }
                accepted = control.accept(), if active.is_none() => {
                    let (channel, _) = accepted?;
                    // read_until is cancellation safe. A partial App frame is
                    // still buffered locally and cannot interleave with this RPC.
                    sequence += 1;
                    let id = format!("{namespace}-{sequence}");
                    let rpc = format!("{{\"method\":\"modelProvider/default/set\",\"id\":\"{id}\",\"params\":{{\"providerId\":\"agy\"}}}}\n");
                    let (sender, reply) = oneshot::channel();
                    active = Some(Pending { channel, reply, deadline: Instant::now() + REFRESH_TIMEOUT });
                    pending.set(Some((id, sender)));
                    replies.set(replies.get() + 1);
                    to_server.write_all(rpc.as_bytes()).await?;
                }
            }
        }
    };
    let output = async move {
        let mut to_app = tokio::io::stdout();
        let mut response = Vec::new();
        while read_frame(&mut from_server, &mut response).await? != 0 {
            if replies.get() != 0
                && let Ok(reply) = serde_json::from_slice::<Reply>(&response)
                && reply.id.starts_with(namespace)
            {
                replies.set(replies.get() - 1);
                if let Some((id, sender)) = pending.take() {
                    if reply.id == id {
                        let _ = sender.send(reply.error.is_none());
                    } else {
                        pending.set(Some((id, sender)));
                    }
                }
                reset_frame(&mut response);
                continue;
            }
            to_app.write_all(&response).await?;
            to_app.flush().await?;
            reset_frame(&mut response);
        }
        Ok::<_, io::Error>(())
    };
    tokio::pin!(output);
    tokio::select! {
        result = input => {
            result?;
            // EOF closes the child's stdin. Drain any last notifications.
            if let Ok(last) = timeout(Duration::from_secs(4), output).await { last?; }
        }
        result = &mut output => result?,
    }
    Ok(())
}
