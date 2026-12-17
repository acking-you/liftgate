use std::fs;
use std::net::{SocketAddr, TcpListener};
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};

use serde_json::Value;
use uuid::Uuid;

struct Gateway {
    dir: PathBuf,
    addr: SocketAddr,
}

impl Gateway {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("liftgate-start-{}", Uuid::new_v4()));
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(&dir).unwrap();
        fs::write(
            dir.join("providers.json"),
            r#"{"active_provider":"codex-app-server"}"#,
        )
        .unwrap();
        let addr = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        Self { dir, addr }
    }

    fn command(&self, action: &str) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_lg"));
        cmd.env_clear();
        for name in ["PATH", "SystemRoot", "WINDIR", "TMPDIR", "TMP", "TEMP"] {
            if let Some(value) = std::env::var_os(name) {
                cmd.env(name, value);
            }
        }
        cmd.env("HOME", &self.dir)
            .env("USERPROFILE", &self.dir)
            .arg("--state-dir")
            .arg(&self.dir)
            .arg(action)
            .env("AGY_GATEWAY_LISTEN", self.addr.to_string())
            .env("AGY_BIN", self.dir.join("agy"))
            .env("AGY_ACP_CWD", self.dir.join("sessions"))
            .env("AGY_PROXY", "off")
            .env("AGY_AUTO_UPDATE", "false")
            .env("LG_AUTO_UPDATE", "false")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    }

    fn start(&self) -> Child {
        self.command("start").spawn().unwrap()
    }

    fn state(&self) -> Option<Value> {
        fs::read(self.dir.join("daemon.json"))
            .ok()
            .map(|bytes| serde_json::from_slice(&bytes).unwrap())
    }
}

impl Drop for Gateway {
    fn drop(&mut self) {
        let _ = self.command("stop").output();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn success(output: Output) -> Output {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

#[test]
fn concurrent_starts_share_the_instance_and_reject_foreign_ownership() {
    let gateway = Gateway::new();
    let a = gateway.start();
    let b = gateway.start();
    success(a.wait_with_output().unwrap());
    success(b.wait_with_output().unwrap());
    let pid = gateway.state().unwrap()["pid"].as_u64().unwrap();

    let mut foreign = Gateway::new();
    foreign.addr = gateway.addr;
    let refused = foreign.start().wait_with_output().unwrap();
    assert!(!refused.status.success());
    assert!(foreign.state().is_none());
    success(foreign.command("stop").output().unwrap());
    let status = success(gateway.command("status").arg("--json").output().unwrap());
    assert_eq!(
        serde_json::from_slice::<Value>(&status.stdout).unwrap()["pid"],
        pid
    );
    success(gateway.command("stop").output().unwrap());
    assert!(TcpListener::bind(gateway.addr).is_ok());
}

#[cfg(unix)]
#[test]
fn a_third_account_reclaims_only_the_oldest_of_two_idle_workers() {
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;

    let gateway = Gateway::new();
    let peer = gateway.dir.join("agy");
    fs::write(&peer, include_bytes!("fixtures/agy.py")).unwrap();
    fs::set_permissions(&peer, fs::Permissions::from_mode(0o700)).unwrap();
    let run = |action, args: &[&str]| success(gateway.command(action).args(args).output().unwrap());
    run(
        "resources",
        &[
            "set",
            "max_workers=2",
            "lazy_workers=true",
            "park_idle_worker=false",
            "quota_warmup=false",
            "agy_usage=false",
            "min_start_mib=0",
        ],
    );
    for id in ["second", "third"] {
        run("provider", &["fork", "agy", id]);
    }
    success(gateway.start().wait_with_output().unwrap());
    let catalog = run("agy", &["models"]);
    assert!(String::from_utf8_lossy(&catalog.stdout).contains("gemini-4-carbon-high"));

    // A cold account gets one slot. Returning to the other warm account must
    // reuse its process. Returning to the evicted account needs a new one.
    for (id, starts) in [
        ("agy", 1),
        ("second", 2),
        ("third", 3),
        ("second", 3),
        ("agy", 4),
    ] {
        let body =
            r#"{"model":"gemini-4-carbon-high","messages":[{"role":"user","content":"ping"}]}"#;
        let mut stream = TcpStream::connect(gateway.addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(15)))
            .unwrap();
        write!(stream,
            "POST /p/{id}/v1/chat/completions HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            gateway.addr, body.len()
        ).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        assert!(
            response.starts_with("HTTP/1.1 200") && response.contains("gateway-pong"),
            "{id}: {response}"
        );
        let log = fs::read_to_string(gateway.dir.join("starts")).unwrap();
        assert_eq!(log.lines().count(), starts, "{id}");
    }
}
