use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use uuid::Uuid;

use super::*;

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new() -> Result<Self, std::io::Error> {
        let path = std::env::temp_dir().join(format!("liftgate-au-crate-{}", Uuid::new_v4()));
        fs::create_dir_all(&path)?;
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[test]
fn default_switches_enable_lg_and_agy_while_harnesses_remain_disabled() {
    let switches = FleetSwitchSnapshot::default();
    assert!(switches.is_enabled(AutoUpdateTarget::Liftgate));
    assert!(switches.is_enabled(AutoUpdateTarget::Agy));
    assert!(!switches.is_enabled(AutoUpdateTarget::Codex));
    assert!(!switches.is_enabled(AutoUpdateTarget::Claude));
    assert!(!switches.is_enabled(AutoUpdateTarget::Opencode));
    assert!(!switches.is_enabled(AutoUpdateTarget::Omp));
    assert_eq!(switches.interval_mins.get(), 30);
}

#[test]
fn extract_clean_version_token_handles_all_supported_cli_formats() {
    assert_eq!(
        extract_clean_version_token("2.1.326 (Claude Code)").as_deref(),
        Some("2.1.326")
    );
    assert_eq!(
        extract_clean_version_token("codex-cli 0.171.0").as_deref(),
        Some("0.171.0")
    );
    assert_eq!(
        extract_clean_version_token("omp/19.2.1").as_deref(),
        Some("19.2.1")
    );
    assert_eq!(
        extract_clean_version_token("opencode v2.3.1\n").as_deref(),
        Some("2.3.1")
    );
}

#[test]
fn parse_target_selection_resolves_aliases_and_rejects_unknown_names() {
    let parsed = parse_target_selection(
        &[
            "lg".to_owned(),
            "cx".to_owned(),
            "omp".to_owned(),
            "pi-agent".to_owned(),
            "deepseek-harness".to_owned(),
        ],
        false,
    )
    .unwrap();
    assert_eq!(
        parsed,
        vec![
            AutoUpdateTarget::Liftgate,
            AutoUpdateTarget::Codex,
            AutoUpdateTarget::Omp,
            AutoUpdateTarget::Pi,
            AutoUpdateTarget::Dsh,
        ]
    );
    let all = parse_target_selection(&[], true).unwrap();
    assert_eq!(all.len(), 8);
    assert!(parse_target_selection(&["nonexistent".to_owned()], false).is_err());
    assert_eq!(
        parse_target_selection(&[], false),
        Err(TargetSelectionError::EmptySelection)
    );
}

#[test]
fn ledger_roundtrip_persists_updated_versions_and_notes() {
    let tmp = TempDir::new().unwrap();
    let ledger_path = tmp.path().join("auto-update-state.json");
    let res = SingleTargetRunResult {
        target: AutoUpdateTarget::Liftgate,
        status: AutoUpdateLastOutcome::Updated,
        previous_version: Some("0.2.22".to_owned()),
        current_version: Some("0.2.23".to_owned()),
        latest_version: Some("0.2.23".to_owned()),
        note: "auto-updated v0.2.22 -> v0.2.23".to_owned(),
    };
    let written = persist_target_result_file(&ledger_path, &res, 1_700_000_000_000).unwrap();
    assert_eq!(
        written
            .targets
            .get(&AutoUpdateTarget::Liftgate)
            .and_then(|r| r.last_updated_to.as_deref()),
        Some("0.2.23")
    );
    let reloaded = read_ledger_file(&ledger_path).unwrap();
    assert_eq!(reloaded.targets, written.targets);
}

#[cfg(unix)]
#[tokio::test]
async fn supervised_harness_command_captures_version_upgrade() {
    use liftgate_harness::ResolvedCommand;
    use std::os::unix::fs::PermissionsExt as _;

    let tmp = TempDir::new().unwrap();
    let ver_file = tmp.path().join("ver.txt");
    fs::write(&ver_file, "0.9.1\n").unwrap();
    let mock_bin = tmp.path().join("mock-codex");
    let script = format!(
        "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then\n  printf 'codex-cli %s\\n' \"$(cat '{}')\"\n  exit 0\nfi\nif [ \"$1\" = \"update\" ]; then\n  printf '0.9.2\\n' > '{}'\n  printf 'Updated mock-codex to 0.9.2\\n'\n  exit 0\nfi\nexit 1\n",
        ver_file.display(),
        ver_file.display()
    );
    fs::write(&mock_bin, script).unwrap();
    let mut perms = fs::metadata(&mock_bin).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&mock_bin, perms).unwrap();

    let resolved = ResolvedCommand {
        program: mock_bin,
        prefix_args: Vec::new(),
    };
    let sup = DefaultChildSupervisor;
    let (_stop_tx, stop_rx) = watch::channel(false);
    let v1 = probe_resolved_command_version(&resolved, &sup).await;
    assert_eq!(v1.as_deref(), Some("0.9.1"));

    let out = run_supervised_resolved_command(
        &resolved,
        &["update"],
        Duration::from_secs(10),
        &sup,
        &stop_rx,
    )
    .await
    .unwrap();
    assert!(out.contains("0.9.2"));

    let v2 = probe_resolved_command_version(&resolved, &sup).await;
    assert_eq!(v2.as_deref(), Some("0.9.2"));
}

struct MockBackend {
    settings_path: PathBuf,
    ledger_path: PathBuf,
    busy: AtomicBool,
    interrupt: AtomicBool,
    lg_checks: AtomicUsize,
    agy_checks: AtomicUsize,
    handoffs: AtomicUsize,
    summaries: Mutex<Vec<AutoUpdateTelemetrySummary>>,
}

impl FleetUpdateBackend for MockBackend {
    fn settings_file(&self) -> &Path {
        &self.settings_path
    }

    fn ledger_file(&self) -> &Path {
        &self.ledger_path
    }

    fn read_switches(&self) -> FleetSwitchSnapshot {
        FleetSwitchSnapshot::default()
    }

    fn sync_agy_auto_update_flag(&self, _enabled: bool) {}

    fn evaluate_idle_gate(&self, _opts: &FleetAutoUpdateOptions) -> IdleGateEvaluation {
        if self.busy.load(Ordering::SeqCst) {
            IdleGateEvaluation::Busy("1 active HTTP turn(s) in flight".to_owned())
        } else {
            IdleGateEvaluation::Idle
        }
    }

    fn publish_summary(&self, summary: AutoUpdateTelemetrySummary) {
        if let Ok(mut guard) = self.summaries.lock() {
            guard.push(summary);
        }
    }

    fn child_supervisor(&self) -> &dyn ChildGroupSupervisor {
        &DefaultChildSupervisor
    }

    fn update_proxy(&self, _target: AutoUpdateTarget) -> Option<ProxyUrl> {
        None
    }

    async fn probe_lg_and_agy(
        &self,
        _switches: FleetSwitchSnapshot,
    ) -> (ProbedTargetInfo, ProbedTargetInfo) {
        (
            ProbedTargetInfo {
                binary_path: Some("/usr/local/bin/lg".to_owned()),
                installed_version: Some("0.2.22".to_owned()),
            },
            ProbedTargetInfo {
                binary_path: Some("/usr/local/bin/agy".to_owned()),
                installed_version: Some("1.0.0".to_owned()),
            },
        )
    }

    async fn run_idle_lg_pass(
        &self,
        _opts: &FleetAutoUpdateOptions,
        _stop_rx: &watch::Receiver<bool>,
    ) -> (SingleTargetRunResult, Option<PathBuf>) {
        self.lg_checks.fetch_add(1, Ordering::SeqCst);
        (
            SingleTargetRunResult {
                target: AutoUpdateTarget::Liftgate,
                status: AutoUpdateLastOutcome::Updated,
                previous_version: Some("0.2.22".to_owned()),
                current_version: Some("0.2.23".to_owned()),
                latest_version: Some("0.2.23".to_owned()),
                note: "auto-updated v0.2.22 -> v0.2.23 (daemon respawned)".to_owned(),
            },
            Some(PathBuf::from("/usr/local/bin/liftgate")),
        )
    }

    async fn run_idle_agy_pass(&self, _opts: &FleetAutoUpdateOptions) -> SingleTargetRunResult {
        self.agy_checks.fetch_add(1, Ordering::SeqCst);
        if self.interrupt.swap(false, Ordering::SeqCst) {
            self.busy.store(true, Ordering::SeqCst);
        }
        SingleTargetRunResult {
            target: AutoUpdateTarget::Agy,
            status: AutoUpdateLastOutcome::UpToDate,
            previous_version: Some("1.0.0".to_owned()),
            current_version: Some("1.0.0".to_owned()),
            latest_version: Some("1.0.0".to_owned()),
            note: "up to date".to_owned(),
        }
    }

    fn handoff_self_upgrade(
        &self,
        _new_liftgate_exe: &Path,
        stop_tx: &watch::Sender<bool>,
    ) -> Result<(), String> {
        self.handoffs.fetch_add(1, Ordering::SeqCst);
        let _ = stop_tx.send(true);
        Ok(())
    }
}

#[tokio::test(start_paused = true)]
async fn scheduler_strictly_skips_checks_while_busy_then_sweeps_and_respawns_when_idle() {
    let tmp = TempDir::new().unwrap();
    let backend = MockBackend {
        settings_path: tmp.path().join("settings.json"),
        ledger_path: tmp.path().join("auto-update-state.json"),
        busy: AtomicBool::new(true),
        interrupt: AtomicBool::new(true),
        lg_checks: AtomicUsize::new(0),
        agy_checks: AtomicUsize::new(0),
        handoffs: AtomicUsize::new(0),
        summaries: Mutex::new(Vec::new()),
    };
    let opts = FleetAutoUpdateOptions {
        initial_delay: Duration::from_secs(10),
        interval_override: Some(Duration::from_secs(30)),
        defer_retry: Duration::from_secs(15),
        empty_pool_cooldown_ms: 0,
        warm_pool_cooldown_ms: 0,
        agy_manifest_base_url: None,
    };
    let (stop, _) = watch::channel(false);
    let overrides = AutoUpdateCliOverrides::default();

    let mut fleet = Fleet::default();
    let busy = fleet.sweep(&backend, overrides, &stop, &opts).await;
    assert_eq!(busy.status, SweepStatus::DeferredBusy);
    assert!(busy.reason.is_some());
    assert!(
        fleet.initialized,
        "the first sweep reads versions even while busy"
    );
    assert_eq!(backend.agy_checks.load(Ordering::SeqCst), 0);
    assert_eq!(backend.lg_checks.load(Ordering::SeqCst), 0);
    assert_eq!(backend.handoffs.load(Ordering::SeqCst), 0);

    // A new session after AGY prevents the LG upgrade and handoff.
    backend.busy.store(false, Ordering::SeqCst);
    let partial = fleet.sweep(&backend, overrides, &stop, &opts).await;
    assert_eq!(partial.status, SweepStatus::DeferredBusy);
    let outcomes: Vec<_> = partial
        .targets
        .iter()
        .map(|t| (t.target, t.outcome))
        .collect();
    assert_eq!(outcomes, [(AutoUpdateTarget::Agy, TargetOutcome::UpToDate)]);
    assert_eq!(backend.lg_checks.load(Ordering::SeqCst), 0);
    assert_eq!(backend.handoffs.load(Ordering::SeqCst), 0);
    backend.busy.store(false, Ordering::SeqCst);
    let result = fleet.sweep(&backend, overrides, &stop, &opts).await;
    assert_eq!(result.status, SweepStatus::Target(TargetOutcome::Updated));
    assert_eq!(result.targets.len(), 2);
    assert_eq!(backend.agy_checks.load(Ordering::SeqCst), 2);
    assert_eq!(backend.lg_checks.load(Ordering::SeqCst), 1);
    assert_eq!(backend.handoffs.load(Ordering::SeqCst), 1);

    let ledger = read_ledger_file(&backend.ledger_path).unwrap();
    assert_eq!(
        ledger
            .targets
            .get(&AutoUpdateTarget::Liftgate)
            .map(|r| r.last_status),
        Some(AutoUpdateLastOutcome::Updated)
    );
}

#[test]
fn a_sweep_keeps_the_updater_note_only_for_failures() {
    let mut report = SweepReport::default();
    report.push(AutoUpdateTarget::Agy, TargetOutcome::UpToDate, "up to date");
    report.push(
        AutoUpdateTarget::Codex,
        TargetOutcome::Failed,
        "npm exited with status 1",
    );
    assert_eq!(report.status, SweepStatus::Target(TargetOutcome::Failed));
    let notes: Vec<_> = report.targets.iter().map(|t| t.note.as_deref()).collect();
    assert_eq!(notes, [None, Some("npm exited with status 1")]);
}

#[test]
fn rows_call_a_target_missing_only_after_it_was_probed() {
    let switches = FleetSwitchSnapshot::default();
    let ledger = AutoUpdateLedger::default();
    let row = |probed: Option<&[ProbedTargetInfo; AutoUpdateTarget::ALL.len()]>| {
        build_target_telemetry_rows(switches, &ledger, probed, AutoUpdateCliOverrides::default())
            .into_iter()
            .find(|row| row.target == AutoUpdateTarget::Codex)
            .map(|row| row.last_status)
    };
    // Before the first sweep reads versions, a never-checked CLI is not called missing.
    assert_eq!(row(None), Some(AutoUpdateLastOutcome::NeverChecked));
    let probed: [ProbedTargetInfo; AutoUpdateTarget::ALL.len()] = Default::default();
    assert_eq!(
        row(Some(&probed)),
        Some(AutoUpdateLastOutcome::NotInstalled)
    );

    // A start flag pins lg and agy; the rows say so.
    let pinned = build_target_telemetry_rows(
        switches,
        &ledger,
        None,
        AutoUpdateCliOverrides {
            lg: Some(false),
            agy: None,
        },
    );
    assert!(
        pinned
            .iter()
            .any(|r| r.target == AutoUpdateTarget::Liftgate && r.pinned && !r.enabled)
    );
    assert!(
        pinned
            .iter()
            .all(|r| r.target == AutoUpdateTarget::Liftgate || !r.pinned)
    );
}

#[cfg(unix)]
#[tokio::test]
async fn failed_builtin_self_updater_runs_fallback_chain_and_records_version_upgrade() {
    use std::os::unix::fs::PermissionsExt as _;

    use crate::harness_runner::execute_resolved_target_pass;
    use liftgate_harness::ResolvedCommand;
    use liftgate_package_manager::PackageManagerStep;
    use uuid::Uuid;

    let tmp = std::env::temp_dir().join(format!("lg-fallback-e2e-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&tmp).unwrap();
    let version_file = tmp.join("version.txt");
    std::fs::write(&version_file, "2.1.334\n").unwrap();

    let fake_claude = tmp.join("claude");
    std::fs::write(
        &fake_claude,
        format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then cat '{}'; exit 0; fi\necho 'package-manager install: use brew' >&2\nexit 1\n",
            version_file.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake_claude, std::fs::Permissions::from_mode(0o755)).unwrap();

    let fake_brew = tmp.join("brew");
    std::fs::write(
        &fake_brew,
        format!(
            "#!/bin/sh\nif [ \"$1\" = \"upgrade\" ] && [ \"$2\" = \"--cask\" ] && [ \"$3\" = \"claude-code\" ]; then printf '2.1.341\\n' > '{}'; exit 0; fi\nexit 1\n",
            version_file.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake_brew, std::fs::Permissions::from_mode(0o755)).unwrap();

    let resolved = ResolvedCommand {
        program: fake_claude,
        prefix_args: Vec::new(),
    };
    let chain = vec![
        PackageManagerStep {
            program: tmp.join("missing-first-step"),
            args: vec!["upgrade".to_owned()],
        },
        PackageManagerStep {
            program: fake_brew,
            args: vec![
                "upgrade".to_owned(),
                "--cask".to_owned(),
                "claude-code".to_owned(),
            ],
        },
    ];

    let (_stop_tx, stop_rx) = watch::channel(false);
    let outcome = execute_resolved_target_pass(
        AutoUpdateTarget::Claude,
        &resolved,
        Some(&chain),
        false,
        &DefaultChildSupervisor,
        &stop_rx,
        || true,
    )
    .await;

    assert_eq!(outcome.status, AutoUpdateLastOutcome::Updated);
    assert_eq!(outcome.previous_version.as_deref(), Some("2.1.334"));
    assert_eq!(outcome.current_version.as_deref(), Some("2.1.341"));
    assert_eq!(outcome.note, "auto-updated v2.1.334 -> v2.1.341");

    // Live multi-candidate `npm` probing (CR #1) + `pi update --self`:
    // Put a non-owning `system-bin/npm` stub AND an owning `nvm-node/bin/npm` stub on disk,
    // run with `fallback_override = None` so `plan_fallback` + `probe_node_global_root` execute
    // for real, and verify the owning `nvm-node/bin/npm` upgrades `pi` using its sibling helper.
    let system_bin = tmp.join("system-bin");
    let nvm_prefix = tmp.join("nvm-node");
    let isolated_node_bin = nvm_prefix.join("bin");
    let nvm_global_nm = nvm_prefix.join("lib").join("node_modules");
    let pi_pkg_dir = nvm_global_nm
        .join("@earendil-works")
        .join("pi-coding-agent");
    std::fs::create_dir_all(&system_bin).unwrap();
    std::fs::create_dir_all(&isolated_node_bin).unwrap();
    std::fs::create_dir_all(&pi_pkg_dir).unwrap();
    let pi_version_file = tmp.join("pi-version.txt");
    std::fs::write(&pi_version_file, "0.72.0\n").unwrap();

    let system_npm = system_bin.join("npm");
    std::fs::write(
        &system_npm,
        format!(
            "#!/bin/sh\nif [ \"$1\" = \"root\" ] && [ \"$2\" = \"-g\" ]; then printf '%s\\n' '{}'; exit 0; fi\nexit 1\n",
            tmp.join("unowned-system-nm").display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&system_npm, std::fs::Permissions::from_mode(0o755)).unwrap();

    let fake_pi = pi_pkg_dir.join("cli.js");
    std::fs::write(
        &fake_pi,
        format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then cat '{}'; exit 0; fi\nif [ \"$1\" = \"update\" ] && [ \"$2\" = \"--self\" ]; then echo 'Unknown option --self' >&2; exit 1; fi\nexit 0\n",
            pi_version_file.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake_pi, std::fs::Permissions::from_mode(0o755)).unwrap();

    let fake_sibling_helper = isolated_node_bin.join("lg-test-sibling-node");
    std::fs::write(
        &fake_sibling_helper,
        format!(
            "#!/bin/sh\nprintf '1.9.0\\n' > '{}'\n",
            pi_version_file.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake_sibling_helper, std::fs::Permissions::from_mode(0o755)).unwrap();

    let fake_npm = isolated_node_bin.join("npm");
    std::fs::write(
        &fake_npm,
        format!(
            "#!/bin/sh\nif [ \"$1\" = \"root\" ] && [ \"$2\" = \"-g\" ]; then printf '%s\\n' '{}'; exit 0; fi\nif [ \"$1\" = \"install\" ] && [ \"$2\" = \"-g\" ] && [ \"$3\" = \"@earendil-works/pi-coding-agent@latest\" ]; then exec lg-test-sibling-node; fi\nexit 1\n",
            nvm_global_nm.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake_npm, std::fs::Permissions::from_mode(0o755)).unwrap();

    let pi_shim = system_bin.join("pi");
    std::fs::write(
        &pi_shim,
        format!("#!/bin/sh\nexec \"{}\" \"$@\"\n", fake_pi.display()),
    )
    .unwrap();
    std::fs::set_permissions(&pi_shim, std::fs::Permissions::from_mode(0o755)).unwrap();

    let pi_outcome = execute_resolved_target_pass(
        AutoUpdateTarget::Pi,
        &ResolvedCommand {
            program: pi_shim,
            prefix_args: Vec::new(),
        },
        None,
        false,
        &DefaultChildSupervisor,
        &stop_rx,
        || true,
    )
    .await;
    assert_eq!(pi_outcome.status, AutoUpdateLastOutcome::Updated);
    assert_eq!(pi_outcome.previous_version.as_deref(), Some("0.72.0"));
    assert_eq!(pi_outcome.current_version.as_deref(), Some("1.9.0"));

    // `Dsh` has no built-in self-update subcommand (positional args are `--profile <name>`),
    // so it skips invoking `dsh update` and delegates directly to its fallback step.
    let dsh_version_file = tmp.join("dsh-version.txt");
    std::fs::write(&dsh_version_file, "0.3.0\n").unwrap();
    let fake_dsh = tmp.join("dsh");
    std::fs::write(
        &fake_dsh,
        format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then cat '{}'; exit 0; fi\nprintf 'unexpected-primary-call\\n' > '{}'\nexit 0\n",
            dsh_version_file.display(),
            dsh_version_file.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake_dsh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let fake_bun = tmp.join("bun");
    std::fs::write(
        &fake_bun,
        format!(
            "#!/bin/sh\nif [ \"$1\" = \"install\" ] && [ \"$2\" = \"-g\" ] && [ \"$3\" = \"@deepseek-ai/dsh@latest\" ]; then printf '0.4.0\\n' > '{}'; exit 0; fi\nexit 1\n",
            dsh_version_file.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake_bun, std::fs::Permissions::from_mode(0o755)).unwrap();

    let dsh_outcome = execute_resolved_target_pass(
        AutoUpdateTarget::Dsh,
        &ResolvedCommand {
            program: fake_dsh,
            prefix_args: Vec::new(),
        },
        Some(&[PackageManagerStep {
            program: fake_bun,
            args: vec![
                "install".to_owned(),
                "-g".to_owned(),
                "@deepseek-ai/dsh@latest".to_owned(),
            ],
        }]),
        false,
        &DefaultChildSupervisor,
        &stop_rx,
        || true,
    )
    .await;
    assert_eq!(dsh_outcome.status, AutoUpdateLastOutcome::Updated);
    assert_eq!(dsh_outcome.previous_version.as_deref(), Some("0.3.0"));
    assert_eq!(dsh_outcome.current_version.as_deref(), Some("0.4.0"));

    let _ = std::fs::remove_dir_all(&tmp);
}

#[cfg(unix)]
#[tokio::test]
async fn codex_cask_upgrade_injects_default_proxy_homebrew_api_refresh_and_reresolves_replaced_binary()
 {
    use crate::harness_runner::execute_resolved_target_pass_with_options;
    use liftgate_harness::ResolvedCommand;
    use liftgate_package_manager::PackageManagerStep;
    use liftgate_types::config::ProxyUrl;
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    let tmp = TempDir::new().unwrap();
    let cask_old_dir = tmp.path().join("Caskroom/codex/0.173.0/bin");
    let cask_new_dir = tmp.path().join("Caskroom/codex/0.175.0/bin");
    let homebrew_bin = tmp.path().join("bin");
    std::fs::create_dir_all(&cask_old_dir).unwrap();
    std::fs::create_dir_all(&homebrew_bin).unwrap();

    let old_codex = cask_old_dir.join("codex");
    std::fs::write(
        &old_codex,
        "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 'codex-cli 0.173.0'; exit 0; fi\nexit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&old_codex, std::fs::Permissions::from_mode(0o755)).unwrap();

    let codex_link = homebrew_bin.join("codex");
    symlink(&old_codex, &codex_link).unwrap();

    let new_codex = cask_new_dir.join("codex");
    let fake_brew = homebrew_bin.join("brew");
    std::fs::write(
        &fake_brew,
        format!(
            concat!(
                "#!/bin/sh\n",
                "if [ \"$HTTPS_PROXY\" != \"http://127.0.0.1:7890\" ] || [ \"$https_proxy\" != \"http://127.0.0.1:7890\" ]; then\n",
                "  echo \"missing proxy env: HTTPS_PROXY=$HTTPS_PROXY\" >&2; exit 2\n",
                "fi\n",
                "if [ \"$HOMEBREW_NO_AUTO_UPDATE\" != \"1\" ] || [ \"$HOMEBREW_FORCE_API_AUTO_UPDATE\" != \"1\" ]; then\n",
                "  echo \"missing homebrew api refresh env\" >&2; exit 3\n",
                "fi\n",
                "case \"$NO_PROXY\" in *127.0.0.1*) ;; *) echo \"missing loopback NO_PROXY\" >&2; exit 4 ;; esac\n",
                "rm -rf '{old_root}'\n",
                "mkdir -p '{new_dir}'\n",
                "printf '#!/bin/sh\\nif [ \"$1\" = \"--version\" ]; then echo \"codex-cli 0.175.0\"; exit 0; fi\\nexit 1\\n' > '{new_bin}'\n",
                "chmod 755 '{new_bin}'\n",
                "ln -sf '{new_bin}' '{link}'\n",
                "exit 0\n"
            ),
            old_root = tmp.path().join("Caskroom/codex/0.173.0").display(),
            new_dir = cask_new_dir.display(),
            new_bin = new_codex.display(),
            link = codex_link.display(),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake_brew, std::fs::Permissions::from_mode(0o755)).unwrap();

    // Pre-upgrade resolution canonicalizes through `/bin/codex` into `Caskroom/codex/0.173.0/bin/codex`,
    // which `brew upgrade --cask codex` removes when linking `0.175.0`.
    let initial_resolved = ResolvedCommand {
        program: std::fs::canonicalize(&codex_link).unwrap(),
        prefix_args: Vec::new(),
    };
    let proxy = ProxyUrl::try_new("http://127.0.0.1:7890").unwrap();
    let (_stop_tx, stop_rx) = watch::channel(false);
    let link_for_re_resolve = codex_link.clone();
    let re_resolve = move || {
        std::fs::canonicalize(&link_for_re_resolve)
            .ok()
            .map(|program| ResolvedCommand {
                program,
                prefix_args: Vec::new(),
            })
    };

    let outcome = execute_resolved_target_pass_with_options(
        AutoUpdateTarget::Codex,
        &initial_resolved,
        Some(&[PackageManagerStep {
            program: fake_brew,
            args: vec![
                "upgrade".to_owned(),
                "--cask".to_owned(),
                "codex".to_owned(),
            ],
        }]),
        Some(&proxy),
        Some(&re_resolve),
        false,
        &DefaultChildSupervisor,
        &stop_rx,
        || true,
    )
    .await;

    assert_eq!(
        outcome.status,
        AutoUpdateLastOutcome::Updated,
        "{}",
        outcome.note
    );
    assert_eq!(outcome.previous_version.as_deref(), Some("0.173.0"));
    assert_eq!(outcome.current_version.as_deref(), Some("0.175.0"));
}
