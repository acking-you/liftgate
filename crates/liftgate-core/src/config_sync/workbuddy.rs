//! `lg config workbuddy` / `lg config workbuddy-ai`: the gateway's models in the user's own
//! WorkBuddy home, for WorkBuddy started without `lg wb`.
//!
//! This is the only command that writes `~/.workbuddy[-ai]`, and only its `models.json` (plus
//! `liftgate-models.json`, the record of what Liftgate wrote): the same Responses entries `lg wb`
//! writes, on the fixed launch scope `/l/workbuddy/config`. Other entries and the user's edits
//! on Liftgate's are kept, and `--uninstall` takes Liftgate's entries out again. WorkBuddy
//! rewrites the file itself while it runs, so nothing is written while it does. `--print`, with
//! or without `--uninstall`, writes nothing and shows the result with every credential hidden.

use liftgate_workbuddy_home::{Build, LAUNCH_HARNESS};

use super::{ConfigSyncOutcome, ConfigSyncTargetResult};
use crate::cli::ConfigArgs;
use crate::daemon::ensure_gateway_ready_for_provider_target;
use crate::desktop::{
    config_target, find_running_desktop_pids, gateway_entries, native_workbuddy_home,
    workbuddy_kind,
};
use crate::error::CliError;
use crate::state::StatePaths;

/// The launch id of the entries `lg config workbuddy` writes.
const CONFIG_LAUNCH: &str = "config";
const MODELS_FILE: &str = "models.json";

pub(super) async fn config_workbuddy(
    state_paths: &StatePaths,
    args: &ConfigArgs,
    build: Build,
) -> Result<ConfigSyncOutcome, CliError> {
    let target_name = config_target(build);
    let native_home = native_workbuddy_home(build)?;
    let models_path = native_home.join(MODELS_FILE);
    let result = |action, rendered_preview, primary_model| ConfigSyncOutcome {
        global: true,
        results: vec![ConfigSyncTargetResult {
            target: target_name,
            action,
            config_path: models_path.clone(),
            catalog_path: None,
            primary_model,
            fast_model: None,
            rendered_preview,
            project_untrusted_codex_note: false,
            require_env_key_warn: false,
        }],
    };

    if args.uninstall && args.print {
        // `--print` never writes: show what removing Liftgate's entries would leave.
        let rendered = liftgate_workbuddy_home::preview_removal(&native_home)?
            .map(|preview| serde_json::to_string_pretty(&preview).unwrap_or_default());
        let action = if rendered.is_some() {
            "printed"
        } else {
            "not_present"
        };
        return Ok(result(action, rendered, None));
    }
    if args.uninstall {
        refuse_while_running(build)?;
        let removed = liftgate_workbuddy_home::remove_models(&native_home)?;
        return Ok(result(
            if removed { "removed" } else { "not_present" },
            None,
            None,
        ));
    }
    if args.offline {
        return Err(CliError::WorkBuddyConfigOffline);
    }
    if !native_home.is_dir() {
        return Err(CliError::WorkBuddyHomeMissing {
            app: build.display_name(),
            path: native_home,
        });
    }
    if !args.print {
        refuse_while_running(build)?;
    }

    let mut target = ensure_gateway_ready_for_provider_target(
        state_paths,
        args.listen,
        args.remote.as_deref(),
        args.api_key.clone(),
        args.model.as_deref(),
        None,
        None,
        !args.print,
    )
    .await?;
    target.launch = Some(format!("{LAUNCH_HARNESS}/{CONFIG_LAUNCH}"));
    let entries = gateway_entries(&target).await?;

    if args.print {
        // Redacted: the file may hold other providers' keys besides the gateway's.
        let preview = liftgate_workbuddy_home::preview_models(&native_home, &entries.sync())?;
        let rendered = serde_json::to_string_pretty(&preview).unwrap_or_default();
        return Ok(result("printed", Some(rendered), None));
    }
    let synced = liftgate_workbuddy_home::sync_models(&native_home, &entries.sync())?;
    Ok(result(
        "synced",
        None,
        Some(format!("{} models via {}", synced.listed, entries.url)),
    ))
}

fn refuse_while_running(build: Build) -> Result<(), CliError> {
    let running = find_running_desktop_pids(workbuddy_kind(build), None);
    if running.is_empty() {
        return Ok(());
    }
    Err(CliError::WorkBuddyRunningForConfig {
        app: build.display_name(),
        target: config_target(build),
        pids: running
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(", "),
    })
}
