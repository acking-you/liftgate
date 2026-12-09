use std::collections::VecDeque;

use axum::{Router, body::Bytes, extract::State as AxumState, routing::post};
use base64::Engine as _;
use liftgate_grok_bot_auth::{STORED_GROK_BOT_CREDENTIALS_VERSION, StoredGrokBotCredentials};
use liftgate_grok_bot_proto::{
    CONTENT_TYPE_CONNECT_STREAM_PROTO, CONTENT_TYPE_CONNECT_UNARY_PROTO, DesktopMcpOp,
    DesktopMcpResult, ProtoMessage, encode_connect_proto_frame,
    messages::{
        AddGrokBotAgentSkillRequest, AddGrokBotAgentSkillResponse,
        AvailableModel as ProtoAvailableModel, AvailableModelsResponse, CreateGrokBotAgentRequest,
        CreateGrokBotAgentResponse, DeleteGrokBotAgentRequest, DeleteGrokBotAgentResponse,
        GetCurrentPeriodUsageResponse, GetGrokBotAgentPreferenceResponse,
        GetGrokBotRuntimeCapabilitiesResponse, GetSandAccessStatusResponse,
        GetSandUsageStatusResponse, GrokBotAgent, GrokBotAgentHarnessKind, GrokBotAgentLiveState,
        GrokBotHarnessRefusal, GrokBotRuntimeCapabilities, GrokBotTemporalHarnessMode,
        GrokBotTranscriptEntry, GrokBotTranscriptWatchAgentState, GrokBotTranscriptWatchConnected,
        GrokBotTranscriptWatchFrame, GrokBotTranscriptWatchPayload,
        GrokBotTranscriptWatchReplyPreview, GrokBotTranscriptWatchRows,
        GrokBotTranscriptWatchTurnFailed, GrokBotTurnFailureAccount, GrokBotTurnFailureCode,
        GrokBotUserComputerDesktopMcpOp, GrokBotUserComputerQueuedRequest,
        GrokBotUserComputerRequestFrame, GrokBotUserComputerRequestPayload,
        GrokBotUserComputerResponsePayload, GrokBotUserMessageDelivery,
        IssueGrokBotUserComputerCredentialResponse, ListGrokBotAgentsResponse,
        PollGrokBotUserComputerRequestsResponse, ProtoTimestamp, RPC_ADD_GROK_BOT_AGENT_SKILL,
        RPC_AVAILABLE_MODELS, RPC_CREATE_GROK_BOT_TEMPORAL_AGENT, RPC_DELETE_GROK_BOT_AGENT,
        RPC_GET_CURRENT_PERIOD_USAGE, RPC_GET_GROK_BOT_AGENT_PREFERENCE,
        RPC_GET_GROK_BOT_RUNTIME_CAPABILITIES, RPC_GET_SAND_ACCESS_STATUS,
        RPC_GET_SAND_USAGE_STATUS, RPC_ISSUE_GROK_BOT_USER_COMPUTER_CREDENTIAL,
        RPC_LIST_GROK_BOT_AGENTS, RPC_POLL_GROK_BOT_USER_COMPUTER_REQUESTS,
        RPC_SEND_GROK_BOT_USER_MESSAGE, RPC_SET_GROK_BOT_AGENT_CLIENT_STATE,
        RPC_SET_GROK_BOT_AGENT_PLUGINS, RPC_SET_GROK_BOT_AGENT_PREFERENCE,
        RPC_SUBMIT_GROK_BOT_USER_COMPUTER_RESPONSES, RPC_WATCH_GROK_BOT_TRANSCRIPTS,
        RPC_WATCH_GROK_BOT_USER_COMPUTER_REQUESTS, RPC_WITHDRAW_GROK_BOT_USER_COMPUTER_PRESENCE,
        SandAccessBlockReason, SandAccessState, SendGrokBotUserMessageRequest,
        SendGrokBotUserMessageResponse, SetGrokBotAgentClientStateResponse,
        SetGrokBotAgentPluginsRequest, SetGrokBotAgentPluginsResponse,
        SetGrokBotAgentPreferenceResponse, SubmitGrokBotUserComputerResponsesRequest,
        SubmitGrokBotUserComputerResponsesResponse, WatchGrokBotUserComputerConnected,
        WatchGrokBotUserComputerEventPayload, WatchGrokBotUserComputerNotify,
        WatchGrokBotUserComputerRequestsEvent, WithdrawGrokBotUserComputerPresenceResponse,
    },
};
use liftgate_types::acp::AcpPromptBlock;
use tokio::sync::broadcast;
use tokio_stream::StreamExt as _;
use tokio_stream::wrappers::BroadcastStream;

use super::*;

fn synthetic_grok_bot_vault_bundle() -> String {
    let header = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(r#"{"alg":"HS256"}"#);
    // Far-future exp (year 2099) so AuthCache never attempts an external OAuth refresh.
    let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(r#"{"sub":"user_test_grok_bot","exp":4102444800}"#);
    let token = format!("{header}.{payload}.sig");
    serde_json::to_string(&StoredGrokBotCredentials {
        v: STORED_GROK_BOT_CREDENTIALS_VERSION,
        access_token: token,
        refresh_token: None,
        team_id: None,
        machine_id: "machine-loopback-test".to_owned(),
        email: Some("tester@example.com".to_owned()),
    })
    .unwrap()
}

#[derive(Clone)]
enum MockSendMode {
    /// Streams `preview_chunks` directly as an assistant reply without tool calls.
    StreamReply { preview_chunks: Vec<String> },
    /// Enqueues a client tool call (`tool_name`, `args_json`), then on `desktop_mcp_result`
    /// streams `reply_preview` chunks and settles.
    ToolCallThenStream {
        tool_name: String,
        args_json: Value,
        preview_chunks: Vec<String>,
    },
    /// Refuses `SendGrokBotUserMessage` immediately with `failure_code`.
    RefuseSend {
        failure_code: String,
        message: String,
    },
    /// Accepts `SendGrokBotUserMessage` and emits `TurnFailed` on `WatchGrokBotTranscripts`
    /// before emitting any text.
    EmitTurnFailed {
        code: GrokBotTurnFailureCode,
        summary: String,
    },
}

struct MockConnectState {
    mode: Mutex<MockSendMode>,
    transcript_tx: broadcast::Sender<Bytes>,
    computer_tx: broadcast::Sender<Bytes>,
    queued_computer_reqs: Mutex<VecDeque<GrokBotUserComputerQueuedRequest>>,
    created_agents: Mutex<Vec<CreateGrokBotAgentRequest>>,
    set_plugins_count: AtomicUsize,
    add_skill_count: AtomicUsize,
    sent_messages: Mutex<Vec<SendGrokBotUserMessageRequest>>,
    deleted_agents: Mutex<Vec<String>>,
    submitted_mcp_results: Mutex<Vec<(String, DesktopMcpResult)>>,
    active_tool_session: Mutex<Option<(String, String)>>,
    seq: AtomicUsize,
}

impl MockConnectState {
    fn new(mode: MockSendMode) -> Arc<Self> {
        let (transcript_tx, _) = broadcast::channel(64);
        let (computer_tx, _) = broadcast::channel(64);
        Arc::new(Self {
            mode: Mutex::new(mode),
            transcript_tx,
            computer_tx,
            queued_computer_reqs: Mutex::new(VecDeque::new()),
            created_agents: Mutex::new(Vec::new()),
            set_plugins_count: AtomicUsize::new(0),
            add_skill_count: AtomicUsize::new(0),
            sent_messages: Mutex::new(Vec::new()),
            deleted_agents: Mutex::new(Vec::new()),
            submitted_mcp_results: Mutex::new(Vec::new()),
            active_tool_session: Mutex::new(None),
            seq: AtomicUsize::new(1),
        })
    }

    fn set_mode(&self, next: MockSendMode) {
        *self.mode.lock().unwrap() = next;
    }

    fn next_seq(&self) -> u64 {
        self.seq.fetch_add(1, Ordering::SeqCst) as u64
    }

    fn push_transcript(&self, frame: &GrokBotTranscriptWatchFrame) {
        let encoded = encode_connect_proto_frame(frame).unwrap();
        let _ = self.transcript_tx.send(encoded);
    }

    fn push_computer_notify(&self) {
        let ev = WatchGrokBotUserComputerRequestsEvent {
            event: Some(WatchGrokBotUserComputerEventPayload::Notify(
                WatchGrokBotUserComputerNotify,
            )),
        };
        let encoded = encode_connect_proto_frame(&ev).unwrap();
        let _ = self.computer_tx.send(encoded);
    }
}

fn proto_response<M: ProtoMessage>(msg: &M) -> axum::response::Response {
    (
        StatusCode::OK,
        [(
            axum::http::header::CONTENT_TYPE,
            CONTENT_TYPE_CONNECT_UNARY_PROTO,
        )],
        msg.encode_to_bytes(),
    )
        .into_response()
}

use axum::response::IntoResponse as _;

async fn spawn_mock_grok_bot_server(state: Arc<MockConnectState>) -> String {
    let app = Router::new()
        .route(
            RPC_GET_SAND_ACCESS_STATUS,
            post(|| async {
                proto_response(&GetSandAccessStatusResponse {
                    state: SandAccessState::Granted,
                    block_reason: SandAccessBlockReason::None,
                    ..GetSandAccessStatusResponse::default()
                })
            }),
        )
        .route(
            RPC_GET_GROK_BOT_RUNTIME_CAPABILITIES,
            post(|| async {
                proto_response(&GetGrokBotRuntimeCapabilitiesResponse {
                    capabilities: Some(GrokBotRuntimeCapabilities {
                        temporal_creation_enabled: true,
                        ..GrokBotRuntimeCapabilities::default()
                    }),
                })
            }),
        )
        .route(
            RPC_GET_GROK_BOT_AGENT_PREFERENCE,
            post(|| async {
                proto_response(&GetGrokBotAgentPreferenceResponse {
                    enabled: true,
                    ..GetGrokBotAgentPreferenceResponse::default()
                })
            }),
        )
        .route(
            RPC_AVAILABLE_MODELS,
            post(|| async {
                proto_response(&AvailableModelsResponse {
                    model_names: vec!["grok-4.5".to_owned(), "grok-4.6".to_owned()],
                    models: vec![
                        ProtoAvailableModel {
                            name: "grok-4.5".to_owned(),
                            default_on: true,
                            supports_agent: Some(true),
                            supports_thinking: Some(true),
                            supports_images: Some(true),
                            context_token_limit: Some(256_000),
                            client_display_name: Some("Grok 4.5".to_owned()),
                            ..ProtoAvailableModel::default()
                        },
                        ProtoAvailableModel {
                            name: "grok-4.6".to_owned(),
                            default_on: false,
                            supports_agent: Some(true),
                            supports_thinking: Some(true),
                            supports_images: Some(true),
                            context_token_limit: Some(512_000),
                            client_display_name: Some("Grok 4.6 Preview".to_owned()),
                            ..ProtoAvailableModel::default()
                        },
                    ],
                    experimental_model_id: Some("grok-4.6".to_owned()),
                    ..AvailableModelsResponse::default()
                })
            }),
        )
        .route(
            RPC_GET_SAND_USAGE_STATUS,
            post(|| async {
                let now_ms: i64 = 1_765_000_000_000;
                let reset_ms: i64 = now_ms + 7 * 24 * 60 * 60 * 1_000;
                proto_response(&GetSandUsageStatusResponse {
                    current_period_start: Some(ProtoTimestamp::from_unix_ms(now_ms)),
                    next_reset_timestamp_utc: Some(ProtoTimestamp::from_unix_ms(reset_ms)),
                    usage_percent: Some(35.0),
                    has_available_usage: true,
                    has_non_zero_included_limit: true,
                    grok_plan_label: Some("SuperGrok".to_owned()),
                    cursor_plan_name: "pro".to_owned(),
                    prepaid_available_cents: Some(1_250),
                    would_refuse_send: Some(false),
                    ..GetSandUsageStatusResponse::default()
                })
            }),
        )
        .route(
            RPC_GET_CURRENT_PERIOD_USAGE,
            post(|| async {
                proto_response(&GetCurrentPeriodUsageResponse {
                    enabled: true,
                    ..GetCurrentPeriodUsageResponse::default()
                })
            }),
        )
        .route(
            RPC_LIST_GROK_BOT_AGENTS,
            post(|| async { proto_response(&ListGrokBotAgentsResponse::default()) }),
        )
        .route(
            RPC_CREATE_GROK_BOT_TEMPORAL_AGENT,
            post(|AxumState(st): AxumState<Arc<MockConnectState>>, body: Bytes| async move {
                let req = CreateGrokBotAgentRequest::decode(&body).unwrap();
                st.created_agents.lock().unwrap().push(req.clone());
                proto_response(&CreateGrokBotAgentResponse {
                    agent: Some(GrokBotAgent {
                        id: req.agent_id.clone(),
                        agent_id: req.agent_id,
                        name: req.name,
                        ..GrokBotAgent::default()
                    }),
                    harness: GrokBotAgentHarnessKind::Temporal,
                })
            }),
        )
        .route(
            RPC_SET_GROK_BOT_AGENT_PLUGINS,
            post(|AxumState(st): AxumState<Arc<MockConnectState>>, body: Bytes| async move {
                let _ = SetGrokBotAgentPluginsRequest::decode(&body).unwrap();
                st.set_plugins_count.fetch_add(1, Ordering::SeqCst);
                proto_response(&SetGrokBotAgentPluginsResponse)
            }),
        )
        .route(
            RPC_ADD_GROK_BOT_AGENT_SKILL,
            post(|AxumState(st): AxumState<Arc<MockConnectState>>, body: Bytes| async move {
                let _ = AddGrokBotAgentSkillRequest::decode(&body).unwrap();
                st.add_skill_count.fetch_add(1, Ordering::SeqCst);
                proto_response(&AddGrokBotAgentSkillResponse)
            }),
        )
        .route(
            RPC_DELETE_GROK_BOT_AGENT,
            post(|AxumState(st): AxumState<Arc<MockConnectState>>, body: Bytes| async move {
                let req = DeleteGrokBotAgentRequest::decode(&body).unwrap();
                st.deleted_agents.lock().unwrap().push(req.id);
                proto_response(&DeleteGrokBotAgentResponse)
            }),
        )
        .route(
            RPC_SET_GROK_BOT_AGENT_CLIENT_STATE,
            post(|| async { proto_response(&SetGrokBotAgentClientStateResponse::default()) }),
        )
        .route(
            RPC_SET_GROK_BOT_AGENT_PREFERENCE,
            post(|| async { proto_response(&SetGrokBotAgentPreferenceResponse) }),
        )
        .route(
            RPC_ISSUE_GROK_BOT_USER_COMPUTER_CREDENTIAL,
            post(|| async {
                proto_response(&IssueGrokBotUserComputerCredentialResponse {
                    credential: "mock-uc-cred".to_owned(),
                    expires_at_ms: 4_102_444_800_000,
                    server_authoritative: true,
                })
            }),
        )
        .route(
            RPC_WITHDRAW_GROK_BOT_USER_COMPUTER_PRESENCE,
            post(|| async { proto_response(&WithdrawGrokBotUserComputerPresenceResponse::default()) }),
        )
        .route(
            RPC_WATCH_GROK_BOT_TRANSCRIPTS,
            post(|AxumState(st): AxumState<Arc<MockConnectState>>| async move {
                let rx = st.transcript_tx.subscribe();
                let connected = encode_connect_proto_frame(&GrokBotTranscriptWatchFrame {
                    frame: Some(GrokBotTranscriptWatchPayload::Connected(
                        GrokBotTranscriptWatchConnected {
                            stream_id: "t-stream-1".to_owned(),
                            server_time_ms: 1_765_000_000_000,
                            absolute_lifetime_ms: 86_400_000,
                        },
                    )),
                })
                .unwrap();
                let initial = tokio_stream::once(Ok::<Bytes, std::io::Error>(connected));
                let rest = BroadcastStream::new(rx)
                    .filter_map(|item| item.ok().map(Ok::<Bytes, std::io::Error>));
                let stream = initial.chain(rest);
                (
                    StatusCode::OK,
                    [(
                        axum::http::header::CONTENT_TYPE,
                        CONTENT_TYPE_CONNECT_STREAM_PROTO,
                    )],
                    Body::from_stream(stream),
                )
                    .into_response()
            }),
        )
        .route(
            RPC_WATCH_GROK_BOT_USER_COMPUTER_REQUESTS,
            post(|AxumState(st): AxumState<Arc<MockConnectState>>| async move {
                let rx = st.computer_tx.subscribe();
                let connected =
                    encode_connect_proto_frame(&WatchGrokBotUserComputerRequestsEvent {
                        event: Some(WatchGrokBotUserComputerEventPayload::Connected(
                            WatchGrokBotUserComputerConnected {
                                pending_request_count: 0,
                            },
                        )),
                    })
                    .unwrap();
                let initial = tokio_stream::once(Ok::<Bytes, std::io::Error>(connected));
                let rest = BroadcastStream::new(rx)
                    .filter_map(|item| item.ok().map(Ok::<Bytes, std::io::Error>));
                let stream = initial.chain(rest);
                (
                    StatusCode::OK,
                    [(
                        axum::http::header::CONTENT_TYPE,
                        CONTENT_TYPE_CONNECT_STREAM_PROTO,
                    )],
                    Body::from_stream(stream),
                )
                    .into_response()
            }),
        )
        .route(
            RPC_POLL_GROK_BOT_USER_COMPUTER_REQUESTS,
            post(|AxumState(st): AxumState<Arc<MockConnectState>>| async move {
                let mut q = st.queued_computer_reqs.lock().unwrap();
                let requests: Vec<_> = q.drain(..).collect();
                proto_response(&PollGrokBotUserComputerRequestsResponse { requests })
            }),
        )
        .route(
            RPC_SEND_GROK_BOT_USER_MESSAGE,
            post(
                |AxumState(st): AxumState<Arc<MockConnectState>>, body: Bytes| async move {
                    let req = SendGrokBotUserMessageRequest::decode(&body).unwrap();
                    let agent_id = req.agent_id.clone();
                    let session_id = req.session_id.clone();
                    st.sent_messages.lock().unwrap().push(req);

                    let mode = st.mode.lock().unwrap().clone();
                    match mode {
                        MockSendMode::StreamReply { preview_chunks } => {
                            let st_bg = Arc::clone(&st);
                            tokio::spawn(async move {
                                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                                let entry_id = format!("entry-{}", st_bg.next_seq());
                                let mut cumulative = String::new();
                                for (idx, chunk) in preview_chunks.iter().enumerate() {
                                    cumulative.push_str(chunk);
                                    st_bg.push_transcript(&GrokBotTranscriptWatchFrame {
                                        frame: Some(GrokBotTranscriptWatchPayload::ReplyPreview(
                                            GrokBotTranscriptWatchReplyPreview {
                                                agent_id: agent_id.clone(),
                                                session_id: session_id.clone(),
                                                entry_id: entry_id.clone(),
                                                seq: u32::try_from(idx + 1).unwrap_or(1),
                                                text: cumulative.clone(),
                                                withdrawn: false,
                                                timestamp_ms: 1_765_000_000_000,
                                                expires_at_ms: 1_765_000_060_000,
                                            },
                                        )),
                                    });
                                }
                                let row_seq = st_bg.next_seq();
                                let row_body = json!({
                                    "id": entry_id,
                                    "kind": "send-message",
                                    "streaming": false,
                                    "message": { "type": "text", "content": cumulative }
                                })
                                .to_string();
                                st_bg.push_transcript(&GrokBotTranscriptWatchFrame {
                                    frame: Some(GrokBotTranscriptWatchPayload::Rows(
                                        GrokBotTranscriptWatchRows {
                                            agent_id: agent_id.clone(),
                                            generation: 1,
                                            entries: vec![GrokBotTranscriptEntry {
                                                seq: row_seq,
                                                entry_kind: "send-message".to_owned(),
                                                body: Some(Bytes::from(row_body)),
                                                blob_hash: None,
                                                updated_seq: row_seq,
                                                entry_id: Some(entry_id),
                                                body_omitted: false,
                                                task_numbers: Vec::new(),
                                            }],
                                            deletes: Vec::new(),
                                            replay: false,
                                            session_id: session_id.clone(),
                                        },
                                    )),
                                });
                                st_bg.push_transcript(&GrokBotTranscriptWatchFrame {
                                    frame: Some(GrokBotTranscriptWatchPayload::AgentState(
                                        GrokBotTranscriptWatchAgentState {
                                            live: vec![GrokBotAgentLiveState {
                                                agent_id,
                                                session_id,
                                                is_running: false,
                                                is_composing_message: false,
                                                is_retrying: false,
                                                ..GrokBotAgentLiveState::default()
                                            }],
                                            snapshot: false,
                                            client: Vec::new(),
                                        },
                                    )),
                                });
                            });
                            proto_response(&SendGrokBotUserMessageResponse {
                                dispatched: true,
                                mode: GrokBotTemporalHarnessMode::Live,
                                workflow_id: None,
                                delivery: GrokBotUserMessageDelivery::AcceptedTemporal,
                                refusal: None,
                                task_id: None,
                            })
                        }
                        MockSendMode::RefuseSend {
                            failure_code,
                            message,
                        } => proto_response(&SendGrokBotUserMessageResponse {
                            dispatched: false,
                            mode: GrokBotTemporalHarnessMode::Live,
                            workflow_id: None,
                            delivery: GrokBotUserMessageDelivery::Refused,
                            refusal: Some(GrokBotHarnessRefusal {
                                failure_code,
                                message,
                            }),
                            task_id: None,
                        }),
                        MockSendMode::EmitTurnFailed { code, summary } => {
                            let st_bg = Arc::clone(&st);
                            tokio::spawn(async move {
                                tokio::time::sleep(std::time::Duration::from_millis(15)).await;
                                st_bg.push_transcript(&GrokBotTranscriptWatchFrame {
                                    frame: Some(GrokBotTranscriptWatchPayload::TurnFailed(
                                        GrokBotTranscriptWatchTurnFailed {
                                            agent_id,
                                            session_id,
                                            turn_id: "turn-fail-1".to_owned(),
                                            code,
                                            summary,
                                            failed_at_ms: 1_765_000_000_000,
                                            error_details: None,
                                            account: GrokBotTurnFailureAccount::ActingUser,
                                        },
                                    )),
                                });
                            });
                            proto_response(&SendGrokBotUserMessageResponse {
                                dispatched: true,
                                mode: GrokBotTemporalHarnessMode::Live,
                                workflow_id: None,
                                delivery: GrokBotUserMessageDelivery::AcceptedTemporal,
                                refusal: None,
                                task_id: None,
                            })
                        }
                        MockSendMode::ToolCallThenStream {
                            tool_name,
                            args_json,
                            ..
                        } => {
                            *st.active_tool_session.lock().unwrap() =
                                Some((agent_id, session_id.clone()));
                            let qid_call = format!("q-call-{}", st.next_seq());
                            let req_id_call = format!("req-call-{}", st.next_seq());
                            let call_op = DesktopMcpOp::CallTool {
                                server_identifier: "lg".to_owned(),
                                server: liftgate_grok_bot_proto::DesktopMcpServerConfig::Stdio(
                                    liftgate_grok_bot_proto::DesktopMcpStdioServerConfig {
                                        command: "liftgate".to_owned(),
                                        args: Some(vec!["--session".to_owned(), session_id]),
                                        ..liftgate_grok_bot_proto::DesktopMcpStdioServerConfig::default()
                                    },
                                ),
                                tool_name,
                                args: args_json.as_object().cloned().unwrap_or_default(),
                                tool_call_id: Some(format!("call_gb_{}", st.next_seq())),
                            };
                            let op_json = serde_json::to_string(&call_op).unwrap();
                            st.queued_computer_reqs.lock().unwrap().push_back(
                                GrokBotUserComputerQueuedRequest {
                                    id: qid_call,
                                    enqueued_at_ms: 1_765_000_000_000,
                                    frame: Some(GrokBotUserComputerRequestFrame {
                                        request_id: req_id_call,
                                        frame: Some(
                                            GrokBotUserComputerRequestPayload::DesktopMcpOp(
                                                GrokBotUserComputerDesktopMcpOp {
                                                    op_json,
                                                    approval_id: None,
                                                    authorized_by_standing: true,
                                                    authorized_by_approval: false,
                                                },
                                            ),
                                        ),
                                    }),
                                },
                            );
                            let st_bg = Arc::clone(&st);
                            tokio::spawn(async move {
                                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                                st_bg.push_computer_notify();
                            });
                            proto_response(&SendGrokBotUserMessageResponse {
                                dispatched: true,
                                mode: GrokBotTemporalHarnessMode::Live,
                                workflow_id: None,
                                delivery: GrokBotUserMessageDelivery::AcceptedTemporal,
                                refusal: None,
                                task_id: None,
                            })
                        }
                    }
                },
            ),
        )
        .route(
            RPC_SUBMIT_GROK_BOT_USER_COMPUTER_RESPONSES,
            post(
                |AxumState(st): AxumState<Arc<MockConnectState>>, body: Bytes| async move {
                    let req = SubmitGrokBotUserComputerResponsesRequest::decode(&body).unwrap();
                    let accepted = u32::try_from(req.frames.len()).unwrap_or(0);
                    let mut saw_tool_result = false;
                    for frame in req.frames {
                        if let Some(GrokBotUserComputerResponsePayload::DesktopMcpResult(res)) =
                            frame.frame
                            && let Ok(parsed) =
                                serde_json::from_str::<DesktopMcpResult>(&res.result_json)
                        {
                            if matches!(parsed, DesktopMcpResult::ToolSuccess { .. }) {
                                saw_tool_result = true;
                            }
                            st.submitted_mcp_results
                                .lock()
                                .unwrap()
                                .push((frame.request_id, parsed));
                        }
                    }

                    if saw_tool_result
                        && let Some((agent_id, session_id)) =
                            st.active_tool_session.lock().unwrap().clone()
                        && let MockSendMode::ToolCallThenStream { preview_chunks, .. } =
                            st.mode.lock().unwrap().clone()
                    {
                        let st_bg = Arc::clone(&st);
                        tokio::spawn(async move {
                            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                            let entry_id = format!("entry-{}", st_bg.next_seq());
                            let mut cumulative = String::new();
                            let mut seq_num = 1u32;
                            for chunk in &preview_chunks {
                                cumulative.push_str(chunk);
                                st_bg.push_transcript(&GrokBotTranscriptWatchFrame {
                                    frame: Some(GrokBotTranscriptWatchPayload::ReplyPreview(
                                        GrokBotTranscriptWatchReplyPreview {
                                            agent_id: agent_id.clone(),
                                            session_id: session_id.clone(),
                                            entry_id: entry_id.clone(),
                                            seq: seq_num,
                                            text: cumulative.clone(),
                                            withdrawn: false,
                                            timestamp_ms: 1_765_000_000_000,
                                            expires_at_ms: 1_765_000_060_000,
                                        },
                                    )),
                                });
                                seq_num = seq_num.saturating_add(1);
                                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                            }
                            let row_seq = st_bg.next_seq();
                            let row_body = json!({
                                "id": entry_id,
                                "kind": "send-message",
                                "streaming": false,
                                "message": { "type": "text", "content": cumulative }
                            })
                            .to_string();
                            st_bg.push_transcript(&GrokBotTranscriptWatchFrame {
                                frame: Some(GrokBotTranscriptWatchPayload::Rows(
                                    GrokBotTranscriptWatchRows {
                                        agent_id: agent_id.clone(),
                                        generation: 1,
                                        entries: vec![GrokBotTranscriptEntry {
                                            seq: row_seq,
                                            entry_kind: "send-message".to_owned(),
                                            body: Some(Bytes::from(row_body)),
                                            blob_hash: None,
                                            updated_seq: row_seq,
                                            entry_id: Some(entry_id),
                                            body_omitted: false,
                                            task_numbers: Vec::new(),
                                        }],
                                        deletes: Vec::new(),
                                        replay: false,
                                        session_id: session_id.clone(),
                                    },
                                )),
                            });
                            st_bg.push_transcript(&GrokBotTranscriptWatchFrame {
                                frame: Some(GrokBotTranscriptWatchPayload::AgentState(
                                    GrokBotTranscriptWatchAgentState {
                                        live: vec![GrokBotAgentLiveState {
                                            agent_id,
                                            session_id,
                                            is_running: false,
                                            is_composing_message: false,
                                            is_retrying: false,
                                            ..GrokBotAgentLiveState::default()
                                        }],
                                        snapshot: false,
                                        client: Vec::new(),
                                    },
                                )),
                            });
                        });
                    }

                    proto_response(&SubmitGrokBotUserComputerResponsesResponse {
                        accepted_count: accepted,
                    })
                },
            ),
        )
        .with_state(state);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

fn configure_grok_bot_registry(endpoint: &str) -> ProviderRuntimeRegistry {
    let mut cfg = ProviderRegistryConfig::default();
    let mut gb =
        ProviderProfileConfig::builtin(ProviderId::grok_bot(), ProviderDriverKind::GrokBot);
    gb.endpoint = Some(endpoint.to_owned());
    gb.auth = ApiKeySource::Stored;
    cfg.upsert(gb.clone());
    let reg = ProviderRuntimeRegistry::in_memory(cfg, None);
    reg.upsert_provider(gb, Some(synthetic_grok_bot_vault_bundle()))
        .unwrap();
    reg
}

#[tokio::test]
async fn grok_bot_responses_and_messages_stream_deltas_and_resume_client_tools() {
    let mock = MockConnectState::new(MockSendMode::ToolCallThenStream {
        tool_name: "read_file".to_owned(),
        args_json: json!({ "path": "Cargo.toml" }),
        preview_chunks: vec![
            "Hello ".to_owned(),
            "from ".to_owned(),
            "Grok Bot!".to_owned(),
        ],
    });
    let endpoint = spawn_mock_grok_bot_server(Arc::clone(&mock)).await;
    let reg = configure_grok_bot_registry(&endpoint);
    let (router, _telemetry) = build_test_router(reg, None);

    // 1. OpenAI `/v1/responses` Turn 1 -> client tool call suspension.
    let resp1 = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/grok-bot/v1/responses")
                .header("content-type", "application/json")
                .header("x-liftgate-session-id", "sess-gb-oai-1")
                .body(Body::from(
                    json!({
                        "model": "grok-bot-auto",
                        "stream": true,
                        "input": "Inspect Cargo.toml",
                        "tools": [{
                            "type": "function",
                            "name": "read_file",
                            "description": "Read a file from disk",
                            "parameters": {
                                "type": "object",
                                "properties": { "path": { "type": "string" } },
                                "required": ["path"]
                            }
                        }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp1.status(), StatusCode::OK);
    let sse1 =
        String::from_utf8(to_bytes(resp1.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap();
    assert!(sse1.contains("\"name\":\"read_file\""), "{sse1}");
    assert!(sse1.contains("Cargo.toml"), "{sse1}");

    // Verify `<developer_instructions>` carried `build_grok_bot_bridge_rules("lg", ...)`.
    {
        let sent = mock.sent_messages.lock().unwrap();
        assert_eq!(sent.len(), 1);
        assert!(
            sent[0].text.contains("<developer_instructions>"),
            "{}",
            sent[0].text
        );
        assert!(
            sent[0].text.contains("<api_gateway_bridge_rules>"),
            "{}",
            sent[0].text
        );
        assert!(
            sent[0].text.contains("`lg` desktop MCP connector"),
            "{}",
            sent[0].text
        );
    }

    // Extract response_id and call_id from Turn 1 SSE `response.completed`.
    let completed_oai_1: Value = sse1
        .lines()
        .filter_map(|l| l.strip_prefix("data: "))
        .filter_map(|d| serde_json::from_str::<Value>(d).ok())
        .find(|v| v["type"] == "response.completed")
        .expect("Turn 1 response.completed");
    let prev_resp_id = completed_oai_1["response"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let call_id = completed_oai_1["response"]["output"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["type"] == "function_call")
        .and_then(|item| item["call_id"].as_str())
        .unwrap()
        .to_owned();

    assert!(
        call_id.starts_with("call_gb_"),
        "OpenAI keeps the upstream call ID"
    );

    // Turn 2: supply `function_call_output` -> resumes suspended `desktop_mcp_op` and streams diffed `reply_preview` deltas!
    let resp2 = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/grok-bot/v1/responses")
                .header("content-type", "application/json")
                .header("x-liftgate-session-id", "sess-gb-oai-1")
                .body(Body::from(
                    json!({
                        "model": "grok-bot-auto",
                        "stream": true,
                        "previous_response_id": prev_resp_id,
                        "input": [{
                            "type": "function_call_output",
                            "call_id": call_id,
                            "output": "[workspace]"
                        }],
                        "tools": [{
                            "type": "function",
                            "name": "read_file",
                            "description": "Read a file from disk",
                            "parameters": {
                                "type": "object",
                                "properties": { "path": { "type": "string" } },
                                "required": ["path"]
                            }
                        }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp2.status(), StatusCode::OK);
    let sse2 =
        String::from_utf8(to_bytes(resp2.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap();
    let deltas: Vec<String> = sse2
        .lines()
        .filter_map(|l| l.strip_prefix("data: "))
        .filter_map(|d| serde_json::from_str::<Value>(d).ok())
        .filter(|v| v["type"] == "response.output_text.delta")
        .filter_map(|v| v["delta"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(deltas.concat(), "Hello from Grok Bot!", "{sse2}");
    // Resumed via `SubmitGrokBotUserComputerResponses`, never spawning a second cold user message.
    assert_eq!(mock.sent_messages.lock().unwrap().len(), 1);
    assert!(
        mock.submitted_mcp_results
            .lock()
            .unwrap()
            .iter()
            .any(|(_, r)| matches!(r, DesktopMcpResult::ToolSuccess { .. }))
    );

    // 2. Anthropic `/v1/messages` Turn 1 + Turn 2 tool_result continuation.
    mock.set_mode(MockSendMode::ToolCallThenStream {
        tool_name: "lookup_doc".to_owned(),
        args_json: json!({ "topic": "routing" }),
        preview_chunks: vec!["Anthropic ".to_owned(), "stream ok".to_owned()],
    });
    let anth1 = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/grok-bot/v1/messages")
                .header("content-type", "application/json")
                .header("x-claude-session-id", "sess-gb-anth-1")
                .body(Body::from(
                    json!({
                        "model": "grok-bot-auto",
                        "max_tokens": 256,
                        "stream": true,
                        "messages": [{ "role": "user", "content": "Explain routing" }],
                        "tools": [{
                            "name": "lookup_doc",
                            "description": "Lookup documentation",
                            "input_schema": {
                                "type": "object",
                                "properties": { "topic": { "type": "string" } },
                                "required": ["topic"]
                            }
                        }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(anth1.status(), StatusCode::OK);
    let anth_sse1 =
        String::from_utf8(to_bytes(anth1.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap();
    assert!(anth_sse1.contains("\"name\":\"lookup_doc\""), "{anth_sse1}");
    let tool_use_id = anth_sse1
        .lines()
        .filter_map(|l| l.strip_prefix("data: "))
        .filter_map(|d| serde_json::from_str::<Value>(d).ok())
        .find(|v| v["type"] == "content_block_start" && v["content_block"]["type"] == "tool_use")
        .and_then(|v| v["content_block"]["id"].as_str().map(str::to_owned))
        .expect("Anthropic tool_use id");
    assert!(tool_use_id.starts_with("toolu_lg_gb_v1_"));

    let anth2 = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/grok-bot/v1/messages")
                .header("content-type", "application/json")
                .header("x-claude-session-id", "sess-gb-anth-1")
                .body(Body::from(
                    json!({
                        "model": "grok-bot-auto",
                        "max_tokens": 256,
                        "stream": true,
                        "messages": [
                            { "role": "user", "content": "Explain routing" },
                            {
                                "role": "assistant",
                                "content": [{
                                    "type": "tool_use",
                                    "id": tool_use_id,
                                    "name": "lookup_doc",
                                    "input": { "topic": "routing" }
                                }]
                            },
                            {
                                "role": "user",
                                "content": [{
                                    "type": "tool_result",
                                    "tool_use_id": tool_use_id,
                                    "content": "Routing uses graphs."
                                }]
                            }
                        ],
                        "tools": [{
                            "name": "lookup_doc",
                            "description": "Lookup documentation",
                            "input_schema": {
                                "type": "object",
                                "properties": { "topic": { "type": "string" } },
                                "required": ["topic"]
                            }
                        }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(anth2.status(), StatusCode::OK);
    let anth_sse2 =
        String::from_utf8(to_bytes(anth2.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap();
    let anth_text: String = anth_sse2
        .lines()
        .filter_map(|l| l.strip_prefix("data: "))
        .filter_map(|d| serde_json::from_str::<Value>(d).ok())
        .filter(|v| v["type"] == "content_block_delta" && v["delta"]["type"] == "text_delta")
        .filter_map(|v| v["delta"]["text"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(anth_text, "Anthropic stream ok", "{anth_sse2}");
}

#[tokio::test]
async fn grok_bot_probe_discovers_models_marks_verified_and_reads_quota_with_estimates() {
    let mock = MockConnectState::new(MockSendMode::RefuseSend {
        failure_code: "FREE_TIER_BUSY".to_owned(),
        message: "unused".to_owned(),
    });
    let endpoint = spawn_mock_grok_bot_server(Arc::clone(&mock)).await;
    let reg = configure_grok_bot_registry(&endpoint);
    let (router, _telemetry) = build_test_router(reg, None);

    // 1. Live connectivity probe (`POST /api/telemetry/providers/test`) discovers models & marks `verified_ms`.
    let (status, probe) = api(
        &router,
        "POST",
        "/api/telemetry/providers/test",
        Some("http://127.0.0.1:8787"),
        Some(json!({ "provider_id": "grok-bot" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{probe}");
    assert_eq!(probe["ok"], true);
    assert_eq!(probe["provider_id"], "grok-bot");
    assert_eq!(probe["driver"], "grok_bot");
    assert_eq!(probe["models_discovered"], 4);

    let (status, detail) = api(
        &router,
        "GET",
        "/api/telemetry/providers/grok-bot",
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert!(
        detail["profile"]["verified_ms"].as_u64().is_some(),
        "verified_ms must be recorded after probe: {detail}"
    );

    let (status, models) = api(&router, "GET", "/p/grok-bot/v1/models", None, None).await;
    assert_eq!(status, StatusCode::OK, "{models}");
    let model_ids: Vec<&str> = models["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["id"].as_str())
        .collect();
    assert_eq!(
        model_ids.first().copied(),
        Some("grok-bot-auto"),
        "grok-bot-auto must be the first advertised model: {models}"
    );
    assert!(
        model_ids.contains(&"grok-bot-chat"),
        "grok-bot-chat must appear in /p/grok-bot/v1/models: {models}"
    );
    assert!(
        model_ids.contains(&"grok-4.6"),
        "discovered model grok-4.6 must appear in /p/grok-bot/v1/models: {models}"
    );
    assert!(
        !model_ids.contains(&"grok-bot"),
        "convenience alias grok-bot must not duplicate the advertised catalog: {models}"
    );

    // 2. Plan quota (`GET /api/telemetry/quota?provider=grok-bot`) reads `GetSandUsageStatus`
    //    and records samples for USD estimates (`GET /api/telemetry/quota/estimates`).
    let (status, headers, quota) = api_with(
        &router,
        "GET",
        "/api/telemetry/quota?provider=grok-bot",
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{quota}");
    assert_eq!(headers["cache-control"], "no-store");
    let rows = quota["providers"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{quota}");
    assert_eq!(rows[0]["provider_id"], "grok-bot");
    assert_eq!(rows[0]["driver"], "grok_bot");
    assert_eq!(rows[0]["snapshot"]["plan"], "SuperGrok");
    assert!(!rows[0]["snapshot"]["blocked"].as_bool().unwrap_or(false));
    assert_eq!(rows[0]["snapshot"]["credits"]["balance"], "$12.50");
    let remaining = rows[0]["snapshot"]["groups"][0]["meters"][0]["remaining"]
        .as_f64()
        .unwrap();
    assert!((remaining - 0.65).abs() < 1e-6, "{quota}");

    let (status, estimates) = api(
        &router,
        "GET",
        "/api/telemetry/quota/estimates?provider=grok-bot",
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{estimates}");
    assert!(
        estimates["instances"]
            .as_array()
            .is_some_and(|list| list.iter().any(|p| p["provider_id"] == "grok-bot")),
        "quota estimates must include recorded grok-bot quota samples: {estimates}"
    );
}

struct FallbackAgyBackend {
    reply: String,
    calls: Arc<AtomicUsize>,
}

impl liftgate_server::agy_instances::ManagedAgyBackend for FallbackAgyBackend {}

impl AcpBackend for FallbackAgyBackend {
    fn available_models(&self) -> Vec<AvailableModel> {
        vec![AvailableModel {
            model_id: "grok-bot-auto".to_owned(),
            name: "Fallback Grok".to_owned(),
        }]
    }

    async fn create_session(&self, _system_append: &str) -> Result<SessionNewResult, AcpError> {
        Ok(SessionNewResult {
            session_id: SessionId::try_new("fallback_sess").unwrap(),
            modes: ModesCatalog::default(),
            models: ModelsCatalog {
                available_models: self.available_models(),
                current_model_id: Some("grok-bot-auto".to_owned()),
            },
        })
    }

    async fn set_session_mode(
        &self,
        _session_id: &SessionId,
        _mode_id: &AcpModeId,
    ) -> Result<(), AcpError> {
        Ok(())
    }

    async fn set_session_model(
        &self,
        _session_id: &SessionId,
        _model_id: &ModelId,
    ) -> Result<(), AcpError> {
        Ok(())
    }

    async fn start_prompt(
        &self,
        _session_id: &SessionId,
        _prompt: &[AcpPromptBlock],
        updates_tx: mpsc::Sender<SessionUpdatePayload>,
    ) -> Result<PromptTurnResult, AcpError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let _ = updates_tx
            .send(SessionUpdatePayload::AgentMessageChunk {
                content: liftgate_types::acp::AcpChunkContent {
                    content_type: "text".to_owned(),
                    text: self.reply.clone(),
                },
            })
            .await;
        Ok(PromptTurnResult {
            stop_reason: "end_turn".to_owned(),
            usage: liftgate_types::acp::AcpUsage::default(),
            error: None,
        })
    }

    fn abort_session_nonblocking(&self, _session_id: &SessionId) {}

    async fn close_session(&self, _session_id: &SessionId) -> Result<(), AcpError> {
        Ok(())
    }
}

#[tokio::test]
async fn grok_bot_route_failover_on_free_tier_busy_and_quota_exhausted() {
    let mock = MockConnectState::new(MockSendMode::RefuseSend {
        failure_code: "FREE_TIER_BUSY".to_owned(),
        message: "Free tier capacity is busy".to_owned(),
    });
    let endpoint = spawn_mock_grok_bot_server(Arc::clone(&mock)).await;
    let reg = configure_grok_bot_registry(&endpoint);

    let telemetry = Arc::new(TelemetryHub::new());
    telemetry.set_provider_registry(Arc::new(reg));
    let fallback_calls = Arc::new(AtomicUsize::new(0));
    let fallback_backend = Arc::new(FallbackAgyBackend {
        reply: "hello from agy fallback".to_owned(),
        calls: Arc::clone(&fallback_calls),
    });
    let limits = GatewayLimits::default();
    let state = AppState {
        backend: Arc::clone(&fallback_backend),
        agy_backends: Arc::new(liftgate_server::agy_instances::AgyBackendPool::single(
            Arc::clone(&fallback_backend),
        )),
        pool: Arc::new(SessionPool::new(limits)),
        telemetry: Arc::clone(&telemetry),
        config: GatewayRuntimeConfig {
            title_model_file: None,
            spill_dir: None,
            settings_path: None,
            default_model: ModelId::fallback_primary().into(),
            acp_mode: AcpModeId::try_new("agent").unwrap(),
            api_key: None,
            limits,
            vision_offload: Arc::new(AtomicBool::new(false)),
            mcp_tool_bridge: Arc::new(AtomicBool::new(true)),
            mcp_server: None,
            isolated_session_cwd: None,
        },
        ui_dist_dir: None,
        embedded_ui: &[],
        admin_shutdown: None,
    };
    let router = build_router(state);

    commit_ops(
        &router,
        json!([
            { "op": "create_route", "id": "gb-failover" },
            { "op": "replace", "route": "gb-failover", "document": {
                "id": "gb-failover",
                "root": { "kind": "chain", "id": "root", "stages": [
                    { "kind": "pool", "id": "primary", "members": [
                        { "kind": "instance", "id": "primary.gb", "instance": "grok-bot" }
                    ] },
                    { "kind": "pool", "id": "backup", "when": { "errors": ["rate_limited", "quota_exhausted"] }, "members": [
                        { "kind": "instance", "id": "backup.agy", "instance": "agy" }
                    ] }
                ] }
            } }
        ]),
    )
    .await;

    // 1. `FREE_TIER_BUSY` refusal (`ErrorClass::RateLimited`) fails over cleanly to `agy`.
    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/route:gb-failover/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "model": "grok-bot-auto", "input": "hi", "stream": false }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    let raw =
        String::from_utf8(to_bytes(resp.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap();
    assert_eq!(status, StatusCode::OK, "{raw}");
    let body: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(
        body["output"][0]["content"][0]["text"],
        "hello from agy fallback"
    );
    assert_eq!(fallback_calls.load(Ordering::SeqCst), 1);

    let (_, traces) = api(&router, "GET", "/api/traces?route=gb-failover", None, None).await;
    assert_eq!(traces[0]["result"]["instance"], "agy", "{traces}");
    assert!(
        traces[0]["steps"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["step"] == "failover" && s["error"] == "rate_limited"),
        "{traces}"
    );

    // Clear cooldown on `grok-bot`, then simulate `TurnFailed(FreeTierUpgradeRequired)` (`QuotaExhausted`)
    // arriving on the transcript stream before the first byte.
    let (status, _) = api(
        &router,
        "DELETE",
        "/api/instances/grok-bot/cooldowns",
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    mock.set_mode(MockSendMode::EmitTurnFailed {
        code: GrokBotTurnFailureCode::FreeTierUpgradeRequired,
        summary: "Free tier allowance exhausted".to_owned(),
    });

    let resp2 = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/route:gb-failover/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "model": "grok-bot-auto", "input": "hi again", "stream": false })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp2.status(), StatusCode::OK);
    let body2: Value =
        serde_json::from_slice(&to_bytes(resp2.into_body(), 1 << 20).await.unwrap()).unwrap();
    assert_eq!(
        body2["output"][0]["content"][0]["text"],
        "hello from agy fallback"
    );
    assert_eq!(fallback_calls.load(Ordering::SeqCst), 2);

    let (_, traces2) = api(&router, "GET", "/api/traces?route=gb-failover", None, None).await;
    assert!(
        traces2[0]["steps"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["step"] == "failover" && s["error"] == "quota_exhausted"),
        "{traces2}"
    );
}

#[tokio::test]
async fn grok_bot_auxiliary_turn_is_ephemeral_and_disable_evicts_worker() {
    let mock = MockConnectState::new(MockSendMode::ToolCallThenStream {
        tool_name: "read_file".to_owned(),
        args_json: json!({ "path": "README.md" }),
        preview_chunks: vec!["Primary ".to_owned(), "reply".to_owned()],
    });
    let endpoint = spawn_mock_grok_bot_server(Arc::clone(&mock)).await;
    let reg = configure_grok_bot_registry(&endpoint);
    let (router, telemetry) = build_test_router(reg, None);

    // 1. Primary Turn 1 suspends a warm session on `grok-bot`.
    let resp1 = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/grok-bot/v1/responses")
                .header("content-type", "application/json")
                .header("x-liftgate-session-id", "sess-gb-warm-1")
                .body(Body::from(
                    json!({
                        "model": "grok-bot-auto",
                        "stream": false,
                        "input": "Check README.md",
                        "tools": [{
                            "type": "function",
                            "name": "read_file",
                            "description": "Read a file",
                            "parameters": { "type": "object", "properties": { "path": { "type": "string" } } }
                        }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp1.status(), StatusCode::OK);
    let worker = telemetry
        .provider_registry()
        .grok_bot_pool()
        .cached_worker("grok-bot")
        .expect("worker must be cached after turn");
    assert_eq!(worker.warm_session_count(), 1);

    // 2. An auxiliary title request runs ephemerally without evicting or mutating the primary warm session.
    mock.set_mode(MockSendMode::StreamReply {
        preview_chunks: vec!["README check".to_owned()],
    });
    let aux_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/grok-bot/v1/messages")
                .header("content-type", "application/json")
                .header("x-claude-session-id", "sess-gb-warm-1")
                .body(Body::from(
                    json!({
                        "model": "grok-bot-auto",
                        "max_tokens": 64,
                        "stream": false,
                        "system": "You name conversations so the user can find them later.",
                        "messages": [{ "role": "user", "content": "Check README.md" }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(aux_resp.status(), StatusCode::OK);
    let aux_body: Value =
        serde_json::from_slice(&to_bytes(aux_resp.into_body(), 1 << 20).await.unwrap()).unwrap();
    assert_eq!(aux_body["content"][0]["text"], "README check", "{aux_body}");
    assert_eq!(
        worker.warm_session_count(),
        1,
        "ephemeral auxiliary request must not mutate or evict primary warm sessions"
    );

    // 3. Disabling `grok-bot` via admin route evicts its worker immediately.
    let (status, res) = api(
        &router,
        "POST",
        "/api/telemetry/providers/enabled",
        Some("http://127.0.0.1:8787"),
        Some(json!({ "provider_id": "grok-bot", "enabled": false })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{res}");
    assert!(
        telemetry
            .provider_registry()
            .grok_bot_pool()
            .cached_worker("grok-bot")
            .is_none(),
        "disabling grok-bot must immediately evict its cached worker"
    );
}

#[tokio::test]
async fn grok_bot_auto_and_alias_route_automatically_without_provider_prefix() {
    let mock = MockConnectState::new(MockSendMode::StreamReply {
        preview_chunks: vec!["PONG".to_owned()],
    });
    let endpoint = spawn_mock_grok_bot_server(Arc::clone(&mock)).await;
    let reg = configure_grok_bot_registry(&endpoint);
    // Keep `agy` as active default provider; `grok-bot` has stored vault credentials so it
    // enters the automatic default pool alongside `agy`.
    let (router, telemetry) = build_test_router(reg, None);

    // 1. Default `/v1/models` advertises `grok-bot-auto` cleanly without duplicating `grok-bot`,
    //    and `GET /v1/models/grok-bot` resolves the alias to `grok-bot` with its 256k limits.
    let (status, models) = api(&router, "GET", "/v1/models", None, None).await;
    assert_eq!(status, StatusCode::OK, "{models}");
    let ids: Vec<&str> = models["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["id"].as_str())
        .collect();
    assert!(
        ids.contains(&"grok-bot-auto"),
        "default /v1/models must include grok-bot-auto: {models}"
    );
    assert!(
        !ids.contains(&"grok-bot"),
        "default /v1/models must not duplicate grok-bot alias: {models}"
    );

    let (status, card) = api(&router, "GET", "/v1/models/grok-bot", None, None).await;
    assert_eq!(status, StatusCode::OK, "{card}");
    assert_eq!(card["id"], "grok-bot");
    assert_eq!(card["context_window"], 256_000, "{card}");

    // 2. `POST /v1/responses` WITHOUT `/p/grok-bot` with `model: "grok-bot-auto"` routes straight
    //    to `grok-bot`!
    let resp_auto = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "grok-bot-auto",
                        "stream": true,
                        "input": "Reply PONG"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_auto.status(), StatusCode::OK);
    let sse_auto = String::from_utf8(
        to_bytes(resp_auto.into_body(), 1 << 20)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(sse_auto.contains("PONG"), "{sse_auto}");

    // 3. `POST /v1/responses` WITHOUT `/p/grok-bot` with alias `model: "grok-bot"` normalizes to
    //    `grok-bot-auto`, routes to `grok-bot`, and records `grok-bot-auto` as `resolved_model`!
    let resp_alias = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "grok-bot",
                        "stream": true,
                        "input": "Reply PONG"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_alias.status(), StatusCode::OK);
    let sse_alias = String::from_utf8(
        to_bytes(resp_alias.into_body(), 1 << 20)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(sse_alias.contains("PONG"), "{sse_alias}");

    // Both requests ran on `grok-bot` (2 Connect RPC messages sent) and recorded `grok-bot-auto`.
    assert_eq!(mock.sent_messages.lock().unwrap().len(), 2);
    let (_, _, _, recent_tasks) = telemetry.snapshot_tasks();
    assert!(
        recent_tasks.len() >= 2,
        "expected both turns in telemetry snapshot"
    );
    for task in recent_tasks.iter().take(2) {
        assert_eq!(task.provider_id, "grok-bot");
        assert_eq!(task.resolved_model, "grok-bot-auto");
    }
}

#[tokio::test]
async fn grok_bot_anthropic_three_turn_tool_and_followup_keeps_same_agent_and_sends_delta_only() {
    let mock = MockConnectState::new(MockSendMode::ToolCallThenStream {
        tool_name: "read_local_canary".to_owned(),
        args_json: json!({}),
        preview_chunks: vec!["Read CANARY-9931.".to_owned()],
    });
    let endpoint = spawn_mock_grok_bot_server(Arc::clone(&mock)).await;
    let reg = configure_grok_bot_registry(&endpoint);
    let (router, _telemetry) = build_test_router(reg, None);

    let tools = json!([{
        "name": "read_local_canary",
        "description": "Reads the local canary token.",
        "input_schema": { "type": "object", "properties": {} }
    }]);

    // Turn 1: Anthropic `/v1/messages` -> emits `toolu_*` tool_use block.
    let resp1 = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/grok-bot/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "grok-bot-auto",
                        "max_tokens": 256,
                        "system": "You are a coding assistant.",
                        "tools": tools,
                        "messages": [{ "role": "user", "content": "Call read_local_canary." }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp1.status(), StatusCode::OK);
    let body1: Value =
        serde_json::from_slice(&to_bytes(resp1.into_body(), 1 << 20).await.unwrap()).unwrap();
    assert_eq!(body1["stop_reason"], "tool_use");
    let toolu_id = body1["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["type"] == "tool_use")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(toolu_id.starts_with("toolu_lg_gb_v1_"), "got {toolu_id}");

    // Turn 2: Anthropic client echoes `tool_use` + `tool_result` (`toolu_*`).
    let resp2 = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/grok-bot/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "grok-bot-auto",
                        "max_tokens": 256,
                        "system": "You are a coding assistant.",
                        "tools": tools,
                        "messages": [
                            { "role": "user", "content": "Call read_local_canary." },
                            {
                                "role": "assistant",
                                "content": [{
                                    "type": "tool_use",
                                    "id": toolu_id,
                                    "name": "read_local_canary",
                                    "input": {}
                                }]
                            },
                            {
                                "role": "user",
                                "content": [{
                                    "type": "tool_result",
                                    "tool_use_id": toolu_id,
                                    "content": "CANARY-9931"
                                }]
                            }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp2.status(), StatusCode::OK);
    let body2: Value =
        serde_json::from_slice(&to_bytes(resp2.into_body(), 1 << 20).await.unwrap()).unwrap();
    assert_eq!(body2["stop_reason"], "end_turn");
    assert_eq!(body2["content"][0]["text"], "Read CANARY-9931.");

    // Turn 3: Follow-up user turn echoing the full history (`tool_use` + `tool_result` + assistant
    // reply + new user turn). Must hit `WarmIdle` on the EXACT same 1-to-1 `agent_id` and forward
    // ONLY Turn 3's user delta!
    mock.set_mode(MockSendMode::StreamReply {
        preview_chunks: vec!["CANARY-9931-VERIFIED".to_owned()],
    });
    let resp3 = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/grok-bot/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "grok-bot-auto",
                        "max_tokens": 256,
                        "system": "You are a coding assistant.",
                        "tools": tools,
                        "messages": [
                            { "role": "user", "content": "Call read_local_canary." },
                            {
                                "role": "assistant",
                                "content": [{
                                    "type": "tool_use",
                                    "id": toolu_id,
                                    "name": "read_local_canary",
                                    "input": {}
                                }]
                            },
                            {
                                "role": "user",
                                "content": [{
                                    "type": "tool_result",
                                    "tool_use_id": toolu_id,
                                    "content": "CANARY-9931"
                                }]
                            },
                            { "role": "assistant", "content": "Read CANARY-9931." },
                            { "role": "user", "content": "Now append -VERIFIED." }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp3.status(), StatusCode::OK);
    let body3: Value =
        serde_json::from_slice(&to_bytes(resp3.into_body(), 1 << 20).await.unwrap()).unwrap();
    assert_eq!(body3["content"][0]["text"], "CANARY-9931-VERIFIED");

    // Verify Turn 1 and Turn 3 both targeted the exact same 1-to-1 `agent_id` and Turn 3 sent
    // ONLY the delta (`"Now append -VERIFIED."`) without `<developer_instructions>`!
    let sent = mock.sent_messages.lock().unwrap();
    assert_eq!(
        sent.len(),
        2,
        "Turn 2 resumed via desktop_mcp_result, so only Turn 1 and Turn 3 call SendGrokBotUserMessage"
    );
    assert_eq!(
        sent[0].agent_id, sent[1].agent_id,
        "Turn 3 must reuse Turn 1's exact 1-to-1 agent_id"
    );
    assert!(sent[0].text.contains("<developer_instructions>"));
    assert!(
        !sent[1].text.contains("<developer_instructions>"),
        "Turn 3 must hit WarmIdle and send delta only: {}",
        sent[1].text
    );
    assert_eq!(sent[1].text, "Now append -VERIFIED.");
}

#[tokio::test]
async fn grok_bot_extra_agent_id_pins_bot_and_keeps_ephemeral_titles_on_separate_bot() {
    let mock = MockConnectState::new(MockSendMode::StreamReply {
        preview_chunks: vec!["Pinned OK".to_owned()],
    });
    let endpoint = spawn_mock_grok_bot_server(Arc::clone(&mock)).await;

    let mut cfg = ProviderRegistryConfig::default();
    let mut gb =
        ProviderProfileConfig::builtin(ProviderId::grok_bot(), ProviderDriverKind::GrokBot);
    gb.endpoint = Some(endpoint);
    gb.auth = ApiKeySource::Stored;
    gb.extra
        .insert("agent_id".to_owned(), json!("pinned-user-bot-7"));
    cfg.upsert(gb.clone());
    let provider_registry = ProviderRuntimeRegistry::in_memory(cfg, None);
    provider_registry
        .upsert_provider(gb, Some(synthetic_grok_bot_vault_bundle()))
        .unwrap();

    let (router, _telemetry) = build_test_router(provider_registry, None);

    // 1. Primary turn must bind directly to `pinned-user-bot-7`.
    let resp_primary = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/grok-bot/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "grok-bot-auto",
                        "stream": false,
                        "input": "Hello pinned bot"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_primary.status(), StatusCode::OK);

    // 2. Auxiliary title turn (recognized by `generate a concise title` prompt) must use a
    //    separate ephemeral bot and retire it cleanly without touching `pinned-user-bot-7`.
    let resp_title = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/grok-bot/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "grok-bot-auto",
                        "max_tokens": 32,
                        "system": "You are a title generator. Write a short title for this conversation.",
                        "messages": [{ "role": "user", "content": "Generate a concise title for: fixing rust tests" }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_title.status(), StatusCode::OK);

    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    let sent = mock.sent_messages.lock().unwrap();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].agent_id, "pinned-user-bot-7");
    assert_ne!(
        sent[1].agent_id, "pinned-user-bot-7",
        "auxiliary title request must use an isolated ephemeral agent_id"
    );
    let deleted = mock.deleted_agents.lock().unwrap();
    assert!(
        deleted.contains(&sent[1].agent_id),
        "ephemeral title bot must be deleted after completion: {deleted:?}"
    );
    assert!(!deleted.iter().any(|id| id == "pinned-user-bot-7"));
}

#[tokio::test]
async fn grok_bot_native_chat_mode_routes_cleanly_strips_tools_and_preserves_literal_xml() {
    let literal_reply = "已翻译：保留字面标签 <agy_tool_call>test</agy_tool_call> 原样输出。";
    let mock = MockConnectState::new(MockSendMode::StreamReply {
        preview_chunks: vec![literal_reply.to_owned()],
    });
    let endpoint = spawn_mock_grok_bot_server(Arc::clone(&mock)).await;
    let reg = configure_grok_bot_registry(&endpoint);
    let (router, telemetry) = build_test_router(reg, None);

    // 1. Default `/v1/models` advertises BOTH `grok-bot-auto` and `grok-bot-chat`, and
    //    `GET /v1/models/grok-bot-native` resolves the alias cleanly with 256k limits.
    let (status, models) = api(&router, "GET", "/v1/models", None, None).await;
    assert_eq!(status, StatusCode::OK, "{models}");
    let ids: Vec<&str> = models["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["id"].as_str())
        .collect();
    assert!(
        ids.contains(&"grok-bot-auto") && ids.contains(&"grok-bot-chat"),
        "default /v1/models must include both grok-bot-auto and grok-bot-chat: {models}"
    );
    let (status, card) = api(&router, "GET", "/v1/models/grok-bot-native", None, None).await;
    assert_eq!(status, StatusCode::OK, "{card}");
    assert_eq!(card["context_window"], 256_000, "{card}");

    // 2. `POST /v1/responses` WITHOUT `/p/grok-bot` using `model: "grok-bot-chat"` and a dummy
    //    client tool in `tools`: routes straight to `grok-bot`, drops client tools, omits
    //    `<api_gateway_bridge_rules>` and `<developer_instructions>`, and preserves literal
    //    `<agy_tool_call>test</agy_tool_call>` untouched!
    let resp_chat = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "grok-bot-chat",
                        "stream": false,
                        "input": "Translate to Chinese: keep <agy_tool_call>test</agy_tool_call>",
                        "tools": [{
                            "type": "function",
                            "name": "dummy_tool",
                            "description": "must be ignored in native chat mode",
                            "parameters": { "type": "object", "properties": {} }
                        }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_chat.status(), StatusCode::OK);
    let chat_json: Value =
        serde_json::from_slice(&to_bytes(resp_chat.into_body(), 1 << 20).await.unwrap()).unwrap();
    let chat_text = chat_json["output"][0]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert_eq!(chat_text, literal_reply);

    // 3. `POST /v1/messages` WITHOUT `/p/grok-bot` using alias `model: "grok-bot-native"` with
    //    caller's own `system` prompt: keeps ONLY the caller's system prompt (zero bridge rules).
    let resp_alias = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "grok-bot-native",
                        "max_tokens": 256,
                        "system": "You are a literal translator.",
                        "messages": [{ "role": "user", "content": "Hello" }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_alias.status(), StatusCode::OK);

    // Inspect recorded Connect RPC traffic for both native-chat turns.
    {
        let created = mock.created_agents.lock().unwrap();
        assert_eq!(created.len(), 2);
        for c in created.iter() {
            assert!(
                c.description.is_empty(),
                "native chat bot must have empty description, got {:?}",
                c.description
            );
        }
        assert_eq!(mock.set_plugins_count.load(Ordering::SeqCst), 0);
        assert_eq!(mock.add_skill_count.load(Ordering::SeqCst), 0);

        let sent = mock.sent_messages.lock().unwrap();
        assert_eq!(sent.len(), 2);
        for s in sent.iter() {
            assert_eq!(s.developer_mode, None);
            assert_eq!(s.mcp_config_json, None);
            assert_eq!(s.machine_id, None);
            assert!(
                !s.text.contains("<api_gateway_bridge_rules>"),
                "native chat must never inject bridge rules: {}",
                s.text
            );
            assert!(
                !s.text.contains("<client_tools>"),
                "native chat must never inject client_tools XML: {}",
                s.text
            );
        }
        assert!(
            !sent[0].text.contains("<developer_instructions>"),
            "no caller system prompt must yield zero <developer_instructions>: {}",
            sent[0].text
        );
        assert_eq!(
            sent[0].text,
            "Translate to Chinese: keep <agy_tool_call>test</agy_tool_call>"
        );
        assert!(
            sent[1].text.contains("You are a literal translator."),
            "caller system prompt must be preserved verbatim: {}",
            sent[1].text
        );
    }

    let (_, _, _, recent_tasks) = telemetry.snapshot_tasks();
    assert!(recent_tasks.len() >= 2);
    for task in recent_tasks.iter().take(2) {
        assert_eq!(task.provider_id, "grok-bot");
        assert_eq!(task.resolved_model, "grok-bot-chat");
    }

    // 4. Instance-level `extra.native_chat = true` also enforces Native Pure-Chat Mode even when
    //    calling `model: "grok-bot-auto"`.
    let mock2 = MockConnectState::new(MockSendMode::StreamReply {
        preview_chunks: vec!["Pure chat ok".to_owned()],
    });
    let endpoint2 = spawn_mock_grok_bot_server(Arc::clone(&mock2)).await;
    let mut cfg2 = ProviderRegistryConfig::default();
    let mut gb2 =
        ProviderProfileConfig::builtin(ProviderId::grok_bot(), ProviderDriverKind::GrokBot);
    gb2.endpoint = Some(endpoint2);
    gb2.auth = ApiKeySource::Stored;
    gb2.extra.insert("native_chat".to_owned(), json!(true));
    cfg2.upsert(gb2.clone());
    let reg2 = ProviderRuntimeRegistry::in_memory(cfg2, None);
    reg2.upsert_provider(gb2, Some(synthetic_grok_bot_vault_bundle()))
        .unwrap();
    let (router2, _telemetry2) = build_test_router(reg2, None);

    let resp_extra = router2
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/grok-bot/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "grok-bot-auto",
                        "stream": false,
                        "input": "Just chat",
                        "tools": [{
                            "type": "function",
                            "name": "ignored_tool",
                            "parameters": { "type": "object", "properties": {} }
                        }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_extra.status(), StatusCode::OK);
    let sent2 = mock2.sent_messages.lock().unwrap();
    assert_eq!(sent2.len(), 1);
    assert_eq!(sent2[0].developer_mode, None);
    assert_eq!(sent2[0].mcp_config_json, None);
    assert_eq!(sent2[0].machine_id, None);
    assert_eq!(sent2[0].text, "Just chat");
    assert_eq!(mock2.set_plugins_count.load(Ordering::SeqCst), 0);
    assert_eq!(mock2.add_skill_count.load(Ordering::SeqCst), 0);
}
