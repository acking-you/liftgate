//! Non-destructive Pi (`pi`) `settings.json`, `models.json`, and `.pi/extensions/` sync & revert.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::HarnessSyncParams;
use crate::error::HarnessError;
use crate::fs_util::{
    backup_once_if_exists, canonicalize_clean, read_optional_utf8_file,
    remove_key_preserving_order, resolve_base_dir, strip_jsonc_to_json, user_home_dir,
    write_file_atomic,
};
use crate::ledger::{ledger_key_for_path, read_config_sync_ledger, write_config_sync_ledger};
use crate::pi::provider::{build_pi_provider_extension_ts, build_pi_provider_json};
use crate::pi::{
    PI_EPHEMERAL_API_KEY_ENV, PI_LOCAL_EXTENSION_FILENAME, PI_MANAGED_EXTENSION_SENTINEL,
    PI_MODELS_SCHEMA_URL, PI_PROVIDER_ID, PI_SETTINGS_SCHEMA_URL,
};
use crate::strip_agy_provider_prefix;

/// Resolved filesystem paths for Pi (`pi`) configuration sync and inspection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PiResolvedPaths {
    /// Primary settings file (`~/.pi/agent/settings.json` globally, or `<dir>/.pi/settings.json` locally).
    pub config_path: PathBuf,
    /// Provider registration file (`~/.pi/agent/models.json` globally, or `<dir>/.pi/extensions/liftgate-agy-provider.ts` locally).
    pub auxiliary_path: PathBuf,
}

fn resolve_pi_agent_dir() -> Result<PathBuf, HarnessError> {
    if let Some(raw) = std::env::var_os("PI_CODING_AGENT_DIR").filter(|s| !s.is_empty()) {
        let s = raw.to_string_lossy();
        if s == "~" {
            return user_home_dir();
        }
        if let Some(rest) = s.strip_prefix("~/").or_else(|| s.strip_prefix("~\\")) {
            return Ok(user_home_dir()?.join(rest));
        }
        return Ok(canonicalize_clean(Path::new(&raw)));
    }
    Ok(user_home_dir()?.join(".pi").join("agent"))
}

/// Resolves Pi's active `settings.json` and provider registration paths honoring `PI_CODING_AGENT_DIR`.
pub fn resolve_pi_paths(
    global: bool,
    project_dir: Option<&Path>,
) -> Result<PiResolvedPaths, HarnessError> {
    if global {
        let agent_dir = resolve_pi_agent_dir()?;
        Ok(PiResolvedPaths {
            config_path: agent_dir.join("settings.json"),
            auxiliary_path: agent_dir.join("models.json"),
        })
    } else {
        let base = resolve_base_dir(project_dir)?;
        let pi_dir = base.join(".pi");
        Ok(PiResolvedPaths {
            config_path: pi_dir.join("settings.json"),
            auxiliary_path: pi_dir.join("extensions").join(PI_LOCAL_EXTENSION_FILENAME),
        })
    }
}

/// Parses an existing JSON/JSONC object file (`settings.json` or `models.json`).
pub fn read_existing_pi_json_object(path: &Path) -> Result<Map<String, Value>, HarnessError> {
    let (exists, raw) = read_optional_utf8_file(path)?;
    if !exists || raw.trim().is_empty() {
        return Ok(Map::new());
    }
    let stripped = strip_jsonc_to_json(&raw);
    if stripped.trim().is_empty() {
        return Ok(Map::new());
    }
    let val: Value = serde_json::from_str(&stripped).map_err(|source| HarnessError::Json {
        path: path.to_path_buf(),
        source,
    })?;
    val.as_object()
        .cloned()
        .ok_or_else(|| HarnessError::ConfigRootNotObject {
            path: path.to_path_buf(),
        })
}

/// Extracts `<defaultProvider>/<defaultModel>` (or `<defaultModel>`) from Pi's `settings.json`.
#[must_use]
pub fn inspect_pi_default_model(settings_obj: &Map<String, Value>) -> Option<String> {
    let model = settings_obj
        .get("defaultModel")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?;
    if let Some(prov) = settings_obj
        .get("defaultProvider")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        Some(format!("{prov}/{model}"))
    } else {
        Some(model.to_owned())
    }
}

/// Checks whether a parsed `models.json` object carries Liftgate's `providers.agy` entry.
#[must_use]
pub fn has_liftgate_managed_pi_models_json(models_obj: &Map<String, Value>) -> bool {
    models_obj
        .get("providers")
        .and_then(|providers| providers.get(PI_PROVIDER_ID))
        .is_some_and(is_liftgate_provider)
}

fn is_liftgate_provider(provider: &Value) -> bool {
    provider.get("name").and_then(Value::as_str) == Some("Liftgate")
        && provider.get("api").and_then(Value::as_str) == Some("openai-responses")
}

fn render_json_map_pretty(path: &Path, obj: &Map<String, Value>) -> Result<String, HarnessError> {
    let mut rendered =
        serde_json::to_string_pretty(&Value::Object(obj.clone())).map_err(|source| {
            HarnessError::Json {
                path: path.to_path_buf(),
                source,
            }
        })?;
    rendered.push('\n');
    Ok(rendered)
}

fn write_json_map_pretty(
    path: &Path,
    obj: &Map<String, Value>,
    secret_mode: bool,
) -> Result<String, HarnessError> {
    let rendered = render_json_map_pretty(path, obj)?;
    write_file_atomic(path, rendered.as_bytes(), secret_mode)?;
    Ok(rendered)
}

/// Non-destructively writes or updates Pi's configuration without an external ledger path.
pub fn write_or_update_pi_config(
    paths: &PiResolvedPaths,
    global: bool,
    params: &HarnessSyncParams,
    print_only: bool,
) -> Result<String, HarnessError> {
    write_or_update_pi_config_with_ledger(None, paths, global, params, print_only)
}

/// Non-destructively merges Liftgate's `agy` provider and default model selection into Pi's
/// configuration, recording displaced keys in `ledger_path` for clean `--uninstall` restoration.
pub fn write_or_update_pi_config_with_ledger(
    ledger_path: Option<&Path>,
    paths: &PiResolvedPaths,
    global: bool,
    params: &HarnessSyncParams,
    print_only: bool,
) -> Result<String, HarnessError> {
    let settings_existed = paths.config_path.is_file();
    let aux_existed = paths.auxiliary_path.is_file();

    let mut settings_obj = if print_only {
        Map::new()
    } else {
        read_existing_pi_json_object(&paths.config_path)?
    };
    let ledger_key = ledger_key_for_path(&paths.config_path);
    let mut ledger = match ledger_path {
        Some(lp) if !print_only => read_config_sync_ledger(lp)?,
        _ => Default::default(),
    };
    let is_first_record = !ledger.pi.contains_key(&ledger_key);
    let mut record = ledger.pi.remove(&ledger_key).unwrap_or_default();
    if is_first_record {
        record.global = global;
        record.settings_existed_before_sync = settings_existed;
        record.aux_existed_before_sync = aux_existed;
        record.previous_default_provider = settings_obj.get("defaultProvider").cloned();
        record.previous_default_model = settings_obj.get("defaultModel").cloned();
        record.previous_default_tools = settings_obj.get("defaultTools").cloned();
    }

    if !settings_obj.contains_key("$schema") {
        settings_obj.insert(
            "$schema".to_owned(),
            Value::String(PI_SETTINGS_SCHEMA_URL.to_owned()),
        );
    }

    let primary = strip_agy_provider_prefix(&params.primary_model);
    settings_obj.insert(
        "defaultProvider".to_owned(),
        Value::String(PI_PROVIDER_ID.to_owned()),
    );
    record.wrote_default_provider = Some(PI_PROVIDER_ID.to_owned());
    settings_obj.insert("defaultModel".to_owned(), Value::String(primary.to_owned()));
    record.wrote_default_model = Some(primary.to_owned());

    let codemode_tools_val = json!(["+codemode"]);
    if !params.no_code_mode {
        if !settings_obj.contains_key("defaultTools") {
            settings_obj.insert("defaultTools".to_owned(), codemode_tools_val.clone());
            record.wrote_default_tools = Some(codemode_tools_val);
        }
    } else if record
        .wrote_default_tools
        .as_ref()
        .is_some_and(|w| settings_obj.get("defaultTools") == Some(w))
    {
        match &record.previous_default_tools {
            Some(prev) => {
                settings_obj.insert("defaultTools".to_owned(), prev.clone());
            }
            None => {
                let _ = remove_key_preserving_order(&mut settings_obj, "defaultTools");
            }
        }
        record.wrote_default_tools = None;
    }

    let aux_rendered = if global {
        let mut models_obj = if print_only {
            Map::new()
        } else {
            read_existing_pi_json_object(&paths.auxiliary_path)?
        };
        if is_first_record {
            let prev_prov = models_obj
                .get("providers")
                .and_then(Value::as_object)
                .and_then(|p| p.get(PI_PROVIDER_ID))
                .cloned();
            record.models_providers_was_absent = !models_obj.contains_key("providers");
            record.previous_provider_agy = prev_prov;
        }
        if !models_obj.contains_key("$schema") {
            models_obj.insert(
                "$schema".to_owned(),
                Value::String(PI_MODELS_SCHEMA_URL.to_owned()),
            );
        }
        let key_reference = print_only.then(|| format!("${PI_EPHEMERAL_API_KEY_ENV}"));
        let prov_val = build_pi_provider_json(params, key_reference.as_deref())?;
        let providers = models_obj
            .entry("providers".to_owned())
            .or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut()
            .ok_or_else(|| HarnessError::PiProvidersNotObject {
                path: paths.auxiliary_path.clone(),
            })?;
        providers.insert(PI_PROVIDER_ID.to_owned(), prov_val);
        render_json_map_pretty(&paths.auxiliary_path, &models_obj)?
    } else {
        if !print_only {
            let (exists, text) = read_optional_utf8_file(&paths.auxiliary_path)?;
            if exists && !text.starts_with(PI_MANAGED_EXTENSION_SENTINEL) {
                return Err(HarnessError::PiExtensionOccupied {
                    path: paths.auxiliary_path.clone(),
                });
            }
        }
        build_pi_provider_extension_ts(params, true, None)?
    };

    let settings_rendered = render_json_map_pretty(&paths.config_path, &settings_obj)?;
    if !print_only {
        backup_once_if_exists(&paths.config_path)?;
        backup_once_if_exists(&paths.auxiliary_path)?;
        if let Some(lp) = ledger_path {
            ledger.pi.insert(ledger_key, record);
            write_config_sync_ledger(lp, &ledger)?;
        }
        write_file_atomic(&paths.auxiliary_path, aux_rendered.as_bytes(), true)?;
        write_file_atomic(&paths.config_path, settings_rendered.as_bytes(), false)?;
    }
    Ok(format!(
        "{settings_rendered}\n# --- {} ---\n{aux_rendered}",
        paths.auxiliary_path.display()
    ))
}

/// Removes Liftgate's managed Pi settings without an external ledger path.
pub fn uninstall_pi_config(paths: &PiResolvedPaths, global: bool) -> Result<bool, HarnessError> {
    uninstall_pi_config_with_ledger(None, paths, global)
}

/// Restores Pi's `settings.json` and `models.json` / `.pi/extensions/` using `ledger_path`.
pub fn uninstall_pi_config_with_ledger(
    ledger_path: Option<&Path>,
    paths: &PiResolvedPaths,
    global: bool,
) -> Result<bool, HarnessError> {
    let ledger_key = ledger_key_for_path(&paths.config_path);
    let mut ledger = match ledger_path {
        Some(lp) => read_config_sync_ledger(lp)?,
        None => Default::default(),
    };
    let record_opt = ledger.pi.remove(&ledger_key);
    let mut changed = false;

    if paths.config_path.is_file() {
        let mut settings_obj = read_existing_pi_json_object(&paths.config_path)?;
        if let Some(ref rec) = record_opt {
            if settings_obj.get("defaultProvider").and_then(Value::as_str) == Some(PI_PROVIDER_ID) {
                match &rec.previous_default_provider {
                    Some(prev) => {
                        settings_obj.insert("defaultProvider".to_owned(), prev.clone());
                    }
                    None => {
                        let _ = remove_key_preserving_order(&mut settings_obj, "defaultProvider");
                    }
                }
                changed = true;
            }
            if rec.wrote_default_model.as_deref().is_some_and(|w| {
                settings_obj.get("defaultModel").and_then(Value::as_str) == Some(w)
            }) {
                match &rec.previous_default_model {
                    Some(prev) => {
                        settings_obj.insert("defaultModel".to_owned(), prev.clone());
                    }
                    None => {
                        let _ = remove_key_preserving_order(&mut settings_obj, "defaultModel");
                    }
                }
                changed = true;
            }
            if rec
                .wrote_default_tools
                .as_ref()
                .is_some_and(|w| settings_obj.get("defaultTools") == Some(w))
            {
                match &rec.previous_default_tools {
                    Some(prev) => {
                        settings_obj.insert("defaultTools".to_owned(), prev.clone());
                    }
                    None => {
                        let _ = remove_key_preserving_order(&mut settings_obj, "defaultTools");
                    }
                }
                changed = true;
            }
        } else if settings_obj.get("defaultProvider").and_then(Value::as_str)
            == Some(PI_PROVIDER_ID)
        {
            let _ = remove_key_preserving_order(&mut settings_obj, "defaultProvider");
            let _ = remove_key_preserving_order(&mut settings_obj, "defaultModel");
            if settings_obj.get("defaultTools") == Some(&json!(["+codemode"])) {
                let _ = remove_key_preserving_order(&mut settings_obj, "defaultTools");
            }
            changed = true;
        }

        if changed {
            let only_schema = settings_obj.is_empty()
                || (settings_obj.len() == 1 && settings_obj.contains_key("$schema"));
            if only_schema
                && record_opt
                    .as_ref()
                    .is_none_or(|r| !r.settings_existed_before_sync)
            {
                fs::remove_file(&paths.config_path).map_err(|source| HarnessError::Io {
                    path: paths.config_path.clone(),
                    source,
                })?;
            } else {
                let _ = write_json_map_pretty(&paths.config_path, &settings_obj, false)?;
            }
        }
    }

    if global {
        if paths.auxiliary_path.is_file() {
            let mut models_obj = read_existing_pi_json_object(&paths.auxiliary_path)?;
            let mut aux_changed = false;
            if let Some(pmap) = models_obj
                .get_mut("providers")
                .and_then(Value::as_object_mut)
                && pmap.get(PI_PROVIDER_ID).is_some_and(is_liftgate_provider)
            {
                if let Some(prev) = record_opt
                    .as_ref()
                    .and_then(|r| r.previous_provider_agy.clone())
                {
                    pmap.insert(PI_PROVIDER_ID.to_owned(), prev);
                } else {
                    let _ = remove_key_preserving_order(pmap, PI_PROVIDER_ID);
                }
                aux_changed = true;
            }
            if aux_changed {
                changed = true;
                let providers_empty = models_obj
                    .get("providers")
                    .and_then(Value::as_object)
                    .is_some_and(Map::is_empty);
                if providers_empty
                    && record_opt
                        .as_ref()
                        .is_none_or(|r| r.models_providers_was_absent)
                {
                    let _ = remove_key_preserving_order(&mut models_obj, "providers");
                }
                let only_schema = models_obj.is_empty()
                    || (models_obj.len() == 1 && models_obj.contains_key("$schema"));
                if only_schema
                    && record_opt
                        .as_ref()
                        .is_none_or(|r| !r.aux_existed_before_sync)
                {
                    fs::remove_file(&paths.auxiliary_path).map_err(|source| HarnessError::Io {
                        path: paths.auxiliary_path.clone(),
                        source,
                    })?;
                } else {
                    let _ = write_json_map_pretty(&paths.auxiliary_path, &models_obj, true)?;
                }
            }
        }
    } else if paths.auxiliary_path.is_file() {
        let (_, text) = read_optional_utf8_file(&paths.auxiliary_path)?;
        if text.starts_with(PI_MANAGED_EXTENSION_SENTINEL) {
            fs::remove_file(&paths.auxiliary_path).map_err(|source| HarnessError::Io {
                path: paths.auxiliary_path.clone(),
                source,
            })?;
            changed = true;
        }
    }

    if let Some(lp) = ledger_path
        && record_opt.is_some()
    {
        write_config_sync_ledger(lp, &ledger)?;
    }
    Ok(changed)
}
