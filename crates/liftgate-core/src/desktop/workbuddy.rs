//! `lg wb` / `lg wba`: WorkBuddy on a config home of Liftgate's own.
//!
//! WorkBuddy is started with `WORKBUDDY_CONFIG_DIR` naming the managed home
//! (`liftgate-workbuddy-home`), in its own environment only. The home's `models.json` lists the
//! gateway's catalog as Responses-API models on the launch scope `/l/workbuddy/<launch>`, so
//! every model and route shows in WorkBuddy's own picker. Electron keeps one WorkBuddy at a time:
//! when one already runs, nothing is changed unless `--restart` asks to quit it gracefully first.

use std::collections::HashMap;

use liftgate_workbuddy_home::{
    Build, CatalogModel, HomeSpec, LAUNCH_HARNESS, ModelsSync, sync_models,
};

use super::*;
use crate::cli::{WorkBuddyArgs, WorkBuddyBuild};
use crate::daemon::ActiveGatewayTarget;

/// Used when the gateway does not report a model's output limit.
const FALLBACK_MAX_OUTPUT_TOKENS: u64 = 32_768;
/// Efforts offered when the gateway's catalog cannot say which a model takes.
const FALLBACK_EFFORTS: [&str; 3] = ["low", "medium", "high"];
const FALLBACK_EFFORT: &str = "medium";

/// The process kind of a WorkBuddy build.
#[must_use]
pub const fn workbuddy_kind(build: Build) -> DesktopKind {
    match build {
        Build::China => DesktopKind::WorkBuddy,
        Build::International => DesktopKind::WorkBuddyAi,
    }
}

/// The build `--build` names, else `default` (the China build for `lg wb`, the international
/// one for `lg wba`).
#[must_use]
pub const fn workbuddy_build(flag: Option<WorkBuddyBuild>, default: WorkBuddyBuild) -> Build {
    let build = match flag {
        Some(build) => build,
        None => default,
    };
    match build {
        WorkBuddyBuild::Cn => Build::China,
        WorkBuddyBuild::Ai => Build::International,
    }
}

/// `lg wb` / `lg wba`: the launcher command of a build.
const fn launcher_command(build: Build) -> &'static str {
    match build {
        Build::China => "wb",
        Build::International => "wba",
    }
}

/// `lg config <target>`: the configuration target of a build.
pub(crate) const fn config_target(build: Build) -> &'static str {
    match build {
        Build::China => "workbuddy",
        Build::International => "workbuddy-ai",
    }
}

/// The user's own WorkBuddy config home: the one the environment names, else the build's.
pub fn native_workbuddy_home(build: Build) -> Result<PathBuf, CliError> {
    liftgate_workbuddy_home::native_home_override(build).map_or_else(
        || user_home_dir().map(|home| liftgate_workbuddy_home::default_native_home(build, &home)),
        Ok,
    )
}

/// Launches WorkBuddy on Liftgate's config home for its build and gateway.
pub async fn launch_workbuddy(
    state_paths: &StatePaths,
    args: WorkBuddyArgs,
    default_build: WorkBuddyBuild,
) -> Result<DesktopLaunchOutcome, CliError> {
    let build = workbuddy_build(args.build, default_build);
    let kind = workbuddy_kind(build);
    // `--workbuddy-bin`, else the build's own variable: a variable both builds read would start
    // one build on the other's home.
    let explicit_bin = args.workbuddy_bin.clone().or_else(|| {
        std::env::var_os(build.bin_env())
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    });
    let explicit_bin = explicit_bin.as_deref();
    let app_bin = resolve_workbuddy(build, explicit_bin)?;
    let native_home = native_workbuddy_home(build)?;

    // A second start only brings the running WorkBuddy forward, on whatever home it runs, and a
    // rename of `models.json` under it goes unseen: change nothing unless asked to restart it.
    let running = find_running_desktop_pids(kind, explicit_bin);
    if !running.is_empty() && !args.restart {
        return Err(already_running(build, &running));
    }

    let target = ensure_gateway_ready_for_provider_target(
        state_paths,
        args.listen,
        args.remote.as_deref(),
        args.api_key.clone(),
        None,
        args.provider.as_deref(),
        args.opt.as_deref(),
        true,
    )
    .await?;
    // WorkBuddy trusts a specific command. Keep the random launch id out of
    // its saved arguments. The child inherits it below through launch_env.
    let image_server = target.desktop_image_server(state_paths, args.image_provider.as_deref())?;
    let target = target.with_launch(LAUNCH_HARNESS);
    let entries = gateway_entries(&target).await?;
    let endpoint = target.client.scoped_base_url(target.route_spec.as_deref());
    let home = liftgate_workbuddy_home::prepare(&HomeSpec {
        state_root: state_paths.root(),
        build,
        native_home: &native_home,
        endpoint: &endpoint,
    })?;

    // Quit a running WorkBuddy only once everything that can fail before the write has passed,
    // so a typo or an unreachable gateway never leaves it closed.
    if !running.is_empty() {
        stop_running_desktop_app(kind, explicit_bin).await;
        let left = find_running_desktop_pids(kind, explicit_bin);
        if !left.is_empty() {
            return Err(already_running(build, &left));
        }
    }
    let synced = sync_models(&home.home, &entries.sync())?;
    let registered = liftgate_workbuddy_home::sync_image_server(&home.home, image_server.as_ref())?;

    let mut env = vec![
        (
            liftgate_workbuddy_home::CONFIG_DIR_ENV.to_owned(),
            home.home.display().to_string(),
        ),
        (
            build.source_home_env().to_owned(),
            home.native_home.display().to_string(),
        ),
    ];
    env.extend(desktop_no_proxy(target.client.base_url()));
    env.extend(target.launch_env());

    let tracked = spawn_desktop_application(
        state_paths,
        kind,
        &app_bin,
        explicit_bin,
        &args.passthrough_args,
        &env,
    )
    .await?;

    let pids = tracked
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    let mut outcome = DesktopLaunchOutcome {
        kind,
        headline: format!(
            "{} launched via Liftgate (persistent config home)",
            build.display_name()
        ),
        rows: vec![
            ("App", app_bin.display_label().to_owned()),
            ("Responses API", entries.url),
            (
                "Models",
                format!("{} in {}", synced.listed, synced.path.display()),
            ),
            ("Config Home", home.home.display().to_string()),
            ("History From", home.native_home.display().to_string()),
            (
                "PID",
                if pids.is_empty() {
                    "-".to_owned()
                } else {
                    pids
                },
            ),
        ],
        restored_sessions: None,
        waited_foreground: false,
        watcher_fallback_warn: false,
    };
    if registered {
        outcome.rows.push((
            "Image tool",
            "On first use, trust liftgate_images in Connectors → Custom connectors, then start a new task.".into(),
        ));
    }
    Ok(outcome)
}

fn already_running(build: Build, pids: &[u32]) -> CliError {
    CliError::WorkBuddyAlreadyRunning {
        app: build.display_name(),
        launcher: launcher_command(build),
        pids: pids
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(", "),
    }
}

/// The gateway's models as WorkBuddy entries on a launch scope, with the URL and key they use:
/// what `lg wb` and `lg config workbuddy` both write.
pub(crate) struct GatewayEntries {
    pub(crate) url: String,
    pub(crate) api_key: String,
    pub(crate) models: Vec<CatalogModel>,
}

impl GatewayEntries {
    pub(crate) fn sync(&self) -> ModelsSync<'_> {
        ModelsSync {
            url: &self.url,
            api_key: &self.api_key,
            models: &self.models,
        }
    }
}

/// Lists the gateway's models on `target`'s scope (`/l/workbuddy/<launch>[/p/<spec>]`).
pub(crate) async fn gateway_entries(
    target: &ActiveGatewayTarget,
) -> Result<GatewayEntries, CliError> {
    let scope = target.scope_path();
    let discovered = target.client.fetch_models_in(&scope).await?;
    // Efforts come from the catalog Codex reads; without it every model offers the usual three.
    let efforts = match target
        .client
        .fetch_codex_catalog_json_in(&scope, &target.default_model, None)
        .await
    {
        Ok(body) => catalog_efforts(&body),
        Err(_) => HashMap::new(),
    };
    Ok(GatewayEntries {
        url: format!("{}/v1", target.scoped_base_url().trim_end_matches('/')),
        api_key: normalize_optional_api_key(target.api_key.as_deref())
            .unwrap_or_else(|| PLACEHOLDER_API_KEY.to_owned()),
        models: catalog_models(&discovered, &efforts),
    })
}

/// `(efforts, default effort)` by model id, read from the gateway's Codex catalog
/// (`/v1/codex-models`), which lists the efforts each model takes.
fn catalog_efforts(body: &[u8]) -> HashMap<String, (Vec<String>, Option<String>)> {
    #[derive(Deserialize)]
    struct Catalog {
        #[serde(default)]
        models: Vec<Entry>,
    }
    #[derive(Deserialize)]
    struct Entry {
        slug: String,
        #[serde(default)]
        default_reasoning_level: Option<String>,
        #[serde(default)]
        supported_reasoning_levels: Vec<Level>,
    }
    #[derive(Deserialize)]
    struct Level {
        effort: String,
    }

    let Ok(catalog) = serde_json::from_slice::<Catalog>(body) else {
        return HashMap::new();
    };
    catalog
        .models
        .into_iter()
        .map(|entry| {
            let efforts: Vec<String> = entry
                .supported_reasoning_levels
                .into_iter()
                .map(|level| level.effort)
                .collect();
            let default = entry
                .default_reasoning_level
                .filter(|effort| efforts.contains(effort))
                .or_else(|| efforts.last().cloned());
            (entry.slug, (efforts, default))
        })
        .collect()
}

/// The gateway's listed models as WorkBuddy entries.
fn catalog_models(
    discovered: &[DiscoveredModel],
    efforts: &HashMap<String, (Vec<String>, Option<String>)>,
) -> Vec<CatalogModel> {
    discovered
        .iter()
        .filter(|model| !model.id.trim().is_empty())
        .map(|model| {
            let id = model.id.trim().to_owned();
            let (session_window, _) = model.context_limits();
            let (efforts, default_effort) = efforts.get(&id).cloned().unwrap_or_else(|| {
                (
                    FALLBACK_EFFORTS.map(str::to_owned).to_vec(),
                    Some(FALLBACK_EFFORT.to_owned()),
                )
            });
            CatalogModel {
                name: if model.display_name.trim().is_empty() {
                    id.clone()
                } else {
                    model.display_name.clone()
                },
                context_window: model.context_window.max(session_window),
                default_context: session_window,
                max_output_tokens: match model.max_output_tokens {
                    0 => FALLBACK_MAX_OUTPUT_TOKENS,
                    tokens => tokens,
                },
                supports_images: liftgate_harness::pi::pi_model_supports_images(&id),
                efforts,
                default_effort,
                id,
            }
        })
        .collect()
}
