//! The listening side: the sockets, accepting connections until shutdown,
//! and answering each one by the purpose its hello names.

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use tokio::net::{TcpListener, TcpStream};
use tracing::{debug, warn};

use super::{Core, connect, pair, receive, session};
use crate::identity::DeviceId;
use crate::path::PathKind;
use crate::wire::{self, Message, Purpose, Refusal};

/// The listeners: IPv4 on the preferred port (any free port if it is
/// taken), and IPv6 on the same port when the system allows. Loopback only
/// for tests.
pub(super) async fn listen(
    preferred: u16,
    loopback: bool,
) -> std::io::Result<(Vec<TcpListener>, u16)> {
    let ip = if loopback {
        Ipv4Addr::LOCALHOST
    } else {
        Ipv4Addr::UNSPECIFIED
    };
    let v4 = match TcpListener::bind((ip, preferred)).await {
        Ok(listener) => listener,
        Err(error) if preferred != 0 => {
            warn!(%error, preferred, "the usual port is taken; using another");
            TcpListener::bind((ip, 0)).await?
        }
        Err(error) => return Err(error),
    };
    let port = v4.local_addr()?.port();
    let mut listeners = vec![v4];
    if !loopback {
        match listen_v6(port) {
            Ok(v6) => listeners.push(v6),
            Err(error) => debug!(%error, "no IPv6 listener"),
        }
    }
    Ok((listeners, port))
}

/// An IPv6-only listener, so it does not clash with the IPv4 one.
fn listen_v6(port: u16) -> std::io::Result<TcpListener> {
    use socket2::{Domain, Protocol, Socket, Type};
    let socket = Socket::new(Domain::IPV6, Type::STREAM, Some(Protocol::TCP))?;
    socket.set_only_v6(true)?;
    socket.set_reuse_address(true)?;
    socket.bind(&SocketAddr::from((Ipv6Addr::UNSPECIFIED, port)).into())?;
    socket.listen(64)?;
    socket.set_nonblocking(true)?;
    TcpListener::from_std(socket.into())
}

/// Accepts connections until shutdown.
pub(super) async fn accept(core: Arc<Core>, listener: TcpListener) {
    let mut shutdown = core.shutdown_signal();
    loop {
        tokio::select! {
            biased;
            _ = shutdown.changed() => break,
            accepted = listener.accept() => match accepted {
                Ok((stream, from)) => {
                    core.handle.spawn(serve(core.clone(), stream, from));
                }
                Err(error) => {
                    debug!(%error, "accept failed");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            },
        }
    }
}

/// Answers one incoming connection: the handshake, the hello, then the
/// purpose's own exchange.
async fn serve(core: Arc<Core>, stream: TcpStream, from: SocketAddr) {
    let arrived = core.next_serial();
    let _ = stream.set_nodelay(true);
    let (kind, interface) = match stream.local_addr() {
        Ok(local) => core.path_of(local, from),
        Err(_) => (PathKind::Lan, None),
    };
    let (mut reader, mut writer, remote) = match wire::respond(stream, &core.identity).await {
        Ok(secured) => secured,
        Err(error) => {
            debug!(%from, %error, "handshake failed");
            return;
        }
    };
    let peer = DeviceId::of(&remote.public_key);
    let (purpose, name, os, port, version) =
        match reader.message_within(connect::HELLO_TIMEOUT).await {
            Ok(Message::Hello {
                purpose,
                name,
                os,
                port,
                version,
            }) => (purpose, name, os, port, version),
            _ => return,
        };
    let addr = SocketAddr::new(from.ip(), port);
    match purpose {
        Purpose::Session | Purpose::Transfer if !core.is_pinned(&peer, &remote.public_key) => {
            let _ = writer
                .send(&Message::Refused {
                    reason: Refusal::NotPaired,
                })
                .await;
        }
        Purpose::Session => {
            if writer.send(&core.welcome()).await.is_ok() {
                let link = session::Link {
                    kind,
                    interface,
                    addr,
                    dialed_by_me: false,
                    version,
                };
                session::run(core, peer, link, reader, writer, name, os).await;
            }
        }
        Purpose::Transfer => {
            if writer.send(&core.welcome()).await.is_ok() {
                receive::run(core, arrived, reader, writer, peer, kind, interface).await;
            }
        }
        Purpose::Pair => {
            let hello = pair::Hello {
                peer,
                name,
                os,
                addr,
                version,
            };
            pair::answer(core, reader, writer, remote, hello).await;
        }
        Purpose::Unknown => {
            let _ = writer
                .send(&Message::Refused {
                    reason: Refusal::Other,
                })
                .await;
        }
    }
}
