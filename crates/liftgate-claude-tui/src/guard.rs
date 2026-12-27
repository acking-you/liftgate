//! The command hooks run the same executable through private symlinks. A
//! shell-prefix invocation must match one complete generated command. Never
//! parse shell syntax, run a shell or take the destination from the command.

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

const GUARD: &str = "lg-claude-guard";
const HELPER: &str = "lg-claude-hook";
const TIMEOUT: Duration = Duration::from_secs(2);
const LIMIT: u64 = 128 * 1024;

pub(crate) fn install(dir: &Path) -> io::Result<(String, String)> {
    let guard = dir.join(GUARD);
    let helper = dir.join(HELPER);
    #[cfg(unix)]
    {
        let exe = std::env::current_exe()?;
        std::os::unix::fs::symlink(&exe, &guard)?;
        std::os::unix::fs::symlink(exe, &helper)?;
    }
    Ok((guard.display().to_string(), helper.display().to_string()))
}

/// Invoked by both lg and liftgate before starting any CLI or gateway runtime.
pub fn run_hook_helper() -> Option<ExitCode> {
    let mut args = std::env::args_os();
    let path = PathBuf::from(args.next()?);
    let name = path.file_name()?.to_str()?;
    if !matches!(name, GUARD | HELPER) {
        return None;
    }
    let dir = path.parent()?;
    let Some(command) = args.next().and_then(|a| a.into_string().ok()) else {
        return Some(ExitCode::FAILURE);
    };
    let prefix = if name == GUARD {
        format!("{} ", dir.join(HELPER).display())
    } else {
        String::new()
    };
    let kind = command.strip_prefix(&prefix);
    Some(
        if args.next().is_none()
            && matches!(kind, Some("start" | "status"))
            && matches!(forward(dir, kind == Some("status")), Ok(true))
        {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        },
    )
}

fn forward(dir: &Path, status: bool) -> io::Result<bool> {
    let file = std::fs::File::open(dir.join("route"))?;
    let (port, slot, secret): (u16, String, String) =
        serde_json::from_reader(file.take(256)).map_err(io::Error::other)?;
    if slot.len() != 32
        || !slot.bytes().all(|c| c.is_ascii_hexdigit())
        || secret.len() != 43
        || !secret
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        return Ok(false);
    }
    let mut data = Vec::new();
    if io::stdin().lock().take(LIMIT + 1).read_to_end(&mut data)? > LIMIT as usize {
        return Ok(false);
    }
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut socket = TcpStream::connect_timeout(&addr, TIMEOUT)?;
    socket.set_write_timeout(Some(TIMEOUT))?;
    socket.set_read_timeout(Some(TIMEOUT))?;
    let line = if status { "X-Lg-Status: 1\r\n" } else { "" };
    write!(
        socket,
        "POST /claude/{slot} HTTP/1.1\r\nHost: {addr}\r\nX-Lg-Hook: {secret}\r\n{line}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        data.len()
    )?;
    socket.write_all(&data)?;
    let mut response = [0; 12];
    socket.read_exact(&mut response)?;
    Ok(response == *b"HTTP/1.1 200")
}
