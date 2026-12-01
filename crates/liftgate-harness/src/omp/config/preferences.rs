use super::*;

pub(super) fn merge_omp_config_yaml_with_record(
    yaml_buf: &mut String,
    params: &HarnessSyncParams,
    code_mode: OmpCodeModePolicy,
    explicit_extensions: Option<&[String]>,
    target_path: &Path,
) -> Result<OmpManagedRecord, HarnessError> {
    let mut doc =
        parse_yaml_document(yaml_buf).map_err(|detail| HarnessError::UnsupportedYamlLayout {
            path: target_path.to_path_buf(),
            detail,
        })?;

    let primary_id = strip_agy_provider_prefix(&params.primary_model);
    let fast_id = strip_agy_provider_prefix(&params.fast_model);
    let primary_sel = format!("{OMP_PROVIDER_ID}/{primary_id}");
    let fast_sel = format!("{OMP_PROVIDER_ID}/{fast_id}");

    let mut desired_roles: Vec<(&str, YamlScalar)> = Vec::with_capacity(10);
    for role in OMP_PRIMARY_ROLE_KEYS {
        desired_roles.push((*role, YamlScalar::Str(primary_sel.clone())));
    }
    if omp_model_supports_images(primary_id) {
        desired_roles.push(("vision", YamlScalar::Str(primary_sel.clone())));
    }
    for role in OMP_FAST_ROLE_KEYS {
        desired_roles.push((*role, YamlScalar::Str(fast_sel.clone())));
    }
    let roles_upsert =
        upsert_yaml_2level_scalars(&mut doc, "modelRoles", &desired_roles).map_err(|detail| {
            HarnessError::UnsupportedYamlLayout {
                path: target_path.to_path_buf(),
                detail,
            }
        })?;

    // Disable `omp`'s Gemini `inlineToolDescriptors: auto` pruning so `omp` preserves full tool
    // & parameter descriptions on `/v1/responses` (including `eval` `<prelude>` docs) instead of
    // stripping `description: ""` and bloating `<developer_instructions>` with `namespace functions`.
    let desired_top = [("inlineToolDescriptors", YamlScalar::Str("off".to_owned()))];
    let top_upsert = upsert_yaml_top_scalars(&mut doc, &desired_top).map_err(|detail| {
        HarnessError::UnsupportedYamlLayout {
            path: target_path.to_path_buf(),
            detail,
        }
    })?;

    let approval_mode = if params.no_bypass {
        "always-ask"
    } else {
        "yolo"
    };
    let desired_tools = [
        ("approvalMode", YamlScalar::Str(approval_mode.to_owned())),
        ("commands", YamlScalar::Bool(true)),
    ];
    let tools_upsert =
        upsert_yaml_2level_scalars(&mut doc, "tools", &desired_tools).map_err(|detail| {
            HarnessError::UnsupportedYamlLayout {
                path: target_path.to_path_buf(),
                detail,
            }
        })?;

    let (eval_enabled, eval_ns) = match code_mode {
        OmpCodeModePolicy::Standard | OmpCodeModePolicy::FullEvalNamespaces => (true, Some(true)),
        OmpCodeModePolicy::Disabled => (false, Some(false)),
    };
    let desired_eval = [
        ("py", YamlScalar::Bool(eval_enabled)),
        ("js", YamlScalar::Bool(eval_enabled)),
    ];
    let eval_upsert =
        upsert_yaml_2level_scalars(&mut doc, "eval", &desired_eval).map_err(|detail| {
            HarnessError::UnsupportedYamlLayout {
                path: target_path.to_path_buf(),
                detail,
            }
        })?;

    let (mcp_was_absent, previous_mcp_header_rhs, previous_mcp_entries, wrote_mcp_entries) =
        if let Some(ns_val) = eval_ns {
            let desired_mcp = [("evalNamespaces", YamlScalar::Bool(ns_val))];
            let mcp_up =
                upsert_yaml_2level_scalars(&mut doc, "mcp", &desired_mcp).map_err(|detail| {
                    HarnessError::UnsupportedYamlLayout {
                        path: target_path.to_path_buf(),
                        detail,
                    }
                })?;
            (
                mcp_up.section_was_absent,
                mcp_up.previous_header_rhs,
                mcp_up.previous_entries,
                mcp_up.wrote_entries,
            )
        } else {
            (false, None, BTreeMap::new(), BTreeMap::new())
        };

    let mut extensions_was_absent = false;
    let mut added_extension_entry = None;
    let mut previous_extensions_raw_lines = None;
    if let Some(ext_items) = explicit_extensions {
        let default_indent = doc.default_indent.max(2);
        if let Some(sec) = doc
            .sections
            .iter_mut()
            .find(|s| s.key.as_deref() == Some("extensions"))
        {
            let (mut current, item_indent) =
                parse_yaml_string_sequence_section(&sec.lines, default_indent).map_err(
                    |detail| HarnessError::UnsupportedYamlLayout {
                        path: target_path.to_path_buf(),
                        detail,
                    },
                )?;
            previous_extensions_raw_lines = Some(sec.lines.clone());
            for item in ext_items {
                if !current.iter().any(|existing| existing == item) {
                    current.push(item.clone());
                    added_extension_entry = Some(item.clone());
                }
            }
            let pad = " ".repeat(item_indent);
            let mut rebuilt = vec!["extensions:\n".to_owned()];
            for item in &current {
                rebuilt.push(format!("{pad}- {}\n", yaml_quote_scalar(item)));
            }
            sec.lines = rebuilt;
        } else if !ext_items.is_empty() {
            extensions_was_absent = true;
            if let Some(last) = doc.sections.last_mut()
                && last.lines.last().is_some_and(|l| !l.trim().is_empty())
            {
                last.lines.push("\n".to_owned());
            }
            let pad = " ".repeat(default_indent);
            let mut lines = vec!["extensions:\n".to_owned()];
            for item in ext_items {
                lines.push(format!("{pad}- {}\n", yaml_quote_scalar(item)));
                added_extension_entry = Some(item.clone());
            }
            doc.sections.push(YamlTopSection {
                key: Some("extensions".to_owned()),
                lines,
            });
        }
    }

    *yaml_buf = render_and_validate_yaml_document(&doc).map_err(|detail| {
        HarnessError::UnsupportedYamlLayout {
            path: target_path.to_path_buf(),
            detail,
        }
    })?;
    Ok(OmpManagedRecord {
        global: explicit_extensions.is_none(),
        config_existed_before_sync: false,
        aux_existed_before_sync: false,
        previous_providers_agy_yaml: None,
        wrote_providers_agy_yaml: None,
        previous_providers_header_rhs: None,
        previous_model_roles: roles_upsert.previous_entries,
        wrote_model_roles: roles_upsert.wrote_entries,
        previous_model_roles_header_rhs: roles_upsert.previous_header_rhs,
        model_roles_was_absent: roles_upsert.section_was_absent,
        added_extension_entry,
        previous_extensions_raw_lines,
        extensions_was_absent,
        previous_tools_entries: tools_upsert.previous_entries,
        wrote_tools_entries: tools_upsert.wrote_entries,
        previous_tools_header_rhs: tools_upsert.previous_header_rhs,
        tools_was_absent: tools_upsert.section_was_absent,
        previous_eval_entries: eval_upsert.previous_entries,
        wrote_eval_entries: eval_upsert.wrote_entries,
        previous_eval_header_rhs: eval_upsert.previous_header_rhs,
        eval_was_absent: eval_upsert.section_was_absent,
        previous_mcp_entries,
        wrote_mcp_entries,
        previous_mcp_header_rhs,
        mcp_was_absent,
        previous_top_entries: top_upsert.previous_entries,
        wrote_top_entries: top_upsert.wrote_entries,
    })
}

pub(super) fn revert_omp_config_yaml_with_record(
    yaml_buf: &mut String,
    rec: &OmpManagedRecord,
    target_path: &Path,
) -> Result<bool, HarnessError> {
    if yaml_buf.trim_start_matches('\u{feff}').trim().is_empty() {
        return Ok(false);
    }
    let mut doc =
        parse_yaml_document(yaml_buf).map_err(|detail| HarnessError::UnsupportedYamlLayout {
            path: target_path.to_path_buf(),
            detail,
        })?;
    let mut changed = false;

    changed |= revert_yaml_2level_scalars(
        &mut doc,
        "modelRoles",
        rec.model_roles_was_absent,
        rec.previous_model_roles_header_rhs.as_deref(),
        &rec.previous_model_roles,
        &rec.wrote_model_roles,
    )
    .map_err(|detail| HarnessError::UnsupportedYamlLayout {
        path: target_path.to_path_buf(),
        detail,
    })?;

    changed |= revert_yaml_2level_scalars(
        &mut doc,
        "tools",
        rec.tools_was_absent,
        rec.previous_tools_header_rhs.as_deref(),
        &rec.previous_tools_entries,
        &rec.wrote_tools_entries,
    )
    .map_err(|detail| HarnessError::UnsupportedYamlLayout {
        path: target_path.to_path_buf(),
        detail,
    })?;

    changed |= revert_yaml_2level_scalars(
        &mut doc,
        "eval",
        rec.eval_was_absent,
        rec.previous_eval_header_rhs.as_deref(),
        &rec.previous_eval_entries,
        &rec.wrote_eval_entries,
    )
    .map_err(|detail| HarnessError::UnsupportedYamlLayout {
        path: target_path.to_path_buf(),
        detail,
    })?;

    changed |= revert_yaml_2level_scalars(
        &mut doc,
        "mcp",
        rec.mcp_was_absent,
        rec.previous_mcp_header_rhs.as_deref(),
        &rec.previous_mcp_entries,
        &rec.wrote_mcp_entries,
    )
    .map_err(|detail| HarnessError::UnsupportedYamlLayout {
        path: target_path.to_path_buf(),
        detail,
    })?;

    changed |= revert_yaml_top_scalars(&mut doc, &rec.previous_top_entries, &rec.wrote_top_entries)
        .map_err(|detail| HarnessError::UnsupportedYamlLayout {
            path: target_path.to_path_buf(),
            detail,
        })?;

    if let Some(ref added_ext) = rec.added_extension_entry
        && let Some(idx) = doc
            .sections
            .iter()
            .position(|s| s.key.as_deref() == Some("extensions"))
    {
        let (mut current, item_indent) = {
            let sec = &doc.sections[idx];
            parse_yaml_string_sequence_section(&sec.lines, doc.default_indent).map_err(
                |detail| HarnessError::UnsupportedYamlLayout {
                    path: target_path.to_path_buf(),
                    detail,
                },
            )?
        };
        let before = current.len();
        current.retain(|e| e != added_ext);
        if current.len() != before {
            changed = true;
            if current.is_empty() && rec.extensions_was_absent {
                let _ = doc.sections.remove(idx);
            } else if let Some(ref raw_prev) = rec.previous_extensions_raw_lines
                && parse_yaml_string_sequence_section(raw_prev, doc.default_indent)
                    .is_ok_and(|(prev_items, _)| prev_items == current)
            {
                doc.sections[idx].lines.clone_from(raw_prev);
            } else {
                let pad = " ".repeat(item_indent);
                let mut rebuilt = vec!["extensions:\n".to_owned()];
                for item in &current {
                    rebuilt.push(format!("{pad}- {}\n", yaml_quote_scalar(item)));
                }
                doc.sections[idx].lines = rebuilt;
            }
        }
    }

    if changed {
        *yaml_buf = render_and_validate_yaml_document(&doc).map_err(|detail| {
            HarnessError::UnsupportedYamlLayout {
                path: target_path.to_path_buf(),
                detail,
            }
        })?;
    }
    Ok(changed)
}

pub(super) fn strip_omp_config_yaml_conservative(
    yaml_buf: &mut String,
    target_path: &Path,
) -> Result<bool, HarnessError> {
    if yaml_buf.trim_start_matches('\u{feff}').trim().is_empty() {
        return Ok(false);
    }
    let mut doc =
        parse_yaml_document(yaml_buf).map_err(|detail| HarnessError::UnsupportedYamlLayout {
            path: target_path.to_path_buf(),
            detail,
        })?;
    let mut changed = false;
    let agy_prefix = format!("{OMP_PROVIDER_ID}/");

    if let Some(idx) = doc
        .sections
        .iter()
        .position(|s| s.key.as_deref() == Some("modelRoles"))
    {
        let sec_lines = doc
            .sections
            .get(idx)
            .map(|s| s.lines.as_slice())
            .unwrap_or_default();
        let parsed =
            parse_mapping_section(sec_lines, doc.default_indent, true).map_err(|detail| {
                HarnessError::UnsupportedYamlLayout {
                    path: target_path.to_path_buf(),
                    detail,
                }
            })?;
        let block_header = parsed.format_block_header();
        let mut kept: Vec<YamlSubEntry> = Vec::new();
        for child in parsed.children {
            let is_agy_role = child
                .lines
                .first()
                .and_then(|l| split_yaml_key_and_rhs(strip_yaml_inline_comment(l).trim()))
                .is_some_and(|(_, rhs)| unquote_yaml_scalar(rhs).starts_with(&agy_prefix));
            if is_agy_role {
                changed = true;
            } else {
                kept.push(child);
            }
        }
        if kept.iter().any(|c| c.key.is_some()) {
            let mut rebuilt = vec![block_header];
            for c in kept {
                rebuilt.extend(c.lines);
            }
            rebuilt.extend(parsed.trailing_blanks);
            if let Some(sec) = doc.sections.get_mut(idx) {
                sec.lines = rebuilt;
            }
        } else if changed {
            let _ = doc.sections.remove(idx);
        }
    }

    if let Some(idx) = doc
        .sections
        .iter()
        .position(|s| s.key.as_deref() == Some("extensions"))
    {
        let (mut current, item_indent) =
            parse_yaml_string_sequence_section(&doc.sections[idx].lines, doc.default_indent)
                .map_err(|detail| HarnessError::UnsupportedYamlLayout {
                    path: target_path.to_path_buf(),
                    detail,
                })?;
        let before = current.len();
        current.retain(|e| e != OMP_LOCAL_EXTENSION_REL_PATH);
        if current.len() != before {
            changed = true;
            if current.is_empty() {
                let _ = doc.sections.remove(idx);
            } else {
                let pad = " ".repeat(item_indent);
                let mut rebuilt = vec!["extensions:\n".to_owned()];
                for item in &current {
                    rebuilt.push(format!("{pad}- {}\n", yaml_quote_scalar(item)));
                }
                doc.sections[idx].lines = rebuilt;
            }
        }
    }

    if changed {
        *yaml_buf = render_and_validate_yaml_document(&doc).map_err(|detail| {
            HarnessError::UnsupportedYamlLayout {
                path: target_path.to_path_buf(),
                detail,
            }
        })?;
    }
    Ok(changed)
}
