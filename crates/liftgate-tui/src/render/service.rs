use super::*;
use liftgate_core::service::{
    ServiceReport, ServiceSpec, SystemCommandRunner, clean_path, install_service, resolve_home_dir,
    service_status, uninstall_service,
};

pub fn run_service(state_paths: &StatePaths, args: ServiceArgs) -> Result<(), CliError> {
    let home_dir = resolve_home_dir()?;
    let state_dir = clean_path(state_paths.root());
    let runner = SystemCommandRunner;

    match args.action {
        Some(ServiceCommand::Install(install)) => {
            let json = install.json;
            let report =
                execute_service_install(state_paths, &home_dir, &state_dir, install, &runner)?;
            if json {
                print_json(&report)
            } else {
                render_service_report(&report, "Installed user service")
            }
        }
        Some(ServiceCommand::Uninstall(target)) => {
            let report = uninstall_service(&home_dir, &state_dir, &target.name, &runner)?;
            if target.json {
                print_json(&report)
            } else {
                render_service_report(&report, "Removed user service")
            }
        }
        Some(ServiceCommand::Status(target)) => {
            let report = service_status(&home_dir, &state_dir, &target.name, &runner)?;
            if target.json {
                print_json(&report)
            } else {
                render_service_report(&report, "User service status")
            }
        }
        None => {
            let report = service_status(&home_dir, &state_dir, "liftgate", &runner)?;
            if args.json {
                print_json(&report)
            } else {
                render_service_report(&report, "User service status")
            }
        }
    }
}

fn execute_service_install(
    state_paths: &StatePaths,
    home_dir: &std::path::Path,
    state_dir: &std::path::Path,
    install: ServiceInstallArgs,
    runner: &SystemCommandRunner,
) -> Result<ServiceReport, CliError> {
    let saved_daemon = state_paths.read_daemon()?;
    let defaults = ServeArgs::default();
    let listen = install
        .listen
        .or_else(|| saved_daemon.as_ref().map(|d| d.listen))
        .unwrap_or(defaults.listen);
    let ui_listen = install
        .ui_listen
        .or_else(|| saved_daemon.as_ref().and_then(|d| d.ui_listen));
    let api_key = install
        .api_key
        .or_else(|| saved_daemon.as_ref().and_then(|d| d.api_key.clone()));
    let current_exe = std::env::current_exe().map_err(|source| CliError::StateIo {
        path: PathBuf::from("current_exe"),
        source,
    })?;
    let spec = ServiceSpec {
        service_name: install.name,
        binary_path: clean_path(&current_exe),
        state_dir: state_dir.to_path_buf(),
        home_dir: home_dir.to_path_buf(),
        listen,
        ui_listen,
        api_key,
    };
    install_service(&spec, runner).map_err(CliError::from)
}

fn render_service_report(report: &ServiceReport, title: &str) -> Result<(), CliError> {
    let tone = if report.running {
        Tone::Ok
    } else if report.installed {
        Tone::Warn
    } else {
        Tone::Info
    };
    ui::headline(tone, &format!("{title}: {}", report.service_id));
    ui::kv("Manager", report.manager);
    ui::kv("Definition", &report.definition_path.display().to_string());
    if let Some(env_path) = &report.env_path {
        ui::kv("Config File", &env_path.display().to_string());
    }
    ui::kv("Installed", if report.installed { "yes" } else { "no" });
    ui::kv("Enabled", if report.enabled { "yes" } else { "no" });
    ui::kv("Running", if report.running { "yes" } else { "no" });
    if let Some(detail) = &report.detail {
        ui::kv("Detail", detail);
    }
    Ok(())
}

fn print_json(report: &ServiceReport) -> Result<(), CliError> {
    let serialized = serde_json::to_string_pretty(report).unwrap_or_else(|_| "{}".to_owned());
    println!("{serialized}");
    Ok(())
}
