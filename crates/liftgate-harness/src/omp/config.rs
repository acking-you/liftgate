//! Structure-preserving Oh My Pi (`omp`) `models.yml` & `config.yml` surgical merge, revert, and inspect.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::error::HarnessError;
use crate::fs_util::{
    backup_once_if_exists, canonicalize_clean, read_optional_utf8_file, resolve_base_dir,
    user_home_dir, write_file_atomic,
};
use crate::ledger::{
    OmpManagedRecord, ledger_key_for_path, read_config_sync_ledger, write_config_sync_ledger,
};
use crate::omp::provider::{
    build_omp_provider_extension_ts, omp_model_supports_images,
    render_omp_provider_agy_yaml_block_indented,
};
use crate::omp::{
    OMP_FAST_ROLE_KEYS, OMP_LOCAL_EXTENSION_FILENAME, OMP_LOCAL_EXTENSION_REL_PATH,
    OMP_MANAGED_EXTENSION_SENTINEL, OMP_PRIMARY_ROLE_KEYS, OMP_PROVIDER_ID,
};
use crate::yaml_edit::{
    YamlScalar, YamlSubEntry, YamlTopSection, ensure_lf, parse_mapping_section,
    parse_yaml_document, parse_yaml_string_sequence_section, render_and_validate_yaml_document,
    revert_yaml_2level_scalars, revert_yaml_top_scalars, split_yaml_key_and_rhs,
    strip_yaml_inline_comment, unquote_yaml_scalar, upsert_yaml_2level_scalars,
    upsert_yaml_top_scalars, yaml_quote_scalar,
};
use crate::{HarnessSyncParams, OmpCodeModePolicy, strip_agy_provider_prefix};

/// Resolved filesystem paths for Oh My Pi (`omp`) configuration sync and inspection.
#[derive(Clone, Debug)]
pub struct OmpResolvedPaths {
    /// Primary YAML config (`~/.omp/agent/config.yml` globally, or `<dir>/.omp/config.yml` locally).
    pub config_path: PathBuf,
    /// Provider registration file (`~/.omp/agent/models.yml` globally, or `<dir>/.omp/liftgate-agy-provider.ts` locally).
    pub auxiliary_path: PathBuf,
}

/// Resolves Oh My Pi's active config and provider paths honoring `@oh-my-pi/pi-utils` rules.
pub fn resolve_omp_paths(
    global: bool,
    project_dir: Option<&Path>,
) -> Result<OmpResolvedPaths, HarnessError> {
    if !global {
        let omp_dir = resolve_base_dir(project_dir)?.join(".omp");
        return Ok(OmpResolvedPaths {
            config_path: omp_dir.join("config.yml"),
            auxiliary_path: omp_dir.join(OMP_LOCAL_EXTENSION_FILENAME),
        });
    }

    let omp_profile = std::env::var("OMP_PROFILE").ok();
    let pi_profile = std::env::var("PI_PROFILE").ok();
    let profile = omp_profile
        .as_deref()
        .or(pi_profile.as_deref())
        .and_then(normalize_omp_profile_name);

    let agent_dir = if let Some(explicit) = std::env::var_os("PI_CODING_AGENT_DIR")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
    {
        canonicalize_clean(&explicit)
    } else if let Some(cfg_root) = std::env::var_os("PI_CONFIG_DIR")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
    {
        let root = canonicalize_clean(&cfg_root);
        match &profile {
            Some(prof) => root.join("profiles").join(prof).join("agent"),
            None => root.join("agent"),
        }
    } else {
        let home = user_home_dir()?;
        #[cfg(windows)]
        let base_root = home.join(".omp");
        #[cfg(not(windows))]
        let base_root = {
            let dot_omp = home.join(".omp");
            if dot_omp.exists() {
                dot_omp
            } else {
                let xdg_root = std::env::var_os("XDG_CONFIG_HOME")
                    .filter(|s| !s.is_empty())
                    .map_or_else(|| home.join(".config"), PathBuf::from)
                    .join("omp");
                if xdg_root.exists() { xdg_root } else { dot_omp }
            }
        };
        match &profile {
            Some(prof) => base_root.join("profiles").join(prof).join("agent"),
            None => base_root.join("agent"),
        }
    };

    let config_filename = match &profile {
        Some(prof) => format!("config.{prof}.yml"),
        None => "config.yml".to_owned(),
    };
    Ok(OmpResolvedPaths {
        config_path: agent_dir.join(config_filename),
        auxiliary_path: agent_dir.join("models.yml"),
    })
}

fn normalize_omp_profile_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("default") {
        return None;
    }
    let valid = trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    valid.then(|| trimmed.to_owned())
}

/// Writes or previews persistent Oh My Pi (`omp`) configuration files without a state ledger.
pub fn write_or_update_omp_config(
    global: bool,
    paths: &OmpResolvedPaths,
    params: &HarnessSyncParams,
    print_only: bool,
) -> Result<String, HarnessError> {
    write_or_update_omp_config_with_ledger(None, global, paths, params, print_only)
}

/// Writes or previews persistent Oh My Pi (`omp`) configuration files, recording prior user values
/// in `ledger_path` when provided. Validates all generated YAML before writing any file.
pub fn write_or_update_omp_config_with_ledger(
    ledger_path: Option<&Path>,
    global: bool,
    paths: &OmpResolvedPaths,
    params: &HarnessSyncParams,
    print_only: bool,
) -> Result<String, HarnessError> {
    let (cfg_exists_now, mut cfg_text) = read_optional_utf8_file(&paths.config_path)?;
    let (aux_exists_now, mut aux_text) = read_optional_utf8_file(&paths.auxiliary_path)?;

    let mut ledger = match ledger_path {
        Some(lp) => Some((lp, read_config_sync_ledger(lp)?)),
        None => None,
    };
    let ledger_key = ledger_key_for_path(&paths.config_path);

    let (cfg_existed_before, aux_existed_before) = if let Some((_, ref lg)) = ledger
        && let Some(prior) = lg.omp.get(&ledger_key)
    {
        if cfg_exists_now {
            let _ = revert_omp_config_yaml_with_record(&mut cfg_text, prior, &paths.config_path)?;
        }
        if global && aux_exists_now {
            let (reverted_models, _) = revert_omp_models_yaml(
                &aux_text,
                prior.wrote_providers_agy_yaml.as_deref(),
                prior.previous_providers_agy_yaml.as_deref(),
                prior.previous_providers_header_rhs.as_deref(),
                &paths.auxiliary_path,
            )?;
            aux_text = reverted_models;
        }
        (
            prior.config_existed_before_sync,
            prior.aux_existed_before_sync,
        )
    } else {
        (cfg_exists_now, aux_exists_now)
    };

    let code_mode = if params.no_code_mode {
        OmpCodeModePolicy::Disabled
    } else {
        OmpCodeModePolicy::Standard
    };
    let local_ext_slice = [OMP_LOCAL_EXTENSION_REL_PATH.to_owned()];
    let mut rec = merge_omp_config_yaml_with_record(
        &mut cfg_text,
        params,
        code_mode,
        (!global).then_some(local_ext_slice.as_slice()),
        &paths.config_path,
    )?;
    rec.global = global;
    rec.config_existed_before_sync = cfg_existed_before;
    rec.aux_existed_before_sync = aux_existed_before;

    let aux_rendered = if global {
        let (merged_models, prev_agy, wrote_agy, prev_header_rhs) =
            merge_omp_models_yaml(&aux_text, params, None, &paths.auxiliary_path)?;
        rec.previous_providers_agy_yaml = prev_agy;
        rec.wrote_providers_agy_yaml = Some(wrote_agy);
        rec.previous_providers_header_rhs = prev_header_rhs;
        merged_models
    } else {
        build_omp_provider_extension_ts(params, None, None)?
    };

    if !print_only {
        backup_once_if_exists(&paths.config_path)?;
        write_file_atomic(&paths.config_path, cfg_text.as_bytes(), true)?;
        if global {
            backup_once_if_exists(&paths.auxiliary_path)?;
        }
        write_file_atomic(&paths.auxiliary_path, aux_rendered.as_bytes(), true)?;
        if let Some((lp, ref mut lg)) = ledger {
            lg.omp.insert(ledger_key, rec);
            write_config_sync_ledger(lp, lg)?;
        }
    }

    Ok(format!(
        "{cfg_text}\n# --- {} ---\n{aux_rendered}",
        paths.auxiliary_path.display()
    ))
}

/// Uninstalls Liftgate's Oh My Pi configuration without a state ledger.
pub fn uninstall_omp_config(global: bool, paths: &OmpResolvedPaths) -> Result<bool, HarnessError> {
    uninstall_omp_config_with_ledger(None, global, paths)
}

/// Uninstalls Liftgate's Oh My Pi configuration, restoring prior displaced values from `ledger_path`.
pub fn uninstall_omp_config_with_ledger(
    ledger_path: Option<&Path>,
    global: bool,
    paths: &OmpResolvedPaths,
) -> Result<bool, HarnessError> {
    let ledger_key = ledger_key_for_path(&paths.config_path);
    let mut any_changed = false;

    if let Some(lp) = ledger_path {
        let mut lg = read_config_sync_ledger(lp)?;
        if let Some(rec) = lg.omp.remove(&ledger_key) {
            let (cfg_exists, mut cfg_text) = read_optional_utf8_file(&paths.config_path)?;
            if cfg_exists
                && revert_omp_config_yaml_with_record(&mut cfg_text, &rec, &paths.config_path)?
            {
                any_changed = true;
                if cfg_text.trim().is_empty() && !rec.config_existed_before_sync {
                    let _ = fs::remove_file(&paths.config_path);
                } else {
                    write_file_atomic(&paths.config_path, cfg_text.as_bytes(), true)?;
                }
            }

            if rec.global {
                let (models_exists, models_text) = read_optional_utf8_file(&paths.auxiliary_path)?;
                if models_exists {
                    let (reverted, models_changed) = revert_omp_models_yaml(
                        &models_text,
                        rec.wrote_providers_agy_yaml.as_deref(),
                        rec.previous_providers_agy_yaml.as_deref(),
                        rec.previous_providers_header_rhs.as_deref(),
                        &paths.auxiliary_path,
                    )?;
                    if models_changed {
                        any_changed = true;
                        if reverted.trim().is_empty() && !rec.aux_existed_before_sync {
                            let _ = fs::remove_file(&paths.auxiliary_path);
                        } else {
                            write_file_atomic(&paths.auxiliary_path, reverted.as_bytes(), true)?;
                        }
                    }
                }
            } else {
                let (ext_exists, ext_text) = read_optional_utf8_file(&paths.auxiliary_path)?;
                if ext_exists
                    && !rec.aux_existed_before_sync
                    && ext_text.starts_with(OMP_MANAGED_EXTENSION_SENTINEL)
                {
                    fs::remove_file(&paths.auxiliary_path).map_err(|source| HarnessError::Io {
                        path: paths.auxiliary_path.clone(),
                        source,
                    })?;
                    any_changed = true;
                }
            }

            if let Some(parent) = paths.config_path.parent() {
                let _ = fs::remove_dir(parent);
            }
            write_config_sync_ledger(lp, &lg)?;
            return Ok(any_changed);
        }
    }

    let (cfg_exists, mut cfg_text) = read_optional_utf8_file(&paths.config_path)?;
    if cfg_exists && strip_omp_config_yaml_conservative(&mut cfg_text, &paths.config_path)? {
        any_changed = true;
        if cfg_text.trim().is_empty() {
            let _ = fs::remove_file(&paths.config_path);
        } else {
            write_file_atomic(&paths.config_path, cfg_text.as_bytes(), true)?;
        }
    }
    if global {
        let (models_exists, models_text) = read_optional_utf8_file(&paths.auxiliary_path)?;
        if models_exists {
            let (reverted, models_changed) =
                revert_omp_models_yaml(&models_text, None, None, None, &paths.auxiliary_path)?;
            if models_changed {
                any_changed = true;
                if reverted.trim().is_empty() {
                    let _ = fs::remove_file(&paths.auxiliary_path);
                } else {
                    write_file_atomic(&paths.auxiliary_path, reverted.as_bytes(), true)?;
                }
            }
        }
    } else {
        let (ext_exists, ext_text) = read_optional_utf8_file(&paths.auxiliary_path)?;
        if ext_exists && ext_text.starts_with(OMP_MANAGED_EXTENSION_SENTINEL) {
            fs::remove_file(&paths.auxiliary_path).map_err(|source| HarnessError::Io {
                path: paths.auxiliary_path.clone(),
                source,
            })?;
            any_changed = true;
        }
    }
    if let Some(parent) = paths.config_path.parent() {
        let _ = fs::remove_dir(parent);
    }
    Ok(any_changed)
}

/// Inspects `modelRoles.default` across 2-space, 4-space, or inline flow mappings.
#[must_use]
pub fn inspect_omp_default_model(cfg_text: &str) -> Option<String> {
    let doc = parse_yaml_document(cfg_text).ok()?;
    let roles_sec = doc
        .sections
        .iter()
        .find(|s| s.key.as_deref() == Some("modelRoles"))?;
    let parsed = parse_mapping_section(&roles_sec.lines, doc.default_indent, true).ok()?;
    let default_entry = parsed
        .children
        .iter()
        .find(|c| c.key.as_deref() == Some("default"))?;
    let first = default_entry.lines.first()?;
    let (_, rhs) = split_yaml_key_and_rhs(strip_yaml_inline_comment(first).trim())?;
    let val = unquote_yaml_scalar(rhs);
    (!val.is_empty()).then_some(val)
}

/// Returns `true` when `models.yml` declares a `providers.agy` block at any valid indentation.
#[must_use]
pub fn has_omp_agy_provider_yaml(models_text: &str) -> bool {
    let Ok(doc) = parse_yaml_document(models_text) else {
        return false;
    };
    let Some(sec) = doc
        .sections
        .iter()
        .find(|s| s.key.as_deref() == Some("providers"))
    else {
        return false;
    };
    let Ok(parsed) = parse_mapping_section(&sec.lines, doc.default_indent, false) else {
        return false;
    };
    parsed
        .children
        .iter()
        .any(|c| c.key.as_deref() == Some(OMP_PROVIDER_ID))
}

mod models;
pub use models::*;

mod preferences;
use preferences::*;
