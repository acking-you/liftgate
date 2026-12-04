//! Cross-platform OS user-level background service management for Liftgate
//! (`systemd --user` on Linux, `launchd` LaunchAgents on macOS, and Windows Task Scheduler).
//!
//! All installs target the current user's session so no root or UAC elevation is required,
//! and optional gateway API keys are written only to owner-private service/launcher files
//! rather than passed on command-line arguments.

#![forbid(unsafe_code)]

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Serialize;
use thiserror::Error;
use uuid::Uuid;

const MAX_COMMAND_OUTPUT_BYTES: usize = 64 * 1024;
const MAX_SERVICE_NAME_LEN: usize = 48;

/// Target operating system service manager.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ServicePlatform {
    Windows,
    MacOs,
    Linux,
}

impl ServicePlatform {
    /// Returns the host OS service manager platform.
    #[must_use]
    pub const fn current() -> Self {
        if cfg!(target_os = "windows") {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            Self::Linux
        }
    }

    /// Human-readable backend name for status reports.
    #[must_use]
    pub const fn manager_name(self) -> &'static str {
        match self {
            Self::Windows => "Windows Task Scheduler",
            Self::MacOs => "launchd (LaunchAgent)",
            Self::Linux => "systemd --user",
        }
    }
}

/// Desired OS service registration configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceSpec {
    pub service_name: String,
    pub binary_path: PathBuf,
    pub state_dir: PathBuf,
    pub home_dir: PathBuf,
    pub listen: SocketAddr,
    pub ui_listen: Option<SocketAddr>,
    pub api_key: Option<String>,
}

/// Structured status snapshot returned by `install`, `uninstall`, and `status`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ServiceReport {
    pub platform: ServicePlatform,
    pub manager: &'static str,
    pub service_name: String,
    pub service_id: String,
    pub definition_path: PathBuf,
    pub env_path: Option<PathBuf>,
    pub installed: bool,
    pub enabled: bool,
    pub running: bool,
    pub detail: Option<String>,
}

/// Typed failures produced while validating, rendering, or managing an OS service.
#[derive(Debug, Error)]
pub enum ServiceError {
    #[error(
        "invalid service name `{name}`: must be 1..={max_len} ASCII letters, digits, `-`, or `_` starting with a letter or digit"
    )]
    InvalidServiceName { name: String, max_len: usize },

    #[error("field `{field}` must not contain NUL, newline, or control characters")]
    ControlCharInField { field: &'static str },

    #[error("cannot determine home directory to locate user service definitions")]
    MissingHomeDir,

    #[error("failed to write service definition at `{path}`")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("service manager command `{program}` failed (exit {code:?}): {detail}")]
    CommandFailed {
        program: String,
        code: Option<i32>,
        detail: String,
    },
}

/// Outcome of an external service-manager CLI invocation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandOutput {
    pub success: bool,
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// Abstraction over external service-manager processes (`systemctl`, `launchctl`, `schtasks`).
pub trait CommandRunner {
    fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput, ServiceError>;
}

/// Default process runner executing real OS service-manager commands.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemCommandRunner;

impl CommandRunner for SystemCommandRunner {
    fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput, ServiceError> {
        let out = Command::new(program)
            .args(args)
            .output()
            .map_err(|source| ServiceError::Io {
                path: PathBuf::from(program),
                source,
            })?;
        Ok(CommandOutput {
            success: out.status.success(),
            code: out.status.code(),
            stdout: lossy_bounded(&out.stdout),
            stderr: lossy_bounded(&out.stderr),
        })
    }
}

fn lossy_bounded(bytes: &[u8]) -> String {
    let slice = bytes.get(..MAX_COMMAND_OUTPUT_BYTES).unwrap_or(bytes);
    String::from_utf8_lossy(slice).trim().to_owned()
}

/// Validates a user-chosen service identifier (`liftgate` by default).
pub fn validate_service_name(name: &str) -> Result<String, ServiceError> {
    let trimmed = name.trim();
    let valid = !trimmed.is_empty()
        && trimmed.len() <= MAX_SERVICE_NAME_LEN
        && trimmed
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if valid {
        Ok(trimmed.to_owned())
    } else {
        Err(ServiceError::InvalidServiceName {
            name: name.to_owned(),
            max_len: MAX_SERVICE_NAME_LEN,
        })
    }
}

fn validate_no_control_chars(field: &'static str, value: &str) -> Result<(), ServiceError> {
    if value.chars().any(char::is_control) {
        Err(ServiceError::ControlCharInField { field })
    } else {
        Ok(())
    }
}

/// Resolves the current user's home directory across Unix (`HOME`) and Windows (`USERPROFILE`).
pub fn resolve_home_dir() -> Result<PathBuf, ServiceError> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or(ServiceError::MissingHomeDir)
}

/// Canonicalizes `path` cleanly without Windows `\\?\` verbatim prefixes when possible.
#[must_use]
pub fn clean_path(path: &Path) -> PathBuf {
    dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Returns the service definition path and identifier for `platform`.
pub fn service_paths(
    platform: ServicePlatform,
    home_dir: &Path,
    state_dir: &Path,
    service_name: &str,
) -> Result<(String, PathBuf, Option<PathBuf>), ServiceError> {
    let name = validate_service_name(service_name)?;
    match platform {
        ServicePlatform::Linux => {
            let service_id = format!("{name}.service");
            let unit_path = home_dir
                .join(".config")
                .join("systemd")
                .join("user")
                .join(&service_id);
            let env_path = state_dir.join("service").join(format!("{name}.env"));
            Ok((service_id, unit_path, Some(env_path)))
        }
        ServicePlatform::MacOs => {
            let label = format!("com.liftgate.{name}");
            let plist_path = home_dir
                .join("Library")
                .join("LaunchAgents")
                .join(format!("{label}.plist"));
            Ok((label, plist_path, None))
        }
        ServicePlatform::Windows => {
            let task_name = format!("Liftgate\\{name}");
            let vbs_path = state_dir.join("service").join(format!("{name}.vbs"));
            let xml_path = state_dir.join("service").join(format!("{name}.task.xml"));
            Ok((task_name, vbs_path, Some(xml_path)))
        }
    }
}

/// Renders a Linux `systemd --user` service unit file for `spec`.
pub fn render_linux_systemd_unit(
    spec: &ServiceSpec,
    env_file: Option<&Path>,
) -> Result<String, ServiceError> {
    let name = validate_service_name(&spec.service_name)?;
    let bin = clean_path(&spec.binary_path);
    let state_dir = clean_path(&spec.state_dir);
    let bin_str = bin.to_string_lossy();
    let state_str = state_dir.to_string_lossy();
    validate_no_control_chars("binary_path", &bin_str)?;
    validate_no_control_chars("state_dir", &state_str)?;

    let mut exec = format!(
        "{} --state-dir {} serve --listen {}",
        quote_systemd_arg(&bin_str),
        quote_systemd_arg(&state_str),
        spec.listen
    );
    if let Some(ui) = spec.ui_listen {
        exec.push_str(&format!(" --ui-listen {ui}"));
    }

    let mut unit = format!(
        "[Unit]\n\
         Description=Liftgate AI Gateway ({name})\n\
         After=network-online.target\n\n\
         [Service]\n\
         Type=simple\n\
         ExecStart={exec}\n"
    );
    if let Some(env_path) = env_file {
        let env_str = clean_path(env_path).to_string_lossy().into_owned();
        validate_no_control_chars("env_path", &env_str)?;
        unit.push_str(&format!(
            "EnvironmentFile={}\n",
            quote_systemd_arg(&env_str)
        ));
    }
    unit.push_str(
        "Restart=on-failure\n\
         RestartSec=3\n\n\
         [Install]\n\
         WantedBy=default.target\n",
    );
    Ok(unit)
}

/// Renders an environment file containing the optional `AGY_GATEWAY_API_KEY`.
pub fn render_env_file(api_key: &str) -> Result<String, ServiceError> {
    validate_no_control_chars("api_key", api_key)?;
    let mut escaped = String::with_capacity(api_key.len());
    for ch in api_key.chars() {
        if matches!(ch, '\\' | '"') {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    Ok(format!("AGY_GATEWAY_API_KEY=\"{escaped}\"\n"))
}

/// Renders a macOS `launchd` LaunchAgent property list XML for `spec`.
pub fn render_macos_launchd_plist(spec: &ServiceSpec) -> Result<String, ServiceError> {
    let name = validate_service_name(&spec.service_name)?;
    let label = format!("com.liftgate.{name}");
    let bin = clean_path(&spec.binary_path);
    let state_dir = clean_path(&spec.state_dir);
    let bin_str = bin.to_string_lossy();
    let state_str = state_dir.to_string_lossy();
    validate_no_control_chars("binary_path", &bin_str)?;
    validate_no_control_chars("state_dir", &state_str)?;

    let logs_dir = state_dir.join("logs");
    let stdout_log = logs_dir.join(format!("service-{name}.stdout.log"));
    let stderr_log = logs_dir.join(format!("service-{name}.stderr.log"));

    let mut program_args = vec![
        bin_str.into_owned(),
        "--state-dir".to_owned(),
        state_str.into_owned(),
        "serve".to_owned(),
        "--listen".to_owned(),
        spec.listen.to_string(),
    ];
    if let Some(ui) = spec.ui_listen {
        program_args.push("--ui-listen".to_owned());
        program_args.push(ui.to_string());
    }

    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n",
    );
    out.push_str(&format!(
        "  <key>Label</key>\n  <string>{}</string>\n",
        escape_xml(&label)
    ));
    out.push_str("  <key>ProgramArguments</key>\n  <array>\n");
    for arg in &program_args {
        out.push_str(&format!("    <string>{}</string>\n", escape_xml(arg)));
    }
    out.push_str("  </array>\n");
    if let Some(key) = spec.api_key.as_deref().filter(|k| !k.is_empty()) {
        validate_no_control_chars("api_key", key)?;
        out.push_str(
            "  <key>EnvironmentVariables</key>\n  <dict>\n    <key>AGY_GATEWAY_API_KEY</key>\n",
        );
        out.push_str(&format!("    <string>{}</string>\n", escape_xml(key)));
        out.push_str("  </dict>\n");
    }
    out.push_str("  <key>RunAtLoad</key>\n  <true/>\n");
    out.push_str(
        "  <key>KeepAlive</key>\n  <dict>\n    <key>SuccessfulExit</key>\n    <false/>\n  </dict>\n",
    );
    out.push_str(&format!(
        "  <key>StandardOutPath</key>\n  <string>{}</string>\n",
        escape_xml(&stdout_log.to_string_lossy())
    ));
    out.push_str(&format!(
        "  <key>StandardErrorPath</key>\n  <string>{}</string>\n",
        escape_xml(&stderr_log.to_string_lossy())
    ));
    out.push_str("</dict>\n</plist>\n");
    Ok(out)
}

/// Renders a hidden VBScript launcher for Windows Task Scheduler (`wscript.exe`).
///
/// Using `WshShell.Run(..., 0, False)` avoids flashing a console window on user logon and keeps
/// any configured `AGY_GATEWAY_API_KEY` out of process command-line arguments.
pub fn render_windows_vbs_launcher(spec: &ServiceSpec) -> Result<String, ServiceError> {
    let _ = validate_service_name(&spec.service_name)?;
    let bin = clean_path(&spec.binary_path);
    let state_dir = clean_path(&spec.state_dir);
    let bin_str = bin.to_string_lossy();
    let state_str = state_dir.to_string_lossy();
    validate_no_control_chars("binary_path", &bin_str)?;
    validate_no_control_chars("state_dir", &state_str)?;

    let mut cmd_line = format!(
        "\"{}\" --state-dir \"{}\" serve --listen {}",
        bin_str, state_str, spec.listen
    );
    if let Some(ui) = spec.ui_listen {
        cmd_line.push_str(&format!(" --ui-listen {ui}"));
    }

    let mut script = String::from("Set shell = CreateObject(\"WScript.Shell\")\n");
    if let Some(key) = spec.api_key.as_deref().filter(|k| !k.is_empty()) {
        validate_no_control_chars("api_key", key)?;
        script.push_str(&format!(
            "shell.Environment(\"PROCESS\")(\"AGY_GATEWAY_API_KEY\") = \"{}\"\n",
            escape_vbs_string(key)
        ));
    }
    script.push_str(&format!(
        "shell.Run \"{}\", 0, False\n",
        escape_vbs_string(&cmd_line)
    ));
    Ok(script)
}

/// Renders a Windows Task Scheduler v1.2 XML import definition pointing at `vbs_path`.
pub fn render_windows_schtask_xml(vbs_path: &Path) -> Result<String, ServiceError> {
    let vbs_str = clean_path(vbs_path).to_string_lossy().into_owned();
    validate_no_control_chars("vbs_path", &vbs_str)?;
    let escaped_args = escape_xml(&format!("//B //Nologo \"{}\"", vbs_str));
    Ok(format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\n\
           <Triggers>\n\
             <LogonTrigger>\n\
               <Enabled>true</Enabled>\n\
             </LogonTrigger>\n\
           </Triggers>\n\
           <Settings>\n\
             <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>\n\
             <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\n\
             <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>\n\
             <AllowHardTerminate>false</AllowHardTerminate>\n\
             <StartWhenAvailable>true</StartWhenAvailable>\n\
             <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>\n\
             <AllowStartOnDemand>true</AllowStartOnDemand>\n\
             <Enabled>true</Enabled>\n\
             <Hidden>true</Hidden>\n\
             <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>\n\
             <Priority>7</Priority>\n\
           </Settings>\n\
           <Actions Context=\"Author\">\n\
             <Exec>\n\
               <Command>wscript.exe</Command>\n\
               <Arguments>{escaped_args}</Arguments>\n\
             </Exec>\n\
           </Actions>\n\
         </Task>\n"
    ))
}

/// Installs and starts the OS user service for `spec` on the host platform.
pub fn install_service(
    spec: &ServiceSpec,
    runner: &impl CommandRunner,
) -> Result<ServiceReport, ServiceError> {
    install_service_for_platform(ServicePlatform::current(), spec, runner)
}

/// Installs and starts the OS user service for `spec` targeting an explicit `platform`.
pub fn install_service_for_platform(
    platform: ServicePlatform,
    spec: &ServiceSpec,
    runner: &impl CommandRunner,
) -> Result<ServiceReport, ServiceError> {
    let name = validate_service_name(&spec.service_name)?;
    let (service_id, def_path, extra_path) =
        service_paths(platform, &spec.home_dir, &spec.state_dir, &name)?;

    match platform {
        ServicePlatform::Linux => {
            let env_file = if let Some(key) = spec.api_key.as_deref().filter(|k| !k.is_empty()) {
                let env_path = extra_path.as_ref().ok_or(ServiceError::MissingHomeDir)?;
                let content = render_env_file(key)?;
                write_atomic(env_path, content.as_bytes(), true)?;
                Some(env_path.as_path())
            } else {
                if let Some(env_path) = extra_path.as_ref() {
                    let _ = fs::remove_file(env_path);
                }
                None
            };
            let unit_text = render_linux_systemd_unit(spec, env_file)?;
            write_atomic(&def_path, unit_text.as_bytes(), false)?;
            run_checked(runner, "systemctl", &["--user", "daemon-reload"])?;
            run_checked(
                runner,
                "systemctl",
                &["--user", "enable", "--now", &service_id],
            )?;
        }
        ServicePlatform::MacOs => {
            let logs_dir = clean_path(&spec.state_dir).join("logs");
            fs::create_dir_all(&logs_dir).map_err(|source| ServiceError::Io {
                path: logs_dir,
                source,
            })?;
            let plist_text = render_macos_launchd_plist(spec)?;
            let has_secret = spec.api_key.as_deref().is_some_and(|k| !k.is_empty());
            write_atomic(&def_path, plist_text.as_bytes(), has_secret)?;
            let uid = resolve_unix_uid(runner)?;
            let domain = format!("gui/{uid}");
            let target = format!("{domain}/{service_id}");
            let _ = runner.run("launchctl", &["bootout", &target]);
            let plist_str = def_path.to_string_lossy().into_owned();
            run_checked(runner, "launchctl", &["bootstrap", &domain, &plist_str])?;
            let _ = runner.run("launchctl", &["kickstart", "-k", &target]);
        }
        ServicePlatform::Windows => {
            let xml_path = extra_path.as_ref().ok_or(ServiceError::MissingHomeDir)?;
            let vbs_text = render_windows_vbs_launcher(spec)?;
            write_atomic(&def_path, vbs_text.as_bytes(), true)?;
            let xml_text = render_windows_schtask_xml(&def_path)?;
            write_atomic(xml_path, xml_text.as_bytes(), true)?;
            let xml_str = xml_path.to_string_lossy().into_owned();
            run_checked(
                runner,
                "schtasks.exe",
                &["/Create", "/TN", &service_id, "/XML", &xml_str, "/F"],
            )?;
            run_checked(runner, "schtasks.exe", &["/Run", "/TN", &service_id])?;
        }
    }

    status_for_platform(platform, &spec.home_dir, &spec.state_dir, &name, runner)
}

/// Stops and removes the OS user service for `service_name` on the host platform.
pub fn uninstall_service(
    home_dir: &Path,
    state_dir: &Path,
    service_name: &str,
    runner: &impl CommandRunner,
) -> Result<ServiceReport, ServiceError> {
    uninstall_service_for_platform(
        ServicePlatform::current(),
        home_dir,
        state_dir,
        service_name,
        runner,
    )
}

/// Stops and removes the OS user service for `service_name` targeting `platform`.
pub fn uninstall_service_for_platform(
    platform: ServicePlatform,
    home_dir: &Path,
    state_dir: &Path,
    service_name: &str,
    runner: &impl CommandRunner,
) -> Result<ServiceReport, ServiceError> {
    let name = validate_service_name(service_name)?;
    let (service_id, def_path, extra_path) = service_paths(platform, home_dir, state_dir, &name)?;

    match platform {
        ServicePlatform::Linux => {
            if def_path.exists() {
                let _ = runner.run("systemctl", &["--user", "disable", "--now", &service_id]);
                remove_file_if_present(&def_path)?;
                let _ = runner.run("systemctl", &["--user", "daemon-reload"]);
            }
            if let Some(env_path) = extra_path.as_ref() {
                remove_file_if_present(env_path)?;
            }
        }
        ServicePlatform::MacOs => {
            if def_path.exists() {
                if let Ok(uid) = resolve_unix_uid(runner) {
                    let target = format!("gui/{uid}/{service_id}");
                    let _ = runner.run("launchctl", &["bootout", &target]);
                }
                remove_file_if_present(&def_path)?;
            }
        }
        ServicePlatform::Windows => {
            let _ = runner.run("schtasks.exe", &["/End", "/TN", &service_id]);
            let query = runner.run("schtasks.exe", &["/Query", "/TN", &service_id]);
            if query.as_ref().is_ok_and(|out| out.success) {
                run_checked(
                    runner,
                    "schtasks.exe",
                    &["/Delete", "/TN", &service_id, "/F"],
                )?;
            }
            remove_file_if_present(&def_path)?;
            if let Some(xml_path) = extra_path.as_ref() {
                remove_file_if_present(xml_path)?;
            }
        }
    }

    Ok(ServiceReport {
        platform,
        manager: platform.manager_name(),
        service_name: name,
        service_id,
        definition_path: def_path,
        env_path: extra_path.filter(|p| p.exists()),
        installed: false,
        enabled: false,
        running: false,
        detail: Some("Service uninstalled.".to_owned()),
    })
}

/// Inspects installation, enablement, and active run state of `service_name` on the host OS.
pub fn service_status(
    home_dir: &Path,
    state_dir: &Path,
    service_name: &str,
    runner: &impl CommandRunner,
) -> Result<ServiceReport, ServiceError> {
    status_for_platform(
        ServicePlatform::current(),
        home_dir,
        state_dir,
        service_name,
        runner,
    )
}

/// Inspects service status on an explicit `platform`.
pub fn status_for_platform(
    platform: ServicePlatform,
    home_dir: &Path,
    state_dir: &Path,
    service_name: &str,
    runner: &impl CommandRunner,
) -> Result<ServiceReport, ServiceError> {
    let name = validate_service_name(service_name)?;
    let (service_id, def_path, extra_path) = service_paths(platform, home_dir, state_dir, &name)?;
    let env_path = extra_path.filter(|p| p.exists());

    let (installed, enabled, running, detail) = match platform {
        ServicePlatform::Linux => {
            let file_exists = def_path.exists();
            if !file_exists {
                (false, false, false, None)
            } else {
                let active_out = runner.run("systemctl", &["--user", "is-active", &service_id])?;
                let enabled_out =
                    runner.run("systemctl", &["--user", "is-enabled", &service_id])?;
                let running = active_out.stdout.eq_ignore_ascii_case("active");
                let enabled = enabled_out.stdout.eq_ignore_ascii_case("enabled");
                let detail = if !active_out.stdout.is_empty() {
                    Some(active_out.stdout)
                } else if !active_out.stderr.is_empty() {
                    Some(active_out.stderr)
                } else {
                    None
                };
                (true, enabled, running, detail)
            }
        }
        ServicePlatform::MacOs => {
            let file_exists = def_path.exists();
            if !file_exists {
                (false, false, false, None)
            } else {
                let running = if let Ok(uid) = resolve_unix_uid(runner) {
                    let target = format!("gui/{uid}/{service_id}");
                    let print_out = runner.run("launchctl", &["print", &target])?;
                    print_out.success && print_out.stdout.contains("state = running")
                } else {
                    false
                };
                (
                    true,
                    true,
                    running,
                    Some(if running { "running" } else { "loaded" }.to_owned()),
                )
            }
        }
        ServicePlatform::Windows => {
            let q = runner.run(
                "schtasks.exe",
                &["/Query", "/TN", &service_id, "/FO", "LIST"],
            )?;
            if !q.success {
                (def_path.exists(), false, false, None)
            } else {
                let status_line = q
                    .stdout
                    .lines()
                    .find_map(|line| {
                        let (_, val) = line.split_once(':')?;
                        let trimmed = val.trim();
                        if line.trim_start().to_ascii_lowercase().starts_with("status") {
                            Some(trimmed.to_owned())
                        } else {
                            None
                        }
                    })
                    .unwrap_or_default();
                let lower = status_line.to_ascii_lowercase();
                let running = lower.contains("running") || status_line.contains("正在运行");
                let disabled = lower.contains("disabled") || status_line.contains("禁用");
                (
                    true,
                    !disabled,
                    running,
                    (!status_line.is_empty()).then_some(status_line),
                )
            }
        }
    };

    Ok(ServiceReport {
        platform,
        manager: platform.manager_name(),
        service_name: name,
        service_id,
        definition_path: def_path,
        env_path,
        installed,
        enabled,
        running,
        detail,
    })
}

fn run_checked(
    runner: &impl CommandRunner,
    program: &str,
    args: &[&str],
) -> Result<CommandOutput, ServiceError> {
    let out = runner.run(program, args)?;
    if out.success {
        Ok(out)
    } else {
        let detail = if out.stderr.is_empty() {
            out.stdout
        } else {
            out.stderr
        };
        Err(ServiceError::CommandFailed {
            program: program.to_owned(),
            code: out.code,
            detail,
        })
    }
}

fn resolve_unix_uid(runner: &impl CommandRunner) -> Result<u32, ServiceError> {
    let out = run_checked(runner, "id", &["-u"])?;
    out.stdout
        .trim()
        .parse::<u32>()
        .map_err(|_| ServiceError::CommandFailed {
            program: "id".to_owned(),
            code: out.code,
            detail: format!("unexpected uid output: `{}`", out.stdout),
        })
}

fn quote_systemd_arg(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '%' => out.push_str("%%"),
            '$' => out.push_str("$$"),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

fn escape_xml(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn escape_vbs_string(raw: &str) -> String {
    raw.replace('"', "\"\"")
}

fn remove_file_if_present(path: &Path) -> Result<(), ServiceError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(ServiceError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

fn write_atomic(path: &Path, bytes: &[u8], _private: bool) -> Result<(), ServiceError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|source| ServiceError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("service");
    let tmp_path = path.with_file_name(format!(".{file_name}.{}.tmp", Uuid::new_v4()));
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    if _private {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let write_res = (|| -> Result<(), std::io::Error> {
        let mut f = opts.open(&tmp_path)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(source) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(ServiceError::Io {
            path: tmp_path,
            source,
        });
    }
    #[cfg(windows)]
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp_path, path).map_err(|source| {
        let _ = fs::remove_file(&tmp_path);
        ServiceError::Io {
            path: path.to_path_buf(),
            source,
        }
    })?;
    Ok(())
}

#[cfg(test)]
mod tests;
