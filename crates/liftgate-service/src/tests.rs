use std::cell::RefCell;
use std::collections::VecDeque;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use super::*;

struct TempTestDir(PathBuf);

impl TempTestDir {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("liftgate-{prefix}-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempTestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct MockRunner {
    calls: RefCell<Vec<(String, Vec<String>)>>,
    replies: RefCell<VecDeque<Result<CommandOutput, ServiceError>>>,
}

impl MockRunner {
    fn new(replies: impl IntoIterator<Item = Result<CommandOutput, ServiceError>>) -> Self {
        Self {
            calls: RefCell::new(Vec::new()),
            replies: RefCell::new(replies.into_iter().collect()),
        }
    }

    fn ok(stdout: &str) -> Result<CommandOutput, ServiceError> {
        Ok(CommandOutput {
            success: true,
            code: Some(0),
            stdout: stdout.to_owned(),
            stderr: String::new(),
        })
    }

    fn fail(code: i32, stderr: &str) -> Result<CommandOutput, ServiceError> {
        Ok(CommandOutput {
            success: false,
            code: Some(code),
            stdout: String::new(),
            stderr: stderr.to_owned(),
        })
    }
}

impl CommandRunner for MockRunner {
    fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput, ServiceError> {
        self.calls.borrow_mut().push((
            program.to_owned(),
            args.iter().map(|s| (*s).to_owned()).collect(),
        ));
        self.replies
            .borrow_mut()
            .pop_front()
            .unwrap_or_else(|| Self::ok(""))
    }
}

fn sample_spec(home: &Path, state_dir: &Path, api_key: Option<&str>) -> ServiceSpec {
    ServiceSpec {
        service_name: "liftgate".to_owned(),
        binary_path: home.join("bin with spaces").join("liftgate"),
        state_dir: state_dir.to_path_buf(),
        home_dir: home.to_path_buf(),
        listen: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 8787),
        ui_listen: Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 8788)),
        api_key: api_key.map(str::to_owned),
    }
}

#[test]
fn validates_service_name_and_rejects_path_traversal_and_control_chars() {
    assert_eq!(validate_service_name("liftgate").unwrap(), "liftgate");
    assert_eq!(
        validate_service_name("liftgate-work_1").unwrap(),
        "liftgate-work_1"
    );
    assert!(validate_service_name("").is_err());
    assert!(validate_service_name("../bad").is_err());
    assert!(validate_service_name("foo/bar").is_err());
    assert!(validate_service_name("-leading").is_err());
    assert!(validate_service_name("bad\nname").is_err());
}

#[test]
fn linux_systemd_install_status_and_uninstall_roundtrip_without_cli_secret() {
    let dir = TempTestDir::new("svc-linux");
    let home = dir.path().join("home");
    let state = dir.path().join("state");
    fs::create_dir_all(home.join("bin with spaces")).unwrap();
    fs::create_dir_all(&state).unwrap();

    let spec = sample_spec(&home, &state, Some("sk-secret\"value\\test"));
    let runner = MockRunner::new([
        MockRunner::ok(""),
        MockRunner::ok(""),
        MockRunner::ok("active"),
        MockRunner::ok("enabled"),
        MockRunner::ok(""),
        MockRunner::ok(""),
    ]);

    let report = install_service_for_platform(ServicePlatform::Linux, &spec, &runner).unwrap();
    assert!(report.installed);
    assert!(report.enabled);
    assert!(report.running);
    assert_eq!(report.service_id, "liftgate.service");

    let unit = fs::read_to_string(&report.definition_path).unwrap();
    assert!(unit.contains("ExecStart="));
    assert!(unit.contains("serve --listen 127.0.0.1:8787 --ui-listen 127.0.0.1:8788"));
    assert!(unit.contains("EnvironmentFile="));
    assert!(!unit.contains("sk-secret"));

    let env_path = report.env_path.as_ref().expect("env file created");
    let env_text = fs::read_to_string(env_path).unwrap();
    assert!(env_text.contains("AGY_GATEWAY_API_KEY=\"sk-secret\\\"value\\\\test\""));

    let uninst =
        uninstall_service_for_platform(ServicePlatform::Linux, &home, &state, "liftgate", &runner)
            .unwrap();
    assert!(!uninst.installed);
    assert!(!report.definition_path.exists());
    assert!(!env_path.exists());
}

#[test]
fn macos_launchd_plist_install_status_and_uninstall_roundtrip() {
    let dir = TempTestDir::new("svc-macos");
    let home = dir.path().join("home");
    let state = dir.path().join("state");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&state).unwrap();

    let spec = sample_spec(&home, &state, Some("key&<xml>"));
    let runner = MockRunner::new([
        MockRunner::ok("501"),
        MockRunner::fail(3, "No such process"),
        MockRunner::ok(""),
        MockRunner::ok(""),
        MockRunner::ok("501"),
        MockRunner::ok("state = running\npid = 4242"),
        MockRunner::ok("501"),
        MockRunner::ok(""),
    ]);

    let report = install_service_for_platform(ServicePlatform::MacOs, &spec, &runner).unwrap();
    assert!(report.installed);
    assert!(report.running);
    assert_eq!(report.service_id, "com.liftgate.liftgate");

    let plist = fs::read_to_string(&report.definition_path).unwrap();
    assert!(plist.contains("<string>com.liftgate.liftgate</string>"));
    assert!(plist.contains("<key>AGY_GATEWAY_API_KEY</key>"));
    assert!(plist.contains("<string>key&amp;&lt;xml&gt;</string>"));

    let uninst =
        uninstall_service_for_platform(ServicePlatform::MacOs, &home, &state, "liftgate", &runner)
            .unwrap();
    assert!(!uninst.installed);
    assert!(!report.definition_path.exists());
}

#[test]
fn windows_task_scheduler_install_status_and_uninstall_roundtrip() {
    let dir = TempTestDir::new("svc-win");
    let home = dir.path().join("home");
    let state = dir.path().join("state");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&state).unwrap();

    let spec = sample_spec(&home, &state, Some("win\"secret"));
    let runner = MockRunner::new([
        MockRunner::ok(""),
        MockRunner::ok(""),
        MockRunner::ok("TaskName: \\Liftgate\\liftgate\nStatus: Running\n"),
        MockRunner::ok(""),
        MockRunner::ok(""),
        MockRunner::ok(""),
    ]);

    let report = install_service_for_platform(ServicePlatform::Windows, &spec, &runner).unwrap();
    assert!(report.installed);
    assert!(report.enabled);
    assert!(report.running);
    assert_eq!(report.service_id, "Liftgate\\liftgate");

    let vbs = fs::read_to_string(&report.definition_path).unwrap();
    assert!(
        vbs.contains("shell.Environment(\"PROCESS\")(\"AGY_GATEWAY_API_KEY\") = \"win\"\"secret\"")
    );
    assert!(vbs.contains("serve --listen 127.0.0.1:8787 --ui-listen 127.0.0.1:8788"));
    assert!(vbs.contains(", 0, False"));

    let xml_path = report.env_path.as_ref().expect("task xml written");
    let xml = fs::read_to_string(xml_path).unwrap();
    assert!(xml.contains("<LogonTrigger>"));
    assert!(xml.contains("<Command>wscript.exe</Command>"));

    let uninst = uninstall_service_for_platform(
        ServicePlatform::Windows,
        &home,
        &state,
        "liftgate",
        &runner,
    )
    .unwrap();
    assert!(!uninst.installed);
    assert!(!report.definition_path.exists());
    assert!(!xml_path.exists());
}

#[test]
fn rejects_control_characters_in_api_key() {
    let dir = TempTestDir::new("svc-ctrl");
    let spec = sample_spec(dir.path(), dir.path(), Some("bad\nkey"));
    assert!(matches!(
        render_windows_vbs_launcher(&spec),
        Err(ServiceError::ControlCharInField { field: "api_key" })
    ));
    assert!(matches!(
        render_macos_launchd_plist(&spec),
        Err(ServiceError::ControlCharInField { field: "api_key" })
    ));
    assert!(matches!(
        render_env_file("bad\r\nkey"),
        Err(ServiceError::ControlCharInField { field: "api_key" })
    ));
}
