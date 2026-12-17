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
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut fs::DirBuilder::new(), 0o700)
            .create(&dir)
            .unwrap();
        #[cfg(not(unix))]
        fs::create_dir(&dir).unwrap();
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
fn start_two_slot_gateway() -> Gateway {
    use std::os::unix::fs::PermissionsExt;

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
            "max_idle_sessions=4",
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

    gateway
}

#[cfg(unix)]
fn check_turn(gateway: &Gateway, id: &str, starts: usize) {
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::time::Duration;

    let body = r#"{"model":"gemini-4-carbon-high","messages":[{"role":"user","content":"ping"}]}"#;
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

#[cfg(unix)]
#[test]
fn switching_accounts_reclaims_one_idle_worker_under_local_and_shared_limits() {
    let gateway = start_two_slot_gateway();
    // The other warm instance survives, and only the victim needs a restart.
    for (id, starts) in [
        ("agy", 1),
        ("second", 2),
        ("third", 3),
        ("second", 3),
        ("agy", 4),
    ] {
        check_turn(&gateway, id, starts);
    }

    #[cfg(target_os = "linux")]
    {
        drop(gateway);
        // Another daemon owns one per-user slot. The local semaphore has
        // room for two, but only one local process can be alive at a time.
        let other = start_two_slot_gateway();
        let local = start_two_slot_gateway();
        check_turn(&local, "agy", 1);
        check_turn(&local, "second", 2);
        check_turn(&local, "agy", 3);
        check_turn(&other, "agy", 1);
    }
}
