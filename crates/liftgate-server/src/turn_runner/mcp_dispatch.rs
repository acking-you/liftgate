use super::*;
/// Consecutive rejection counts reset as soon as the model submits a usable tool call.
#[derive(Default)]
pub(super) struct McpRejections {
    disabled: u8,
    preflight: u8,
}
impl McpRejections {
    pub(super) fn dispatch(
        &mut self,
        handle: &McpSessionHandle,
        tools: &[CanonicalToolSpec],
        task: &ActiveTaskGuard,
        spill_store: Option<&SpillStore>,
        incoming_calls: impl Iterator<Item = IncomingMcpToolCall>,
        forwarded: &mut Vec<ForwardedMcpCall>,
    ) -> Option<&'static str> {
        handle.sync_client_tools(tools);
        let mut exceeded_rejection_reason: Option<&'static str> = None;
        for incoming in incoming_calls {
            let bare = handle.bare_tool_name(&incoming.mcp_name);
            let route = client_tool_route(bare);
            let wire_tool_name = format!("mcp_{}_{bare}", handle.server_config().name);
            let wire_arguments = incoming.arguments.to_string();
            let listings = if handle.catalog().prompt_spec().is_codex {
                liftgate_types::canonical::CodexOutputLayout::listings(&incoming.arguments)
            } else {
                None
            };
            let started_ms = unix_timestamp_ms();
            match handle.resolve_incoming_call(incoming, tools) {
                ResolvedMcpIncoming::ImmediateLocalReply {
                    reply_tx,
                    mut reply,
                    kind,
                } => {
                    record_local_mcp_reply(
                        task,
                        wire_tool_name,
                        wire_arguments,
                        &mut reply,
                        spill_store,
                        kind,
                        started_ms,
                    );
                    match kind {
                        LocalReplyKind::Search => {
                            self.disabled = 0;
                            self.preflight = 0;
                            task.record_zero_rtt_search();
                            let _ = reply_tx.send(reply);
                        }
                        LocalReplyKind::SpillRead => {
                            self.disabled = 0;
                            self.preflight = 0;
                            task.record_zero_rtt_spill_read();
                            let _ = reply_tx.send(reply);
                        }
                        LocalReplyKind::PreflightError => {
                            self.preflight = self.preflight.saturating_add(1);
                            if self.preflight > MAX_CONSECUTIVE_PREFLIGHT_MCP_REJECTIONS {
                                exceeded_rejection_reason = Some(
                                    "\"model repeatedly failed virtualized MCP tool preflight\"",
                                );
                            } else {
                                task.record_zero_rtt_preflight_heal();
                                let _ = reply_tx.send(reply);
                            }
                        }
                        LocalReplyKind::DisabledTool => {
                            self.disabled = self.disabled.saturating_add(1);
                            if self.disabled > MAX_CONSECUTIVE_DISABLED_MCP_REJECTIONS {
                                exceeded_rejection_reason =
                                    Some("\"model repeatedly invoked disabled MCP tool\"");
                            } else {
                                let _ = reply_tx.send(reply);
                            }
                        }
                    }
                }
                ResolvedMcpIncoming::ReadContextSpill {
                    path,
                    start_line,
                    byte_offset,
                    max_lines,
                    query,
                    reply_tx,
                } => {
                    let (text, is_error) = match spill_store {
                        Some(store) => match store.read_slice(
                            &path,
                            start_line,
                            byte_offset,
                            max_lines,
                            query.as_deref(),
                        ) {
                            Ok(slice_text) => {
                                self.disabled = 0;
                                self.preflight = 0;
                                task.record_zero_rtt_spill_read();
                                (slice_text, false)
                            }
                            Err(err) => (err.to_string(), true),
                        },
                        None => (
                            "Context spill storage is unavailable for this session.".to_owned(),
                            true,
                        ),
                    };
                    task.record_local_tool_call(
                        local_tool_start(
                            ToolCallRoute::ZeroRttSpillRead,
                            wire_tool_name,
                            wire_arguments,
                        ),
                        ToolCallOutcome::local(
                            text.clone(),
                            if is_error {
                                ToolCallStatus::Error
                            } else {
                                ToolCallStatus::Ok
                            },
                            is_error.then_some(ToolCallErrorKind::ToolError),
                        ),
                        started_ms,
                    );
                    let _ = reply_tx.send(McpToolCallReply {
                        content: vec![McpContentItem::Text { text }],
                        is_error,
                    });
                }
                ResolvedMcpIncoming::ForwardToClient {
                    client_name,
                    arguments,
                    is_custom,
                    patch_repaired,
                    reply_tx,
                    ..
                } => {
                    self.disabled = 0;
                    self.preflight = 0;
                    forwarded.push(ForwardedMcpCall {
                        client_name,
                        listings,
                        arguments,
                        is_custom,
                        reply_tx,
                        route,
                        wire_tool_name,
                        wire_arguments,
                        patch_repaired,
                    });
                }
            }
        }

        exceeded_rejection_reason
    }
}
