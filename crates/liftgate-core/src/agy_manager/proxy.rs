use crate::state::{ProxyArg, parse_proxy_arg};

use super::*;

// ============================================================================
// `lg proxy` & `lg agy proxy`
// ============================================================================

#[derive(Clone, Debug, Serialize)]
pub struct ProxyConnectivityProbe {
    pub ok: bool,
    pub latency_ms: u64,
    pub latest_agy_version: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ProxyOutcome {
    pub updated: bool,
    pub configured_proxy: Option<ProxyUrl>,
    pub env_override: Option<String>,
    pub effective_proxy: Option<ProxyUrl>,
    pub ambient_system_proxy: Option<String>,
    pub settings_file: PathBuf,
    pub daemon_restarted: bool,
    pub connectivity_probe: Option<ProxyConnectivityProbe>,
}

#[must_use]
pub fn detect_ambient_system_proxy() -> Option<String> {
    detect_system_proxy_url()
}

pub async fn execute_proxy(
    state_paths: &StatePaths,
    args: &ProxyArgs,
) -> Result<ProxyOutcome, CliError> {
    // Through the registry: it saves under the lock the gateway holds for its own changes.
    let registry = crate::provider_cmd::load_local_registry(state_paths)?;
    let previous_proxy = registry.saved_default_proxy();
    let target = args
        .target
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty() && !t.eq_ignore_ascii_case("status"));
    let system = args.from_system || target.is_some_and(|t| t.eq_ignore_ascii_case("system"));
    let mutated = args.off || system || target.is_some();
    if args.off || target.is_some_and(is_proxy_disable_keyword) {
        registry.set_default_proxy_id(None)
    } else if system {
        let detected = detect_system_proxy_url().ok_or(CliError::NoSystemProxyDetected)?;
        registry.set_default_proxy_url(Some(ProxyUrl::try_new(detected)?))
    } else if let Some(raw) = target {
        // A saved proxy's ID, or an address (saved when new).
        match parse_proxy_arg(raw, |id| Ok(registry.proxy_url(id).map(|_| id.clone())))? {
            ProxyArg::Saved(id) => registry.set_default_proxy_id(Some(&id)),
            ProxyArg::Address(url) => registry.set_default_proxy_url(Some(url)),
        }
    } else {
        Ok(())
    }
    .map_err(|source| CliError::ProviderRegistry { source })?;
    let saved_default = registry.saved_default_proxy();

    let settings = if mutated {
        let settings = state_paths.update_settings(|s| {
            s.agy_proxy = saved_default.clone();
            Ok(())
        })?;
        crate::auto_update::sync_daemon_state_toggles(state_paths, &settings);
        settings
    } else {
        state_paths.read_settings()?
    };

    let env_override_raw = std::env::var("AGY_PROXY")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let effective_proxy =
        state_paths.resolve_effective_default_proxy(env_override_raw.as_deref(), &settings)?;

    let mut daemon_restarted = false;
    if mutated
        && !args.no_restart
        && previous_proxy != saved_default
        && let Some(d) = state_paths.read_daemon()?
        && daemon::is_pid_alive(d.pid)
    {
        let _ = daemon::restart_daemon(state_paths, RestartArgs::default()).await?;
        daemon_restarted = true;
    }

    let connectivity_probe = if args.test {
        let slug = detect_agy_platform_slug().unwrap_or("windows_amd64");
        let started = Instant::now();
        let res = fetch_agy_manifest(None, slug, effective_proxy.as_ref()).await;
        let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        Some(match res {
            Ok(m) => ProxyConnectivityProbe {
                ok: true,
                latency_ms: elapsed_ms,
                latest_agy_version: Some(m.version),
                error: None,
            },
            Err(err) => ProxyConnectivityProbe {
                ok: false,
                latency_ms: elapsed_ms,
                latest_agy_version: None,
                error: Some(err.display_chain()),
            },
        })
    } else {
        None
    };

    Ok(ProxyOutcome {
        updated: mutated,
        configured_proxy: saved_default,
        env_override: env_override_raw,
        effective_proxy,
        ambient_system_proxy: detect_system_proxy_url(),
        settings_file: state_paths.settings_file(),
        daemon_restarted,
        connectivity_probe,
    })
}
