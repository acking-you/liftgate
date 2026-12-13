use super::*;

pub(super) fn render_compact_client_tool<S: TruncationSpillSink>(
    tool: &CanonicalToolSpec,
    out: &mut String,
    spill: &mut S,
) -> bool {
    let mut was_compacted = false;
    out.push_str("- name: ");
    out.push_str(&tool.name);
    out.push('\n');
    if let Some(desc) = &tool.description {
        let (compacted_desc, desc_compacted) = if is_code_mode_orchestrator_tool(tool) {
            compact_code_mode_tool_description(desc, MAX_CODE_MODE_TOOL_DESC_BYTES, spill)
        } else {
            compact_tool_description(desc)
        };
        was_compacted |= desc_compacted;
        if !compacted_desc.is_empty() {
            out.push_str("  description: ");
            out.push_str(&compacted_desc);
            out.push('\n');
        }
    }
    match &tool.kind {
        CanonicalToolKind::Function { parameters_json } => {
            out.push_str("  invocation: xml_json_arguments\n  args_schema: ");
            let (schema_str, schema_compacted) = compact_json_schema(parameters_json);
            was_compacted |= schema_compacted;
            out.push_str(&schema_str);
            out.push('\n');
        }
        CanonicalToolKind::Custom { format_json } => {
            out.push_str("  invocation: xml_freeform_input\n");
            if let Some(fmt) = format_json {
                out.push_str("  format: ");
                out.push_str(fmt);
                out.push('\n');
            }
        }
    }
    was_compacted
}

fn render_slim_client_tool<S: TruncationSpillSink>(
    tool: &CanonicalToolSpec,
    out: &mut String,
    spill: &mut S,
) {
    out.push_str("- name: ");
    out.push_str(&tool.name);
    out.push('\n');
    if let Some(desc) = &tool.description {
        let short_desc = if is_code_mode_orchestrator_tool(tool) {
            compact_code_mode_tool_description(desc, MAX_SLIM_CODE_MODE_TOOL_DESC_BYTES, spill).0
        } else {
            let collapsed = collapse_tool_description(desc);
            compact_middle_chars(&collapsed, 120).0
        };
        if !short_desc.is_empty() {
            out.push_str("  description: ");
            out.push_str(&short_desc);
            out.push('\n');
        }
    }
    match &tool.kind {
        CanonicalToolKind::Function { parameters_json } => {
            out.push_str("  invocation: xml_json_arguments\n  args_schema: ");
            out.push_str(&strip_schema_descriptions(parameters_json));
            out.push('\n');
        }
        CanonicalToolKind::Custom { format_json } => {
            out.push_str("  invocation: xml_freeform_input\n");
            if let Some(fmt) = format_json {
                out.push_str("  format: ");
                out.push_str(&compact_middle_chars(fmt.trim(), 160).0);
                out.push('\n');
            }
        }
    }
}

fn render_minimal_client_tool(tool: &CanonicalToolSpec, out: &mut String) {
    out.push_str("- name: ");
    out.push_str(&tool.name);
    match &tool.kind {
        CanonicalToolKind::Function { parameters_json } => {
            out.push_str(" (json_args");
            if let Ok(serde_json::Value::Object(map)) =
                serde_json::from_str::<serde_json::Value>(parameters_json)
                && let Some(serde_json::Value::Object(props)) = map.get("properties")
                && !props.is_empty()
            {
                let keys: Vec<&str> = props.keys().take(24).map(String::as_str).collect();
                out.push_str(": ");
                out.push_str(&keys.join(", "));
            }
            out.push_str(")\n");
        }
        CanonicalToolKind::Custom { .. } => {
            out.push_str(" (freeform_input)\n");
        }
    }
}

fn strip_schema_descriptions(raw_schema: &str) -> String {
    let Ok(mut val) = serde_json::from_str::<serde_json::Value>(raw_schema) else {
        return compact_middle_chars(raw_schema.trim(), 240).0;
    };
    strip_schema_metadata_value(&mut val);
    serde_json::to_string(&val).unwrap_or_else(|_| compact_middle_chars(raw_schema.trim(), 240).0)
}

fn strip_schema_metadata_value(val: &mut serde_json::Value) {
    match val {
        serde_json::Value::Object(map) => {
            let _ = map.remove("$schema");
            let _ = map.remove("additionalProperties");
            let _ = map.remove("description");
            let _ = map.remove("title");
            let _ = map.remove("examples");
            let _ = map.remove("default");
            for child in map.values_mut() {
                strip_schema_metadata_value(child);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                strip_schema_metadata_value(item);
            }
        }
        serde_json::Value::Null
        | serde_json::Value::Bool(_)
        | serde_json::Value::Number(_)
        | serde_json::Value::String(_) => {}
    }
}

pub(super) fn render_bounded_tools_list<S: TruncationSpillSink>(
    tools: &[&CanonicalToolSpec],
    max_body_bytes: usize,
    out: &mut String,
    spill: &mut S,
) {
    let note_reserve = 220usize;
    let mut standard = String::new();
    let mut standard_compacted = false;
    for tool in tools {
        standard_compacted |= render_compact_client_tool(tool, &mut standard, spill);
    }
    if standard
        .len()
        .saturating_add(if standard_compacted { note_reserve } else { 0 })
        <= max_body_bytes
    {
        out.push_str(&standard);
        if standard_compacted
            && let Some(catalog_path) = spill.spill_for_budget(
                "client tools catalog",
                &serialize_full_client_tools_catalog(tools),
                max_body_bytes,
            )
        {
            out.push_str(&format!(
                "  # Full lossless client tool descriptions & JSON schemas saved locally at `{catalog_path}`.\n"
            ));
        }
        return;
    }

    let catalog_path = spill.spill_for_budget(
        "client tools catalog",
        &serialize_full_client_tools_catalog(tools),
        max_body_bytes,
    );

    let mut slim = String::new();
    for tool in tools {
        render_slim_client_tool(tool, &mut slim, spill);
    }
    if slim.len().saturating_add(note_reserve) <= max_body_bytes {
        out.push_str(&slim);
        if let Some(path) = &catalog_path {
            out.push_str(&format!(
                "  # Tool schemas compacted to fit prompt budget; full lossless tool catalog saved locally at `{path}`.\n"
            ));
        }
        return;
    }

    let mut minimal = String::new();
    let mut entry_buf = String::new();
    let mut omitted = 0usize;
    let tail_reserve = catalog_path.as_deref().map_or(112, |p| p.len() + 180);
    for tool in tools {
        entry_buf.clear();
        render_minimal_client_tool(tool, &mut entry_buf);
        if minimal.len() + entry_buf.len() + tail_reserve <= max_body_bytes {
            minimal.push_str(&entry_buf);
        } else {
            omitted += 1;
        }
    }
    if omitted > 0 {
        if let Some(path) = &catalog_path {
            minimal.push_str(&format!(
                "  ... [{omitted} additional client tools omitted and schemas compacted to fit single-turn directive budget; full lossless tool catalog saved locally at `{path}`]\n"
            ));
        } else {
            minimal.push_str(&format!(
                "  ... [{omitted} additional client tools omitted to stay within single-turn directive budget]\n"
            ));
        }
    } else if let Some(path) = &catalog_path {
        minimal.push_str(&format!(
            "  # Tool descriptions & schemas compacted to fit single-turn directive budget; full lossless tool catalog saved locally at `{path}`.\n"
        ));
    }
    out.push_str(&minimal);
}

/// Builds an incremental `<client_tools_update>` block when a warm session's active tool list
/// changes across turns (e.g. Plan <-> Default mode, Claude Code `ToolSearch`, Codex lazy app
/// connector activation, or `/compact` disabling tools for a summarization turn).
#[must_use]
pub fn build_client_tools_delta_xml(
    prev_tools: &[CanonicalToolSpec],
    next_tools: &[CanonicalToolSpec],
    tool_nonce: &str,
) -> Option<String> {
    build_client_tools_delta_xml_with_spill(prev_tools, next_tools, tool_nonce, &mut NoopSpillSink)
}

/// Like [`build_client_tools_delta_xml`], persisting full tool catalogs or long removed-tool
/// lists to local files via `spill` whenever compaction or truncation occurs.
#[must_use]
pub fn build_client_tools_delta_xml_with_spill<S: TruncationSpillSink>(
    prev_tools: &[CanonicalToolSpec],
    next_tools: &[CanonicalToolSpec],
    tool_nonce: &str,
    spill: &mut S,
) -> Option<String> {
    if prev_tools == next_tools {
        return None;
    }
    let mut out = String::with_capacity(512);
    out.push_str("<client_tools_update>\n");
    if next_tools.is_empty() {
        out.push_str(&format!(
            "External `<client_tools>` are disabled for this turn; respond in plain text without emitting any `<agy_tool_call_{tool_nonce}>` XML blocks or invoking any `mcp_lg_*` tool calls.\n"
        ));
        out.push_str("</client_tools_update>\n");
        return Some(out);
    }

    if prev_tools.is_empty() {
        let open_tag = format!("<agy_tool_call_{tool_nonce}>");
        let close_tag = format!("</agy_tool_call_{tool_nonce}>");
        out.push_str(&format!(
            "External `<client_tools>` are now enabled. Invoke them ONLY via `{open_tag}\n{{\"name\": \"<exact_tool_name>\", \"arguments\": {{ ... }}}}\n{close_tag}` (or `\"input\"` for custom freeform tools) and stop immediately after the closing tag:\n"
        ));
    }

    let added_or_changed: Vec<&CanonicalToolSpec> = next_tools
        .iter()
        .filter(|nt| !prev_tools.iter().any(|pt| *pt == **nt))
        .collect();
    let removed_names: Vec<&str> = prev_tools
        .iter()
        .filter(|pt| !next_tools.iter().any(|nt| nt.name == pt.name))
        .map(|pt| pt.name.as_str())
        .collect();

    if !removed_names.is_empty() {
        out.push_str("Removed client tools (no longer available): ");
        let joined = removed_names.join(", ");
        if joined.len() > 4_000 {
            out.push_str(&truncate_head_tail_lines_with_spill(
                &joined,
                4_000,
                "removed client tools",
                spill,
            ));
        } else {
            out.push_str(&joined);
        }
        out.push('\n');
    }
    if !added_or_changed.is_empty() {
        out.push_str("Added/updated client tools:\n");
        let remaining_budget = MAX_TOOL_DIRECTIVE_BYTES.saturating_sub(out.len());
        render_bounded_tools_list(
            &added_or_changed,
            remaining_budget.max(4_096),
            &mut out,
            spill,
        );
    }
    out.push_str("</client_tools_update>\n");
    Some(out)
}

/// Builds a compact `<client_tools_update>` block for warm MCP sessions where virtualized
/// dispatch (`mcp_lg_search_client_tools` + `mcp_lg_call_client_tool`) is active, avoiding
/// multi-kilobyte JSON schema dumps when standard `Function` tools are added or updated mid-session.
#[must_use]
pub fn build_mcp_virtualized_tools_delta_xml_with_spill<S: TruncationSpillSink>(
    prev_tools: &[CanonicalToolSpec],
    next_tools: &[CanonicalToolSpec],
    _tool_nonce: &str,
    spill: &mut S,
) -> Option<String> {
    if prev_tools == next_tools {
        return None;
    }
    let mut out = String::with_capacity(512);
    out.push_str("<client_tools_update>\n");
    if next_tools.is_empty() {
        out.push_str(
            "External client tools are disabled for this turn; respond in plain text without invoking any `mcp_lg_*` client tools.\n",
        );
        out.push_str("</client_tools_update>\n");
        return Some(out);
    }

    let removed_names: Vec<&str> = prev_tools
        .iter()
        .filter(|pt| !next_tools.iter().any(|nt| nt.name == pt.name))
        .map(|pt| pt.name.as_str())
        .collect();
    if !removed_names.is_empty() {
        out.push_str("Removed client tools (no longer available): ");
        let joined = removed_names.join(", ");
        if joined.len() > 2_000 {
            out.push_str(&truncate_head_tail_lines_with_spill(
                &joined,
                2_000,
                "removed client tools",
                spill,
            ));
        } else {
            out.push_str(&joined);
        }
        out.push('\n');
    }

    let mut added_mcp_names: Vec<&str> = Vec::new();
    for nt in next_tools {
        if prev_tools.iter().any(|pt| pt == nt) {
            continue;
        }
        added_mcp_names.push(nt.name.as_str());
    }

    if !added_mcp_names.is_empty() {
        out.push_str(
            "Added/updated native client tools (inspect schemas via `mcp_lg_search_client_tools` and invoke via `mcp_lg_call_client_tool` or matching `mcp_lg_ns__*` hub): ",
        );
        let joined = added_mcp_names.join(", ");
        if joined.len() > 2_000 {
            out.push_str(&truncate_head_tail_lines_with_spill(
                &joined,
                2_000,
                "added native client tools",
                spill,
            ));
        } else {
            out.push_str(&joined);
        }
        out.push('\n');
    }

    out.push_str("</client_tools_update>\n");
    Some(out)
}

/// Combines optional compaction system instructions (e.g. Claude Code `/compact` system prompt)
/// and optional `<client_tools_update>` into a single leading directive block when reusing a
/// warm pre-compaction ACP session.
#[must_use]
pub fn build_compaction_directive_xml(
    compaction_system: Option<&str>,
    tools_delta_xml: Option<&str>,
) -> Option<String> {
    build_compaction_directive_xml_with_spill(
        compaction_system,
        tools_delta_xml,
        &mut NoopSpillSink,
    )
}

/// Like [`build_compaction_directive_xml`], persisting oversized compaction instructions to
/// disk via `spill` before head+tail truncation.
#[must_use]
pub fn build_compaction_directive_xml_with_spill<S: TruncationSpillSink>(
    compaction_system: Option<&str>,
    tools_delta_xml: Option<&str>,
    spill: &mut S,
) -> Option<String> {
    let cleaned_sys = compaction_system
        .map(strip_billing_noise)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let tools_xml = tools_delta_xml.filter(|s| !s.trim().is_empty());
    if cleaned_sys.is_none() && tools_xml.is_none() {
        return None;
    }
    let mut out = String::with_capacity(512);
    if let Some(sys) = cleaned_sys {
        let bounded_sys = if sys.len() > 24_000 {
            truncate_head_tail_lines_with_spill(&sys, 24_000, "compaction instructions", spill)
        } else {
            sys
        };
        out.push_str("<caller_compaction_instructions>\n");
        out.push_str(&bounded_sys);
        if !bounded_sys.ends_with('\n') {
            out.push('\n');
        }
        out.push_str("</caller_compaction_instructions>\n");
    }
    if let Some(t_xml) = tools_xml {
        out.push_str(t_xml);
        if !t_xml.ends_with('\n') {
            out.push('\n');
        }
    }
    Some(out)
}
