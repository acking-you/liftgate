//! Resolve every action against the same gateway the user is looking at.
use std::{env, net::SocketAddr, path::PathBuf};

use liftgate_cli_args::{ServeArgs, parse_listen};
use liftgate_core::{
    client::{GatewayClient, percent_encode_query_component},
    daemon::{
        build_authenticated_dashboard_url, is_pid_alive, resolve_client_api_key,
        start_daemon_with_options,
    },
    error::CliError,
    state::{
        DaemonPhase, EffectiveTargetMode, StatePaths, format_connect_url,
        resolve_effective_target_mode,
    },
};
use liftgate_executable_path::{find_on_path, is_executable_file};
use thiserror::Error;

use crate::{SidebarConfig, SidebarGatewayInfo, SidebarTargetOption, SidebarWebLink};

#[derive(Debug, Error)]
pub enum SidebarError {
    #[error("The sidebar is being installed or removed. Try again when it finishes.")]
    Updating,
    #[error("Expected a port or an IP address and port")]
    InvalidListen,
    #[error("The selected gateway changed. Refresh the sidebar and try again.")]
    TargetChanged,
    #[error("Launch the sidebar with 'lg sidebar' to start the local gateway")]
    MissingCli,
    #[error("Could not open the dashboard in your browser")]
    OpenBrowser,
    #[error("Could not read gateway settings or perform the requested action")]
    Core(#[from] CliError),
}

pub(crate) struct Target {
    pub client: GatewayClient,
    pub gateway: SidebarGatewayInfo,
    pub managed_local: bool,
    key: Option<String>,
}

pub(crate) fn resolve(
    paths: &StatePaths,
    config: &SidebarConfig,
    selected: Option<&str>,
) -> Result<Target, SidebarError> {
    let settings = paths.read_settings()?;
    let daemon = paths.read_daemon()?;
    let selected = selected.map(str::trim).filter(|s| !s.is_empty());
    let listen = config
        .listen
        .as_deref()
        .map(parse_listen)
        .transpose()
        .map_err(|_| SidebarError::InvalidListen)?;
    let local = listen
        .or_else(|| daemon.as_ref().map(|d| d.listen))
        .unwrap_or_else(|| ServeArgs::default().listen);
    let mode = match selected {
        Some(s) if s.eq_ignore_ascii_case("local") => EffectiveTargetMode::Local {
            explicit_listen: listen,
        },
        Some(remote) => resolve_effective_target_mode(None, Some(remote), None, &settings)?,
        None => resolve_effective_target_mode(listen, config.remote.as_deref(), None, &settings)?,
    };
    let mut gateway = SidebarGatewayInfo::default();
    let local_name = format!("Local :{}", local.port());
    let mut managed_local = false;
    let (client, key) = match mode {
        EffectiveTargetMode::Local { .. } => {
            let managed = daemon.as_ref().filter(|d| d.listen == local);
            managed_local = managed.is_some() || (daemon.is_none() && listen.is_none());
            let live = managed.filter(|d| is_pid_alive(d.pid));
            gateway.mode = "local".into();
            gateway.target_name = local_name.clone();
            gateway.starting = live
                .is_some_and(|d| matches!(d.phase, DaemonPhase::Launching | DaemonPhase::Starting));
            gateway.dashboard_url =
                live.map_or_else(|| format_connect_url(local), |d| d.dashboard_base_url());
            let key = resolve_client_api_key(None, managed, local);
            (GatewayClient::new(local, key.clone()), key)
        }
        EffectiveTargetMode::Remote { endpoint, api_key } => {
            gateway.mode = "remote".into();
            gateway.target_name = settings
                .remotes
                .by_endpoint(&endpoint)
                .map_or_else(|| endpoint.base_url().into(), |(name, _)| name.to_owned());
            gateway.dashboard_url = endpoint.base_url().into();
            (
                GatewayClient::from_endpoint(endpoint, api_key.clone()),
                api_key,
            )
        }
    };
    gateway.base_url = client.base_url().into();
    gateway.available_targets.push(SidebarTargetOption {
        id: "local".into(),
        label: local_name,
        address: format_connect_url(local),
        is_remote: false,
        selected: gateway.mode == "local",
    });
    for (name, profile) in settings.remotes.entries() {
        gateway.available_targets.push(SidebarTargetOption {
            id: name.to_owned(),
            label: name.to_owned(),
            address: profile.endpoint.base_url().into(),
            is_remote: true,
            selected: gateway.mode == "remote" && gateway.target_name == name,
        });
    }
    Ok(Target {
        client,
        gateway,
        managed_local,
        key,
    })
}

pub(crate) fn displayed_target(
    config: &SidebarConfig,
    selected: Option<&str>,
    expected: &str,
) -> Result<(StatePaths, Target), SidebarError> {
    let paths = StatePaths::resolve(config.state_dir.clone())?;
    let target = resolve(&paths, config, selected)?;
    if target.client.base_url() != expected {
        return Err(SidebarError::TargetChanged);
    }
    Ok((paths, target))
}

pub async fn set_active_provider(
    config: &SidebarConfig,
    selected: Option<&str>,
    expected: &str,
    id: &str,
) -> Result<(), SidebarError> {
    let (_, target) = displayed_target(config, selected, expected)?;
    target.client.set_active_provider(id).await?;
    Ok(())
}

/// The running executable in a cdylib is the Flutter host, never the daemon.
pub fn cli_executable() -> Option<PathBuf> {
    let name = if cfg!(windows) { "lg.exe" } else { "lg" };
    let installed = if cfg!(windows) {
        env::var_os("LOCALAPPDATA").map(|home| PathBuf::from(home).join("Programs/liftgate-cli"))
    } else {
        env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/bin"))
    };
    env::var_os("LIFTGATE_SIDEBAR_CLI")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && is_executable_file(p))
        .or_else(|| {
            installed
                .map(|dir| dir.join(name))
                .filter(|p| is_executable_file(p))
        })
        .or_else(|| {
            find_on_path(&[
                name,
                if cfg!(windows) {
                    "liftgate.exe"
                } else {
                    "liftgate"
                },
            ])
        })
}

pub async fn start_local_gateway(
    config: &SidebarConfig,
    selected: Option<&str>,
    expected: &str,
) -> Result<(), SidebarError> {
    let (paths, target) = displayed_target(config, selected, expected)?;
    if target.gateway.mode != "local" {
        return Err(SidebarError::TargetChanged);
    }
    let listen: SocketAddr = target
        .client
        .endpoint()
        .socket_addr()
        .ok_or(SidebarError::InvalidListen)?;
    let cli = cli_executable().ok_or(SidebarError::MissingCli)?;
    // A fresh installation can open the dashboard before adding any provider.
    start_daemon_with_options(
        &paths,
        Some(&cli),
        ServeArgs {
            listen,
            ..ServeArgs::default()
        },
        false,
        true,
    )
    .await?;
    Ok(())
}

fn dashboard_link(target: &Target, route: Option<&str>) -> String {
    let dash = &target.gateway.dashboard_url;
    // xdg-open uses the command line. Use the browser's existing sign-in there.
    let key = if cfg!(any(windows, target_os = "macos")) {
        target.key.as_deref()
    } else {
        None
    };
    let mut url = build_authenticated_dashboard_url(dash, target.client.base_url(), key);
    // A plain #/route would let the browser reuse a different saved gateway.
    // An empty base explicitly selects this origin even without a key.
    if dash.starts_with("http://") && !url.contains('#') {
        url.push_str("#base_url=");
    }
    if let Some(route) = route.filter(|s| s.starts_with('/') && !s.starts_with("//")) {
        if url.contains('#') {
            url.push_str("&route=");
            url.push_str(&percent_encode_query_component(route));
        } else {
            url.push('#');
            url.push_str(route);
        }
    }
    url
}

/// Only the explicit open action builds an authenticated URL. Neither the
/// snapshot, the FFI reply nor a browser error contains that URL.
pub fn open_web_route(
    config: &SidebarConfig,
    selected: Option<&str>,
    expected: &str,
    route: Option<&str>,
) -> Result<(), SidebarError> {
    let (_, target) = displayed_target(config, selected, expected)?;
    let url = dashboard_link(&target, route);
    #[cfg(target_os = "macos")]
    {
        use objc2_app_kit::NSWorkspace;
        use objc2_foundation::{NSString, NSURL};
        // Launch Services accepts the URL in memory. A subprocess would put
        // the dashboard fragment in the process list.
        let url =
            NSURL::URLWithString(&NSString::from_str(&url)).ok_or(SidebarError::OpenBrowser)?;
        NSWorkspace::sharedWorkspace()
            .openURL(&url)
            .then_some(())
            .ok_or(SidebarError::OpenBrowser)
    }
    #[cfg(not(target_os = "macos"))]
    liftgate_core::daemon::open_browser(&url).map_err(|_| SidebarError::OpenBrowser)
}

const fn link(
    id: &'static str,
    label_zh: &'static str,
    label_en: &'static str,
    route: &'static str,
) -> SidebarWebLink {
    SidebarWebLink {
        id,
        label_zh,
        label_en,
        route,
    }
}

pub(crate) const LINKS: &[SidebarWebLink] = &[
    link("overview", "总览面板", "Overview", "/overview"),
    link("usage", "用量与配额", "Usage & Quota", "/usage"),
    link("providers", "账号与实例", "Providers", "/providers"),
    link("accounts", "本地登录", "Accounts", "/accounts"),
    link("routing", "路由编排", "Routing", "/routing"),
    link("live", "实时会话", "Live", "/live"),
    link("sessions", "会话池", "Sessions", "/sessions"),
    link("chat", "Web 对话", "Chat", "/chat"),
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SidebarSnapshot;

    #[test]
    fn action_and_credentials_stay_with_the_displayed_gateway() {
        let dir = tempfile::tempdir().unwrap();
        let config = SidebarConfig {
            state_dir: Some(dir.path().to_owned()),
            listen: Some("127.0.0.1:61727".into()),
            ..Default::default()
        };
        let paths = StatePaths::resolve(config.state_dir.clone()).unwrap();
        let mut settings = paths.read_settings().unwrap();
        let endpoint = "http://127.0.0.1:61728";
        let credential = "sidebar-test-key";
        settings.remotes = serde_json::from_value(serde_json::json!({
            "work": { "endpoint": endpoint, "credential": credential }
        }))
        .unwrap();
        paths.write_settings(&settings).unwrap();

        let (_, remote) = displayed_target(&config, Some("work"), endpoint).unwrap();
        assert!(!remote.managed_local);
        assert_eq!(remote.key.as_deref(), Some(credential));
        let snapshot = SidebarSnapshot {
            gateway: remote.gateway,
            web_links: LINKS,
            ..Default::default()
        };
        let json = serde_json::to_string(&snapshot).unwrap();
        assert!(!json.contains(credential) && !json.contains("api_key="));
        assert!(matches!(
            displayed_target(&config, Some("local"), endpoint),
            Err(SidebarError::TargetChanged)
        ));
        let other = resolve(&paths, &config, Some("127.0.0.1:61729")).unwrap();
        assert!(other.key.is_none());
        assert_eq!(
            dashboard_link(&other, Some("/usage")),
            "http://127.0.0.1:61729/#base_url=&route=%2Fusage"
        );
    }
}
