use super::*;
use crate::{
    client::GatewayClient,
    daemon::{ActiveGatewayTarget, remote_launch_model, resolve_session_route_spec},
};
use liftgate_codex_bridge::{Route, SshTarget};
use liftgate_types::config::is_endpoint_local_keyword;

/// OpenSSH profiles are optional. Saved paired gateways always win over a
/// matching short name. A host without a local file needs explicit ssh://.
pub fn codex_ssh_target(paths: &StatePaths, raw: &str) -> Result<Option<SshTarget>, CliError> {
    let explicit = raw.strip_prefix("ssh://");
    let host = explicit.unwrap_or(raw);
    if !SshTarget::valid_host(host) {
        return if explicit.is_some() {
            Err(CliError::CodexAppConfig(
                "use ssh://HOST with an OpenSSH host alias",
            ))
        } else {
            Ok(None)
        };
    }
    let config = paths.desktop_dir().join("ssh").join(format!("{host}.conf"));
    if explicit.is_none()
        && (!config.is_file()
            || is_endpoint_local_keyword(host)
            || paths.read_settings()?.remotes.named(host).is_some())
    {
        return Ok(None);
    }
    Ok(Some(SshTarget {
        host: host.to_owned(),
        config: config.is_file().then_some(config),
    }))
}

pub(super) struct Selection {
    pub(super) target: ActiveGatewayTarget,
    pub(super) mode: String,
    pub(super) catalog: Vec<u8>,
    model_alias: Option<String>,
    image_provider: Option<String>,
}

impl Selection {
    pub(super) async fn resolve(
        paths: &StatePaths,
        args: &CodexAppArgs,
        current: Option<&Route>,
    ) -> Result<Self, CliError> {
        let keep =
            current.filter(|_| !args.local && args.remote.is_none() && args.listen.is_none());
        let provider = args
            .provider
            .as_deref()
            .or_else(|| keep.and_then(|r| r.provider.as_deref()));
        let model = args
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                keep.filter(|_| args.provider.is_none())
                    .map(|r| r.model_alias.as_deref().unwrap_or(&r.model))
            });
        let ssh = match &args.remote {
            Some(raw) => codex_ssh_target(paths, raw)?,
            None => keep.and_then(|r| r.ssh.clone()),
        };
        let mut target = if ssh.is_some() || keep.is_some() {
            if args.gateway_info {
                return Err(CliError::CodexAppConfig(
                    "SSH transport is only available with the launcher",
                ));
            }
            let (spec, prov) = resolve_session_route_spec(provider, args.opt.as_deref())?;
            let key = args
                .api_key
                .clone()
                .or_else(|| keep.and_then(|r| r.upstream.credential.clone()));
            let mut client = if let Some(current) = keep {
                GatewayClient::from_endpoint(current.upstream.endpoint.clone(), key.clone())
            } else {
                GatewayClient::new(([127, 0, 0, 1], 8787).into(), key.clone())
            };
            client.ssh = ssh;
            let default_model =
                remote_launch_model(&client, model, prov.as_ref(), spec.as_deref()).await?;
            ActiveGatewayTarget {
                dashboard_url: format!("{}/", client.base_url()),
                default_model,
                api_key: key,
                client,
                is_remote: true,
                route_spec: spec,
                launch: None,
            }
        } else {
            let remote = if args.local {
                Some("local")
            } else {
                args.remote.as_deref()
            };
            ensure_gateway_ready_for_provider_target(
                paths,
                args.listen,
                remote,
                args.api_key.clone(),
                model,
                provider,
                args.opt.as_deref(),
                true,
            )
            .await?
        };
        let mode = if args.no_code_mode {
            "direct"
        } else if args.code_mode_only {
            "code_mode_only"
        } else if args.code_mode {
            "code_mode"
        } else {
            current.map_or("code_mode", |r| r.tool_mode.as_str())
        };
        if !args.gateway_info {
            if let Some(running) = current.filter(|_| !args.restart_app) {
                target.launch = Some(running.launch.clone());
            } else {
                target = target.with_launch("codex");
            }
        }
        let spec = target.route_spec.as_deref();
        let catalog = match target
            .client
            .fetch_codex_catalog_json_in(&target.scope_path(), &target.default_model, Some(mode))
            .await
        {
            Ok(bytes) => bytes,
            Err(CliError::GatewayHttpStatus {
                status: 404 | 405, ..
            }) if !args.gateway_info => {
                let models = target.client.fetch_models_for_route(spec).await?;
                build_offline_codex_catalog_bytes_with_mode(
                    &models,
                    &target.default_model,
                    Some(mode),
                )?
            }
            Err(error) => return Err(error),
        };
        let model_alias = liftgate_codex_models::primary(&catalog, &target.default_model)
            .map(|primary| std::mem::replace(&mut target.default_model, primary));
        let image_provider = resolve_session_route_spec(args.image_provider.as_deref(), None)?
            .0
            .or_else(|| keep.and_then(|route| route.image_provider.clone()));
        Ok(Self {
            target,
            image_provider,
            model_alias,
            mode: mode.to_owned(),
            catalog,
        })
    }

    pub(super) fn update(&self, route: &mut Route) {
        route.upstream = self.target.client.profile();
        route.ssh.clone_from(&self.target.client.ssh);
        route.provider.clone_from(&self.target.route_spec);
        route.image_provider.clone_from(&self.image_provider);
        route.model.clone_from(&self.target.default_model);
        route.model_alias.clone_from(&self.model_alias);
        route.tool_mode.clone_from(&self.mode);
    }

    pub(super) fn new_route(
        self,
        session_id: String,
        port: u16,
        cli_bin: Option<PathBuf>,
        no_bypass: bool,
        approve_for_me: bool,
    ) -> Result<(Route, Vec<u8>), CliError> {
        let route = Route {
            session_id,
            port,
            app_token: liftgate_codex_bridge::app_token()
                .map_err(|_| CliError::CodexAppConfig("could not generate App key"))?,
            upstream: self.target.client.profile(),
            ssh: self.target.client.ssh,
            launch: self
                .target
                .launch
                .ok_or(CliError::CodexAppConfig("missing launch scope"))?,
            provider: self.target.route_spec,
            image_provider: self.image_provider,
            model: self.target.default_model,
            model_alias: self.model_alias,
            cli_bin,
            tool_mode: self.mode,
            no_bypass: no_bypass || approve_for_me,
            approve_for_me,
        };
        Ok((route, self.catalog))
    }
}
