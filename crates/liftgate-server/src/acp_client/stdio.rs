use super::*;

impl LiveAcpInner {
    pub(super) async fn call_rpc<P, R>(
        &self,
        method: &'static str,
        params: P,
    ) -> Result<R, AcpError>
    where
        P: Serialize,
        R: DeserializeOwned,
    {
        self.call(method, params, Untaken::Discard).await
    }

    /// Opens a session. If this future is dropped before it returns the id, [`run_abort_worker`]
    /// closes the session again. `session/resume` has no such cleanup: another turn may use the id
    /// it names.
    pub(super) async fn new_session(
        &self,
        params: SessionNewParams<'_>,
    ) -> Result<SessionNewResult, AcpError> {
        // Closing a late session takes at most a few seconds, so this wait ends even when `agy`
        // does not answer.
        tokio::select! {
            biased;
            () = self.closed.cancelled() => return Err(AcpError::TransportClosed),
            () = self.pending.room() => {}
        }
        self.call("session/new", params, Untaken::Keep).await
    }

    async fn call<P, R>(
        &self,
        method: &'static str,
        params: P,
        untaken: Untaken,
    ) -> Result<R, AcpError>
    where
        P: Serialize,
        R: DeserializeOwned,
    {
        if self.closed.is_cancelled() {
            return Err(AcpError::TransportClosed);
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let req = JsonRpcRequest::new(id, method, params);
        let mut encoded =
            serde_json::to_vec(&req).map_err(|source| AcpError::EncodeJson { source })?;
        encoded.push(b'\n');

        // Registered and sent without an await between, so an abandoned call was always sent.
        let slot = tokio::select! {
            biased;
            () = self.closed.cancelled() => return Err(AcpError::TransportClosed),
            slot = self.stdin_tx.reserve() => slot.map_err(|_| AcpError::TransportClosed)?,
        };
        let mut pending = self.pending.register(id, untaken);
        slot.send(Bytes::from(encoded));
        self.rpc_stats.requests_sent.fetch_add(1, Ordering::Relaxed);

        // EOF can race registration or arrive immediately after a valid reply.
        let reply = tokio::select! {
            biased;
            reply = pending.reply() => reply.ok_or(AcpError::TransportClosed)?,
            () = self.closed.cancelled() => return Err(AcpError::TransportClosed),
        };
        match reply {
            Ok(result) => serde_json::from_str(result.get()).map_err(|source| {
                pending.give_back(Ok(result));
                AcpError::DecodeJson { method, source }
            }),
            Err(rpc_err) => Err(AcpError::Rpc {
                method,
                code: rpc_err.code,
                message: format_rpc_error_message(rpc_err),
            }),
        }
    }
}

pub(super) fn cancel_frame(session: &SessionId) -> Option<Bytes> {
    let notification = JsonRpcNotification::new(
        "session/cancel",
        SessionCancelParams {
            session_id: session.as_str(),
        },
    );
    let mut frame = serde_json::to_vec(&notification).ok()?;
    frame.push(b'\n');
    Some(Bytes::from(frame))
}

pub(super) async fn run_stdin_writer(
    mut stdin: tokio::process::ChildStdin,
    mut rx: mpsc::Receiver<Bytes>,
    cancel: CancellationToken,
) {
    let _on_exit = cancel.clone().drop_guard();
    loop {
        let next_frame = tokio::select! {
            biased;
            () = cancel.cancelled() => break,
            frame = rx.recv() => frame,
        };
        let Some(frame) = next_frame else {
            break;
        };
        if stdin.write_all(&frame).await.is_err() {
            break;
        }
        if stdin.flush().await.is_err() {
            break;
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClientPermission<'a> {
    session_id: SessionId,
    #[serde(borrow)]
    tool_call: PermissionCall<'a>,
    options: Vec<liftgate_types::acp::PermissionOption>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct PermissionCall<'a> {
    #[serde(borrow)]
    name: Cow<'a, str>,
    /// The arguments. Any tool can have some that look like those of [`McpTarget`].
    #[serde(borrow)]
    raw_input: Option<&'a RawValue>,
    #[serde(borrow)]
    args: Option<&'a RawValue>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
struct McpTarget {
    server_name: String,
}

impl PromptTools {
    fn allows(&self, call: &PermissionCall<'_>) -> bool {
        if self.deny_all {
            return false;
        }
        match call.name.as_ref() {
            "search_web" => self.web.enable_native_web_search || self.web.force_native_web_search,
            "read_url_content" => {
                self.web.enable_native_web_fetch || self.web.force_native_web_fetch
            }
            // The gateway's own server answers for a name that it did not list.
            crate::mcp_bridge::ACP_LAZY_MCP_CALL_TOOL => self.mcp.as_ref().is_some_and(|handle| {
                let ours = |input: &RawValue| {
                    serde_json::from_str::<McpTarget>(input.get())
                        .is_ok_and(|target| target.server_name == handle.server_config().name)
                };
                call.raw_input.is_some_and(ours) && call.args.is_none_or(ours)
            }),
            name => self
                .mcp
                .as_ref()
                .is_some_and(|h| h.strip_tool_prefix(name).is_some()),
        }
    }
}

impl SessionStreamMap {
    /// Allows only what the session's current turn may use. `agy` takes any other answer as the
    /// end of the turn.
    fn permission(&self, params: Option<&RawValue>) -> PermissionOutcome {
        let Some(req) =
            params.and_then(|p| serde_json::from_str::<ClientPermission<'_>>(p.get()).ok())
        else {
            tracing::warn!("agy asked for permission in a form that Liftgate does not know");
            return PermissionOutcome::Cancelled;
        };
        let allowed = self.prompts.lock().is_ok_and(|prompts| {
            prompts
                .get(&req.session_id)
                .is_some_and(|active| active.tools.allows(&req.tool_call))
        });
        if allowed && let Some(option) = req.options.into_iter().find(|o| o.kind == "allow_once") {
            return PermissionOutcome::Selected {
                option_id: option.option_id,
            };
        }
        tracing::warn!(
            tool = %req.tool_call.name,
            "agy asked for a tool that the client does not have"
        );
        PermissionOutcome::Cancelled
    }
}

pub(super) async fn run_stdout_reader(
    stdout: tokio::process::ChildStdout,
    max_line_bytes: usize,
    pending: Arc<PendingCalls<RpcReply>>,
    session_streams: Arc<SessionStreamMap>,
    rpc_stats: Arc<RpcCounters>,
    replies: mpsc::Sender<Bytes>,
    cancel: CancellationToken,
) {
    let _on_exit = cancel.clone().drop_guard();
    let mut reader = FramedRead::new(stdout, LinesCodec::new_with_max_length(max_line_bytes));
    loop {
        let next_item = tokio::select! {
            biased;
            () = cancel.cancelled() => break,
            item = reader.next() => item,
        };

        let line = match next_item {
            Some(Ok(line)) => line,
            Some(Err(err)) => {
                tracing::error!(error = ?err, "ACP stdout line codec error");
                break;
            }
            None => break,
        };

        if line.trim().is_empty() {
            continue;
        }

        let frame: IncomingRpcFrame<'_> = match serde_json::from_str(&line) {
            Ok(f) => f,
            Err(err) => {
                tracing::warn!(error = ?err, "ignoring malformed JSON-RPC line from ACP stdout");
                continue;
            }
        };

        match (frame.id, frame.method.as_deref()) {
            // Notification from agent -> client
            (None, Some("session/update")) => {
                rpc_stats
                    .notifications_received
                    .fetch_add(1, Ordering::Relaxed);
                if let Some(params_raw) = frame.params {
                    match serde_json::from_str::<SessionUpdateNotification>(params_raw.get()) {
                        Ok(notif) => {
                            if let SessionUpdatePayload::AvailableCommands { usage } = notif.update
                            {
                                let _ = session_streams.commands.send((notif.session_id, usage));
                                continue;
                            }
                            let sender = session_streams
                                .prompts
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .get(&notif.session_id)
                                .map(|active| active.updates.clone());
                            if let Some(tx) = sender {
                                tokio::select! {
                                    biased;
                                    () = cancel.cancelled() => break,
                                    _ = tx.send(notif.update) => {}
                                }
                            }
                        }
                        Err(err) => {
                            tracing::warn!(
                                error = ?err,
                                "failed to decode session/update payload"
                            );
                        }
                    }
                }
            }
            (Some(req_id_raw), Some("session/request_permission")) => {
                let reply = JsonRpcResponseOut {
                    jsonrpc: "2.0",
                    id: req_id_raw,
                    result: RequestPermissionResult {
                        outcome: session_streams.permission(frame.params),
                    },
                };
                if let Ok(mut bytes) = serde_json::to_vec(&reply) {
                    bytes.push(b'\n');
                    let _ = replies.try_send(Bytes::from(bytes));
                }
            }
            // Response to our outbound request
            (Some(id_raw), None) => {
                rpc_stats.responses_received.fetch_add(1, Ordering::Relaxed);
                if let Ok(numeric_id) = serde_json::from_str::<u64>(id_raw.get()) {
                    if let Some(err_obj) = frame.error {
                        pending.resolve(numeric_id, Err(err_obj));
                    } else if let Some(res_raw) = frame.result {
                        pending.resolve(numeric_id, Ok(res_raw.to_owned()));
                    } else if let Ok(null_raw) = RawValue::from_string("null".to_owned()) {
                        pending.resolve(numeric_id, Ok(null_raw));
                    }
                }
            }
            _ => {}
        }
    }

    cancel.cancel();
    // Fail any remaining pending requests immediately on EOF/shutdown
    pending.close();
}

/// The next session that `session/new` opened for a caller that has gone. Nobody else knows its id,
/// so its process would stay until the whole generation ends. Cancel safe.
async fn unclaimed_session(pending: &PendingCalls<RpcReply>) -> SessionId {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Created {
        session_id: SessionId,
    }

    loop {
        if let Ok(result) = pending.next_untaken().await
            && let Ok(created) = serde_json::from_str::<Created>(result.get())
        {
            return created.session_id;
        }
    }
}

pub(super) async fn run_abort_worker(
    inner: Arc<LiveAcpInner>,
    mut abort_rx: mpsc::Receiver<AbortCommand>,
    cancel: CancellationToken,
) {
    loop {
        // Takes turns at random, so that neither source can hold up the other.
        let next = async {
            tokio::select! {
                cmd = abort_rx.recv() => cmd,
                sid = unclaimed_session(&inner.pending) => Some(AbortCommand::CancelAndClose(sid)),
            }
        };
        let cmd = tokio::select! {
            biased;
            () = cancel.cancelled() => break,
            cmd = next => cmd,
        };
        let Some(cmd) = cmd else {
            break;
        };
        let (sid, close) = match cmd {
            AbortCommand::CancelOnly(sid) => (sid, false),
            AbortCommand::CancelAndClose(sid) => (sid, true),
            AbortCommand::Done(tell) => {
                let _ = tell.send(());
                continue;
            }
        };
        // The stdin queue may also be stalled. Bound enqueueing the cancellation
        // and waiting for the close acknowledgement under the same deadline.
        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            if let Some(frame) = cancel_frame(&sid) {
                let _ = inner.stdin_tx.send(frame).await;
            }
            if close {
                let _ = inner
                    .call_rpc::<_, serde::de::IgnoredAny>(
                        "session/close",
                        SessionCloseParams {
                            session_id: sid.as_str(),
                        },
                    )
                    .await;
            }
        })
        .await;
    }
}

pub(super) use liftgate_executable_path::canonicalize_clean as canonicalize_or_keep;

fn truncate_snippet(input: &str, max_chars: usize) -> String {
    let Some((byte_idx, _)) = input.char_indices().nth(max_chars) else {
        return input.to_owned();
    };
    let Some((head, _)) = input.split_at_checked(byte_idx) else {
        return input.to_owned();
    };
    let mut out = head.trim_end().to_owned();
    out.push_str("...");
    out
}

fn format_rpc_error_message(rpc_err: JsonRpcErrorPayload) -> String {
    let base = rpc_err.message.trim();
    let Some(data) = rpc_err.data else {
        return base.to_owned();
    };
    let raw = data.get().trim();
    if raw.is_empty() || raw == "null" || raw == "{}" {
        return base.to_owned();
    }
    let snippet = truncate_snippet(raw, 512);
    if base.is_empty() {
        snippet
    } else if base.contains(&snippet) {
        base.to_owned()
    } else {
        format!("{base} — {snippet}")
    }
}

pub(super) const fn supervision_strategy_name() -> &'static str {
    #[cfg(windows)]
    {
        "Win32 Job Object (KILL_ON_JOB_CLOSE + CREATE_NEW_PROCESS_GROUP)"
    }
    #[cfg(target_os = "linux")]
    {
        "Linux Process Group (killpg) + PR_SET_PDEATHSIG"
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        "POSIX Process Group (killpg + SIGTERM/SIGINT/SIGHUP)"
    }
    #[cfg(not(any(windows, unix)))]
    {
        "Standard Child Supervision"
    }
}
