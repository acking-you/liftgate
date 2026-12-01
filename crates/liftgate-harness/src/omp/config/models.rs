use super::*;

/// Non-destructively merges `providers.agy` into `~/.omp/agent/models.yml`, preserving existing
/// indentation (e.g. 2-space or 4-space), sibling providers, and comments, and validating the
/// resulting YAML before returning `(rendered, previous_agy_block, wrote_agy_block, previous_header_rhs)`.
pub fn merge_omp_models_yaml(
    existing: &str,
    params: &HarnessSyncParams,
    api_key_override: Option<&str>,
    target_path: &Path,
) -> Result<(String, Option<String>, String, Option<String>), HarnessError> {
    let mut doc =
        parse_yaml_document(existing).map_err(|detail| HarnessError::UnsupportedYamlLayout {
            path: target_path.to_path_buf(),
            detail,
        })?;

    if doc.sections.is_empty() && doc.doc_start.is_none() && doc.doc_end.is_none() {
        let agy_block = render_omp_provider_agy_yaml_block_indented(params, api_key_override, 2, 2);
        let rendered = format!("providers:\n{agy_block}");
        return Ok((rendered, None, agy_block, None));
    }

    let mut prev_agy: Option<String> = None;
    let mut prev_header_rhs: Option<String> = None;
    let mut wrote_agy = String::new();
    let mut found_providers = false;

    for sec in &mut doc.sections {
        if sec.key.as_deref() != Some("providers") {
            continue;
        }
        found_providers = true;
        let parsed =
            parse_mapping_section(&sec.lines, doc.default_indent, false).map_err(|detail| {
                HarnessError::UnsupportedYamlLayout {
                    path: target_path.to_path_buf(),
                    detail,
                }
            })?;
        prev_header_rhs = parsed.previous_header_rhs.clone();
        let agy_block = render_omp_provider_agy_yaml_block_indented(
            params,
            api_key_override,
            parsed.child_indent,
            parsed.child_indent,
        );
        wrote_agy.clone_from(&agy_block);

        let mut rebuilt = vec![parsed.format_block_header()];
        let mut inserted = false;
        for child in parsed.children {
            if child.key.as_deref() == Some(OMP_PROVIDER_ID) {
                prev_agy = Some(child.lines.concat());
                if !inserted {
                    rebuilt.push(agy_block.clone());
                    inserted = true;
                }
            } else {
                rebuilt.extend(child.lines);
            }
        }
        if !inserted {
            rebuilt.push(agy_block);
        }
        rebuilt.extend(parsed.trailing_blanks);
        sec.lines = rebuilt;
        break;
    }

    if !found_providers {
        let indent = doc.default_indent.max(2);
        let agy_block =
            render_omp_provider_agy_yaml_block_indented(params, api_key_override, indent, indent);
        wrote_agy.clone_from(&agy_block);
        if let Some(last) = doc.sections.last_mut()
            && last.lines.last().is_some_and(|l| !l.trim().is_empty())
        {
            last.lines.push("\n".to_owned());
        }
        doc.sections.push(YamlTopSection {
            key: Some("providers".to_owned()),
            lines: vec!["providers:\n".to_owned(), agy_block],
        });
    }

    let rendered = render_and_validate_yaml_document(&doc).map_err(|detail| {
        HarnessError::UnsupportedYamlLayout {
            path: target_path.to_path_buf(),
            detail,
        }
    })?;
    Ok((rendered, prev_agy, wrote_agy, prev_header_rhs))
}

/// Reverts Liftgate's `providers.agy` block from `models.yml`, preserving 2-space or 4-space
/// sibling indentation, comments, and prior displaced `agy` blocks, and validating the result.
pub fn revert_omp_models_yaml(
    existing: &str,
    wrote_agy_yaml: Option<&str>,
    previous_agy_yaml: Option<&str>,
    previous_header_rhs: Option<&str>,
    target_path: &Path,
) -> Result<(String, bool), HarnessError> {
    if existing.trim_start_matches('\u{feff}').trim().is_empty() {
        return Ok((String::new(), false));
    }
    let mut doc =
        parse_yaml_document(existing).map_err(|detail| HarnessError::UnsupportedYamlLayout {
            path: target_path.to_path_buf(),
            detail,
        })?;
    let mut changed = false;
    let mut keep_sections: Vec<YamlTopSection> = Vec::with_capacity(doc.sections.len());

    for mut sec in doc.sections.drain(..) {
        if sec.key.as_deref() != Some("providers") {
            keep_sections.push(sec);
            continue;
        }
        let parsed =
            parse_mapping_section(&sec.lines, doc.default_indent, false).map_err(|detail| {
                HarnessError::UnsupportedYamlLayout {
                    path: target_path.to_path_buf(),
                    detail,
                }
            })?;
        let block_header = parsed.format_block_header();
        let mut kept_children: Vec<YamlSubEntry> = Vec::new();
        for child in parsed.children {
            if child.key.as_deref() == Some(OMP_PROVIDER_ID) {
                let current_raw = child.lines.concat();
                let matches_written = match wrote_agy_yaml {
                    Some(wrote) => current_raw.trim() == wrote.trim(),
                    None => {
                        current_raw.contains("api: openai-responses")
                            && current_raw.contains("preferWebsockets: false")
                    }
                };
                if matches_written {
                    changed = true;
                    if let Some(prev) = previous_agy_yaml {
                        kept_children.push(YamlSubEntry {
                            key: Some(OMP_PROVIDER_ID.to_owned()),
                            lines: prev.split_inclusive('\n').map(ensure_lf).collect(),
                        });
                    }
                } else {
                    kept_children.push(child);
                }
            } else {
                kept_children.push(child);
            }
        }

        let any_real_provider = kept_children.iter().any(|c| c.key.is_some());
        if any_real_provider {
            let mut rebuilt = vec![block_header];
            for c in kept_children {
                rebuilt.extend(c.lines);
            }
            rebuilt.extend(parsed.trailing_blanks);
            sec.lines = rebuilt;
            keep_sections.push(sec);
        } else if changed {
            if let Some(prev_rhs) = previous_header_rhs
                && matches!(prev_rhs, "{}" | "null" | "~")
            {
                let head = match &parsed.header_comment {
                    Some(comment) => format!("providers: {prev_rhs} {comment}\n"),
                    None => format!("providers: {prev_rhs}\n"),
                };
                let mut rebuilt = vec![head];
                rebuilt.extend(parsed.trailing_blanks);
                sec.lines = rebuilt;
                keep_sections.push(sec);
            }
        } else {
            keep_sections.push(sec);
        }
    }

    doc.sections = keep_sections;
    if !changed {
        return Ok((existing.to_owned(), false));
    }
    let rendered = render_and_validate_yaml_document(&doc).map_err(|detail| {
        HarnessError::UnsupportedYamlLayout {
            path: target_path.to_path_buf(),
            detail,
        }
    })?;
    Ok((rendered, true))
}

/// Builds an ephemeral `omp-overlay-<uuid>.yml` document loaded via `PI_CONFIG_FILES` for `lg omp`.
#[must_use]
pub fn build_omp_ephemeral_overlay_yaml(
    params: &HarnessSyncParams,
    code_mode: OmpCodeModePolicy,
    provider_ext_path: &Path,
    inherited_extensions: &[String],
) -> String {
    let mut merged = String::new();
    let mut ext_list: Vec<String> = Vec::with_capacity(inherited_extensions.len() + 1);
    for item in inherited_extensions {
        let trimmed = item.trim();
        if !trimmed.is_empty() && !ext_list.iter().any(|existing| existing == trimmed) {
            ext_list.push(trimmed.to_owned());
        }
    }
    let provider_str = provider_ext_path.to_string_lossy().replace('\\', "/");
    if !ext_list.iter().any(|existing| existing == &provider_str) {
        ext_list.push(provider_str);
    }
    let _ = merge_omp_config_yaml_with_record(
        &mut merged,
        params,
        code_mode,
        Some(&ext_list),
        Path::new("omp-overlay.yml"),
    );
    merged
}

/// Extracts any `extensions:` string entries declared in an existing `omp` YAML or JSON config file,
/// supporting YAML flow lists (`[./.omp/ext.ts, './b.ts']`) and block `- item` sequences.
#[must_use]
pub fn extract_omp_yaml_extensions(yaml_text: &str) -> Vec<String> {
    let trimmed_bom = yaml_text.strip_prefix('\u{feff}').unwrap_or(yaml_text);
    if trimmed_bom.trim_start().starts_with('{')
        && let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed_bom)
        && let Some(Value::Array(arr)) = map.get("extensions")
    {
        return arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
    }

    let Ok(doc) = parse_yaml_document(trimmed_bom) else {
        return Vec::new();
    };
    for sec in doc.sections {
        if sec.key.as_deref() == Some("extensions")
            && let Ok((items, _)) =
                parse_yaml_string_sequence_section(&sec.lines, doc.default_indent)
        {
            return items;
        }
    }
    Vec::new()
}
