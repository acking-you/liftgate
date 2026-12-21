use super::*;

/// How a session's active client tools map onto its `lg` wire tools.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogDescription {
    /// Every active client tool, in declaration order.
    pub tools: Vec<CatalogToolEntry>,
    /// Every tool mounted on `lg`, in `tools/list` order.
    pub wire_tools: Vec<CatalogWireTool>,
    /// Entries reachable through 0-RTT `search_client_tools`.
    pub search_index_entries: usize,
    /// Bytes of the client-declared tool list (names, descriptions, schemas).
    pub client_tools_bytes: usize,
    pub wire_budget_bytes: usize,
    pub eager_tool_budget: usize,
}

pub(super) fn is_gateway_wire_tool(name: &str) -> bool {
    matches!(
        name,
        SEARCH_CLIENT_TOOLS_MCP_NAME | CALL_CLIENT_TOOL_MCP_NAME | READ_CONTEXT_SPILL_MCP_NAME
    )
}

/// Role of a client tool mounted 1:1 on `lg`: core tools stay direct, while long-tail tools that
/// only fit because the virtualized plan had spare slots are slack-slot backfills.
pub(super) const fn direct_wire_role(
    placement: Option<PlacementTier>,
    is_passthrough: bool,
) -> CatalogWireRole {
    match placement {
        Some(PlacementTier::Orchestrator) => CatalogWireRole::Orchestrator,
        _ if is_passthrough => CatalogWireRole::Direct,
        Some(PlacementTier::CoreDirect) | None => CatalogWireRole::Direct,
        Some(
            PlacementTier::Standalone
            | PlacementTier::Namespaced
            | PlacementTier::FoldedIntoOrchestrator,
        ) => CatalogWireRole::SlackBackfill,
    }
}

pub(super) fn is_tool_active(client_name: &str, active_tools: &[CanonicalToolSpec]) -> bool {
    active_tools.iter().any(|t| t.name == client_name)
}

pub(super) fn disabled_tool_decision(tool_name: &str) -> VirtualizedCallDecision {
    VirtualizedCallDecision::LocalReply {
        text: format!("Tool `{tool_name}` is disabled for this turn; do not call it."),
        is_error: true,
        kind: LocalReplyKind::DisabledTool,
    }
}

pub(super) fn preflight_error_decision(message: String) -> VirtualizedCallDecision {
    VirtualizedCallDecision::LocalReply {
        text: message,
        is_error: true,
        kind: LocalReplyKind::PreflightError,
    }
}

/// Per-turn bindings for Code Mode. Only a Codex loopback session can use
/// the shortcut. Native transports and other harnesses keep their own schema.
#[derive(Clone, Copy)]
pub(super) struct CodeModeTools<'a> {
    tools: &'a [CanonicalToolSpec],
    routing: &'a McpRoutingTable,
}

impl McpRoutingTable {
    pub(super) fn code_mode_tools<'a>(
        &'a self,
        tools: &'a [CanonicalToolSpec],
    ) -> Option<CodeModeTools<'a>> {
        self.code_mode_enhancements.then_some(CodeModeTools {
            tools,
            routing: self,
        })
    }

    // The profile already classified the catalog. Recheck live bindings
    // without scanning every unrelated description on each tool call.
    pub(super) fn has_active_orchestrator(&self, tools: &[CanonicalToolSpec]) -> bool {
        self.all_indexed_tools.iter().any(|entry| {
            entry.placement == PlacementTier::Orchestrator
                && tools.iter().any(|tool| {
                    tool.name == entry.client_name && is_code_mode_orchestrator_tool(tool)
                })
        })
    }
}

impl CodeModeTools<'_> {
    fn is_codex_exec(self, name: &str) -> bool {
        self.routing.target_mode.is_loopback()
            && self.routing.profile_id == crate::profiles::CodexToolProfile::ID
            && (name == "exec" || name.ends_with(".exec"))
    }
    pub(super) fn batch(self, name: &str) -> Option<crate::profiles::CommandBatch> {
        if !self.is_codex_exec(name) {
            return None;
        }
        let spec = self.tools.iter().find(|t| t.name == name)?;
        crate::profiles::CommandBatch::detect(spec, self.tools)
    }

    // A direct call and a call through a gateway dispatcher must use the
    // same client runtime. A field called "code" alone says nothing about it.
    fn normalize_code(self, spec: &CanonicalToolSpec, code: &mut String) -> bool {
        let Cow::Owned(healed) = normalize_code_mode_script(spec, self.tools, code) else {
            return false;
        };
        let had_v4a = code.contains("*** Begin Patch");
        *code = healed;
        had_v4a
    }

    // Check a single live schema, never a cached copy from a previous turn.
    // Larger or more complex contracts remain the client's responsibility.
    fn argument_error(
        self,
        name: &str,
        fields: &serde_json::Map<String, Value>,
        max_bytes: usize,
    ) -> Option<String> {
        if !self.routing.target_mode.is_loopback()
            || !self.routing.has_active_orchestrator(self.tools)
        {
            return None;
        }
        let spec = self.tools.iter().find(|spec| spec.name == name)?;
        let CanonicalToolKind::Function { parameters_json } = &spec.kind else {
            return None;
        };
        if parameters_json.len() > max_bytes {
            return None;
        }
        let schema = serde_json::from_str(parameters_json).ok()?;
        let field = liftgate_tool_input::check_fields(fields, &schema).err()?;
        Some(format!("Tool did not run. {field}."))
    }
}

pub(super) fn resolve_custom_tool_call(
    client_name: &str,
    raw_args: &Value,
    unwrap_custom_key: Option<&'static str>,
    v4a_patch: Option<V4aPatchContract>,
    js_tools: Option<CodeModeTools<'_>>,
) -> VirtualizedCallDecision {
    if unwrap_custom_key == Some("code")
        && (raw_args.get("commands").is_some() || raw_args.get("patch").is_some())
        && let Some(context) = js_tools
        && context.is_codex_exec(client_name)
    {
        let Some(batch) = context.batch(client_name) else {
            return preflight_error_decision(
                "Cell did not run. No nested exec_command declaration on this turn.".to_owned(),
            );
        };
        return match batch.compile(raw_args) {
            Ok((arguments, patch_repaired)) => VirtualizedCallDecision::ForwardToClient {
                client_name: client_name.to_owned(),
                arguments,
                is_custom: true,
                patch_repaired,
            },
            Err(error) => preflight_error_decision(error.to_string()),
        };
    }
    let extracted = extract_custom_tool_input(raw_args, unwrap_custom_key);
    if matches!(v4a_patch, Some(V4aPatchContract::CustomFreeform)) {
        let normalized = normalize_apply_patch_text(&extracted);
        if let Err(err) = validate_apply_patch_preflight(&normalized) {
            return preflight_error_decision(err.to_string());
        }
        return VirtualizedCallDecision::ForwardToClient {
            client_name: client_name.to_owned(),
            patch_repaired: normalized != extracted,
            arguments: normalized,
            is_custom: true,
        };
    }
    if let Some(context) = js_tools
        && unwrap_custom_key == Some("code")
        && let Some(spec) = context.tools.iter().find(|tool| tool.name == client_name)
    {
        // A quoted JSON key followed by a colon cannot begin a statement
        // in a JS module. Ask for a new call instead of guessing at a broken
        // string or executing a second layer of encoded tool arguments.
        if context.is_codex_exec(client_name)
            && extracted
                .trim_start()
                .strip_prefix('{')
                .and_then(|s| s.trim_start().strip_prefix(r#""code""#))
                .is_some_and(|s| s.trim_start().starts_with(':'))
        {
            return preflight_error_decision(
                "Cell did not run. Pass an Arguments object with one code field containing raw JavaScript. Remove the extra JSON wrapper.".to_owned(),
            );
        }
        let mut normalized = normalize_code_mode_script(spec, context.tools, &extracted);
        let repaired = normalized.as_ref() != extracted && extracted.contains("*** Begin Patch");
        if repaired
            && normalized.contains("\n@@ -")
            && let Some(batch) = context.batch(client_name)
            && let Some(script) = batch.repair_hunks(&normalized)
        {
            normalized = Cow::Owned(script);
        }
        return VirtualizedCallDecision::ForwardToClient {
            client_name: client_name.to_owned(),
            patch_repaired: repaired,
            arguments: match normalized {
                Cow::Borrowed(code) if code.len() == extracted.len() => extracted,
                other => other.into_owned(),
            },
            is_custom: true,
        };
    }
    VirtualizedCallDecision::ForwardToClient {
        client_name: client_name.to_owned(),
        arguments: extracted,
        is_custom: true,
        patch_repaired: false,
    }
}

/// Repairs and validates a JSON-carried V4A patch; `Ok(true)` when the repair changed its text.
fn heal_and_validate_json_patch_field(
    v4a_patch: Option<V4aPatchContract>,
    map: &mut serde_json::Map<String, Value>,
) -> Result<bool, ApplyPatchPreflightError> {
    let Some(V4aPatchContract::JsonField(field_key)) = v4a_patch else {
        return Ok(false);
    };
    let Some(Value::String(raw_patch)) = map.get_mut(field_key) else {
        return Ok(false);
    };
    let normalized = normalize_apply_patch_text(raw_patch);
    validate_apply_patch_preflight(&normalized)?;
    let repaired = normalized != *raw_patch;
    *raw_patch = normalized;
    Ok(repaired)
}

fn backfill_intent_i_from_summary(
    map: &mut serde_json::Map<String, Value>,
    requires_string_intent_i: bool,
    outer_summary_fallback: Option<&str>,
) {
    if !requires_string_intent_i {
        return;
    }
    let missing = map
        .get("i")
        .and_then(Value::as_str)
        .is_none_or(|s| s.trim().is_empty());
    if !missing {
        return;
    }
    if let Some(summary) = resolve_summary_candidate(map, outer_summary_fallback) {
        map.insert("i".to_owned(), Value::String(summary.to_owned()));
    }
}

fn is_execution_intent_description_tool(client_name: &str) -> bool {
    matches!(
        client_name,
        "run_code" | "bash" | "Bash" | "pwsh" | "powershell" | "subagent" | "subagent_fork"
    )
}

fn backfill_description_from_summary(
    map: &mut serde_json::Map<String, Value>,
    client_name: &str,
    requires_string_description: bool,
    outer_summary_fallback: Option<&str>,
) {
    if !requires_string_description || !is_execution_intent_description_tool(client_name) {
        return;
    }
    let absent_or_null =
        !map.contains_key("description") || map.get("description").is_some_and(Value::is_null);
    if !absent_or_null {
        return;
    }
    if let Some(summary) = resolve_summary_candidate(map, outer_summary_fallback) {
        map.insert("description".to_owned(), Value::String(summary.to_owned()));
    }
}

fn resolve_summary_candidate<'a>(
    map: &'a serde_json::Map<String, Value>,
    outer_summary_fallback: Option<&'a str>,
) -> Option<&'a str> {
    map.get("toolSummary")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            outer_summary_fallback
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
}

// Optimized ACP validates the common root fields even with alternatives.
// Keep the original combinator policy on transports without schema preflight.
fn check_root_required(schema: Option<&Value>, has_combinator: bool) -> bool {
    !schema.map_or(has_combinator, liftgate_tool_input::has_reference)
}

fn check_missing_non_nullable_required(
    map: &serde_json::Map<String, Value>,
    non_nullable_required_fields: &[String],
    present_required_fields: &[String],
    client_name: &str,
    parameters_json: Option<&str>,
    max_schema_bytes: usize,
) -> Result<(), String> {
    if non_nullable_required_fields.is_empty() && present_required_fields.is_empty() {
        return Ok(());
    }
    let mut missing: Vec<&str> = non_nullable_required_fields
        .iter()
        .filter(|req_key| map.get(req_key.as_str()).is_none_or(Value::is_null))
        .map(String::as_str)
        .collect();
    for req_key in present_required_fields {
        if !map.contains_key(req_key.as_str()) {
            missing.push(req_key.as_str());
        }
    }
    if missing.is_empty() {
        return Ok(());
    }
    let provided: Vec<&str> = map.keys().map(String::as_str).collect();
    let schema_snippet = parameters_json
        .map(|s| truncate_utf8_prefix(s, max_schema_bytes))
        .unwrap_or(Cow::Borrowed("{}"));
    Err(format!(
        "Missing required parameter(s) [{}] for `{client_name}` (provided keys: [{}]).\nExact inputSchema:\n{schema_snippet}\nRetry the call with all required parameters.",
        missing.join(", "),
        provided.join(", ")
    ))
}

pub(super) fn refresh_bridged_tool_if_changed<'a>(
    bridged: &'a McpBridgedTool,
    active_spec: &CanonicalToolSpec,
) -> Cow<'a, McpBridgedTool> {
    match &active_spec.kind {
        CanonicalToolKind::Custom { .. } => {
            if bridged.is_custom {
                Cow::Borrowed(bridged)
            } else {
                let unwrap_key = if active_spec.name == "apply_patch" {
                    Some("patch")
                } else if is_code_mode_custom_exec(active_spec) {
                    Some("code")
                } else {
                    Some("input")
                };
                let mut updated = bridged.clone();
                updated.is_custom = true;
                updated.unwrap_custom_key = unwrap_key;
                updated.parameters_json = None;
                updated.non_nullable_required_fields.clear();
                updated.present_required_fields.clear();
                Cow::Owned(updated)
            }
        }
        CanonicalToolKind::Function { parameters_json } => {
            let normalized_opt = if parameters_json.trim().is_empty() {
                Some(normalize_mcp_object_schema(parameters_json).to_string())
            } else {
                None
            };
            let effective_json = normalized_opt
                .as_deref()
                .unwrap_or(parameters_json.as_str());
            if !bridged.is_custom && bridged.parameters_json.as_deref() == Some(effective_json) {
                return Cow::Borrowed(bridged);
            }
            let meta = extract_schema_metadata(Some(effective_json));
            Cow::Owned(McpBridgedTool {
                mcp_name: bridged.mcp_name.clone(),
                client_name: bridged.client_name.clone(),
                is_custom: false,
                unwrap_custom_key: None,
                v4a_patch: bridged.v4a_patch,
                parameters_json: Some(effective_json.to_owned()),
                non_nullable_required_fields: meta.non_nullable_required_fields,
                present_required_fields: meta.present_required_fields,
                declares_tool_summary: meta.declares_tool_summary,
                requires_string_intent_i: meta.requires_string_intent_i,
                requires_string_description: meta.requires_string_description,
                has_root_combinator: meta.has_root_combinator,
                parsed_schema: Default::default(),
            })
        }
    }
}

/// Parse only invoked schemas. A warm catalog refresh invalidates the slot
/// when the active tool changes its schema.
fn prepare_fields<'a>(
    map: &mut serde_json::Map<String, Value>,
    parameters: Option<&str>,
    slot: &'a std::sync::OnceLock<std::sync::Arc<Value>>,
    validate: bool,
) -> Option<&'a Value> {
    let raw = parameters?;
    if !validate {
        coerce_stringified_container_fields(map, raw);
        return None;
    }
    let schema =
        slot.get_or_init(|| std::sync::Arc::new(serde_json::from_str(raw).unwrap_or_default()));
    crate::schema::coerce_container_fields(map, schema);
    Some(schema)
}

fn validate_args(
    schema: &Value,
    args: &serde_json::Map<String, Value>,
    name: &str,
) -> Result<(), String> {
    liftgate_tool_input::check_fields(args, schema).map_err(|error| {
        format!("Tool `{name}` did not run. {error}. Check the tool schema and retry.")
    })
}

/// Arguments forwarded for a direct (1:1) tool, plus whether V4A auto-repair changed its patch.
pub(super) fn format_direct_tool_arguments(
    raw_args: &Value,
    bridged: &McpBridgedTool,
    active_spec: &CanonicalToolSpec,
    schema_preflight: bool,
    max_schema_bytes: usize,
    js_tools: Option<CodeModeTools<'_>>,
) -> Result<(String, bool), String> {
    if bridged.is_custom {
        return Ok((
            extract_custom_tool_input(raw_args, bridged.unwrap_custom_key),
            false,
        ));
    }
    let mut patch_repaired = false;
    let mut args_val = raw_args.clone();
    if args_val.is_null() {
        args_val = Value::Object(serde_json::Map::new());
    }
    if let Value::Object(ref mut map) = args_val {
        backfill_intent_i_from_summary(map, bridged.requires_string_intent_i, None);
        backfill_description_from_summary(
            map,
            &bridged.client_name,
            bridged.requires_string_description,
            None,
        );
        if !bridged.declares_tool_summary {
            let _ = map.remove("toolSummary");
        }
        let schema = prepare_fields(
            map,
            bridged.parameters_json.as_deref(),
            &bridged.parsed_schema,
            schema_preflight,
        );
        if let Some(context) = js_tools
            && let Some(Value::String(raw_code)) = map.get_mut("code")
        {
            patch_repaired = context.normalize_code(active_spec, raw_code);
        }
        patch_repaired |= heal_and_validate_json_patch_field(bridged.v4a_patch, map)
            .map_err(|err| err.to_string())?;
        if check_root_required(schema, bridged.has_root_combinator) {
            check_missing_non_nullable_required(
                map,
                &bridged.non_nullable_required_fields,
                &bridged.present_required_fields,
                &bridged.client_name,
                bridged.parameters_json.as_deref(),
                max_schema_bytes,
            )?;
        }
        if let Some(schema) = schema {
            validate_args(schema, map, &bridged.client_name)?;
        } else if let Some(msg) =
            js_tools.and_then(|ctx| ctx.argument_error(&bridged.client_name, map, max_schema_bytes))
        {
            return Err(msg);
        }
    } else if schema_preflight {
        return Err(format!(
            "Expected an arguments object for `{}`.",
            bridged.client_name
        ));
    }
    Ok((
        serde_json::to_string(&args_val).unwrap_or_else(|_| "{}".to_owned()),
        patch_repaired,
    ))
}

pub(super) enum InnerArgsError {
    NonObjectString { key: &'static str },
    NonObjectValue { key: &'static str },
}

impl InnerArgsError {
    pub(super) fn into_message(self) -> String {
        match self {
            Self::NonObjectString { key } => {
                format!("`{key}` must be a JSON object, received non-object string.")
            }
            Self::NonObjectValue { key } => format!("`{key}` must be a JSON object."),
        }
    }
}

pub(super) fn extract_virtualized_inner_args(
    outer: &Value,
    wrapper_keys: &[&str],
    target_required: &[String],
) -> Result<Value, InnerArgsError> {
    let Value::Object(outer_map) = outer else {
        return Ok(Value::Object(serde_json::Map::new()));
    };
    for key in ["args", "arguments", "params"] {
        if let Some(inner) = outer_map.get(key) {
            return match inner {
                Value::Null => Ok(Value::Object(serde_json::Map::new())),
                Value::Object(_) => Ok(inner.clone()),
                Value::String(raw_str) => {
                    let trimmed = raw_str.trim();
                    if trimmed.is_empty() {
                        Ok(Value::Object(serde_json::Map::new()))
                    } else {
                        match serde_json::from_str::<Value>(trimmed) {
                            Ok(parsed @ Value::Object(_)) => Ok(parsed),
                            _ => Err(InnerArgsError::NonObjectString { key }),
                        }
                    }
                }
                _ => Err(InnerArgsError::NonObjectValue { key }),
            };
        }
    }

    let mut fallback = serde_json::Map::new();
    for (k, v) in outer_map {
        let is_wrapper = wrapper_keys.contains(&k.as_str());
        let required_by_target = target_required.iter().any(|r| r == k);
        if !is_wrapper || (required_by_target && k != "action" && k != "toolSummary") {
            fallback.insert(k.clone(), v.clone());
        }
    }
    Ok(Value::Object(fallback))
}

pub(super) fn finalize_indexed_tool_call(
    indexed: &IndexedClientTool,
    inner_args: &Value,
    outer_summary_fallback: Option<&str>,
    schema_preflight: bool,
    max_schema_bytes: usize,
    js_tools: Option<CodeModeTools<'_>>,
) -> VirtualizedCallDecision {
    if indexed.is_custom {
        return resolve_custom_tool_call(
            &indexed.client_name,
            inner_args,
            indexed.unwrap_custom_key,
            indexed.v4a_patch,
            js_tools,
        );
    }

    let mut map = match inner_args {
        Value::Object(m) => m.clone(),
        _ => serde_json::Map::new(),
    };
    backfill_intent_i_from_summary(
        &mut map,
        indexed.requires_string_intent_i,
        outer_summary_fallback,
    );
    backfill_description_from_summary(
        &mut map,
        &indexed.client_name,
        indexed.requires_string_description,
        outer_summary_fallback,
    );
    if !indexed.declares_tool_summary {
        let _ = map.remove("toolSummary");
    }
    let schema = prepare_fields(
        &mut map,
        indexed.parameters_json.as_deref(),
        &indexed.parsed_schema,
        schema_preflight,
    );
    let code_patch_repaired = if let Some(context) = js_tools
        && let Some(Value::String(raw_code)) = map.get_mut("code")
        && let Some(spec) = context.tools.iter().find(|t| t.name == indexed.client_name)
    {
        context.normalize_code(spec, raw_code)
    } else {
        false
    };
    let patch_repaired = match heal_and_validate_json_patch_field(indexed.v4a_patch, &mut map) {
        Ok(repaired) => repaired || code_patch_repaired,
        Err(preflight_err) => return preflight_error_decision(preflight_err.to_string()),
    };

    if check_root_required(schema, indexed.has_root_combinator)
        && let Err(msg) = check_missing_non_nullable_required(
            &map,
            &indexed.non_nullable_required_fields,
            &indexed.present_required_fields,
            &indexed.client_name,
            indexed.parameters_json.as_deref(),
            max_schema_bytes,
        )
    {
        return preflight_error_decision(msg);
    }

    if let Some(schema) = schema {
        if let Err(msg) = validate_args(schema, &map, &indexed.client_name) {
            return preflight_error_decision(msg);
        }
    } else if let Some(msg) =
        js_tools.and_then(|ctx| ctx.argument_error(&indexed.client_name, &map, max_schema_bytes))
    {
        return preflight_error_decision(msg);
    }
    let arguments = serde_json::to_string(&Value::Object(map)).unwrap_or_else(|_| "{}".to_owned());
    VirtualizedCallDecision::ForwardToClient {
        client_name: indexed.client_name.clone(),
        arguments,
        is_custom: false,
        patch_repaired,
    }
}

pub(super) fn find_action_in_hub<'a>(
    actions: &'a [IndexedClientTool],
    requested: &str,
) -> Option<&'a IndexedClientTool> {
    if let Some(exact) = actions
        .iter()
        .find(|a| a.short_action.as_deref() == Some(requested) || a.client_name == requested)
    {
        return Some(exact);
    }
    let trimmed_req = requested.trim_start_matches('_');
    if !trimmed_req.is_empty()
        && let Some(stripped) = actions.iter().find(|a| {
            a.short_action
                .as_deref()
                .is_some_and(|sa| sa.trim_start_matches('_').eq_ignore_ascii_case(trimmed_req))
                || a.client_name.eq_ignore_ascii_case(requested)
        })
    {
        return Some(stripped);
    }
    None
}

pub(super) fn suggest_closest_actions(
    actions: &[IndexedClientTool],
    requested: &str,
    max_items: usize,
) -> Vec<String> {
    let req_lower = requested.trim_start_matches('_').to_ascii_lowercase();
    let parts: Vec<&str> = req_lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|p| p.len() >= 2)
        .collect();
    let mut ranked: Vec<(usize, usize, &str)> = actions
        .iter()
        .enumerate()
        .map(|(idx, a)| {
            let label = a.short_action.as_deref().unwrap_or(a.client_name.as_str());
            let lower = label.to_ascii_lowercase();
            let mut score = usize::from(lower.contains(&req_lower)) * 10;
            for p in &parts {
                if lower.contains(p) {
                    score = score.saturating_add(3);
                }
            }
            (score, idx, label)
        })
        .collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    ranked
        .into_iter()
        .take(max_items)
        .map(|(_, _, s)| s.to_owned())
        .collect()
}

pub(super) fn suggest_closest_tools(
    tools: &[IndexedClientTool],
    requested: &str,
    max_items: usize,
) -> Vec<String> {
    let req_lower = requested.to_ascii_lowercase();
    let parts: Vec<&str> = req_lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|p| p.len() >= 2)
        .collect();
    let mut ranked: Vec<(usize, usize, &str)> = tools
        .iter()
        .enumerate()
        .map(|(idx, t)| {
            let lower = t.client_name.to_ascii_lowercase();
            let mut score = usize::from(lower.contains(&req_lower)) * 10;
            for p in &parts {
                if lower.contains(p) {
                    score = score.saturating_add(3);
                }
            }
            (score, idx, t.client_name.as_str())
        })
        .collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    ranked
        .into_iter()
        .take(max_items)
        .map(|(_, _, s)| s.to_owned())
        .collect()
}

pub(super) fn score_indexed_tool(
    item: &IndexedClientTool,
    exact_names: &[String],
    tokens: &[String],
) -> u32 {
    let mut score: u32 = 0;
    let client_lower = item.client_name.to_ascii_lowercase();
    let action_lower = item
        .short_action
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();
    let action_stripped = action_lower.trim_start_matches('_');

    if !exact_names.is_empty() {
        for target in exact_names {
            let target_stripped = target.trim_start_matches('_');
            if client_lower == *target
                || action_lower == *target
                || action_stripped == target_stripped
            {
                score = score.saturating_add(1_000);
            } else if client_lower.ends_with(target) {
                score = score.saturating_add(400);
            }
        }
    }

    if !tokens.is_empty() {
        let mut matched_tokens: u32 = 0;
        for tok in tokens {
            let mut tok_score: u32 = 0;
            if action_lower == *tok || action_stripped == tok {
                tok_score = tok_score.saturating_add(120);
            } else if action_lower.contains(tok) || client_lower.contains(tok) {
                tok_score = tok_score.saturating_add(60);
            }
            if item
                .namespace
                .as_deref()
                .is_some_and(|ns| ns.contains(tok.as_str()))
            {
                tok_score = tok_score.saturating_add(30);
            }
            if item.searchable_lower.contains(tok.as_str()) {
                tok_score = tok_score.saturating_add(15);
            }
            if tok_score > 0 {
                matched_tokens = matched_tokens.saturating_add(1);
                score = score.saturating_add(tok_score);
            }
        }
        if matched_tokens == u32::try_from(tokens.len()).unwrap_or(u32::MAX) {
            score = score.saturating_add(80);
        }
    }

    if exact_names.is_empty() && tokens.is_empty() {
        score = 1;
    }
    score
}
