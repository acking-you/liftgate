//! Headless engine behind `lg route`: list, show, add, enable, disable and remove model
//! orchestration routes (`route:<id>`), and end member cooldowns on the running gateway.

use liftgate_server::provider_runtime::ProviderRegistryError;
use liftgate_types::config::ModelId;
use liftgate_types::provider::{OptimizationPolicy, ProviderId};
use liftgate_types::route::{
    FallbackCondition, RouteConfig, RouteDetail, RouteId, RouteMemberConfig, RouteMemberRole,
    RouteStrategy, RoutesOverview,
};
use serde::Serialize;

use crate::cli::{RouteAddArgs, RouteClearCooldownArgs, RouteCommand};
use crate::error::{CliError, RouteMemberSpecError};
use crate::provider_cmd::{
    GatewayLink, GatewaySync, ProviderUsageHints, RegistrySource, gateway_link,
    load_local_registry, parse_provider_id, registry_error, usage_hints,
};
use crate::state::StatePaths;

#[derive(Clone, Debug, Serialize)]
pub struct RouteListReport {
    pub source: RegistrySource,
    #[serde(flatten)]
    pub overview: RoutesOverview,
}

#[derive(Clone, Debug, Serialize)]
pub struct RouteDetailReport {
    pub source: RegistrySource,
    #[serde(flatten)]
    pub detail: RouteDetail,
    pub usage: ProviderUsageHints,
}

#[derive(Clone, Debug, Serialize)]
pub struct RouteMutationReport {
    pub headline: String,
    pub route_id: RouteId,
    pub sync: GatewaySync,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct RouteCooldownClearedReport {
    pub provider_id: ProviderId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelId>,
    pub cleared: bool,
}

#[derive(Clone, Debug)]
pub enum RouteCommandOutcome {
    List(RouteListReport),
    Show(Box<RouteDetailReport>),
    Mutated(RouteMutationReport),
    CooldownCleared(RouteCooldownClearedReport),
}

/// Parses a route id, bare (`coding`) or as a spec (`route:coding`).
pub fn parse_route_id(raw: &str) -> Result<RouteId, CliError> {
    let trimmed = raw.trim();
    RouteId::try_new(RouteId::strip_prefix(trimmed).unwrap_or(trimmed)).map_err(|source| {
        CliError::InvalidRouteId {
            raw: raw.to_owned(),
            source,
        }
    })
}

/// Parses a member spec, `<provider>[:<model>][=<weight>]`.
pub fn parse_member_spec(raw: &str, role: RouteMemberRole) -> Result<RouteMemberConfig, CliError> {
    let invalid = |source: RouteMemberSpecError| CliError::InvalidRouteMember {
        raw: raw.to_owned(),
        source,
    };
    let (target, weight) = match raw.trim().split_once('=') {
        Some((target, weight)) => {
            let weight = weight
                .trim()
                .parse::<u32>()
                .ok()
                .filter(|w| *w > 0)
                .ok_or_else(|| invalid(RouteMemberSpecError::Weight))?;
            (target.trim(), weight)
        }
        None => (raw.trim(), 1),
    };
    let (provider, model) = match target.split_once(':') {
        Some((provider, model)) => {
            let model = ModelId::try_new(model.trim())
                .map_err(|e| invalid(RouteMemberSpecError::Model(e)))?;
            (provider.trim(), Some(model))
        }
        None => (target, None),
    };
    let provider =
        ProviderId::try_new(provider).map_err(|e| invalid(RouteMemberSpecError::Provider(e)))?;
    Ok(RouteMemberConfig {
        weight,
        ..RouteMemberConfig::new(provider, model, role)
    })
}

pub async fn execute_route_command(
    state_paths: &StatePaths,
    action: Option<RouteCommand>,
) -> Result<RouteCommandOutcome, CliError> {
    let link = gateway_link(state_paths).await?;
    match action {
        None | Some(RouteCommand::List) => Ok(RouteCommandOutcome::List(
            list_routes(state_paths, &link).await?,
        )),
        Some(RouteCommand::Show(arg)) => Ok(RouteCommandOutcome::Show(Box::new(
            show_route(state_paths, &link, &arg.id).await?,
        ))),
        Some(RouteCommand::Add(args)) => Ok(RouteCommandOutcome::Mutated(
            add_route(state_paths, &link, *args).await?,
        )),
        Some(RouteCommand::Enable(arg)) => Ok(RouteCommandOutcome::Mutated(
            set_route_enabled(state_paths, &link, &arg.id, true).await?,
        )),
        Some(RouteCommand::Disable(arg)) => Ok(RouteCommandOutcome::Mutated(
            set_route_enabled(state_paths, &link, &arg.id, false).await?,
        )),
        Some(RouteCommand::Remove(arg)) => Ok(RouteCommandOutcome::Mutated(
            remove_route(state_paths, &link, &arg.id).await?,
        )),
        Some(RouteCommand::ClearCooldown(args)) => Ok(RouteCommandOutcome::CooldownCleared(
            clear_cooldown(&link, args).await?,
        )),
    }
}

fn unknown_route(id: &RouteId) -> CliError {
    registry_error(ProviderRegistryError::UnknownRoute {
        route_id: id.as_str().to_owned(),
    })
}

/// The gateway's routes with their cooldowns and fallbacks; offline, `routes.json` alone.
async fn list_routes(
    state_paths: &StatePaths,
    link: &GatewayLink,
) -> Result<RouteListReport, CliError> {
    let overview = match link.client() {
        Some(client) => client.fetch_routes().await?,
        None => load_local_registry(state_paths)?.routes_overview(),
    };
    Ok(RouteListReport {
        source: link.source(),
        overview,
    })
}

async fn show_route(
    state_paths: &StatePaths,
    link: &GatewayLink,
    raw_id: &str,
) -> Result<RouteDetailReport, CliError> {
    let id = parse_route_id(raw_id)?;
    let detail = match link.client() {
        Some(client) => client.fetch_route_detail(&id).await?,
        None => load_local_registry(state_paths)?
            .route_detail(&id)
            .ok_or_else(|| unknown_route(&id))?,
    };
    Ok(RouteDetailReport {
        source: link.source(),
        usage: usage_hints(&link.base_url(), id.to_prefixed()),
        detail,
    })
}

async fn add_route(
    state_paths: &StatePaths,
    link: &GatewayLink,
    args: RouteAddArgs,
) -> Result<RouteMutationReport, CliError> {
    link.require_local()?;
    let id = parse_route_id(&args.id)?;
    let strategy =
        RouteStrategy::from_slug(&args.strategy).ok_or_else(|| CliError::UnknownRouteStrategy {
            raw: args.strategy.clone(),
        })?;
    let primaries = args
        .members
        .iter()
        .map(|raw| parse_member_spec(raw, RouteMemberRole::Primary));
    let fallbacks = args
        .fallbacks
        .iter()
        .map(|raw| parse_member_spec(raw, RouteMemberRole::Fallback));
    let members = primaries.chain(fallbacks).collect::<Result<Vec<_>, _>>()?;
    let fallback_on = if args.fallback_on.is_empty() {
        RouteConfig::default_fallback_on()
    } else {
        args.fallback_on
            .iter()
            .map(|raw| {
                FallbackCondition::from_slug(raw)
                    .ok_or_else(|| CliError::UnknownFallbackCondition { raw: raw.clone() })
            })
            .collect::<Result<_, _>>()?
    };
    let optimization = args
        .opt
        .as_deref()
        .map(|raw| {
            OptimizationPolicy::from_slug(raw).ok_or_else(|| CliError::InvalidOptimizationMode {
                raw: raw.to_owned(),
            })
        })
        .transpose()?;
    let route = RouteConfig {
        strategy,
        fallback_on,
        optimization,
        cooldown_secs: args.cooldown,
        enabled: !args.disabled,
        ..RouteConfig::new(id.clone(), members)
    };

    let registry = load_local_registry(state_paths)?;
    let verb = if registry.route(&id).is_some() {
        "Updated"
    } else {
        "Saved"
    };
    registry.upsert_route(route).map_err(registry_error)?;
    let spec = id.to_prefixed();
    Ok(RouteMutationReport {
        headline: format!("{verb} route `{spec}`"),
        hint: Some(format!("lg cx -P {spec}")),
        route_id: id,
        sync: link.sync_local_change().await,
    })
}

async fn set_route_enabled(
    state_paths: &StatePaths,
    link: &GatewayLink,
    raw_id: &str,
    enabled: bool,
) -> Result<RouteMutationReport, CliError> {
    link.require_local()?;
    let id = parse_route_id(raw_id)?;
    load_local_registry(state_paths)?
        .set_route_enabled(&id, enabled)
        .map_err(registry_error)?;
    let verb = if enabled { "Enabled" } else { "Disabled" };
    Ok(RouteMutationReport {
        headline: format!("{verb} route `{}`", id.to_prefixed()),
        route_id: id,
        sync: link.sync_local_change().await,
        hint: None,
    })
}

async fn remove_route(
    state_paths: &StatePaths,
    link: &GatewayLink,
    raw_id: &str,
) -> Result<RouteMutationReport, CliError> {
    link.require_local()?;
    let id = parse_route_id(raw_id)?;
    if !load_local_registry(state_paths)?
        .remove_route(&id)
        .map_err(registry_error)?
    {
        return Err(unknown_route(&id));
    }
    Ok(RouteMutationReport {
        headline: format!("Removed route `{}`", id.to_prefixed()),
        route_id: id,
        sync: link.sync_local_change().await,
        hint: None,
    })
}

/// Cooldowns live in the gateway's memory, so only a running gateway can end one.
async fn clear_cooldown(
    link: &GatewayLink,
    args: RouteClearCooldownArgs,
) -> Result<RouteCooldownClearedReport, CliError> {
    let client = link
        .client()
        .ok_or(CliError::RouteCooldownRequiresGateway)?;
    let provider_id = parse_provider_id(&args.provider_id)?;
    let model = match args
        .model
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
    {
        Some(raw) => Some(
            ModelId::try_new(raw).map_err(|source| CliError::InvalidModelId {
                raw: raw.to_owned(),
                source,
            })?,
        ),
        None => None,
    };
    let cleared = client
        .clear_route_cooldowns(&provider_id, model.as_ref())
        .await?;
    Ok(RouteCooldownClearedReport {
        provider_id,
        model,
        cleared,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::RouteIdArg;

    #[test]
    fn parse_member_spec_handles_all_valid_forms() {
        let m1 = parse_member_spec("agy", RouteMemberRole::Primary).expect("bare provider");
        assert_eq!(m1.provider.as_str(), "agy");
        assert_eq!(m1.model, None);
        assert_eq!(m1.weight, 1);
        assert_eq!(m1.role, RouteMemberRole::Primary);

        let m2 = parse_member_spec("agy=70", RouteMemberRole::Primary).expect("provider+weight");
        assert_eq!(m2.provider.as_str(), "agy");
        assert_eq!(m2.model, None);
        assert_eq!(m2.weight, 70);

        let m3 = parse_member_spec("openai:gpt-5.4=30", RouteMemberRole::Primary)
            .expect("provider+model+weight");
        assert_eq!(m3.provider.as_str(), "openai");
        assert_eq!(m3.model.as_ref().map(ModelId::as_str), Some("gpt-5.4"));
        assert_eq!(m3.weight, 30);

        let m4 = parse_member_spec("anthropic:claude-sonnet-4-6", RouteMemberRole::Fallback)
            .expect("fallback with model");
        assert_eq!(m4.provider.as_str(), "anthropic");
        assert_eq!(
            m4.model.as_ref().map(ModelId::as_str),
            Some("claude-sonnet-4-6")
        );
        assert_eq!(m4.weight, 1);
        assert_eq!(m4.role, RouteMemberRole::Fallback);
    }

    #[test]
    fn parse_member_spec_rejects_invalid_inputs() {
        assert!(parse_member_spec("", RouteMemberRole::Primary).is_err());
        assert!(parse_member_spec("agy=0", RouteMemberRole::Primary).is_err());
        assert!(parse_member_spec("agy=abc", RouteMemberRole::Primary).is_err());
        assert!(parse_member_spec("agy:", RouteMemberRole::Primary).is_err());
        assert!(parse_member_spec("bad id=10", RouteMemberRole::Primary).is_err());
    }

    #[test]
    fn route_ids_take_the_spec_prefix_in_any_case() {
        for raw in ["coding", "route:coding", " ROUTE:Coding "] {
            assert_eq!(
                parse_route_id(raw).map(|id| id.to_prefixed()).ok(),
                Some("route:coding".to_owned())
            );
        }
        assert!(parse_route_id("route:").is_err());
    }

    #[tokio::test]
    async fn offline_route_lifecycle_add_list_show_toggle_remove() {
        let unique = format!(
            "liftgate-route-cmd-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        );
        let dir = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let paths = StatePaths::resolve(Some(dir.clone())).expect("resolve state paths");

        // Add a route referencing built-in `agy` and `openai`.
        let add_args = RouteAddArgs {
            id: "route:coding".to_owned(),
            strategy: "weighted".to_owned(),
            members: vec!["agy=70".to_owned(), "openai:gpt-5.4=30".to_owned()],
            fallbacks: vec!["anthropic".to_owned()],
            fallback_on: Vec::new(),
            cooldown: 120,
            opt: Some("optimized".to_owned()),
            disabled: false,
        };
        let added = execute_route_command(&paths, Some(RouteCommand::Add(Box::new(add_args))))
            .await
            .expect("add route");
        match added {
            RouteCommandOutcome::Mutated(r) => {
                assert_eq!(r.route_id.as_str(), "coding");
                assert_eq!(r.sync, GatewaySync::Offline);
            }
            other => panic!("expected Mutated, got {other:?}"),
        }

        // List routes.
        let listed = execute_route_command(&paths, None)
            .await
            .expect("list routes");
        match listed {
            RouteCommandOutcome::List(r) => {
                assert_eq!(r.source, RegistrySource::LocalFile);
                let routes = &r.overview.routes;
                assert_eq!(routes.len(), 1);
                assert_eq!(routes[0].id.as_str(), "coding");
                assert_eq!(routes[0].members.len(), 3);
                assert_eq!(routes[0].fallback_on, RouteConfig::default_fallback_on());
            }
            other => panic!("expected List, got {other:?}"),
        }

        // Show route.
        let shown = execute_route_command(
            &paths,
            Some(RouteCommand::Show(RouteIdArg {
                id: "coding".to_owned(),
            })),
        )
        .await
        .expect("show route");
        match shown {
            RouteCommandOutcome::Show(r) => {
                assert_eq!(r.detail.route.id.as_str(), "coding");
                assert!(r.detail.route.enabled);
                assert_eq!(r.detail.route.cooldown_secs, 120);
                assert_eq!(r.usage.launch, "lg cx -P route:coding");
            }
            other => panic!("expected Show, got {other:?}"),
        }

        // Disable then enable.
        execute_route_command(
            &paths,
            Some(RouteCommand::Disable(RouteIdArg {
                id: "coding".to_owned(),
            })),
        )
        .await
        .expect("disable route");
        let disabled = execute_route_command(
            &paths,
            Some(RouteCommand::Show(RouteIdArg {
                id: "coding".to_owned(),
            })),
        )
        .await
        .expect("show disabled");
        match disabled {
            RouteCommandOutcome::Show(r) => assert!(!r.detail.route.enabled),
            other => panic!("expected Show, got {other:?}"),
        }

        execute_route_command(
            &paths,
            Some(RouteCommand::Enable(RouteIdArg {
                id: "coding".to_owned(),
            })),
        )
        .await
        .expect("enable route");

        // Remove.
        execute_route_command(
            &paths,
            Some(RouteCommand::Remove(RouteIdArg {
                id: "coding".to_owned(),
            })),
        )
        .await
        .expect("remove route");

        let after_remove = execute_route_command(&paths, Some(RouteCommand::List))
            .await
            .expect("list after remove");
        match after_remove {
            RouteCommandOutcome::List(r) => assert!(r.overview.routes.is_empty()),
            other => panic!("expected List, got {other:?}"),
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
