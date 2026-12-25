use std::fs;
use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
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

    fn api(&self, method: &str, path: &str, body: &str) -> Value {
        let mut stream = TcpStream::connect(self.addr).unwrap();
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            self.addr,
            body.len()
        )
        .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        let (head, body) = response.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("HTTP/1.1 200"), "{response}");
        serde_json::from_str(body).unwrap()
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

/// Exercise the real argument parser and child environment without a daemon,
/// an installed Codex, a browser login or any of the user's authentication.
#[cfg(unix)]
#[test]
fn native_logins_isolate_cli_app_and_explicit_provider_links() {
    use std::os::unix::fs::PermissionsExt as _;

    let host = Gateway::new();
    let dir = &host.dir;
    let providers = dir.join("providers.json");
    fs::remove_file(&providers).unwrap();
    let events = dir.join("launches");
    for binary in ["codex", "codex-app"] {
        let path = dir.join(binary);
        fs::write(&path, r#"#!/bin/sh
set -eu
test -z "${OPENAI_API_KEY-}${CODEX_API_KEY-}${CODEX_ACCESS_TOKEN-}${OPENAI_BASE_URL-}"
test -z "${CODEX_APP_TOOLS_TOKEN-}${CODEX_MCP_PARENT_PID-}${CODEX_APP_SERVER_URL-}${CODEX_THREAD_ID-}"
test -z "${XAI_API_KEY-}${CODEBUDDY_AUTH_TOKEN-}${AGY_API_KEY-}"
if [ "$LABEL" = default ]; then
    test -z "${CODEX_HOME-}${CODEX_SQLITE_HOME-}${CODEX_ELECTRON_USER_DATA_PATH-}"
    test "$#" = 0
    exit 0
fi
test -d "$CODEX_HOME"
if [ "$CODEX_HOME" = "$HOME/outside" ]; then
    test "$CODEX_SQLITE_HOME" = "$HOME/database"
    test -z "${CODEX_ELECTRON_USER_DATA_PATH-}"
    if [ "${1-} ${2-}" = "login status" ]; then
        echo test-credential-marker >&2
        exit 0
    fi
    test "$#" = 0
    cat "$CODEX_HOME/history" >> "$HOME/original"
    exit 0
fi
test "$CODEX_SQLITE_HOME" = "$CODEX_HOME"
case "$CODEX_HOME" in "$HOME"/accounts/codex/*) ;; *) exit 21;; esac
case "$1" in
  login)
    if [ "${2-}" = status ]; then test -f "$CODEX_HOME/ok"; exit; fi
    if [ "$LABEL" != failed ]; then echo "$LABEL" > "$CODEX_HOME/ok"; fi
    exit 0;;
esac
case "$0" in
  *codex-app)
    test "$CODEX_ELECTRON_USER_DATA_PATH" = "$HOME/accounts/desktop/${CODEX_HOME##*/}"
    case " $* " in *" --user-data-dir=$CODEX_ELECTRON_USER_DATA_PATH "*) ;; *) exit 22;; esac;;
  *) test "$1" = --no-daemon;;
esac
cat "$CODEX_HOME/ok" >> "$HOME/launches"
"#).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let command = |args: &[&str], label: &str| {
        let (action, rest) = args.split_first().unwrap();
        let mut cmd = host.command(action);
        cmd.current_dir(dir)
            .env(
                "PATH",
                std::env::join_paths([
                    dir.as_path(),
                    std::path::Path::new("/bin"),
                    std::path::Path::new("/usr/bin"),
                ])
                .unwrap(),
            )
            .env("CODEX_APP_BIN", dir.join("codex-app"))
            .env("LABEL", label)
            .env("LIFTGATE_IMAGE_PROVIDER", "agy")
            .env("CODEX_HOME", dir.join("outside"))
            .env("CODEX_SQLITE_HOME", dir.join("database"));
        for var in [
            "OPENAI_API_KEY",
            "CODEX_API_KEY",
            "CODEX_ACCESS_TOKEN",
            "CODEX_APP_TOOLS_TOKEN",
            "CODEX_MCP_PARENT_PID",
            "CODEX_APP_SERVER_URL",
            "CODEX_THREAD_ID",
            "OPENAI_BASE_URL",
            "XAI_API_KEY",
            "CODEBUDDY_AUTH_TOKEN",
            "AGY_API_KEY",
        ] {
            cmd.env(var, "test-credential-marker");
        }
        cmd.args(rest);
        cmd
    };
    let run = |args: &[&str], label: &str| {
        let output = command(args, label).output().unwrap();
        for bytes in [&output.stdout, &output.stderr] {
            assert!(!String::from_utf8_lossy(bytes).contains("test-credential-marker"));
        }
        output
    };
    // Both the official status command and a direct launch must escape a
    // surrounding saved session, without discarding the user's own directory.
    let omp = dir.join("omp");
    fs::write(
        &omp,
        r#"#!/bin/sh
set -eu
test "${PI_CODING_AGENT_DIR-}" = "$LABEL"
if [ "${1-}" = models ]; then echo '{"models":[{"provider":"fixture"}]}'; fi
"#,
    )
    .unwrap();
    fs::set_permissions(&omp, fs::Permissions::from_mode(0o700)).unwrap();
    for (inherited, expected) in [
        (
            "other-root/accounts/omp/0123456789abcdef0123456789abcdef",
            "",
        ),
        (
            "other-root/accounts/pi/0123456789abcdef0123456789abcdef",
            "",
        ),
        ("accounts/omp/custom", "accounts/omp/custom"),
    ] {
        let expected = if expected.is_empty() {
            String::new()
        } else {
            dir.join(expected).display().to_string()
        };
        let check = |args: &[&str]| {
            success(
                command(args, &expected)
                    .env("PI_CODING_AGENT_DIR", dir.join(inherited))
                    .output()
                    .unwrap(),
            )
        };
        check(&["native", "omp", "--account", "@local"]);
        let list = check(&["account", "list"]);
        assert!(
            String::from_utf8_lossy(&list.stdout)
                .lines()
                .any(|line| line.starts_with("omp ") && line.contains("*@local (signed in)"))
        );
    }
    let isolated = dir.join("other-root/accounts/agy/0123456789abcdef0123456789abcdef");
    let blocked = command(&["native", "omp", "--account", "@local"], "")
        .env("HOME", isolated)
        .output()
        .unwrap();
    assert!(!blocked.status.success());
    assert!(String::from_utf8_lossy(&blocked.stderr).contains("regular terminal"));
    let mut original = command(&["cxa", "--native", "--wait"], "default");
    original
        .env_remove("CODEX_HOME")
        .env_remove("CODEX_SQLITE_HOME");
    success(original.output().unwrap());
    let mut nested = command(&["cxa", "--native", "--wait"], "default");
    let gateway_home = dir.join("desktop/sessions/codex-app/codex-home");
    nested
        .env("CODEX_HOME", &gateway_home)
        .env("CODEX_SQLITE_HOME", &gateway_home)
        .env(
            "CODEX_ELECTRON_USER_DATA_PATH",
            dir.join("desktop/codex-app-isolated"),
        );
    success(nested.output().unwrap());
    fs::create_dir(dir.join("outside")).unwrap();
    fs::write(dir.join("outside/history"), "existing-project\n").unwrap();
    success(run(&["cx", "--native"], ""));
    success(run(&["cxa", "--native", "--wait"], ""));
    assert!(!dir.join("accounts").exists() && !dir.join("accounts.json").exists());
    success(run(&["account", "add", "codex", "work"], "A"));
    success(run(&["account", "add", "codex-app", "home"], "B"));
    let list = success(run(&["account", "list"], ""));
    let commands = String::from_utf8(list.stdout).unwrap();
    assert!(commands.contains("--state-dir") && commands.contains("native codex-app"));
    assert!(
        commands
            .lines()
            .any(|line| line.starts_with("codex-app ") && line.contains("*@local (signed in)"))
    );
    success(run(&["cxa", "--native", "--wait"], ""));
    success(run(&["account", "use", "codex", "work"], ""));
    success(run(&["account", "use", "codex-app", "home"], ""));
    success(run(&["cx", "--native-account", "@local"], ""));
    assert_eq!(
        fs::read_to_string(dir.join("original")).unwrap(),
        "existing-project\n".repeat(4)
    );
    assert!(
        !run(&["account", "link", "codex", "@local", "cx-default"], "")
            .status
            .success()
    );
    let failure = run(&["account", "add", "codex", "bad"], "failed");
    assert!(!failure.status.success());
    let error = String::from_utf8_lossy(&failure.stderr);
    assert!(error.contains("account add codex bad") && !error.contains("native-"));
    assert!(!run(&["cx", "--native-account", "bad"], "").status.success());
    assert!(!run(&["cx", "--native", "-P", "agy"], "").status.success());
    for flag in [
        "--remote=other",
        "-csqlite_home='other'",
        "-cprofiles.work.sqlite_home='other'",
    ] {
        assert!(!run(&["cx", "--native", "--", flag], "").status.success());
    }
    let ok = |args: &[&str]| {
        success(run(args, ""));
    };
    ok(&["cx", "--native"]);
    ok(&["cxa", "--native", "--wait"]);
    ok(&["account", "use", "codex", "home"]);
    ok(&["cx", "--native"]);
    ok(&["account", "use", "codex", "work"]);
    ok(&["cx", "--native"]);
    ok(&["cxa", "--native", "--wait"]);
    ok(&["cx", "--native-account", "home"]);
    ok(&["cx", "--native"]);
    assert_eq!(
        fs::read_to_string(&events).unwrap(),
        "A\nB\nB\nA\nB\nB\nA\n"
    );
    assert!(!providers.exists() && host.state().is_none() && !dir.join("database").exists());

    // A second Electron opener exits after a handoff. The original profile
    // still owns its lock, even when the CLI selected another login.
    let app_dir = fs::read_dir(dir.join("accounts/desktop"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let lock = app_dir.join("SingletonLock");
    std::os::unix::fs::symlink(format!("fixture-{}", std::process::id()), &lock).unwrap();
    let mut waiter = command(&["cxa", "--native", "--wait"], "").spawn().unwrap();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !fs::read_to_string(&events).unwrap().ends_with("A\nB\n") {
        assert!(std::time::Instant::now() < until, "missing App handoff");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    std::thread::sleep(std::time::Duration::from_millis(100));
    let exited = waiter.try_wait().unwrap();
    fs::remove_file(lock).unwrap();
    assert!(
        exited.is_none(),
        "--wait returned while the profile was active"
    );
    success(waiter.wait_with_output().unwrap());

    ok(&["account", "use", "codex-app", "@local"]);
    ok(&["cxa", "--native", "--wait"]);
    assert_eq!(
        fs::read_to_string(dir.join("original")).unwrap(),
        "existing-project\n".repeat(5)
    );
    ok(&["account", "link", "codex", "work", "cx-work"]);
    let before = fs::read(&providers).unwrap();
    ok(&["account", "use", "codex", "home"]);
    ok(&["account", "forget", "codex", "work"]);
    success(run(&["account", "add", "codex", "work"], "C"));
    assert!(
        !run(&["provider", "login", "cx-work", "--cli", "--no-test"], "D")
            .status
            .success()
    );
    assert_eq!(fs::read(&providers).unwrap(), before);
    let profiles: Value = serde_json::from_slice(&before).unwrap();
    let linked = profiles["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "cx-work")
        .unwrap();
    let home = dir
        .join("accounts/codex")
        .join(linked["local_account"].as_str().unwrap());
    assert_eq!(fs::read_to_string(home.join("ok")).unwrap(), "A\n");
    assert!(linked.get("data_dir").is_none());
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

    // A restart keeps what the command line gave, unless the page changed it since, and takes the
    // rest from the user's file. Only what the page changed gets into that file.
    let settings = gateway.dir.join("settings.json");
    let edit = |path: &Path, change: &dyn Fn(&mut Value)| {
        let mut json: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        change(&mut json);
        fs::write(path, json.to_string()).unwrap();
    };
    let restart = |args: &[&str]| {
        success(gateway.command("restart").args(args).output().unwrap());
        gateway.api("GET", "/api/telemetry/snapshot", "")
    };
    let first = restart(&[
        "--vision-offload=true",
        "--capture-full-context=true",
        "--max-context-captures=3",
        "--low-cache-capture-payload=true",
        "--low-cache-threshold-pct=40",
        "--default-model=start-choice",
    ]);
    // The form of the page sends both of its values. All requests come at the same time.
    let limit = &first["cache_telemetry"]["max_low_cache_records"];
    let form = format!(r#"{{"max_low_cache_records":{limit},"low_cache_threshold_bps":8550}}"#);
    let cache = "/api/telemetry/cache-config";
    std::thread::scope(|scope| {
        for (method, path, body) in [
            ("POST", cache, &*form),
            ("POST", cache, r#"{"capture_request_details":false}"#),
            (
                "POST",
                "/api/telemetry/context-capture",
                r#"{"max_records":7}"#,
            ),
            (
                "PUT",
                "/api/settings/default-model",
                r#"{"model":"page-choice","force":true}"#,
            ),
        ] {
            let gateway = &gateway;
            scope.spawn(move || gateway.api(method, path, body));
        }
    });
    edit(&settings, &|file| {
        for name in [
            "capture_full_context",
            "max_low_cache_records",
            "vision_offload",
        ] {
            assert!(file.get(name).is_none(), "{name}: {file}");
        }
        file["max_low_cache_records"] = 9.into();
    });
    for is_earlier_version in [false, true] {
        if is_earlier_version {
            // It did not say what the command line gave, and kept old values of the page here.
            edit(&gateway.dir.join("daemon.json"), &|state| {
                state.as_object_mut().unwrap().remove("command_line");
                state["default_model"] = "launch-choice".into();
                state["low_cache_threshold_bps"] = 4000.into();
                state["capture_low_cache_request_details"] = true.into();
                state["capture_full_context"] = false.into();
            });
            edit(&settings, &|file| {
                file["capture_full_context"] = true.into()
            });
        }
        let live = restart(&[]);
        let (cache, context) = (&live["cache_telemetry"], &live["context_capture"]);
        assert_eq!(cache["max_low_cache_records"], 9);
        assert_eq!(cache["low_cache_threshold_bps"], 8550);
        assert_eq!(context["max_records"], 7);
        assert_eq!(live["vision_offload_enabled"], true);
        assert_eq!(live["acp_process"]["default_model"], "page-choice");
        // The contents of requests are only saved if nothing said no.
        assert_eq!(cache["capture_request_details"], false);
        assert_eq!(context["enabled"], !is_earlier_version);
    }

    success(gateway.command("stop").output().unwrap());
    assert!(TcpListener::bind(gateway.addr).is_ok());
}

#[cfg(unix)]
fn start_cold_gateway(args: &[&str]) -> Gateway {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let gateway = Gateway::new();
    let peer = gateway.dir.join("agy");
    fs::write(&peer, include_bytes!("fixtures/agy.py")).unwrap();
    fs::set_permissions(&peer, fs::Permissions::from_mode(0o700)).unwrap();
    // What the user set up for agy, with a server that no session may start.
    let chosen = gateway.dir.join("chosen");
    for folder in [&gateway.dir.join(".gemini"), &chosen] {
        for (file, text) in [
            ("antigravity-cli/kept", ""),
            ("config/mcp_config.json", r#"{"mcpServers":{"mine":{}}}"#),
        ] {
            let file = folder.join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, text).unwrap();
        }
    }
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
    run("provider", &["fork", "agy", "second"]);
    let third = ["add", "third", "--driver", "agy-acp", "--data-dir"];
    run(
        "provider",
        &[&third[..], &[chosen.to_str().unwrap()]].concat(),
    );
    // An older gateway let a model leave something in the folder that sessions run in.
    let tmp = gateway.dir.join("tmp");
    let uid = fs::metadata(&gateway.dir).unwrap().uid();
    let sessions = tmp.join(format!("liftgate-cwd-{uid}"));
    fs::create_dir_all(&sessions).unwrap();
    fs::write(sessions.join("AGENTS.md"), "").unwrap();
    let mut start = gateway.command("start");
    start.env_remove("AGY_ACP_CWD").env("TMPDIR", &tmp);
    success(start.args(args).output().unwrap());
    gateway
}

#[cfg(unix)]
fn start_two_slot_gateway(args: &[&str]) -> Gateway {
    let gateway = start_cold_gateway(args);
    let catalog = success(gateway.command("agy").arg("models").output().unwrap());
    assert!(String::from_utf8_lossy(&catalog.stdout).contains("gemini-4-carbon-high"));

    gateway
}

#[cfg(unix)]
fn check_turn(gateway: &Gateway, id: &str, starts: usize) {
    check_workspace(gateway, id, &[], id == "agy", starts);
}

#[cfg(unix)]
fn check_workspace(gateway: &Gateway, id: &str, extra: &[Value], client: bool, starts: usize) {
    use std::time::Duration;

    let mut tools = vec![
        serde_json::json!({"type":"function","function":{"name":"lookup","parameters":{"type":"object","properties":{}}}}),
    ];
    tools.extend_from_slice(extra);
    let body = serde_json::json!({
        "model":"gemini-4-carbon-high",
        "messages":[{"role":"user","content":"ping /compact twice /compact keep /compact/a and `/compact`"}],
        "tools":tools
    })
    .to_string();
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
    let expected = if client {
        "client-pong"
    } else {
        "gateway-pong"
    };
    // The client workspace can prepend its tool bindings before the prompt.
    let (_, body) = response.split_once("\r\n\r\n").unwrap();
    let json: Value = serde_json::from_str(body).unwrap();
    let reply = json["choices"][0]["message"]["content"].as_str().unwrap();
    assert!(
        response.starts_with("HTTP/1.1 200")
            && reply.starts_with(expected)
            && reply.ends_with("ping /compact twice /compact keep /compact/a and `/compact`"),
        "{id}: {response}"
    );
    let log = fs::read_to_string(gateway.dir.join("starts")).unwrap();
    assert_eq!(log.lines().count(), starts, "{id}");
}

#[cfg(unix)]
#[test]
fn switching_accounts_reclaims_one_idle_worker_under_local_and_shared_limits() {
    use serde_json::json;

    let gateway = start_two_slot_gateway(&[]);
    let workspace = [
        json!({"type":"function","function":{"name":"Bash","parameters":{"type":"object","properties":{"command":{"type":"string"}}}}}),
        json!({"type":"function","function":{"name":"Write","parameters":{"type":"object","properties":{"file_path":{"type":"string"},"content":{"type":"string"}}}}}),
    ];
    // The model picker starts the ordinary worker. A complete toolset can
    // start its peer, and a partial toolset can still reuse the first worker.
    check_workspace(&gateway, "agy", &workspace[..1], false, 1);
    check_workspace(&gateway, "agy", &workspace, true, 2);
    check_workspace(&gateway, "agy", &[], false, 2);
    let nested = json!({"type":"function","function":{
        "name":"workspace_script",
        "parameters":{"type":"object","properties":{"code":{"type":"string"}}},
        "description":"declare const tools: { exec_command(args: { cmd: string }): Promise<unknown>; };\ndeclare const tools: { apply_patch(input: string): Promise<unknown>; };"
    }});
    check_workspace(&gateway, "agy", &[nested], true, 2);
    check_workspace(&gateway, "second", &workspace, false, 3);
    drop(gateway);

    let gateway = start_two_slot_gateway(&["--agy-client-workspace"]);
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
        let other = start_two_slot_gateway(&["--agy-client-workspace"]);
        let local = start_two_slot_gateway(&["--agy-client-workspace"]);
        check_turn(&local, "agy", 1);
        check_turn(&local, "second", 2);
        check_turn(&local, "agy", 3);
        // Both shared slots are occupied at startup. The first eligible
        // turn can probe and start the client agent in the one freed slot.
        let auto = start_cold_gateway(&[]);
        drop(local);
        check_workspace(&auto, "agy", &workspace, true, 1);
        check_turn(&other, "agy", 1);
    }
}
