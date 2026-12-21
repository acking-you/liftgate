use super::*;

impl McpRoutingTable {
    /// Pure synchronous resolution of an incoming MCP `tools/call` invocation.
    #[must_use]
    pub fn resolve_call(
        &self,
        mcp_name: &str,
        arguments: &Value,
        active_tools: &[CanonicalToolSpec],
    ) -> VirtualizedCallDecision {
        // agy's registration owner already checked the exact session prefix.
        // Never reinterpret an unrelated fixed-server label as a local tool.
        let mcp_name = if self.target_mode == VirtualizationTargetMode::AgyAcp
            || self.direct_by_mcp.contains_key(mcp_name)
            || self.hubs_by_mcp.contains_key(mcp_name)
        {
            mcp_name
        } else {
            mcp_name.strip_prefix("mcp_lg_").unwrap_or(mcp_name)
        };
        if self.has_context_spill_reader && mcp_name == READ_CONTEXT_SPILL_MCP_NAME {
            let pfx = self.target_mode.wire_prefix();
            let path = arguments
                .get("path")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if path.is_empty() {
                return preflight_error_decision(format!(
                    "Missing non-empty `path` string for `{pfx}read_context_spill`."
                ));
            }
            let start_line = arguments
                .get("start_line")
                .and_then(Value::as_u64)
                .and_then(|v| usize::try_from(v).ok())
                .unwrap_or(1)
                .max(1);
            let byte_offset = arguments
                .get("byte_offset")
                .and_then(Value::as_u64)
                .and_then(|v| usize::try_from(v).ok())
                .unwrap_or(0);
            let max_lines = arguments
                .get("max_lines")
                .and_then(Value::as_u64)
                .and_then(|v| usize::try_from(v).ok())
                .unwrap_or(250)
                .clamp(1, 400);
            let query = arguments
                .get("query")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            return VirtualizedCallDecision::ReadContextSpill {
                path: path.to_owned(),
                start_line,
                byte_offset,
                max_lines,
                query,
            };
        }

        if self.has_schema_lookup && mcp_name == SEARCH_CLIENT_TOOLS_MCP_NAME {
            let text = self.execute_search(arguments, active_tools);
            return VirtualizedCallDecision::LocalReply {
                text,
                is_error: false,
                kind: LocalReplyKind::Search,
            };
        }

        if let Some(bridged) = self.direct_by_mcp.get(mcp_name) {
            let Some(active_spec) = active_tools.iter().find(|t| t.name == bridged.client_name)
            else {
                return disabled_tool_decision(&bridged.client_name);
            };
            let js_tools = self.code_mode_tools(active_tools);
            let live_bridged = refresh_bridged_tool_if_changed(bridged, active_spec);
            if live_bridged.is_custom {
                return resolve_custom_tool_call(
                    &live_bridged.client_name,
                    arguments,
                    live_bridged.unwrap_custom_key,
                    live_bridged.v4a_patch,
                    js_tools,
                );
            }
            let (serialized, patch_repaired) = match format_direct_tool_arguments(
                arguments,
                &live_bridged,
                active_spec,
                self.schema_preflight,
                self.budget.max_single_schema_in_search_bytes,
                js_tools,
            ) {
                Ok(formatted) => formatted,
                Err(preflight_msg) => return preflight_error_decision(preflight_msg),
            };
            return VirtualizedCallDecision::ForwardToClient {
                client_name: live_bridged.client_name.clone(),
                arguments: serialized,
                is_custom: false,
                patch_repaired,
            };
        }

        if let Some(hub) = self.hubs_by_mcp.get(mcp_name) {
            return self.resolve_hub_call(hub, arguments, active_tools);
        }

        if self.has_virtualized_dispatch && mcp_name == CALL_CLIENT_TOOL_MCP_NAME {
            return self.resolve_universal_dispatch_call(arguments, active_tools);
        }

        if is_tool_active(mcp_name, active_tools)
            && let Some(indexed) = self
                .all_indexed_tools
                .iter()
                .find(|t| t.client_name == mcp_name)
        {
            return finalize_indexed_tool_call(
                indexed,
                arguments,
                None,
                self.schema_preflight,
                self.budget.max_single_schema_in_search_bytes,
                self.code_mode_tools(active_tools),
            );
        }

        disabled_tool_decision(mcp_name)
    }

    pub(super) fn resolve_hub_call(
        &self,
        hub: &HubNamespaceTable,
        arguments: &Value,
        active_tools: &[CanonicalToolSpec],
    ) -> VirtualizedCallDecision {
        let requested_action = arguments
            .get("action")
            .or_else(|| arguments.get("name"))
            .or_else(|| arguments.get("tool"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");

        if requested_action.is_empty() {
            let sample: Vec<&str> = hub
                .actions
                .iter()
                .filter_map(|a| a.short_action.as_deref())
                .take(10)
                .collect();
            let pfx = self.target_mode.wire_prefix();
            return preflight_error_decision(format!(
                "Missing `action` string for `{pfx}{}`. Available `{}` actions include: [{}]. Call `{pfx}{SEARCH_CLIENT_TOOLS_MCP_NAME}` with `namespace: \"{}\"` to inspect schemas.",
                hub.hub_mcp_name,
                hub.namespace,
                sample.join(", "),
                hub.namespace
            ));
        }

        let matched = find_action_in_hub(&hub.actions, requested_action).or_else(|| {
            self.all_indexed_tools
                .iter()
                .find(|t| t.client_name == requested_action)
        });

        let Some(indexed) = matched else {
            let suggestions = suggest_closest_actions(&hub.actions, requested_action, 8);
            let pfx = self.target_mode.wire_prefix();
            return preflight_error_decision(format!(
                "Unknown action `{requested_action}` on `{pfx}{}`. Closest `{}` actions: [{}]. Call `{pfx}{SEARCH_CLIENT_TOOLS_MCP_NAME}` with `namespace: \"{}\"` and `query` to inspect exact action names and schemas.",
                hub.hub_mcp_name,
                hub.namespace,
                suggestions.join(", "),
                hub.namespace
            ));
        };

        if !is_tool_active(&indexed.client_name, active_tools) {
            return disabled_tool_decision(&indexed.client_name);
        }

        let outer_summary = arguments.get("toolSummary").and_then(Value::as_str);
        let inner_args = match extract_virtualized_inner_args(
            arguments,
            &["action", "toolSummary"],
            &indexed.required_fields,
        ) {
            Ok(v) => v,
            Err(err) => return preflight_error_decision(err.into_message()),
        };

        finalize_indexed_tool_call(
            indexed,
            &inner_args,
            outer_summary,
            self.schema_preflight,
            self.budget.max_single_schema_in_search_bytes,
            self.code_mode_tools(active_tools),
        )
    }

    pub(super) fn resolve_universal_dispatch_call(
        &self,
        arguments: &Value,
        active_tools: &[CanonicalToolSpec],
    ) -> VirtualizedCallDecision {
        let requested_name = arguments
            .get("name")
            .or_else(|| arguments.get("tool"))
            .or_else(|| arguments.get("action"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");

        if requested_name.is_empty() {
            let pfx = self.target_mode.wire_prefix();
            return preflight_error_decision(format!(
                "Missing `name` string for `{pfx}{CALL_CLIENT_TOOL_MCP_NAME}`. Call `{pfx}{SEARCH_CLIENT_TOOLS_MCP_NAME}` first to discover active tool names."
            ));
        }

        let matched = self
            .all_indexed_tools
            .iter()
            .find(|t| t.client_name == requested_name)
            .or_else(|| {
                self.all_indexed_tools
                    .iter()
                    .find(|t| t.client_name.eq_ignore_ascii_case(requested_name))
            })
            .or_else(|| {
                let mut suffix_matches = self.all_indexed_tools.iter().filter(|t| {
                    t.short_action
                        .as_deref()
                        .is_some_and(|sa| sa.eq_ignore_ascii_case(requested_name))
                });
                let first = suffix_matches.next()?;
                if suffix_matches.next().is_none() {
                    Some(first)
                } else {
                    None
                }
            });

        let Some(indexed) = matched else {
            let suggestions = suggest_closest_tools(&self.all_indexed_tools, requested_name, 8);
            let pfx = self.target_mode.wire_prefix();
            return preflight_error_decision(format!(
                "Unknown client tool `{requested_name}`. Closest active tools: [{}]. Call `{pfx}{SEARCH_CLIENT_TOOLS_MCP_NAME}` with `query` to inspect exact tool names and parameter schemas.",
                suggestions.join(", ")
            ));
        };

        if !is_tool_active(&indexed.client_name, active_tools) {
            return disabled_tool_decision(&indexed.client_name);
        }

        let outer_summary = arguments.get("toolSummary").and_then(Value::as_str);
        let inner_args = match extract_virtualized_inner_args(
            arguments,
            &["name", "tool", "action", "toolSummary"],
            &indexed.required_fields,
        ) {
            Ok(v) => v,
            Err(err) => return preflight_error_decision(err.into_message()),
        };

        finalize_indexed_tool_call(
            indexed,
            &inner_args,
            outer_summary,
            self.schema_preflight,
            self.budget.max_single_schema_in_search_bytes,
            self.code_mode_tools(active_tools),
        )
    }

    pub(super) fn execute_search(
        &self,
        args: &Value,
        active_tools: &[CanonicalToolSpec],
    ) -> String {
        let query_raw = args
            .get("query")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let ns_filter = args
            .get("namespace")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| {
                s.trim_start_matches("mcp_lg_ns__")
                    .trim_start_matches("ns__")
                    .to_ascii_lowercase()
            });
        let exact_names: Vec<String> = args
            .get("names")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .and_then(|v| usize::try_from(v).ok())
            .unwrap_or(self.budget.default_search_limit)
            .clamp(1, self.budget.max_search_limit);

        let tokens: Vec<String> = query_raw
            .split(|c: char| c.is_whitespace() || c == ',' || c == '/')
            .map(|t| t.trim().to_ascii_lowercase())
            .filter(|t| !t.is_empty())
            .collect();

        let visible = |item: &IndexedClientTool| {
            (self.has_virtualized_dispatch
                || self.direct_by_mcp.contains_key(&item.invoke_via_mcp_name))
                && is_tool_active(&item.client_name, active_tools)
        };
        let mut scored: Vec<(u32, usize, &IndexedClientTool)> = Vec::new();
        for (idx, item) in self.all_indexed_tools.iter().enumerate() {
            if !visible(item) {
                continue;
            }
            if let Some(ref ns_req) = ns_filter {
                let item_ns = item.namespace.as_deref().unwrap_or("");
                if item_ns != ns_req && !item.client_name.to_ascii_lowercase().contains(ns_req) {
                    continue;
                }
            }
            let score = if self.direct_by_mcp.contains_key(&item.invoke_via_mcp_name)
                && exact_names
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(&item.invoke_via_mcp_name))
            {
                1_000
            } else {
                score_indexed_tool(item, &exact_names, &tokens)
            };
            if (!exact_names.is_empty() || !tokens.is_empty()) && score == 0 {
                continue;
            }
            scored.push((score, idx, item));
        }

        // A single full client or direct wire name wins over suffixes
        // and short hub actions. Check uniqueness before applying limit.
        let mut full_schema = false;
        if self.target_mode == VirtualizationTargetMode::AgyAcp
            && let [name] = exact_names.as_slice()
        {
            let named = |item: &IndexedClientTool| {
                name.eq_ignore_ascii_case(&item.client_name)
                    || (name.eq_ignore_ascii_case(&item.invoke_via_mcp_name)
                        && self.direct_by_mcp.contains_key(&item.invoke_via_mcp_name))
            };
            if scored.iter().any(|(_, _, item)| named(item)) {
                scored.retain(|(_, _, item)| named(item));
                full_schema = self.has_context_spill_reader && scored.len() == 1;
            }
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let total_matches = scored.len();
        let has_code_mode_exec = self.has_active_orchestrator(active_tools);

        if scored.is_empty() {
            let mut ns_counts: HashMap<&str, usize> = HashMap::new();
            for item in &self.all_indexed_tools {
                if visible(item) {
                    let label = item.namespace.as_deref().unwrap_or("standalone");
                    *ns_counts.entry(label).or_insert(0) += 1;
                }
            }
            let mut ns_list: Vec<(&str, usize)> = ns_counts.into_iter().collect();
            ns_list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
            let formatted_ns: Vec<String> = ns_list
                .into_iter()
                .map(|(ns, cnt)| format!("{ns} ({cnt})"))
                .collect();
            let client_tool_search_hint = if active_tools.iter().any(|t| {
                matches!(
                    t.name.as_str(),
                    "tool_search" | "ToolSearch" | "__codex_tool_search"
                )
            }) {
                "\nHint: if the connector has not been loaded by the client yet, invoke the client's own `tool_search` / `ToolSearch` tool."
            } else {
                ""
            };
            return format!(
                "No active client tools matched query={query_raw:?}, namespace={ns_filter:?}, names={exact_names:?}.\nAvailable namespaces: [{}].{client_tool_search_hint}",
                formatted_ns.join(", ")
            );
        }

        let mut out = String::with_capacity(2048);
        let pfx = self.target_mode.wire_prefix();
        out.push_str(&format!(
            "Matched {total_matches} active client tool(s) (showing top {}):\n",
            total_matches.min(limit)
        ));

        for (_, _, item) in scored.into_iter().take(limit) {
            if out.len() >= self.budget.max_search_reply_bytes {
                out.push_str(
                    "\n...[search output truncated; refine `query` or pass exact `names`]",
                );
                break;
            }
            let invoke_hint = if item.folded_into_orchestrator {
                format!(
                    "`{pfx}eval` cell via `await tool.{}({{ ... }})`",
                    item.client_name
                )
            } else if item.invoke_via_mcp_name == CALL_CLIENT_TOOL_MCP_NAME {
                format!(
                    "`{pfx}{CALL_CLIENT_TOOL_MCP_NAME}` with `{{\"name\": \"{}\", \"arguments\": {{ ... }}}}`",
                    item.client_name
                )
            } else if item.invoke_via_mcp_name.starts_with("ns__") {
                let act = item
                    .short_action
                    .as_deref()
                    .unwrap_or(item.client_name.as_str());
                format!(
                    "`{pfx}{}` with `{{\"action\": \"{act}\", \"args\": {{ ... }}}}`",
                    item.invoke_via_mcp_name
                )
            } else {
                format!("`{pfx}{}` directly", item.invoke_via_mcp_name)
            };

            let desc_short = truncate_utf8_prefix(&item.prose_description, 520);
            let batch_schema = self
                .code_mode_tools(active_tools)
                .and_then(|ctx| ctx.batch(&item.client_name))
                .map(|batch| batch.schema().to_string());
            // An exact lookup can use the gateway's lossless spill reader.
            // Clipping here would permanently discard the end of the schema
            // before the MCP reply budget gets a chance to save it.
            let schema = batch_schema
                .as_deref()
                .or(item.parameters_json.as_deref())
                .unwrap_or("{}");
            let shown = if full_schema {
                Cow::Borrowed(schema)
            } else {
                truncate_utf8_prefix(schema, self.budget.max_single_schema_in_search_bytes)
            };

            out.push_str(&format!(
                "\n- tool: `{}`\n  invoke_via: {invoke_hint}\n  description: {desc_short}\n  inputSchema: ",
                item.client_name
            ));
            out.push_str(&shown);
            out.push('\n');
            if has_code_mode_exec && let Some(ref ts) = item.ts_declaration {
                let ts_short = truncate_utf8_prefix(ts, 1200);
                out.push_str(&format!("  codeModeTs: {ts_short}\n"));
            }
        }

        out
    }
}
