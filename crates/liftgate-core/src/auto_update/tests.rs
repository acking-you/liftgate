use std::fs;

use uuid::Uuid;

use super::*;

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new() -> Result<Self, std::io::Error> {
        let path = std::env::temp_dir().join(format!("liftgate-au-host-{}", Uuid::new_v4()));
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
fn active_client_session_guard_blocks_idle_gate_and_cleans_up_on_drop() {
    let tmp = TempDir::new().unwrap();
    let paths = StatePaths::resolve(Some(tmp.path().to_path_buf())).unwrap();
    assert_eq!(evaluate_local_client_idle(&paths), IdleGateEvaluation::Idle);

    let guard = paths.register_active_client_session("codex").unwrap();
    assert!(paths.has_active_client_sessions());
    assert_eq!(
        evaluate_local_client_idle(&paths),
        IdleGateEvaluation::Busy("open CLI session (codex)".to_owned())
    );

    drop(guard);
    assert!(!paths.has_active_client_sessions());
    assert_eq!(evaluate_local_client_idle(&paths), IdleGateEvaluation::Idle);
}

#[test]
fn settings_toggle_interval_and_reset_persist_cleanly() {
    let tmp = TempDir::new().unwrap();
    let paths = StatePaths::resolve(Some(tmp.path().to_path_buf())).unwrap();

    let enabled = apply_targets_toggle(
        &paths,
        &AutoUpdateTargetsArgs {
            targets: vec!["codex".to_owned(), "opencode".to_owned()],
            all: false,
            json: false,
        },
        true,
    )
    .unwrap();
    assert_eq!(
        enabled,
        vec![AutoUpdateTarget::Codex, AutoUpdateTarget::Opencode]
    );

    let _ = apply_targets_toggle(
        &paths,
        &AutoUpdateTargetsArgs {
            targets: vec!["lg".to_owned()],
            all: false,
            json: false,
        },
        false,
    )
    .unwrap();

    let iv = apply_interval_change(
        &paths,
        &AutoUpdateIntervalArgs {
            minutes: 120,
            json: false,
        },
    )
    .unwrap();
    assert_eq!(iv.get(), 120);

    let s = paths.read_settings().unwrap();
    assert!(!s.lg_auto_update);
    assert!(s.agy_auto_update);
    assert!(s.harness_auto_update.codex);
    assert!(s.harness_auto_update.opencode);
    assert!(!s.harness_auto_update.claude);
    assert!(!s.harness_auto_update.omp);
    assert_eq!(s.auto_update_interval_mins.get(), 120);

    reset_to_defaults(&paths).unwrap();
    let reset = paths.read_settings().unwrap();
    assert!(reset.lg_auto_update);
    assert!(reset.agy_auto_update);
    assert!(!reset.harness_auto_update.codex);
    assert!(!reset.harness_auto_update.opencode);
    assert_eq!(reset.auto_update_interval_mins.get(), 120);
}

#[test]
fn a_dashboard_change_saves_switches_and_interval_like_the_cli() {
    let tmp = TempDir::new().unwrap();
    let paths = StatePaths::resolve(Some(tmp.path().to_path_buf())).unwrap();
    let change = FleetChange {
        reset: false,
        targets: [
            (AutoUpdateTarget::Codex, true),
            (AutoUpdateTarget::Liftgate, false),
        ]
        .into(),
        interval_mins: AutoUpdateIntervalMins::try_new(60).ok(),
    };
    apply_fleet_change(&paths, &change).unwrap();
    let settings = paths.read_settings().unwrap();
    assert!(settings.is_auto_update_enabled(AutoUpdateTarget::Codex));
    assert!(!settings.is_auto_update_enabled(AutoUpdateTarget::Liftgate));
    assert!(
        settings.is_auto_update_enabled(AutoUpdateTarget::Agy),
        "untouched targets stay"
    );
    assert_eq!(settings.auto_update_interval_mins.get(), 60);

    // Reset restores the default switches first, then applies the rest; the interval stays.
    let reset = FleetChange {
        reset: true,
        targets: [(AutoUpdateTarget::Pi, true)].into(),
        interval_mins: None,
    };
    apply_fleet_change(&paths, &reset).unwrap();
    let settings = paths.read_settings().unwrap();
    assert!(settings.is_auto_update_enabled(AutoUpdateTarget::Liftgate));
    assert!(!settings.is_auto_update_enabled(AutoUpdateTarget::Codex));
    assert!(settings.is_auto_update_enabled(AutoUpdateTarget::Pi));
    assert_eq!(settings.auto_update_interval_mins.get(), 60);
}

/// The outbound proxy variables an updater child would be started with.
fn updater_child_proxy_env(proxy: Option<&ProxyUrl>) -> Vec<(String, String)> {
    let mut cmd = Command::new("updater");
    liftgate_auto_update::apply_updater_proxy(&mut cmd, proxy);
    cmd.as_std()
        .get_envs()
        .filter_map(|(key, value)| {
            let key = key.to_str()?;
            let value = value?.to_string_lossy().into_owned();
            liftgate_proxy_env::OUTBOUND_PROXY_ENV_KEYS
                .contains(&key)
                .then(|| (key.to_owned(), value))
        })
        .collect()
}

#[test]
fn a_runtime_direct_override_keeps_every_updater_direct_although_a_default_proxy_is_saved() {
    let tmp = TempDir::new().unwrap();
    let paths = StatePaths::resolve(Some(tmp.path().to_path_buf())).unwrap();
    let settings = LiftgateSettings::default();
    // Nothing is ever started or connected to: only the child's configuration is read.
    let saved = ProxyUrl::try_new("http://127.0.0.1:9").unwrap();
    let mut proxies = paths.read_proxy_registry(&settings);
    proxies.set_default_url(Some(saved.clone())).unwrap();
    proxies.save_to_path(&paths.proxies_file()).unwrap();

    // `--agy-proxy off`, as the gateway resolves it.
    let direct = paths
        .resolve_proxy_override(Some("off"), &settings)
        .unwrap();
    assert_eq!(direct, Some(None));
    let model = liftgate_types::config::ModelId::fallback_primary();
    let gateway =
        ProviderRuntimeRegistry::load_from_dir_with_override(paths.root(), &model, None, direct)
            .unwrap();
    for target in AutoUpdateTarget::ALL {
        let proxy = gateway_update_proxy(&gateway, target);
        assert_eq!(proxy, None, "{target:?} must update directly");
        assert_eq!(updater_child_proxy_env(proxy.as_ref()), Vec::new());
    }

    // Without the override the saved default applies to every updater.
    let gateway =
        ProviderRuntimeRegistry::load_from_dir_with_override(paths.root(), &model, None, None)
            .unwrap();
    for target in AutoUpdateTarget::ALL {
        let proxy = gateway_update_proxy(&gateway, target);
        assert_eq!(proxy.as_ref(), Some(&saved), "{target:?}");
        let env = updater_child_proxy_env(proxy.as_ref());
        assert_eq!(env.len(), liftgate_proxy_env::OUTBOUND_PROXY_ENV_KEYS.len());
        assert!(env.iter().all(|(_, value)| value == saved.as_str()));
    }
}
