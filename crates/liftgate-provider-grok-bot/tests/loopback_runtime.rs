//! End-to-end loopback `TcpListener` Connect Protocol v1 binary integration tests for
//! `liftgate-provider-grok-bot`.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::Duration;

use bytes::Bytes;
use liftgate_grok_bot_auth::StoredGrokBotCredentials;
use liftgate_grok_bot_proto::{
    CONNECT_FLAG_END_STREAM, ConnectEnvelopeDecoder, ConnectFrame, DesktopMcpContentBlock,
    DesktopMcpOp, DesktopMcpResult, DesktopMcpServerConfig, DesktopMcpStdioServerConfig,
    ProtoMessage, encode_connect_envelope, encode_connect_proto_frame,
    messages::{
        AddGrokBotAgentSkillRequest, AddGrokBotAgentSkillResponse, AvailableModel,
        AvailableModelsRequest, AvailableModelsResponse, BeginGrokBotAttachmentUploadRequest,
        BeginGrokBotAttachmentUploadResponse, CompleteGrokBotAttachmentUploadRequest,
        CompleteGrokBotAttachmentUploadResponse, CreateGrokBotAgentRequest,
        CreateGrokBotAgentResponse, CurrentPeriodPlanUsage, DeleteGrokBotAgentRequest,
        DeleteGrokBotAgentResponse, GetCurrentPeriodUsageResponse,
        GetGrokBotAgentPreferenceResponse, GetGrokBotRuntimeCapabilitiesResponse,
        GetSandAccessStatusResponse, GetSandUsageStatusResponse, GrokBotAgent,
        GrokBotAgentHarnessKind, GrokBotAgentLiveActivity, GrokBotAgentLiveState,
        GrokBotAgentPreference, GrokBotAttachmentUploadMode, GrokBotAttachmentUploadRefusal,
        GrokBotAttachmentUploadRequestTarget, GrokBotHarnessRefusal, GrokBotRuntimeCapabilities,
        GrokBotTemporalHarnessMode, GrokBotTranscriptEntry, GrokBotTranscriptWatchAgentState,
        GrokBotTranscriptWatchConnected, GrokBotTranscriptWatchFrame,
        GrokBotTranscriptWatchPayload, GrokBotTranscriptWatchReplyPreview,
        GrokBotTranscriptWatchRows, GrokBotTranscriptWatchTurnFailed, GrokBotTurnFailureAccount,
        GrokBotTurnFailureCode, GrokBotTurnSettlement, GrokBotUserComputerDesktopMcpOp,
        GrokBotUserComputerQueuedRequest, GrokBotUserComputerRequestFrame,
        GrokBotUserComputerRequestPayload, GrokBotUserMessageDelivery,
        InterruptGrokBotAgentRunRequest, InterruptGrokBotAgentRunResponse,
        IssueGrokBotUserComputerCredentialRequest, IssueGrokBotUserComputerCredentialResponse,
        ListGrokBotAgentsResponse, ListGrokBotTranscriptEntriesRequest,
        ListGrokBotTranscriptEntriesResponse, ModelDegradationStatus,
        PollGrokBotUserComputerRequestsRequest, PollGrokBotUserComputerRequestsResponse,
        PresignSandBoxStoreReadsRequest, PresignSandBoxStoreReadsResponse, ProtoTimestamp,
        RPC_ADD_GROK_BOT_AGENT_SKILL, RPC_AVAILABLE_MODELS, RPC_BEGIN_GROK_BOT_ATTACHMENT_UPLOAD,
        RPC_COMPLETE_GROK_BOT_ATTACHMENT_UPLOAD, RPC_CREATE_GROK_BOT_TEMPORAL_AGENT,
        RPC_DELETE_GROK_BOT_AGENT, RPC_GET_CURRENT_PERIOD_USAGE, RPC_GET_GROK_BOT_AGENT_PREFERENCE,
        RPC_GET_GROK_BOT_RUNTIME_CAPABILITIES, RPC_GET_SAND_ACCESS_STATUS,
        RPC_GET_SAND_USAGE_STATUS, RPC_INTERRUPT_GROK_BOT_AGENT_RUN,
        RPC_ISSUE_GROK_BOT_USER_COMPUTER_CREDENTIAL, RPC_LIST_GROK_BOT_AGENTS,
        RPC_LIST_GROK_BOT_TRANSCRIPT_ENTRIES, RPC_POLL_GROK_BOT_USER_COMPUTER_REQUESTS,
        RPC_PRESIGN_SAND_BOX_STORE_READS, RPC_SEND_GROK_BOT_USER_MESSAGE,
        RPC_SET_GROK_BOT_AGENT_CLIENT_STATE, RPC_SET_GROK_BOT_AGENT_PLUGINS,
        RPC_SET_GROK_BOT_AGENT_PREFERENCE, RPC_START_FRESH_GROK_BOT_CONVERSATION,
        RPC_SUBMIT_GROK_BOT_USER_COMPUTER_RESPONSES, RPC_UPLOAD_GROK_BOT_AGENT_ATTACHMENT_CHUNK,
        RPC_WATCH_GROK_BOT_TRANSCRIPTS, RPC_WATCH_GROK_BOT_USER_COMPUTER_REQUESTS,
        RPC_WITHDRAW_GROK_BOT_USER_COMPUTER_PRESENCE, SandAccessBlockReason, SandAccessState,
        SandBillingBrand, SandBoxStoreReadInstruction, SendGrokBotUserMessageRequest,
        SendGrokBotUserMessageResponse, SetGrokBotAgentClientStateRequest,
        SetGrokBotAgentClientStateResponse, SetGrokBotAgentPluginsRequest,
        SetGrokBotAgentPluginsResponse, SetGrokBotAgentPreferenceRequest,
        SetGrokBotAgentPreferenceResponse, StartFreshGrokBotConversationRequest,
        StartFreshGrokBotConversationResponse, SubmitGrokBotUserComputerResponsesRequest,
        SubmitGrokBotUserComputerResponsesResponse, UploadGrokBotAgentAttachmentChunkRequest,
        UploadGrokBotAgentAttachmentChunkResponse, WatchGrokBotTranscriptsRequest,
        WatchGrokBotUserComputerConnected, WatchGrokBotUserComputerEventPayload,
        WatchGrokBotUserComputerNotify, WatchGrokBotUserComputerRequestsEvent,
        WatchGrokBotUserComputerRequestsRequest, WithdrawGrokBotUserComputerPresenceRequest,
        WithdrawGrokBotUserComputerPresenceResponse,
    },
    parse_desktop_mcp_op,
};
use liftgate_provider_grok_bot::{
    GrokBotImageAttachment, GrokBotInstanceConfig, GrokBotInstancePool, GrokBotPoolOptions,
    GrokBotRpcClient, GrokBotRuntimeError, GrokBotStreamEvent, GrokBotToolResult,
    GrokBotTurnRequest, HostedWebActivity, LocalReplyKind,
};
use liftgate_route_graph::ErrorClass;
use liftgate_tool_virtualizer::{
    McpSessionOptions, ProtocolHint, VirtualizationTargetMode, VirtualizerBudget,
    VirtualizerPlanConfig, partition_tools_with_config,
};
use liftgate_types::{
    canonical::{
        CanonicalMessage, CanonicalPart, CanonicalRole, CanonicalToolKind, CanonicalToolSpec,
    },
    provider::ProviderId,
    quota::{MeterStatus, RemainingFraction},
    session_key::NoopSpillSink,
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::{Notify, mpsc},
};

struct RawHttpRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

async fn read_http_request(stream: &mut TcpStream) -> Option<RawHttpRequest> {
    let mut reader = BufReader::new(stream);
    let mut request_line = String::new();
    let n = reader.read_line(&mut request_line).await.ok()?;
    if n == 0 {
        return None;
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_owned();
    let path = parts.next()?.to_owned();

    let mut headers = HashMap::new();
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line).await.ok()?;
        if read == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }

    let content_len = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = vec![0u8; content_len];
    if content_len > 0 {
        reader.read_exact(&mut body).await.ok()?;
    }

    Some(RawHttpRequest {
        method,
        path,
        headers,
        body,
    })
}

async fn write_http_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    content_type: &str,
    extra_headers: &[(&str, &str)],
    body: &[u8],
) {
    let mut head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (k, v) in extra_headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(body).await;
    let _ = stream.flush().await;
}

async fn write_connect_stream_headers(stream: &mut TcpStream) -> std::io::Result<()> {
    stream
        .write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: application/connect+proto\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
        )
        .await?;
    stream.flush().await
}

async fn write_http_chunk(stream: &mut TcpStream, data: &[u8]) -> std::io::Result<()> {
    if data.is_empty() {
        return Ok(());
    }
    let header = format!("{:X}\r\n", data.len());
    stream.write_all(header.as_bytes()).await?;
    stream.write_all(data).await?;
    stream.write_all(b"\r\n").await?;
    stream.flush().await
}

async fn finish_http_chunked(stream: &mut TcpStream) -> std::io::Result<()> {
    stream.write_all(b"0\r\n\r\n").await?;
    stream.flush().await
}

fn decode_single_connect_request<M: ProtoMessage>(raw_body: &[u8]) -> M {
    let mut dec = ConnectEnvelopeDecoder::new();
    let frames = dec
        .decode_chunk(raw_body)
        .expect("valid Connect request envelope");
    assert_eq!(frames.len(), 1);
    match &frames[0] {
        ConnectFrame::Message(bytes) => M::decode(bytes).expect("decode Connect stream request"),
        other => panic!("expected ConnectFrame::Message, got {other:?}"),
    }
}

type SendHandler = Arc<
    dyn Fn(&MockServerState, SendGrokBotUserMessageRequest) -> SendGrokBotUserMessageResponse
        + Send
        + Sync,
>;
type SubmitHandler = Arc<
    dyn Fn(
            &MockServerState,
            SubmitGrokBotUserComputerResponsesRequest,
        ) -> SubmitGrokBotUserComputerResponsesResponse
        + Send
        + Sync,
>;

struct MockServerState {
    base_url: Mutex<String>,
    valid_bearer: Mutex<String>,
    refreshed_bearer: String,
    oauth_refresh_count: AtomicUsize,
    runtime_caps_count: AtomicUsize,
    create_temporal_count: AtomicUsize,
    disable_temporal: AtomicBool,
    default_requests: AtomicUsize,
    fail_submit_once: AtomicBool,
    permanent_submit_rejections: AtomicUsize,
    created_agents: Mutex<Vec<CreateGrokBotAgentRequest>>,
    deleted_agent_ids: Mutex<Vec<String>>,
    delete_notify: Notify,
    allow_agent_plugins: AtomicBool,
    set_plugins_requests: Mutex<Vec<SetGrokBotAgentPluginsRequest>>,
    add_skill_requests: Mutex<Vec<AddGrokBotAgentSkillRequest>>,
    hide_state_requests: Mutex<Vec<SetGrokBotAgentClientStateRequest>>,
    preference_requests: Mutex<Vec<SetGrokBotAgentPreferenceRequest>>,
    sent_messages: Mutex<Vec<SendGrokBotUserMessageRequest>>,
    sent_timezones: Mutex<Vec<Option<String>>>,
    interrupt_requests: Mutex<Vec<InterruptGrokBotAgentRunRequest>>,
    interrupt_notify: Notify,
    withdraw_requests: Mutex<Vec<WithdrawGrokBotUserComputerPresenceRequest>>,
    withdraw_notify: Notify,
    fresh_requests: Mutex<Vec<StartFreshGrokBotConversationRequest>>,
    watch_hello_requests: Mutex<Vec<WatchGrokBotUserComputerRequestsRequest>>,
    polled_ack_batches: Mutex<Vec<Vec<String>>>,
    queued_computer_ops: Mutex<VecDeque<GrokBotUserComputerQueuedRequest>>,
    submitted_responses: Mutex<Vec<SubmitGrokBotUserComputerResponsesRequest>>,
    submit_notify: Notify,
    blobs: Mutex<HashMap<String, Bytes>>,
    omitted_entries: Mutex<HashMap<u64, GrokBotTranscriptEntry>>,
    hold_omitted_list: Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
    omitted_list_started: Notify,
    uploaded_put_bodies: Mutex<HashMap<String, Vec<u8>>>,
    uploaded_put_had_auth_header: AtomicBool,
    blob_get_had_auth_header: AtomicBool,
    attachment_mode: Mutex<GrokBotAttachmentUploadMode>,
    access_response: Mutex<GetSandAccessStatusResponse>,
    models_response: Mutex<AvailableModelsResponse>,
    listed_agents: Mutex<Vec<GrokBotAgent>>,
    agent_preference_response: Mutex<Option<GetGrokBotAgentPreferenceResponse>>,
    usage_response: Mutex<GetSandUsageStatusResponse>,
    period_response: Mutex<GetCurrentPeriodUsageResponse>,
    transcript_tx: Mutex<Option<mpsc::UnboundedSender<Bytes>>>,
    computer_tx: Mutex<Option<mpsc::UnboundedSender<Bytes>>>,
    on_send: Mutex<Option<SendHandler>>,
    on_submit: Mutex<Option<SubmitHandler>>,
}

impl MockServerState {
    fn new(initial_bearer: &str, refreshed_bearer: &str) -> Arc<Self> {
        Arc::new(Self {
            base_url: Mutex::new(String::new()),
            valid_bearer: Mutex::new(initial_bearer.to_owned()),
            refreshed_bearer: refreshed_bearer.to_owned(),
            oauth_refresh_count: AtomicUsize::new(0),
            runtime_caps_count: AtomicUsize::new(0),
            create_temporal_count: AtomicUsize::new(0),
            disable_temporal: AtomicBool::new(false),
            default_requests: AtomicUsize::new(0),
            fail_submit_once: AtomicBool::new(false),
            permanent_submit_rejections: AtomicUsize::new(0),
            created_agents: Mutex::new(Vec::new()),
            deleted_agent_ids: Mutex::new(Vec::new()),
            delete_notify: Notify::new(),
            allow_agent_plugins: AtomicBool::new(false),
            set_plugins_requests: Mutex::new(Vec::new()),
            add_skill_requests: Mutex::new(Vec::new()),
            hide_state_requests: Mutex::new(Vec::new()),
            preference_requests: Mutex::new(Vec::new()),
            sent_messages: Mutex::new(Vec::new()),
            sent_timezones: Mutex::new(Vec::new()),
            interrupt_requests: Mutex::new(Vec::new()),
            interrupt_notify: Notify::new(),
            withdraw_requests: Mutex::new(Vec::new()),
            withdraw_notify: Notify::new(),
            fresh_requests: Mutex::new(Vec::new()),
            watch_hello_requests: Mutex::new(Vec::new()),
            polled_ack_batches: Mutex::new(Vec::new()),
            queued_computer_ops: Mutex::new(VecDeque::new()),
            submitted_responses: Mutex::new(Vec::new()),
            submit_notify: Notify::new(),
            blobs: Mutex::new(HashMap::new()),
            omitted_entries: Mutex::new(HashMap::new()),
            hold_omitted_list: Mutex::new(None),
            omitted_list_started: Notify::new(),
            uploaded_put_bodies: Mutex::new(HashMap::new()),
            uploaded_put_had_auth_header: AtomicBool::new(false),
            blob_get_had_auth_header: AtomicBool::new(false),
            attachment_mode: Mutex::new(GrokBotAttachmentUploadMode::SinglePut),
            access_response: Mutex::new(GetSandAccessStatusResponse {
                state: SandAccessState::Granted,
                block_reason: SandAccessBlockReason::None,
                can_skip_onboarding: true,
                is_unified: true,
                billing_brand: SandBillingBrand::Grok,
                ..GetSandAccessStatusResponse::default()
            }),
            models_response: Mutex::new(AvailableModelsResponse {
                models: vec![
                    AvailableModel {
                        name: "grok-4.5".to_owned(),
                        default_on: true,
                        supports_agent: Some(true),
                        supports_thinking: Some(true),
                        supports_images: Some(true),
                        context_token_limit: Some(256_000),
                        client_display_name: Some("Grok 4.5".to_owned()),
                        ..AvailableModel::default()
                    },
                    AvailableModel {
                        name: "grok-4.6".to_owned(),
                        default_on: false,
                        supports_agent: Some(true),
                        supports_thinking: Some(true),
                        supports_images: Some(true),
                        context_token_limit: Some(256_000),
                        client_display_name: Some("Grok 4.6".to_owned()),
                        ..AvailableModel::default()
                    },
                    AvailableModel {
                        name: "disabled-legacy".to_owned(),
                        degradation_status: Some(ModelDegradationStatus::Disabled),
                        ..AvailableModel::default()
                    },
                ],
                ..AvailableModelsResponse::default()
            }),
            listed_agents: Mutex::new(Vec::new()),
            agent_preference_response: Mutex::new(Some(GetGrokBotAgentPreferenceResponse {
                enabled: true,
                ..GetGrokBotAgentPreferenceResponse::default()
            })),
            usage_response: Mutex::new(GetSandUsageStatusResponse {
                current_period_start: Some(ProtoTimestamp::from_unix_ms(1_760_000_000_000)),
                next_reset_timestamp_utc: Some(ProtoTimestamp::from_unix_ms(1_762_592_000_000)),
                usage_percent: Some(37.5),
                has_available_usage: true,
                has_non_zero_included_limit: true,
                grok_plan_label: Some("SuperGrok".to_owned()),
                cursor_plan_name: "Pro".to_owned(),
                is_unified: true,
                billing_brand: SandBillingBrand::Grok,
                prepaid_available_cents: Some(2_500),
                available_banked_reset_count: 2,
                would_refuse_send: Some(false),
                ..GetSandUsageStatusResponse::default()
            }),
            period_response: Mutex::new(GetCurrentPeriodUsageResponse {
                billing_cycle_start: 1_760_000_000_000,
                billing_cycle_end: 1_762_592_000_000,
                plan_usage: Some(CurrentPeriodPlanUsage {
                    total_percent_used: Some(37.5),
                    ..CurrentPeriodPlanUsage::default()
                }),
                enabled: true,
                display_message: "37.5% of monthly SuperGrok allowance used".to_owned(),
                ..GetCurrentPeriodUsageResponse::default()
            }),
            transcript_tx: Mutex::new(None),
            computer_tx: Mutex::new(None),
            on_send: Mutex::new(None),
            on_submit: Mutex::new(None),
        })
    }

    fn push_transcript_frame(&self, payload: GrokBotTranscriptWatchPayload) {
        let frame = GrokBotTranscriptWatchFrame {
            frame: Some(payload),
        };
        let encoded = encode_connect_proto_frame(&frame).expect("encode transcript frame");
        if let Some(tx) = self.transcript_tx.lock().unwrap().as_ref() {
            let _ = tx.send(encoded);
        }
    }

    fn push_transcript_end_stream_error(&self, code: &str, message: &str) {
        let trailer = json!({
            "error": {
                "code": code,
                "message": message,
            }
        });
        let encoded =
            encode_connect_envelope(CONNECT_FLAG_END_STREAM, trailer.to_string().as_bytes())
                .expect("encode EndStreamResponse");
        if let Some(tx) = self.transcript_tx.lock().unwrap().as_ref() {
            let _ = tx.send(encoded);
        }
    }

    fn enqueue_desktop_mcp_op(&self, queue_id: &str, request_id: &str, op: &DesktopMcpOp) {
        let op_json = serde_json::to_string(op).expect("serialize DesktopMcpOp");
        self.queued_computer_ops
            .lock()
            .unwrap()
            .push_back(GrokBotUserComputerQueuedRequest {
                id: queue_id.to_owned(),
                enqueued_at_ms: 1_765_000_000_000,
                frame: Some(GrokBotUserComputerRequestFrame {
                    request_id: request_id.to_owned(),
                    frame: Some(GrokBotUserComputerRequestPayload::DesktopMcpOp(
                        GrokBotUserComputerDesktopMcpOp {
                            op_json,
                            approval_id: None,
                            authorized_by_standing: true,
                            authorized_by_approval: false,
                        },
                    )),
                }),
            });
        let ev = WatchGrokBotUserComputerRequestsEvent {
            event: Some(WatchGrokBotUserComputerEventPayload::Notify(
                WatchGrokBotUserComputerNotify,
            )),
        };
        let encoded = encode_connect_proto_frame(&ev).expect("encode notify event");
        if let Some(tx) = self.computer_tx.lock().unwrap().as_ref() {
            let _ = tx.send(encoded);
        }
    }
}

async fn spawn_mock_grok_bot_server(state: Arc<MockServerState>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let addr = listener.local_addr().expect("local_addr");
    let base_url = format!("http://{addr}");
    *state.base_url.lock().unwrap() = base_url.clone();

    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let st = Arc::clone(&state);
            tokio::spawn(async move {
                handle_mock_connection(&mut socket, st).await;
            });
        }
    });

    base_url
}

async fn handle_mock_connection(socket: &mut TcpStream, state: Arc<MockServerState>) {
    let Some(req) = read_http_request(socket).await else {
        return;
    };

    // 1. OAuth refresh endpoint (no Connect headers required)
    if req.method == "POST" && req.path == "/oauth/token" {
        state.oauth_refresh_count.fetch_add(1, Ordering::SeqCst);
        let new_tok = state.refreshed_bearer.clone();
        *state.valid_bearer.lock().unwrap() = new_tok.clone();
        let body = json!({
            "access_token": new_tok,
            "refresh_token": "rt_rotated_2",
        })
        .to_string();
        write_http_response(socket, 200, "OK", "application/json", &[], body.as_bytes()).await;
        return;
    }

    // 2. Presigned attachment PUT
    if req.method == "PUT" && req.path.starts_with("/upload-store/") {
        if req.headers.contains_key("authorization") {
            state
                .uploaded_put_had_auth_header
                .store(true, Ordering::SeqCst);
        }
        state
            .uploaded_put_bodies
            .lock()
            .unwrap()
            .insert(req.path.clone(), req.body);
        write_http_response(socket, 200, "OK", "application/octet-stream", &[], b"").await;
        return;
    }

    // 3. Presigned blob GET
    if req.method == "GET" && req.path.starts_with("/blob-store/") {
        if req.headers.contains_key("authorization") {
            state.blob_get_had_auth_header.store(true, Ordering::SeqCst);
        }
        let key = req.path.trim_start_matches("/blob-store/");
        let found = state.blobs.lock().unwrap().get(key).cloned();
        match found {
            Some(bytes) => {
                write_http_response(socket, 200, "OK", "application/json", &[], &bytes).await;
            }
            None => {
                write_http_response(socket, 404, "Not Found", "text/plain", &[], b"missing").await;
            }
        }
        return;
    }

    // Verify Connect RPC headers sent by `GrokBotRpcClient`.
    assert_eq!(
        req.headers.get("x-cursor-client-type").map(String::as_str),
        Some("sand")
    );
    assert_eq!(
        req.headers.get("x-cursor-client-app").map(String::as_str),
        Some("grok-bot-desktop")
    );
    assert_eq!(
        req.headers
            .get("connect-protocol-version")
            .map(String::as_str),
        Some("1")
    );
    assert!(req.headers.contains_key("x-cursor-checksum"));

    let expected_auth = format!("Bearer {}", state.valid_bearer.lock().unwrap());
    if req.headers.get("authorization") != Some(&expected_auth) {
        let err_json = br#"{"code":"unauthenticated","message":"invalid or expired access token"}"#;
        write_http_response(
            socket,
            401,
            "Unauthorized",
            "application/json",
            &[],
            err_json,
        )
        .await;
        return;
    }

    match req.path.as_str() {
        RPC_GET_SAND_ACCESS_STATUS => {
            let resp = state.access_response.lock().unwrap().clone();
            write_http_response(socket, 200, "OK", "application/proto", &[], &resp.encode()).await;
        }
        RPC_AVAILABLE_MODELS => {
            let _decoded =
                AvailableModelsRequest::decode(&req.body).expect("decode AvailableModelsRequest");
            let resp = state.models_response.lock().unwrap().clone();
            write_http_response(socket, 200, "OK", "application/proto", &[], &resp.encode()).await;
        }
        RPC_GET_SAND_USAGE_STATUS => {
            let resp = state.usage_response.lock().unwrap().clone();
            write_http_response(socket, 200, "OK", "application/proto", &[], &resp.encode()).await;
        }
        RPC_GET_CURRENT_PERIOD_USAGE => {
            let resp = state.period_response.lock().unwrap().clone();
            write_http_response(socket, 200, "OK", "application/proto", &[], &resp.encode()).await;
        }
        RPC_GET_GROK_BOT_RUNTIME_CAPABILITIES => {
            state.runtime_caps_count.fetch_add(1, Ordering::SeqCst);
            let resp = GetGrokBotRuntimeCapabilitiesResponse {
                capabilities: Some(GrokBotRuntimeCapabilities {
                    durable_identity_enabled: true,
                    temporal_creation_enabled: !state.disable_temporal.load(Ordering::SeqCst),
                    agent_messaging_enabled: true,
                    ..GrokBotRuntimeCapabilities::default()
                }),
            };
            write_http_response(socket, 200, "OK", "application/proto", &[], &resp.encode()).await;
        }
        RPC_LIST_GROK_BOT_AGENTS => {
            let agents = state.listed_agents.lock().unwrap().clone();
            let resp = ListGrokBotAgentsResponse {
                agents,
                ..ListGrokBotAgentsResponse::default()
            };
            write_http_response(socket, 200, "OK", "application/proto", &[], &resp.encode()).await;
        }
        RPC_GET_GROK_BOT_AGENT_PREFERENCE => {
            let pref = state.agent_preference_response.lock().unwrap().clone();
            match pref {
                Some(resp) => {
                    write_http_response(
                        socket,
                        200,
                        "OK",
                        "application/proto",
                        &[],
                        &resp.encode(),
                    )
                    .await;
                }
                None => {
                    let body = json!({
                        "code": "permission_denied",
                        "message": "The model selector is not available.",
                    })
                    .to_string();
                    write_http_response(
                        socket,
                        403,
                        "Forbidden",
                        "application/json",
                        &[],
                        body.as_bytes(),
                    )
                    .await;
                }
            }
        }
        RPC_CREATE_GROK_BOT_TEMPORAL_AGENT => {
            let create_req = CreateGrokBotAgentRequest::decode(&req.body)
                .expect("decode CreateGrokBotAgentRequest");
            assert_eq!(create_req.harness, GrokBotAgentHarnessKind::Temporal);
            assert_eq!(create_req.kickstart_requested, Some(false));
            assert_eq!(create_req.introduction_suppressed, Some(true));
            state
                .created_agents
                .lock()
                .unwrap()
                .push(create_req.clone());
            let n = state.create_temporal_count.fetch_add(1, Ordering::SeqCst) + 1;
            let assigned_id = if !create_req.agent_id.trim().is_empty() {
                create_req.agent_id
            } else {
                format!("bridge-agent-{n}")
            };

            let resp = CreateGrokBotAgentResponse {
                agent: Some(GrokBotAgent {
                    id: assigned_id.clone(),
                    agent_id: assigned_id,
                    name: create_req.name,
                    harness: "temporal".to_owned(),
                    origin: create_req.origin,
                    ..GrokBotAgent::default()
                }),
                harness: GrokBotAgentHarnessKind::Temporal,
            };
            write_http_response(socket, 200, "OK", "application/proto", &[], &resp.encode()).await;
        }
        RPC_DELETE_GROK_BOT_AGENT => {
            let del_req = DeleteGrokBotAgentRequest::decode(&req.body)
                .expect("decode DeleteGrokBotAgentRequest");
            state.deleted_agent_ids.lock().unwrap().push(del_req.id);
            state.delete_notify.notify_waiters();
            let resp = DeleteGrokBotAgentResponse;
            write_http_response(socket, 200, "OK", "application/proto", &[], &resp.encode()).await;
        }
        RPC_ADD_GROK_BOT_AGENT_SKILL => {
            let skill_req = AddGrokBotAgentSkillRequest::decode(&req.body)
                .expect("decode AddGrokBotAgentSkillRequest");
            state.add_skill_requests.lock().unwrap().push(skill_req);
            let resp = AddGrokBotAgentSkillResponse;
            write_http_response(socket, 200, "OK", "application/proto", &[], &resp.encode()).await;
        }
        RPC_SET_GROK_BOT_AGENT_PLUGINS => {
            let plug_req = SetGrokBotAgentPluginsRequest::decode(&req.body)
                .expect("decode SetGrokBotAgentPluginsRequest");
            if state.allow_agent_plugins.load(Ordering::SeqCst) {
                state.set_plugins_requests.lock().unwrap().push(plug_req);
                let resp = SetGrokBotAgentPluginsResponse;
                write_http_response(socket, 200, "OK", "application/proto", &[], &resp.encode())
                    .await;
            } else {
                let body = json!({
                    "code": "failed_precondition",
                    "message": "Share the bot with your team before managing its plugins.",
                })
                .to_string();
                write_http_response(
                    socket,
                    400,
                    "Bad Request",
                    "application/json",
                    &[],
                    body.as_bytes(),
                )
                .await;
            }
        }
        RPC_SET_GROK_BOT_AGENT_CLIENT_STATE => {
            let state_req = SetGrokBotAgentClientStateRequest::decode(&req.body)
                .expect("decode SetGrokBotAgentClientStateRequest");
            state.hide_state_requests.lock().unwrap().push(state_req);
            let resp = SetGrokBotAgentClientStateResponse::default();
            write_http_response(socket, 200, "OK", "application/proto", &[], &resp.encode()).await;
        }
        RPC_SET_GROK_BOT_AGENT_PREFERENCE => {
            let pref_req = SetGrokBotAgentPreferenceRequest::decode(&req.body)
                .expect("decode SetGrokBotAgentPreferenceRequest");
            state.preference_requests.lock().unwrap().push(pref_req);
            let resp = SetGrokBotAgentPreferenceResponse;
            write_http_response(socket, 200, "OK", "application/proto", &[], &resp.encode()).await;
        }
        RPC_ISSUE_GROK_BOT_USER_COMPUTER_CREDENTIAL => {
            let cred_req = IssueGrokBotUserComputerCredentialRequest::decode(&req.body)
                .expect("decode IssueGrokBotUserComputerCredentialRequest");
            assert!(!cred_req.machine_id.is_empty());
            let resp = IssueGrokBotUserComputerCredentialResponse {
                credential: "uc-cred-1".to_owned(),
                expires_at_ms: 1_900_000_000_000,
                server_authoritative: true,
            };
            write_http_response(socket, 200, "OK", "application/proto", &[], &resp.encode()).await;
        }
        RPC_WATCH_GROK_BOT_TRANSCRIPTS => {
            let watch_req: WatchGrokBotTranscriptsRequest =
                decode_single_connect_request(&req.body);
            assert_eq!(watch_req.accept_reply_previews, Some(true));
            assert_eq!(watch_req.include_unlisted_agents, Some(true));
            assert_eq!(watch_req.inline_body_max_bytes, 262_144);

            let (tx, mut rx) = mpsc::unbounded_channel::<Bytes>();
            *state.transcript_tx.lock().unwrap() = Some(tx);

            if write_connect_stream_headers(socket).await.is_err() {
                return;
            }
            let connected = GrokBotTranscriptWatchFrame {
                frame: Some(GrokBotTranscriptWatchPayload::Connected(
                    GrokBotTranscriptWatchConnected {
                        stream_id: "watch-stream-1".to_owned(),
                        server_time_ms: 1_765_000_000_000,
                        absolute_lifetime_ms: 3_600_000,
                    },
                )),
            };
            let first = encode_connect_proto_frame(&connected).expect("encode connected");
            if write_http_chunk(socket, &first).await.is_err() {
                return;
            }

            while let Some(frame_bytes) = rx.recv().await {
                let is_end = frame_bytes.first().copied() == Some(CONNECT_FLAG_END_STREAM);
                if write_http_chunk(socket, &frame_bytes).await.is_err() {
                    return;
                }
                if is_end {
                    let _ = finish_http_chunked(socket).await;
                    return;
                }
            }
            let _ = finish_http_chunked(socket).await;
        }
        RPC_WATCH_GROK_BOT_USER_COMPUTER_REQUESTS => {
            let watch_req: WatchGrokBotUserComputerRequestsRequest =
                decode_single_connect_request(&req.body);
            let caps = watch_req
                .hello
                .as_ref()
                .and_then(|h| h.capabilities.as_ref())
                .expect("capabilities in hello");
            assert_eq!(caps.desktop_mcp, Some(true));
            assert_eq!(caps.shell, Some(false));
            assert_eq!(caps.messages_op, Some(false));
            assert_eq!(caps.url_file_transfer, Some(false));
            state.watch_hello_requests.lock().unwrap().push(watch_req);

            let (tx, mut rx) = mpsc::unbounded_channel::<Bytes>();
            *state.computer_tx.lock().unwrap() = Some(tx);

            if write_connect_stream_headers(socket).await.is_err() {
                return;
            }
            let connected = WatchGrokBotUserComputerRequestsEvent {
                event: Some(WatchGrokBotUserComputerEventPayload::Connected(
                    WatchGrokBotUserComputerConnected {
                        pending_request_count: 0,
                    },
                )),
            };
            let first = encode_connect_proto_frame(&connected).expect("encode uc connected");
            if write_http_chunk(socket, &first).await.is_err() {
                return;
            }

            while let Some(frame_bytes) = rx.recv().await {
                if write_http_chunk(socket, &frame_bytes).await.is_err() {
                    return;
                }
            }
            let _ = finish_http_chunked(socket).await;
        }
        RPC_POLL_GROK_BOT_USER_COMPUTER_REQUESTS => {
            let poll_req = PollGrokBotUserComputerRequestsRequest::decode(&req.body)
                .expect("decode PollGrokBotUserComputerRequestsRequest");
            if !poll_req.ack_ids.is_empty() {
                state
                    .polled_ack_batches
                    .lock()
                    .unwrap()
                    .push(poll_req.ack_ids);
            }
            let mut batch = Vec::new();
            {
                let mut q = state.queued_computer_ops.lock().unwrap();
                while let Some(item) = q.pop_front() {
                    batch.push(item);
                }
            }
            let resp = PollGrokBotUserComputerRequestsResponse { requests: batch };
            write_http_response(socket, 200, "OK", "application/proto", &[], &resp.encode()).await;
        }
        RPC_SUBMIT_GROK_BOT_USER_COMPUTER_RESPONSES => {
            let submit_req = SubmitGrokBotUserComputerResponsesRequest::decode(&req.body)
                .expect("decode SubmitGrokBotUserComputerResponsesRequest");
            if submit_req
                .frames
                .iter()
                .any(|frame| frame.request_id == "req-stale")
            {
                state
                    .permanent_submit_rejections
                    .fetch_add(1, Ordering::SeqCst);
                write_http_response(socket, 400, "Bad Request", "application/json", &[],
                    br#"{"code":"invalid_argument","message":"request no longer accepts responses"}"#).await;
                return;
            }
            if submit_req
                .frames
                .iter()
                .any(|f| f.request_id == "req-search-1")
                && state.fail_submit_once.swap(false, Ordering::SeqCst)
            {
                write_http_response(
                    socket,
                    503,
                    "Unavailable",
                    "application/json",
                    &[],
                    br#"{"code":"unavailable","message":"retry response submission"}"#,
                )
                .await;
                return;
            }
            let custom_handler = state.on_submit.lock().unwrap().clone();
            let resp = if let Some(cb) = custom_handler {
                cb(&state, submit_req.clone())
            } else {
                SubmitGrokBotUserComputerResponsesResponse {
                    accepted_count: u32::try_from(submit_req.frames.len()).unwrap_or(0),
                }
            };
            state.submitted_responses.lock().unwrap().push(submit_req);
            state.submit_notify.notify_waiters();
            write_http_response(socket, 200, "OK", "application/proto", &[], &resp.encode()).await;
        }
        RPC_WITHDRAW_GROK_BOT_USER_COMPUTER_PRESENCE => {
            let w_req = WithdrawGrokBotUserComputerPresenceRequest::decode(&req.body)
                .expect("decode WithdrawGrokBotUserComputerPresenceRequest");
            state.withdraw_requests.lock().unwrap().push(w_req);
            state.withdraw_notify.notify_waiters();
            let resp = WithdrawGrokBotUserComputerPresenceResponse { withdrawn: true };
            write_http_response(socket, 200, "OK", "application/proto", &[], &resp.encode()).await;
        }
        RPC_SEND_GROK_BOT_USER_MESSAGE => {
            state
                .sent_timezones
                .lock()
                .unwrap()
                .push(req.headers.get("x-cursor-timezone").cloned());
            let send_req = SendGrokBotUserMessageRequest::decode(&req.body)
                .expect("decode SendGrokBotUserMessageRequest");
            state.sent_messages.lock().unwrap().push(send_req.clone());
            let handler = state.on_send.lock().unwrap().clone();
            let resp = if let Some(cb) = handler {
                cb(&state, send_req)
            } else {
                SendGrokBotUserMessageResponse {
                    dispatched: true,
                    mode: GrokBotTemporalHarnessMode::Live,
                    delivery: GrokBotUserMessageDelivery::AcceptedTemporal,
                    ..SendGrokBotUserMessageResponse::default()
                }
            };
            write_http_response(socket, 200, "OK", "application/proto", &[], &resp.encode()).await;
        }
        RPC_INTERRUPT_GROK_BOT_AGENT_RUN => {
            let int_req = InterruptGrokBotAgentRunRequest::decode(&req.body)
                .expect("decode InterruptGrokBotAgentRunRequest");
            state.interrupt_requests.lock().unwrap().push(int_req);
            state.interrupt_notify.notify_waiters();
            let resp = InterruptGrokBotAgentRunResponse {
                had_active_run: true,
            };
            write_http_response(socket, 200, "OK", "application/proto", &[], &resp.encode()).await;
        }
        RPC_START_FRESH_GROK_BOT_CONVERSATION => {
            let fresh_req = StartFreshGrokBotConversationRequest::decode(&req.body)
                .expect("decode StartFreshGrokBotConversationRequest");
            state.fresh_requests.lock().unwrap().push(fresh_req);
            let resp = StartFreshGrokBotConversationResponse;
            write_http_response(socket, 200, "OK", "application/proto", &[], &resp.encode()).await;
        }
        RPC_LIST_GROK_BOT_TRANSCRIPT_ENTRIES => {
            let list_req = ListGrokBotTranscriptEntriesRequest::decode(&req.body)
                .expect("decode ListGrokBotTranscriptEntriesRequest");
            let held = state.hold_omitted_list.lock().unwrap().take();
            if let Some(held) = held {
                state.omitted_list_started.notify_one();
                tokio::time::timeout(Duration::from_secs(5), held)
                    .await
                    .expect("test releases held recovery")
                    .unwrap();
            }
            let target_seq = list_req.before_seq.unwrap_or(1).saturating_sub(1);
            let entries = state
                .omitted_entries
                .lock()
                .unwrap()
                .get(&target_seq)
                .cloned()
                .into_iter()
                .collect();
            let resp = ListGrokBotTranscriptEntriesResponse {
                entries,
                generation: list_req.generation.unwrap_or(1),
                ..ListGrokBotTranscriptEntriesResponse::default()
            };
            write_http_response(socket, 200, "OK", "application/proto", &[], &resp.encode()).await;
        }
        RPC_PRESIGN_SAND_BOX_STORE_READS => {
            let pre_req = PresignSandBoxStoreReadsRequest::decode(&req.body)
                .expect("decode PresignSandBoxStoreReadsRequest");
            let base = state.base_url.lock().unwrap().clone();
            let instructions = pre_req
                .rel_paths
                .into_iter()
                .map(|rel| {
                    let hash = rel.strip_prefix("blobs/").unwrap_or(&rel).to_owned();
                    SandBoxStoreReadInstruction {
                        rel_path: rel,
                        url: format!("{base}/blob-store/{hash}"),
                        expires_at_ms: 1_900_000_000_000,
                    }
                })
                .collect();
            let resp = PresignSandBoxStoreReadsResponse { instructions };
            write_http_response(socket, 200, "OK", "application/proto", &[], &resp.encode()).await;
        }
        RPC_BEGIN_GROK_BOT_ATTACHMENT_UPLOAD => {
            let begin_req = BeginGrokBotAttachmentUploadRequest::decode(&req.body)
                .expect("decode BeginGrokBotAttachmentUploadRequest");
            let mode = *state.attachment_mode.lock().unwrap();
            let base = state.base_url.lock().unwrap().clone();
            let mut put_headers = BTreeMap::new();
            put_headers.insert("x-amz-meta-test".to_owned(), "1".to_owned());
            let resp = BeginGrokBotAttachmentUploadResponse {
                mode,
                refusal: GrokBotAttachmentUploadRefusal::Unspecified,
                upload_token: format!("up-tok-{}", begin_req.file_name),
                session_expires_at_ms: 1_900_000_000_000,
                put: Some(GrokBotAttachmentUploadRequestTarget {
                    url: format!("{base}/upload-store/{}", begin_req.file_name),
                    headers: put_headers,
                    expires_at_ms: 1_900_000_000_000,
                }),
                ..BeginGrokBotAttachmentUploadResponse::default()
            };
            write_http_response(socket, 200, "OK", "application/proto", &[], &resp.encode()).await;
        }
        RPC_COMPLETE_GROK_BOT_ATTACHMENT_UPLOAD => {
            let comp_req = CompleteGrokBotAttachmentUploadRequest::decode(&req.body)
                .expect("decode CompleteGrokBotAttachmentUploadRequest");
            let resp = CompleteGrokBotAttachmentUploadResponse {
                refusal: GrokBotAttachmentUploadRefusal::Unspecified,
                alias: format!("store://attachments/{}", comp_req.upload_token),
                file_name: "uploaded.png".to_owned(),
                size_bytes: 4,
                content_type: "image/png".to_owned(),
                ..CompleteGrokBotAttachmentUploadResponse::default()
            };
            write_http_response(socket, 200, "OK", "application/proto", &[], &resp.encode()).await;
        }
        RPC_UPLOAD_GROK_BOT_AGENT_ATTACHMENT_CHUNK => {
            let chunk_req = UploadGrokBotAgentAttachmentChunkRequest::decode(&req.body)
                .expect("decode UploadGrokBotAgentAttachmentChunkRequest");
            let resp = UploadGrokBotAgentAttachmentChunkResponse {
                received_bytes: i64::try_from(chunk_req.data.len()).unwrap_or(0),
                path: Some(format!("chunk://attachments/{}", chunk_req.file_name)),
                joins_on_team_machine: false,
            };
            write_http_response(socket, 200, "OK", "application/proto", &[], &resp.encode()).await;
        }
        other => {
            if other == liftgate_grok_bot_proto::messages::RPC_ENSURE_GROK_BOT_DEFAULT_MAIN_AGENT {
                state.default_requests.fetch_add(1, Ordering::SeqCst);
            }
            let body = json!({
                "code": "unimplemented",
                "message": format!("unimplemented RPC {other}"),
            })
            .to_string();
            write_http_response(
                socket,
                404,
                "Not Found",
                "application/json",
                &[],
                body.as_bytes(),
            )
            .await;
        }
    }
}

fn build_vault_config(base_url: &str, access_token: &str) -> GrokBotInstanceConfig {
    let creds = StoredGrokBotCredentials {
        v: 1,
        access_token: access_token.to_owned(),
        refresh_token: Some("rt_initial_1".to_owned()),
        team_id: Some(77),
        machine_id: "11111111-2222-4333-8444-555555555555".to_owned(),
        email: Some("dev@liftgate.test".to_owned()),
    };
    let raw_json = serde_json::to_string(&creds).expect("serialize StoredGrokBotCredentials");
    GrokBotInstanceConfig::vault(ProviderId::grok_bot(), base_url, raw_json)
}

async fn collect_turn_events(
    stream: &mut liftgate_provider_grok_bot::GrokBotTurnStream,
) -> Result<Vec<GrokBotStreamEvent>, GrokBotRuntimeError> {
    let mut out = Vec::new();
    while let Some(item) = stream.events_rx.recv().await {
        let ev = item?;
        let is_completed = matches!(ev, GrokBotStreamEvent::Completed { .. });
        out.push(ev);
        if is_completed {
            break;
        }
    }
    Ok(out)
}

#[tokio::test]
async fn timezone_only_edit_replaces_worker_and_updates_the_next_send_header() {
    let state = MockServerState::new("test-tz", "unused-refresh");
    let base_url = spawn_mock_grok_bot_server(Arc::clone(&state)).await;
    let pool = GrokBotInstancePool::new();
    let mut cfg = build_vault_config(&base_url, "test-tz");
    cfg.timezone = Some("America/Los_Angeles".to_owned());
    let original = pool.resolve_worker(&cfg);
    let turn = || GrokBotTurnRequest {
        explicit_prompt_text: Some("timezone header test".to_owned()),
        ..GrokBotTurnRequest::default()
    };
    let _first = pool.execute_turn(&cfg, turn()).await.unwrap();
    cfg.timezone = Some("Asia/Shanghai".to_owned());
    let updated = pool.resolve_worker(&cfg);
    assert!(!Arc::ptr_eq(&original, &updated));
    let _second = pool.execute_turn(&cfg, turn()).await.unwrap();
    cfg.timezone = Some(" Asia/Shanghai ".to_owned());
    assert!(Arc::ptr_eq(&updated, &pool.resolve_worker(&cfg)));
    assert_eq!(
        *state.sent_timezones.lock().unwrap(),
        [
            Some("America/Los_Angeles".to_owned()),
            Some("Asia/Shanghai".to_owned())
        ]
    );
    pool.shutdown_all().await;
}

#[tokio::test]
async fn add_on_quota_does_not_inherit_the_weekly_plan_timing() {
    use liftgate_grok_bot_proto::messages::{
        ProtoTimestamp, SandAdditionalUsageLimit, SandAdditionalUsageLimitState,
    };

    let state = MockServerState::new("test-quota", "unused-refresh");
    let base_url = spawn_mock_grok_bot_server(Arc::clone(&state)).await;
    let pool = GrokBotInstancePool::new();
    let cfg = build_vault_config(&base_url, "test-quota");
    let start = 1_760_000_000_000;
    let end = start + 7 * 24 * 60 * 60 * 1_000;
    let add_on_reset = 1_762_592_000_i64;
    {
        let mut period = state.period_response.lock().unwrap();
        period.billing_cycle_start = start;
        period.billing_cycle_end = end;
    }
    {
        let mut usage = state.usage_response.lock().unwrap();
        usage.current_period_start = Some(ProtoTimestamp::from_unix_ms(start));
        usage.next_reset_timestamp_utc = Some(ProtoTimestamp::from_unix_ms(end));
    }
    for reset in [Some(add_on_reset), None] {
        state.usage_response.lock().unwrap().additional_usage_limit =
            Some(SandAdditionalUsageLimit {
                state: SandAdditionalUsageLimitState::Limited,
                limit_cents: Some(2000),
                spent_cents: Some(1200),
                resets_at: reset.map(|seconds| ProtoTimestamp { seconds, nanos: 0 }),
            });
        let quota = pool.read_plan_quota(&cfg).await.unwrap();
        let meters = &quota.groups[0].meters;
        let plan = meters.iter().find(|m| m.id == "period").unwrap();
        assert_eq!(plan.window_mins, Some(10_080));
        assert_eq!(plan.resets_at_unix_ms, Some(u64::try_from(end).unwrap()));
        let add_on = meters.iter().find(|m| m.id == "on_demand").unwrap();
        assert_eq!(add_on.window_mins, None);
        assert_eq!(
            add_on.resets_at_unix_ms,
            reset.map(|seconds| u64::try_from(seconds * 1000).unwrap())
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_discover_models_plan_quota_and_401_oauth_refresh_retry() {
    let state = MockServerState::new("fresh_valid_tok", "refreshed_tok_after_401");
    let base_url = spawn_mock_grok_bot_server(Arc::clone(&state)).await;

    // Start with a stale token (`stale_tok_0`) so the first unary RPC gets HTTP 401 `unauthenticated`,
    // triggers `note_unauthenticated` -> `POST /oauth/token`, and succeeds on the single retry!
    let cfg = build_vault_config(&base_url, "stale_tok_0");
    let pool = GrokBotInstancePool::new();

    let probe = pool.probe_instance(&cfg).await.expect("probe_instance");
    assert_eq!(state.oauth_refresh_count.load(Ordering::SeqCst), 1);
    assert_eq!(probe.instance_id, "grok-bot");
    assert_eq!(probe.team_id, Some(77));
    assert_eq!(probe.models.len(), 4);
    assert_eq!(probe.models[0].id, "grok-bot-auto");
    assert_eq!(probe.models[0].display_name, "Grok Bot Auto");
    assert_eq!(probe.models[0].context_window_tokens, 256_000);
    assert_eq!(probe.models[1].id, "grok-bot-chat");
    assert_eq!(probe.models[1].display_name, "Grok Bot Chat");
    assert_eq!(probe.models[1].context_window_tokens, 256_000);
    assert_eq!(probe.models[2].id, "grok-4.5");
    assert_eq!(probe.models[3].id, "grok-4.6");

    // Verify `read_plan_quota` maps `GetSandUsageStatus` + `GetCurrentPeriodUsage`.
    let quota = pool.read_plan_quota(&cfg).await.expect("read_plan_quota");
    assert_eq!(quota.plan.as_deref(), Some("SuperGrok"));
    assert!(!quota.blocked);
    let credits = quota.credits.as_ref().expect("prepaid credits");
    assert_eq!(credits.balance.as_deref(), Some("$25.00"));
    assert_eq!(credits.reset_credits, Some(2));
    assert_eq!(quota.groups.len(), 1);
    assert_eq!(quota.groups[0].id, "grok-bot");
    let meter = &quota.groups[0].meters[0];
    assert_eq!(meter.id, "period");
    assert_eq!(meter.window_mins, Some(43_200)); // 30 days in minutes
    assert_eq!(meter.resets_at_unix_ms, Some(1_762_592_000_000));
    assert_eq!(meter.remaining, RemainingFraction::from_used_percent(37.5));
    assert_eq!(meter.status, MeterStatus::Active);

    // Verify `would_refuse_send: Some(true)` sets `quota.blocked = true`.
    state.usage_response.lock().unwrap().would_refuse_send = Some(true);
    let blocked_quota = pool.read_plan_quota(&cfg).await.expect("blocked quota");
    assert!(blocked_quota.blocked);

    // Verify `GetSandAccessStatus` rejects `PaymentRequired` and `Unavailable`.
    *state.access_response.lock().unwrap() = GetSandAccessStatusResponse {
        state: SandAccessState::PaymentRequired,
        block_reason: SandAccessBlockReason::PaywallIndividual,
        ..GetSandAccessStatusResponse::default()
    };
    let paywall_err = pool
        .probe_instance(&cfg)
        .await
        .expect_err("PaymentRequired must fail probe");
    assert_eq!(paywall_err.error_class(), ErrorClass::QuotaExhausted);

    *state.access_response.lock().unwrap() = GetSandAccessStatusResponse {
        state: SandAccessState::Unavailable,
        block_reason: SandAccessBlockReason::TeamPrivacyMode,
        ..GetSandAccessStatusResponse::default()
    };
    let policy_err = pool
        .probe_instance(&cfg)
        .await
        .expect_err("Unavailable TeamPrivacyMode must fail probe");
    assert_eq!(policy_err.error_class(), ErrorClass::AuthFailed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cold_and_warm_streaming_with_reply_preview_diffing_blobs_omitted_rows_and_attachments() {
    let state = MockServerState::new("tok_stream", "tok_stream_2");
    let base_url = spawn_mock_grok_bot_server(Arc::clone(&state)).await;

    // Seed blob store and omitted row store for Turn 2.
    state.blobs.lock().unwrap().insert(
        "sha256_turn2_blob".to_owned(),
        Bytes::from_static(
            br#"{"id":"e-turn2-a","kind":"send-message","streaming":false,"message":{"type":"text","content":"Warm reply part 1. "}}"#,
        ),
    );
    state.omitted_entries.lock().unwrap().insert(
        21,
        GrokBotTranscriptEntry {
            seq: 21,
            updated_seq: 21,
            entry_kind: "send-message".to_owned(),
            entry_id: Some("e-turn2-b".to_owned()),
            body: Some(Bytes::from_static(
                br#"{"id":"e-turn2-b","kind":"send-message","streaming":false,"message":{"type":"text","content":"Omitted part 2!"}}"#,
            )),
            ..GrokBotTranscriptEntry::default()
        },
    );

    let turn_counter = Arc::new(AtomicUsize::new(0));
    let tc_cb = Arc::clone(&turn_counter);
    *state.on_send.lock().unwrap() = Some(Arc::new(move |st, send_req| {
        let turn_no = tc_cb.fetch_add(1, Ordering::SeqCst) + 1;
        let agent_id = send_req.agent_id.clone();
        let session_id = send_req.session_id.clone();
        let st_bg = st.transcript_tx.lock().unwrap().clone();

        if turn_no == 1 {
            st.push_transcript_frame(GrokBotTranscriptWatchPayload::AgentState(
                GrokBotTranscriptWatchAgentState {
                    live: vec![GrokBotAgentLiveState {
                        agent_id: agent_id.clone(),
                        session_id: session_id.clone(),
                        is_running: true,
                        activity: Some(GrokBotAgentLiveActivity {
                            kind: "search".to_owned(),
                            tool: "web_search".to_owned(),
                            target: "rust edition 2024".to_owned(),
                            call_id: "ws-1".to_owned(),
                            ..GrokBotAgentLiveActivity::default()
                        }),
                        ..GrokBotAgentLiveState::default()
                    }],
                    snapshot: false,
                    client: Vec::new(),
                },
            ));
            // Cumulative prefix 1
            st.push_transcript_frame(GrokBotTranscriptWatchPayload::ReplyPreview(
                GrokBotTranscriptWatchReplyPreview {
                    agent_id: agent_id.clone(),
                    session_id: session_id.clone(),
                    entry_id: "e-1".to_owned(),
                    seq: 1,
                    text: "Hello".to_owned(),
                    withdrawn: false,
                    ..GrokBotTranscriptWatchReplyPreview::default()
                },
            ));
            // Duplicate / stale seq 1 -> must be ignored!
            st.push_transcript_frame(GrokBotTranscriptWatchPayload::ReplyPreview(
                GrokBotTranscriptWatchReplyPreview {
                    agent_id: agent_id.clone(),
                    session_id: session_id.clone(),
                    entry_id: "e-1".to_owned(),
                    seq: 1,
                    text: "Hel".to_owned(),
                    withdrawn: false,
                    ..GrokBotTranscriptWatchReplyPreview::default()
                },
            ));
            // Cumulative prefix 2
            st.push_transcript_frame(GrokBotTranscriptWatchPayload::ReplyPreview(
                GrokBotTranscriptWatchReplyPreview {
                    agent_id: agent_id.clone(),
                    session_id: session_id.clone(),
                    entry_id: "e-1".to_owned(),
                    seq: 2,
                    text: "Hello, Grok".to_owned(),
                    withdrawn: false,
                    ..GrokBotTranscriptWatchReplyPreview::default()
                },
            ));
            // Final row flushing tail `" Bot!"`
            st.push_transcript_frame(GrokBotTranscriptWatchPayload::Rows(
                GrokBotTranscriptWatchRows {
                    agent_id: agent_id.clone(),
                    session_id: session_id.clone(),
                    generation: 1,
                    entries: vec![GrokBotTranscriptEntry {
                        seq: 10,
                        updated_seq: 10,
                        entry_kind: "send-message".to_owned(),
                        entry_id: Some("e-1".to_owned()),
                        body: Some(Bytes::from_static(
                            br#"{"id":"e-1","kind":"send-message","streaming":false,"message":{"type":"text","content":"Hello, Grok Bot!"}}"#,
                        )),
                        ..GrokBotTranscriptEntry::default()
                    }],
                    deletes: Vec::new(),
                    replay: false,
                },
            ));
            st.push_transcript_frame(GrokBotTranscriptWatchPayload::AgentState(
                GrokBotTranscriptWatchAgentState {
                    live: vec![GrokBotAgentLiveState {
                        agent_id,
                        session_id,
                        is_running: false,
                        ..GrokBotAgentLiveState::default()
                    }],
                    snapshot: false,
                    client: Vec::new(),
                },
            ));
        } else {
            let _ = st_bg;
            // Turn 2: exercises both `blob_hash` (`PresignSandBoxStoreReads`) and `body_omitted` (`ListGrokBotTranscriptEntries`),
            // plus ensures old seq 10 is skipped by `baseline_seq`!
            st.push_transcript_frame(GrokBotTranscriptWatchPayload::Rows(
                GrokBotTranscriptWatchRows {
                    agent_id: agent_id.clone(),
                    session_id: session_id.clone(),
                    generation: 1,
                    entries: vec![
                        GrokBotTranscriptEntry {
                            seq: 10,
                            updated_seq: 10,
                            entry_kind: "send-message".to_owned(),
                            entry_id: Some("e-1".to_owned()),
                            body: Some(Bytes::from_static(
                                br#"{"id":"e-1","kind":"send-message","streaming":false,"message":{"type":"text","content":"STALE TURN 1"}}"#,
                            )),
                            ..GrokBotTranscriptEntry::default()
                        },
                        GrokBotTranscriptEntry {
                            seq: 20,
                            updated_seq: 20,
                            entry_kind: "send-message".to_owned(),
                            entry_id: Some("e-turn2-a".to_owned()),
                            blob_hash: Some("sha256_turn2_blob".to_owned()),
                            ..GrokBotTranscriptEntry::default()
                        },
                        GrokBotTranscriptEntry {
                            seq: 21,
                            updated_seq: 21,
                            entry_kind: "send-message".to_owned(),
                            entry_id: Some("e-turn2-b".to_owned()),
                            body_omitted: true,
                            ..GrokBotTranscriptEntry::default()
                        },
                    ],
                    deletes: Vec::new(),
                    replay: false,
                },
            ));
            st.push_transcript_frame(GrokBotTranscriptWatchPayload::AgentState(
                GrokBotTranscriptWatchAgentState {
                    live: vec![GrokBotAgentLiveState {
                        agent_id,
                        session_id,
                        is_running: false,
                        ..GrokBotAgentLiveState::default()
                    }],
                    snapshot: false,
                    client: Vec::new(),
                },
            ));
        }

        SendGrokBotUserMessageResponse {
            dispatched: true,
            mode: GrokBotTemporalHarnessMode::Live,
            delivery: GrokBotUserMessageDelivery::AcceptedTemporal,
            ..SendGrokBotUserMessageResponse::default()
        }
    }));

    let cfg = build_vault_config(&base_url, "tok_stream");
    let pool = GrokBotInstancePool::new();

    // Turn 1: Cold start with an inline base64 PNG image attachment.
    let turn1_msgs = vec![CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![
            CanonicalPart::Text("Inspect this diagram".to_owned()),
            CanonicalPart::ImageBase64 {
                media_type: "image/png".to_owned(),
                data: "iVBORw==".to_owned(), // 4 bytes `[0x89, 0x50, 0x4e, 0x47]`
            },
        ],
    }];
    let mut stream1 = pool
        .execute_turn(
            &cfg,
            GrokBotTurnRequest {
                model: "grok-bot-auto".to_owned(),
                response_id: Some("resp_1".to_owned()),
                system_instructions: Some("Use workspace tools only.".to_owned()),
                messages: turn1_msgs.clone(),
                ..GrokBotTurnRequest::default()
            },
        )
        .await
        .expect("execute_turn 1");

    assert!(!stream1.reused_warm_session);
    assert_eq!(stream1.turn_index, 1);
    let sess_id_1 = stream1.session_id.clone();

    let events1 = collect_turn_events(&mut stream1).await.expect("events1");
    let text1: String = events1
        .iter()
        .filter_map(|e| match e {
            GrokBotStreamEvent::TextDelta(d) => Some(d.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text1, "Hello, Grok Bot!");
    assert!(
        events1.contains(&GrokBotStreamEvent::HostedWeb(HostedWebActivity::Search {
            id: "ws-1".to_owned(),
            query: Some("rust edition 2024".to_owned()),
        }))
    );
    assert!(events1.contains(&GrokBotStreamEvent::Completed {
        stop_reason: "end_turn".to_owned(),
    }));

    // Verify hidden Bridge Agent state, skipped SetGrokBotAgentPreference for `grok-bot-auto`,
    // and attachment upload security invariant.
    assert_eq!(state.create_temporal_count.load(Ordering::SeqCst), 1);
    assert!(
        state.preference_requests.lock().unwrap().is_empty(),
        "grok-bot-auto must skip SetGrokBotAgentPreference RPC"
    );
    {
        let hides = state.hide_state_requests.lock().unwrap();
        assert_eq!(hides.len(), 1);
        assert_eq!(hides[0].hidden_from_sidebar, Some(true));
        assert_eq!(hides[0].notifications_enabled, Some(false));
    }
    assert!(
        !state.uploaded_put_had_auth_header.load(Ordering::SeqCst),
        "presigned PUT must never leak Cursor Authorization header"
    );

    // Turn 2: Warm continuation with prefix history + ServerWrite chunk upload attachment!
    *state.attachment_mode.lock().unwrap() = GrokBotAttachmentUploadMode::ServerWrite;
    let mut turn2_msgs = turn1_msgs;
    turn2_msgs.push(CanonicalMessage {
        role: CanonicalRole::Assistant,
        parts: vec![CanonicalPart::Text("Hello, Grok Bot!".to_owned())],
    });
    turn2_msgs.push(CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::Text("Now run step 2".to_owned())],
    });

    let mut stream2 = pool
        .execute_turn(
            &cfg,
            GrokBotTurnRequest {
                model: "grok-bot".to_owned(),
                previous_response_id: Some("resp_1".to_owned()),
                response_id: Some("resp_2".to_owned()),
                system_instructions: Some("Use workspace tools only.".to_owned()),
                messages: turn2_msgs,
                explicit_images: vec![GrokBotImageAttachment {
                    file_name: Some("step2.png".to_owned()),
                    media_type: "image/png".to_owned(),
                    data_base64: "iVBORw==".to_owned(),
                }],
                ..GrokBotTurnRequest::default()
            },
        )
        .await
        .expect("execute_turn 2");

    assert!(stream2.reused_warm_session);
    assert_eq!(stream2.turn_index, 2);
    assert_eq!(stream2.session_id, sess_id_1);

    let events2 = collect_turn_events(&mut stream2).await.expect("events2");
    let text2: String = events2
        .iter()
        .filter_map(|e| match e {
            GrokBotStreamEvent::TextDelta(d) => Some(d.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text2, "Warm reply part 1. Omitted part 2!");
    assert!(
        state.preference_requests.lock().unwrap().is_empty(),
        "grok-bot alias must also skip SetGrokBotAgentPreference RPC"
    );
    assert!(
        !state.blob_get_had_auth_header.load(Ordering::SeqCst),
        "presigned blob GET must never leak Cursor Authorization header"
    );

    // Verify Turn 1 sent `<developer_instructions>` while Turn 2 sent ONLY the warm delta!
    {
        let sent = state.sent_messages.lock().unwrap();
        assert_eq!(sent.len(), 2);
        assert!(sent[0].text.contains("<developer_instructions>"));
        assert_eq!(
            sent[0].attachment_paths,
            vec!["store://attachments/up-tok-attachment-1.png".to_owned()]
        );
        assert!(!sent[1].text.contains("<developer_instructions>"));
        assert_eq!(sent[1].text, "Now run step 2");
        assert_eq!(
            sent[1].attachment_paths,
            vec!["chunk://attachments/step2.png".to_owned()]
        );
    }

    // Verify `StartFreshGrokBotConversation` evicts the warm session and calls the reset RPC.
    pool.start_fresh_conversation(&cfg, Some("resp_2"))
        .await
        .expect("start_fresh_conversation");
    {
        let fresh = state.fresh_requests.lock().unwrap();
        assert_eq!(fresh.len(), 1);
        assert_eq!(fresh[0].session_id.as_deref(), Some(sess_id_1.as_str()));
    }

    // Clean shutdown sends `WithdrawGrokBotUserComputerPresence`.
    pool.shutdown_all().await;
    assert_eq!(state.withdraw_requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn desktop_mcp_load_and_list_zero_rtt_search_parallel_suspend_and_turn2_continuation() {
    assert_mcp_parallel_roundtrip(false).await;
}

#[tokio::test]
async fn anthropic_grok_bot_colliding_native_ids_resume_exactly_in_full_history() {
    assert_mcp_parallel_roundtrip(true).await;
}

async fn assert_mcp_parallel_roundtrip(anthropic: bool) {
    let state = MockServerState::new("tok_mcp", "tok_mcp_2");
    state.fail_submit_once.store(true, Ordering::SeqCst);
    let base_url = spawn_mock_grok_bot_server(Arc::clone(&state)).await;

    // Build a virtualized catalog with > 40 tools so `search_client_tools` is mounted on `lg`
    // for real 0-RTT local search testing alongside direct client tools (`bash`, `read_file`)!
    let mut client_tools = vec![
        CanonicalToolSpec {
            name: "bash".to_owned(),
            description: Some("Execute shell command".to_owned()),
            kind: CanonicalToolKind::Function {
                parameters_json: r#"{"type":"object","properties":{"command":{"type":"string"}},"required":["command"]}"#.to_owned(),
            },
        },
        CanonicalToolSpec {
            name: "read_file".to_owned(),
            description: Some("Read file contents".to_owned()),
            kind: CanonicalToolKind::Function {
                parameters_json: r#"{"type":"object","properties":{"path":{"type":"string"}},"required":["path"]}"#.to_owned(),
            },
        },
    ];
    for idx in 0..75 {
        client_tools.push(CanonicalToolSpec {
            name: format!("mcp__github__action_{idx}"),
            description: Some(format!("GitHub automation tool #{idx}")),
            kind: CanonicalToolKind::Function {
                parameters_json: r#"{"type":"object","properties":{"repo":{"type":"string"}}}"#
                    .to_owned(),
            },
        });
    }

    let mut noop_spill = NoopSpillSink;
    let catalog = partition_tools_with_config(
        ProtocolHint::OpenAiResponses,
        &client_tools,
        VirtualizerPlanConfig {
            session: McpSessionOptions {
                enable_context_spill_reader: false,
            },
            target_mode: VirtualizationTargetMode::NativeApiTools,
            budget_override: Some(VirtualizerBudget::NATIVE_PLATFORM_API),
            disable_virtualization: false,
            disable_code_mode_enhancements: false,
        },
        &mut noop_spill,
    );

    let state_for_send = Arc::clone(&state);
    *state.on_send.lock().unwrap() = Some(Arc::new(move |st, send_req| {
        let mcp_cfg: Value = serde_json::from_str(
            send_req
                .mcp_config_json
                .as_deref()
                .expect("mcp_config_json present"),
        )
        .expect("parse mcp_config_json");
        let lg_cfg: DesktopMcpServerConfig =
            serde_json::from_value(mcp_cfg["mcpServers"]["lg"].clone())
                .expect("parse lg server config");

        let mut servers_map = BTreeMap::new();
        servers_map.insert("lg".to_owned(), lg_cfg);

        st.enqueue_desktop_mcp_op(
            "q-stale",
            "req-stale",
            &DesktopMcpOp::Unknown {
                kind: "synthetic".into(),
                extra: Default::default(),
            },
        );
        // 1. Enqueue `load_and_list`
        st.enqueue_desktop_mcp_op(
            "q-list-1",
            "req-list-1",
            &DesktopMcpOp::LoadAndList {
                servers: servers_map,
                server_identifiers: vec!["lg".to_owned()],
                reconcile: Some(true),
            },
        );

        SendGrokBotUserMessageResponse {
            dispatched: true,
            mode: GrokBotTemporalHarnessMode::Live,
            delivery: GrokBotUserMessageDelivery::AcceptedTemporal,
            ..SendGrokBotUserMessageResponse::default()
        }
    }));

    // Drive cloud state transitions as `SubmitGrokBotUserComputerResponses` arrives:
    // - After `listed` (`req-list-1`) -> enqueue 0-RTT `search_client_tools` (`req-search-1`)
    // - After 0-RTT `tool_success` (`req-search-1`) -> enqueue TWO parallel client tool calls (`req-call-1`, `req-call-2`)
    // - After Turn-2 resumed `tool_success` (`req-call-1`, `req-call-2`) -> emit final `reply_preview` + `rows` + `agent_state(false)`!
    *state.on_submit.lock().unwrap() = Some(Arc::new(move |st, submit_req| {
        let server_stub = DesktopMcpServerConfig::Stdio(DesktopMcpStdioServerConfig {
            command: "liftgate".to_owned(),
            ..DesktopMcpStdioServerConfig::default()
        });

        for frame in &submit_req.frames {
            if frame.request_id == "req-list-1" {
                let mut search_args = serde_json::Map::new();
                search_args.insert("query".to_owned(), Value::String("github".to_owned()));
                st.enqueue_desktop_mcp_op(
                    "q-search-1",
                    "req-search-1",
                    &DesktopMcpOp::CallTool {
                        server_identifier: "lg".to_owned(),
                        server: server_stub.clone(),
                        tool_name: "search_client_tools".to_owned(),
                        args: search_args,
                        tool_call_id: Some("call_zero_rtt_1".to_owned()),
                    },
                );
            } else if frame.request_id == "req-search-1" {
                let mut read_args = serde_json::Map::new();
                read_args.insert("path".to_owned(), Value::String("Cargo.toml".to_owned()));
                st.enqueue_desktop_mcp_op(
                    "q-call-1",
                    "req-call-1",
                    &DesktopMcpOp::CallTool {
                        server_identifier: "lg".to_owned(),
                        server: server_stub.clone(),
                        tool_name: "read_file".to_owned(),
                        args: read_args,
                        tool_call_id: Some("X".to_owned()),
                    },
                );

                let mut bash_args = serde_json::Map::new();
                bash_args.insert("command".to_owned(), Value::String("cargo test".to_owned()));
                st.enqueue_desktop_mcp_op(
                    "q-call-2",
                    "req-call-2",
                    &DesktopMcpOp::CallTool {
                        server_identifier: "lg".to_owned(),
                        server: server_stub.clone(),
                        tool_name: "bash".to_owned(),
                        args: bash_args.clone(),
                        tool_call_id: Some("call_X".to_owned()),
                    },
                );
                st.enqueue_desktop_mcp_op(
                    "q-call-3",
                    "req-call-3",
                    &DesktopMcpOp::CallTool {
                        server_identifier: "lg".to_owned(),
                        server: server_stub.clone(),
                        tool_name: "bash".to_owned(),
                        args: bash_args,
                        tool_call_id: Some("toolu_X".to_owned()),
                    },
                );
            }
        }

        if submit_req
            .frames
            .iter()
            .any(|f| f.request_id == "req-call-1")
        {
            let sent = st.sent_messages.lock().unwrap();
            let last_sent = sent.last().expect("Turn 1 SendGrokBotUserMessage");
            let agent_id = last_sent.agent_id.clone();
            let session_id = last_sent.session_id.clone();
            drop(sent);

            st.push_transcript_frame(GrokBotTranscriptWatchPayload::ReplyPreview(
                GrokBotTranscriptWatchReplyPreview {
                    agent_id: agent_id.clone(),
                    session_id: session_id.clone(),
                    entry_id: "e-final".to_owned(),
                    seq: 1,
                    text: "All tests pass!".to_owned(),
                    withdrawn: false,
                    ..GrokBotTranscriptWatchReplyPreview::default()
                },
            ));
            st.push_transcript_frame(GrokBotTranscriptWatchPayload::Rows(
                GrokBotTranscriptWatchRows {
                    agent_id: agent_id.clone(),
                    session_id: session_id.clone(),
                    generation: 1,
                    entries: vec![GrokBotTranscriptEntry {
                        seq: 30,
                        updated_seq: 30,
                        entry_kind: "send-message".to_owned(),
                        entry_id: Some("e-final".to_owned()),
                        body: Some(Bytes::from_static(
                            br#"{"id":"e-final","kind":"send-message","streaming":false,"message":{"type":"text","content":"All tests pass!"}}"#,
                        )),
                        ..GrokBotTranscriptEntry::default()
                    }],
                    deletes: Vec::new(),
                    replay: false,
                },
            ));
            st.push_transcript_frame(GrokBotTranscriptWatchPayload::AgentState(
                GrokBotTranscriptWatchAgentState {
                    live: vec![GrokBotAgentLiveState {
                        agent_id,
                        session_id,
                        is_running: false,
                        ..GrokBotAgentLiveState::default()
                    }],
                    snapshot: false,
                    client: Vec::new(),
                },
            ));
        }

        SubmitGrokBotUserComputerResponsesResponse {
            accepted_count: u32::try_from(submit_req.frames.len()).unwrap_or(0),
        }
    }));

    let cfg = build_vault_config(&base_url, "tok_mcp");
    let pool = GrokBotInstancePool::new();

    // Turn 1: sends prompt -> `load_and_list` -> 0-RTT `search_client_tools` -> parallel `read_file` & `bash` -> `tool_use`
    let turn1_msgs = vec![CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::Text(
            "Check Cargo.toml and run tests".to_owned(),
        )],
    }];
    let mut stream1 = pool
        .execute_turn(
            &cfg,
            GrokBotTurnRequest {
                model: "grok-bot-auto".to_owned(),
                conversation_key: Some("conv-mcp-1".to_owned()),
                response_id: Some("resp_mcp_1".to_owned()),
                messages: turn1_msgs.clone(),
                anthropic_tool_ids: anthropic,
                client_tools: client_tools.clone(),
                virtualized_catalog: Some(catalog.clone()),
                ..GrokBotTurnRequest::default()
            },
        )
        .await
        .expect("Turn 1 execute_turn");

    let events1 = collect_turn_events(&mut stream1)
        .await
        .expect("Turn 1 events");
    assert!(events1.contains(&GrokBotStreamEvent::ZeroRttLocalTool {
        kind: LocalReplyKind::Search,
    }));

    assert_eq!(
        state.permanent_submit_rejections.load(Ordering::SeqCst),
        2,
        "the batch and the stale request alone should be rejected; later replies must get through"
    );
    assert!(!state.fail_submit_once.load(Ordering::SeqCst));
    assert_eq!(
        events1
            .iter()
            .filter(|e| matches!(
                e,
                GrokBotStreamEvent::ZeroRttLocalTool {
                    kind: LocalReplyKind::Search
                }
            ))
            .count(),
        1
    );
    let tool_calls: Vec<(&str, &str)> = events1
        .iter()
        .filter_map(|e| match e {
            GrokBotStreamEvent::ToolCall { id, name, .. } => Some((id.as_str(), name.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(
        tool_calls,
        vec![("X", "read_file"), ("call_X", "bash"), ("toolu_X", "bash")]
    );
    assert_eq!(
        events1.last(),
        Some(&GrokBotStreamEvent::Completed {
            stop_reason: "tool_use".to_owned()
        })
    );

    // Verify `load_and_list` listed `<= 256` tools and 0-RTT search returned matching schemas.
    {
        let submitted = state_for_send.submitted_responses.lock().unwrap();
        assert_eq!(submitted.len(), 2);
        let listed_json = match submitted[0].frames[0].frame.as_ref().unwrap() {
            liftgate_grok_bot_proto::messages::GrokBotUserComputerResponsePayload::DesktopMcpResult(r) => &r.result_json,
            other => panic!("expected DesktopMcpResult, got {other:?}"),
        };
        let listed_res: DesktopMcpResult =
            serde_json::from_str(listed_json).expect("decode listed result");
        match listed_res {
            DesktopMcpResult::Listed { servers } => {
                assert_eq!(servers.len(), 1);
                assert_eq!(servers[0].server_identifier, "lg");
                assert!(!servers[0].tools.is_empty());
                assert!(servers[0].tools.len() <= 256);
            }
            other => panic!("expected Listed, got {other:?}"),
        }
    }

    let wire = |raw: &str| {
        if anthropic {
            liftgate_provider_grok_bot::anthropic_grok_bot_tool_id(raw)
        } else {
            raw.to_owned()
        }
    };
    {
        let result = pool
            .execute_turn(
                &cfg,
                GrokBotTurnRequest {
                    anthropic_tool_ids: anthropic,
                    conversation_key: Some("conv-mcp-1".into()),
                    previous_response_id: Some("resp_mcp_1".into()),
                    explicit_tool_results: vec![GrokBotToolResult {
                        call_id: if anthropic { "toolu_X" } else { " X " }.into(),
                        output: "ambiguous output".into(),
                        is_error: false,
                        images: Vec::new(),
                    }],
                    ..Default::default()
                },
            )
            .await;
        assert!(matches!(
            result,
            Err(GrokBotRuntimeError::UnresolvedSuspendedToolResults)
        ));
        assert_eq!(
            state.sent_messages.lock().unwrap().len(),
            1,
            "no cold replay"
        );
        assert_eq!(
            state.submitted_responses.lock().unwrap().len(),
            2,
            "no native submit"
        );
        assert_eq!(
            pool.resolve_worker(&cfg).warm_session_count(),
            1,
            "original lease stays available"
        );
    }
    let mut history = turn1_msgs;
    history.push(CanonicalMessage {
        role: CanonicalRole::Assistant,
        parts: events1
            .iter()
            .filter_map(|event| match event {
                GrokBotStreamEvent::ToolCall {
                    id,
                    name,
                    arguments_json,
                    is_custom,
                    ..
                } => Some(CanonicalPart::ToolCall {
                    call_id: wire(id),
                    name: name.clone(),
                    arguments: arguments_json.clone(),
                    is_custom: *is_custom,
                }),
                _ => None,
            })
            .collect(),
    });
    history.push(CanonicalMessage {
        role: CanonicalRole::User,
        parts: ["toolu_X", "call_X", "X"]
            .into_iter()
            .map(|id| CanonicalPart::ToolResult {
                call_id: wire(id),
                output: format!("canonical-{id}"),
                is_error: false,
            })
            .collect(),
    });
    if anthropic {
        let mut ambiguous_history = history.clone();
        ambiguous_history.last_mut().unwrap().parts = vec![CanonicalPart::ToolResult {
            call_id: "toolu_X".into(),
            output: "ambiguous result without transport metadata".into(),
            is_error: false,
        }];
        let result = pool
            .execute_turn(
                &cfg,
                GrokBotTurnRequest {
                    anthropic_tool_ids: true,
                    messages: ambiguous_history,
                    ..Default::default()
                },
            )
            .await;
        assert!(matches!(
            result,
            Err(GrokBotRuntimeError::UnresolvedSuspendedToolResults)
        ));
        assert_eq!(
            state.sent_messages.lock().unwrap().len(),
            1,
            "unchanged prefix is enough to block cold replay"
        );
        assert_eq!(
            state.submitted_responses.lock().unwrap().len(),
            2,
            "ambiguous result cannot reach native calls"
        );
    }
    // Turn 2: supply resumed tool outputs (including an image block!) and verify continuation
    // wakes via `SubmitGrokBotUserComputerResponses` WITHOUT a second `SendGrokBotUserMessage`!
    let mut stream2 = pool
        .execute_turn(
            &cfg,
            GrokBotTurnRequest {
                model: "grok-bot-auto".to_owned(),
                conversation_key: Some("conv-mcp-1".to_owned()),
                previous_response_id: Some("resp_mcp_1".to_owned()),
                response_id: Some("resp_mcp_2".to_owned()),
                anthropic_tool_ids: anthropic,
                messages: history,
                explicit_tool_results: vec![
                    GrokBotToolResult {
                        call_id: wire("toolu_X"),
                        output: "third distinct".into(),
                        is_error: false,
                        images: Vec::new(),
                    },
                    GrokBotToolResult {
                        call_id: wire("call_X"),
                        output: "test result: ok".into(),
                        is_error: false,
                        images: vec![GrokBotImageAttachment {
                            file_name: None,
                            media_type: "image/png".into(),
                            data_base64: "AAECAw==".into(),
                        }],
                    },
                    GrokBotToolResult {
                        call_id: wire("X"),
                        output: "first distinct".into(),
                        is_error: false,
                        images: Vec::new(),
                    },
                ],
                client_tools: client_tools.clone(),
                virtualized_catalog: Some(catalog),
                ..GrokBotTurnRequest::default()
            },
        )
        .await
        .expect("Turn 2 execute_turn");

    assert!(stream2.reused_warm_session);
    assert_eq!(stream2.session_id, stream1.session_id);

    let events2 = collect_turn_events(&mut stream2)
        .await
        .expect("Turn 2 events");
    let text2: String = events2
        .iter()
        .filter_map(|e| match e {
            GrokBotStreamEvent::TextDelta(d) => Some(d.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text2, "All tests pass!");

    // Only ONE `SendGrokBotUserMessage` was ever sent across both turns!
    assert_eq!(state.sent_messages.lock().unwrap().len(), 1);

    // Verify the submitted `desktop_mcp_result` for `req-call-2` included both `Text` and `Image` blocks!
    {
        let submitted = state.submitted_responses.lock().unwrap();
        let turn2_submit = submitted.last().expect("Turn 2 submit");
        assert_eq!(turn2_submit.frames.len(), 3);
        for (frame, (expected_id, expected_text)) in turn2_submit.frames.iter().zip([
            ("req-call-1", "first distinct"),
            ("req-call-2", "test result: ok"),
            ("req-call-3", "third distinct"),
        ]) {
            assert_eq!(frame.request_id, expected_id);
            let liftgate_grok_bot_proto::messages::GrokBotUserComputerResponsePayload::DesktopMcpResult(payload) = frame.frame.as_ref().unwrap() else { panic!("expected desktop MCP result") };
            let parsed: DesktopMcpResult = serde_json::from_str(&payload.result_json).unwrap();
            assert!(
                matches!(parsed, DesktopMcpResult::ToolSuccess { content, .. }
                if matches!(content.first(), Some(DesktopMcpContentBlock::Text { text }) if text == expected_text))
            );
        }
        let res2_json = match turn2_submit.frames[1].frame.as_ref().unwrap() {
            liftgate_grok_bot_proto::messages::GrokBotUserComputerResponsePayload::DesktopMcpResult(r) => &r.result_json,
            other => panic!("expected DesktopMcpResult, got {other:?}"),
        };
        let parsed_res2: DesktopMcpResult = serde_json::from_str(res2_json).expect("parse res2");
        match parsed_res2 {
            DesktopMcpResult::ToolSuccess { content, .. } => {
                assert_eq!(content.len(), 2);
                assert!(
                    matches!(&content[0], DesktopMcpContentBlock::Text { text } if text == "test result: ok")
                );
                assert!(matches!(
                    &content[1],
                    DesktopMcpContentBlock::Image { data_base64, mime_type }
                    if data_base64 == "AAECAw==" && mime_type == "image/png"
                ));
            }
            other => panic!("expected ToolSuccess, got {other:?}"),
        }
    }

    // Verify `ack_ids` were flushed back to `PollGrokBotUserComputerRequests`!
    let acked: Vec<String> = state
        .polled_ack_batches
        .lock()
        .unwrap()
        .iter()
        .flatten()
        .cloned()
        .collect();
    assert!(acked.contains(&"q-list-1".to_owned()));
    assert!(acked.contains(&"q-search-1".to_owned()));
    assert!(acked.contains(&"q-call-1".to_owned()));
    assert!(acked.contains(&"q-call-2".to_owned()));

    let _ = parse_desktop_mcp_op(r#"{"kind":"load_and_list"}"#).expect("proto re-export check");
    pool.shutdown_all().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn expired_desktop_mcp_op_falls_back_to_continuation_send_message_on_same_session() {
    let state = MockServerState::new("tok_exp", "tok_exp_2");
    let base_url = spawn_mock_grok_bot_server(Arc::clone(&state)).await;

    let tools = vec![CanonicalToolSpec {
        name: "bash".to_owned(),
        description: Some("Run command".to_owned()),
        kind: CanonicalToolKind::Function {
            parameters_json: r#"{"type":"object","properties":{"cmd":{"type":"string"}}}"#
                .to_owned(),
        },
    }];

    let send_count = Arc::new(AtomicUsize::new(0));
    let sc = Arc::clone(&send_count);
    *state.on_send.lock().unwrap() = Some(Arc::new(move |st, send_req| {
        let idx = sc.fetch_add(1, Ordering::SeqCst) + 1;
        if idx == 1 {
            st.enqueue_desktop_mcp_op(
                "q-exp-1",
                "req-exp-1",
                &DesktopMcpOp::CallTool {
                    server_identifier: "lg".to_owned(),
                    server: DesktopMcpServerConfig::Stdio(DesktopMcpStdioServerConfig {
                        command: "liftgate".to_owned(),
                        ..DesktopMcpStdioServerConfig::default()
                    }),
                    tool_name: "bash".to_owned(),
                    args: serde_json::Map::new(),
                    tool_call_id: Some("call_slow_approval".to_owned()),
                },
            );
        } else {
            // Turn 2 fallback `SendGrokBotUserMessage` arrived on the same `(agent_id, session_id)`!
            st.push_transcript_frame(GrokBotTranscriptWatchPayload::Rows(
                GrokBotTranscriptWatchRows {
                    agent_id: send_req.agent_id.clone(),
                    session_id: send_req.session_id.clone(),
                    generation: 1,
                    entries: vec![GrokBotTranscriptEntry {
                        seq: 50,
                        updated_seq: 50,
                        entry_kind: "send-message".to_owned(),
                        entry_id: Some("e-recovered".to_owned()),
                        body: Some(Bytes::from_static(
                            br#"{"id":"e-recovered","kind":"send-message","streaming":false,"message":{"type":"text","content":"Recovered after long human approval!"}}"#,
                        )),
                        ..GrokBotTranscriptEntry::default()
                    }],
                    deletes: Vec::new(),
                    replay: false,
                },
            ));
            st.push_transcript_frame(GrokBotTranscriptWatchPayload::AgentState(
                GrokBotTranscriptWatchAgentState {
                    live: vec![GrokBotAgentLiveState {
                        agent_id: send_req.agent_id,
                        session_id: send_req.session_id,
                        is_running: false,
                        ..GrokBotAgentLiveState::default()
                    }],
                    snapshot: false,
                    client: Vec::new(),
                },
            ));
        }

        SendGrokBotUserMessageResponse {
            dispatched: true,
            mode: GrokBotTemporalHarnessMode::Live,
            delivery: GrokBotUserMessageDelivery::AcceptedTemporal,
            ..SendGrokBotUserMessageResponse::default()
        }
    }));

    // Simulate expired `desktop_mcp_op` on Turn 2 (`accepted_count = 0`).
    *state.on_submit.lock().unwrap() = Some(Arc::new(|_st, _req| {
        SubmitGrokBotUserComputerResponsesResponse { accepted_count: 0 }
    }));

    let cfg = build_vault_config(&base_url, "tok_exp");
    let pool = GrokBotInstancePool::new();

    let mut s1 = pool
        .execute_turn(
            &cfg,
            GrokBotTurnRequest {
                conversation_key: Some("conv-exp".to_owned()),
                explicit_prompt_text: Some("Run slow command".to_owned()),
                client_tools: tools.clone(),
                ..GrokBotTurnRequest::default()
            },
        )
        .await
        .expect("Turn 1");
    let ev1 = collect_turn_events(&mut s1).await.expect("Turn 1 events");
    assert!(ev1.iter().any(
        |e| matches!(e, GrokBotStreamEvent::ToolCall { id, .. } if id == "call_slow_approval")
    ));

    let mut s2 = pool
        .execute_turn(
            &cfg,
            GrokBotTurnRequest {
                conversation_key: Some("conv-exp".to_owned()),
                explicit_tool_results: vec![GrokBotToolResult {
                    call_id: "call_slow_approval".to_owned(),
                    output: "approved output".to_owned(),
                    is_error: false,
                    images: Vec::new(),
                }],
                client_tools: tools,
                ..GrokBotTurnRequest::default()
            },
        )
        .await
        .expect("Turn 2 fallback");
    assert_eq!(s2.session_id, s1.session_id);
    let ev2 = collect_turn_events(&mut s2).await.expect("Turn 2 events");
    assert!(ev2.contains(&GrokBotStreamEvent::TextDelta(
        "Recovered after long human approval!".to_owned()
    )));

    {
        let sent = state.sent_messages.lock().unwrap();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].session_id, sent[1].session_id);
        assert!(sent[1].text.contains("approved output"));
    }

    pool.shutdown_all().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn turn_failed_refusals_stream_trailers_and_drop_interrupt_run() {
    let state = MockServerState::new("tok_err", "tok_err_2");
    let base_url = spawn_mock_grok_bot_server(Arc::clone(&state)).await;
    let cfg = build_vault_config(&base_url, "tok_err");

    // 1. Verify Connect server-streaming `EndStreamResponse` trailer error is surfaced cleanly.
    let rpc_client = GrokBotRpcClient::new();
    let (mut raw_watch, _) = rpc_client
        .open_server_stream::<_, GrokBotTranscriptWatchFrame>(
            &cfg,
            RPC_WATCH_GROK_BOT_TRANSCRIPTS,
            &WatchGrokBotTranscriptsRequest {
                include_unlisted_agents: Some(true),
                inline_body_max_bytes: 262_144,
                accept_reply_previews: Some(true),
                ..WatchGrokBotTranscriptsRequest::default()
            },
        )
        .await
        .expect("open raw stream");
    let first = raw_watch
        .next_message()
        .await
        .expect("connected frame")
        .expect("some frame");
    assert!(matches!(
        first.frame,
        Some(GrokBotTranscriptWatchPayload::Connected(_))
    ));
    state.push_transcript_end_stream_error("resource_exhausted", "weekly usage limit reached");
    let trailer_err = raw_watch
        .next_message()
        .await
        .expect_err("EndStreamResponse error must surface");
    assert_eq!(trailer_err.error_class(), ErrorClass::QuotaExhausted);

    // 2. Verify `SendGrokBotUserMessage` `Refused` (`FREE_TIER_BUSY` -> `RateLimited`).
    let pool = GrokBotInstancePool::new().with_options(GrokBotPoolOptions {
        reconnect_initial_backoff: Duration::from_millis(20),
        ..GrokBotPoolOptions::default()
    });
    *state.on_send.lock().unwrap() = Some(Arc::new(|_st, _req| SendGrokBotUserMessageResponse {
        dispatched: false,
        delivery: GrokBotUserMessageDelivery::Refused,
        refusal: Some(GrokBotHarnessRefusal {
            failure_code: "FREE_TIER_BUSY".to_owned(),
            message: "Free tier busy".to_owned(),
        }),
        ..SendGrokBotUserMessageResponse::default()
    }));
    let refused_err = pool
        .execute_turn(
            &cfg,
            GrokBotTurnRequest {
                explicit_prompt_text: Some("hello".to_owned()),
                ..GrokBotTurnRequest::default()
            },
        )
        .await
        .expect_err("Refused message must fail before streaming");
    assert_eq!(refused_err.error_class(), ErrorClass::RateLimited);
    assert!(!refused_err.is_retryable());

    // 3. Verify `WatchGrokBotTranscripts` `turn_failed` (`FreeTierModelRefused` -> `ModelUnavailable`).
    *state.on_send.lock().unwrap() = Some(Arc::new(|st, req| {
        st.push_transcript_frame(GrokBotTranscriptWatchPayload::TurnFailed(
            GrokBotTranscriptWatchTurnFailed {
                agent_id: req.agent_id,
                session_id: req.session_id,
                turn_id: "turn-fail-1".to_owned(),
                code: GrokBotTurnFailureCode::FreeTierModelRefused,
                summary: "Selected model requires SuperGrok".to_owned(),
                failed_at_ms: 1_765_000_000_000,
                error_details: None,
                account: GrokBotTurnFailureAccount::ActingUser,
            },
        ));
        SendGrokBotUserMessageResponse {
            dispatched: true,
            mode: GrokBotTemporalHarnessMode::Live,
            delivery: GrokBotUserMessageDelivery::AcceptedTemporal,
            ..SendGrokBotUserMessageResponse::default()
        }
    }));
    let mut fail_stream = pool
        .execute_turn(
            &cfg,
            GrokBotTurnRequest {
                explicit_prompt_text: Some("hello".to_owned()),
                ..GrokBotTurnRequest::default()
            },
        )
        .await
        .expect("stream starts");
    let turn_err = collect_turn_events(&mut fail_stream)
        .await
        .expect_err("turn_failed must fail stream");
    assert_eq!(turn_err.error_class(), ErrorClass::ModelUnavailable);

    // 4. Verify mid-flight `GrokBotTurnStream` drop dispatches `InterruptGrokBotAgentRun` (`reason: "user_interrupt"`).
    *state.on_send.lock().unwrap() = Some(Arc::new(|st, req| {
        st.push_transcript_frame(GrokBotTranscriptWatchPayload::AgentState(
            GrokBotTranscriptWatchAgentState {
                live: vec![GrokBotAgentLiveState {
                    agent_id: req.agent_id.clone(),
                    session_id: req.session_id.clone(),
                    is_running: true,
                    ..GrokBotAgentLiveState::default()
                }],
                snapshot: false,
                client: Vec::new(),
            },
        ));
        st.push_transcript_frame(GrokBotTranscriptWatchPayload::ReplyPreview(
            GrokBotTranscriptWatchReplyPreview {
                agent_id: req.agent_id,
                session_id: req.session_id,
                entry_id: "e-partial".to_owned(),
                seq: 1,
                text: "Partial streaming...".to_owned(),
                withdrawn: false,
                ..GrokBotTranscriptWatchReplyPreview::default()
            },
        ));
        SendGrokBotUserMessageResponse {
            dispatched: true,
            mode: GrokBotTemporalHarnessMode::Live,
            delivery: GrokBotUserMessageDelivery::AcceptedTemporal,
            ..SendGrokBotUserMessageResponse::default()
        }
    }));

    let mut dropped_stream = pool
        .execute_turn(
            &cfg,
            GrokBotTurnRequest {
                explicit_prompt_text: Some("Long generation".to_owned()),
                ..GrokBotTurnRequest::default()
            },
        )
        .await
        .expect("start cancellable turn");
    let _dropped_sess_id = dropped_stream.session_id.clone();
    let dropped_agent_id = dropped_stream.agent_id.clone();

    let first_ev = dropped_stream
        .events_rx
        .recv()
        .await
        .expect("first delta")
        .expect("ok delta");
    assert_eq!(
        first_ev,
        GrokBotStreamEvent::TextDelta("Partial streaming...".to_owned())
    );

    // Drop the active turn stream mid-flight!
    let notified = state.interrupt_notify.notified();
    drop(dropped_stream);
    tokio::time::timeout(Duration::from_secs(3), notified)
        .await
        .expect("expected InterruptGrokBotAgentRun on mid-flight drop");

    {
        let interrupts = state.interrupt_requests.lock().unwrap();
        assert_eq!(interrupts.len(), 1);
        assert_eq!(interrupts[0].agent_id, dropped_agent_id);
        assert_eq!(interrupts[0].reason, "user_interrupt");
        // Owner conversations always omit wire `session_id` on `api2.cursor.sh`.
        assert_eq!(interrupts[0].session_id, None);
    }

    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let deleted = state.delete_notify.notified();
            if state
                .deleted_agent_ids
                .lock()
                .unwrap()
                .contains(&dropped_agent_id)
            {
                break;
            }
            deleted.await;
        }
    })
    .await
    .expect("newly allocated bot retired after dispatch and cancellation");

    // 5. Verify profile revision change replaces and shuts down the old worker (`WithdrawGrokBotUserComputerPresence`).
    let withdraw_notified = state.withdraw_notify.notified();
    let mut reconfigured = cfg.clone();
    reconfigured.force_direct_proxy = true;
    let _new_worker = pool.resolve_worker(&reconfigured);
    tokio::time::timeout(Duration::from_secs(3), withdraw_notified)
        .await
        .expect("reconfiguration must shut down replaced worker and withdraw presence");
    assert_eq!(state.withdraw_requests.lock().unwrap().len(), 1);

    pool.shutdown_all().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_converges_models_when_agent_preference_locked_and_keeps_quota_note_separate() {
    let state = MockServerState::new("tok_locked", "tok_locked_2");
    state.listed_agents.lock().unwrap().push(GrokBotAgent {
        id: "main-agent-1".to_owned(),
        agent_id: "main-agent-1".to_owned(),
        name: "Grok Bot".to_owned(),
        harness: "temporal".to_owned(),
        ..GrokBotAgent::default()
    });
    *state.agent_preference_response.lock().unwrap() = Some(GetGrokBotAgentPreferenceResponse {
        enabled: false,
        main_default: None,
        ..GetGrokBotAgentPreferenceResponse::default()
    });
    // Populate AvailableModels with unrelated Cursor IDE models alongside grok-4.5/grok-4.6.
    state
        .models_response
        .lock()
        .unwrap()
        .models
        .push(AvailableModel {
            name: "claude-opus-4-6".to_owned(),
            default_on: false,
            supports_agent: Some(true),
            context_token_limit: Some(200_000),
            ..AvailableModel::default()
        });

    let base_url = spawn_mock_grok_bot_server(Arc::clone(&state)).await;
    let cfg = build_vault_config(&base_url, "tok_locked");
    let pool = GrokBotInstancePool::new();

    // 1. When `GetGrokBotAgentPreference.enabled == false`, discover_models converges to
    //    `[grok-bot-auto, grok-bot-chat]`.
    let probe = pool.probe_instance(&cfg).await.expect("locked probe");
    assert_eq!(probe.models.len(), 2);
    assert_eq!(probe.models[0].id, "grok-bot-auto");
    assert_eq!(probe.models[0].display_name, "Grok Bot Auto");
    assert_eq!(probe.models[0].context_window_tokens, 256_000);
    assert_eq!(probe.models[1].id, "grok-bot-chat");
    assert_eq!(probe.models[1].display_name, "Grok Bot Chat");
    assert_eq!(probe.models[1].context_window_tokens, 256_000);

    // 2. Even when `main_default` names a backend id while locked, advertise `[grok-bot-auto, grok-bot-chat]`.
    *state.agent_preference_response.lock().unwrap() = Some(GetGrokBotAgentPreferenceResponse {
        enabled: false,
        main_default: Some(GrokBotAgentPreference {
            id: "grok-4.6".to_owned(),
            mode: false,
            params: Vec::new(),
        }),
        ..GetGrokBotAgentPreferenceResponse::default()
    });
    let probe_default = pool
        .probe_instance(&cfg)
        .await
        .expect("locked main_default");
    assert_eq!(probe_default.models.len(), 2);
    assert_eq!(probe_default.models[0].id, "grok-bot-auto");
    assert_eq!(probe_default.models[0].display_name, "Grok Bot Auto");
    assert_eq!(probe_default.models[1].id, "grok-bot-chat");
    assert_eq!(probe_default.models[1].display_name, "Grok Bot Chat");

    // 2b. When `GetGrokBotAgentPreference` returns `PermissionDenied`, converge to `[grok-bot-auto, grok-bot-chat]`.
    *state.agent_preference_response.lock().unwrap() = None;
    let probe_denied = pool.probe_instance(&cfg).await.expect("permission denied");
    assert_eq!(probe_denied.models.len(), 2);
    assert_eq!(probe_denied.models[0].id, "grok-bot-auto");
    assert_eq!(probe_denied.models[0].display_name, "Grok Bot Auto");
    assert_eq!(probe_denied.models[1].id, "grok-bot-chat");
    assert_eq!(probe_denied.models[1].display_name, "Grok Bot Chat");

    // 3. Quota meter must NOT attach Cursor monthly `GetCurrentPeriodUsage.display_message`
    //    when `GetSandUsageStatus.usage_percent` supplied `remaining`.
    let quota_primary = pool.read_plan_quota(&cfg).await.expect("primary quota");
    assert_eq!(quota_primary.groups[0].meters[0].note, None);

    // 4. When `GetSandUsageStatus.usage_percent` is absent and `GetCurrentPeriodUsage` supplies
    //    `remaining`, its `display_message` IS attached as the meter note.
    state.usage_response.lock().unwrap().usage_percent = None;
    let quota_fallback = pool.read_plan_quota(&cfg).await.expect("fallback quota");
    assert_eq!(
        quota_fallback.groups[0].meters[0].note.as_deref(),
        Some("37.5% of monthly SuperGrok allowance used")
    );

    pool.shutdown_all().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn xml_tool_call_fallback_streams_with_holdback_handles_local_0rtt_and_warms_turn2() {
    let state = MockServerState::new("tok_xml", "tok_xml_2");
    let base_url = spawn_mock_grok_bot_server(Arc::clone(&state)).await;
    let cfg = build_vault_config(&base_url, "tok_xml");

    let send_count = Arc::new(AtomicUsize::new(0));
    let sc = Arc::clone(&send_count);
    *state.on_send.lock().unwrap() = Some(Arc::new(move |st, send_req| {
        let step = sc.fetch_add(1, Ordering::SeqCst) + 1;
        let agent_id = send_req.agent_id.clone();
        let session_id = send_req.session_id.clone();
        let mid = send_req.message_id.clone();

        // Extract the per-turn XML tag nonce from `<agy_tool_call_XXXX>` in the first prompt.
        let nonce_from_text = |text: &str| -> Option<String> {
            let marker = "<agy_tool_call_";
            let start = text.find(marker)? + marker.len();
            let rest = text.get(start..)?;
            let end = rest.find('>')?;
            Some(rest.get(..end)?.to_owned())
        };

        if step == 1 {
            let nonce = nonce_from_text(&send_req.text).expect("nonce in cold prompt");
            let tag = format!("agy_tool_call_{nonce}");
            let full_local_call = format!(
                "<{tag}>{{\"name\":\"search_client_tools\",\"arguments\":{{\"query\":\"canary\"}}}}</{tag}>"
            );
            let split_at = full_local_call.len() / 2;

            st.push_transcript_frame(GrokBotTranscriptWatchPayload::AgentState(
                GrokBotTranscriptWatchAgentState {
                    live: vec![GrokBotAgentLiveState {
                        agent_id: agent_id.clone(),
                        session_id: session_id.clone(),
                        is_running: true,
                        ..GrokBotAgentLiveState::default()
                    }],
                    snapshot: false,
                    client: Vec::new(),
                },
            ));
            // Stream partial tag across ReplyPreview frames: holdback must suppress raw XML!
            st.push_transcript_frame(GrokBotTranscriptWatchPayload::ReplyPreview(
                GrokBotTranscriptWatchReplyPreview {
                    agent_id: agent_id.clone(),
                    session_id: session_id.clone(),
                    entry_id: "e-xml-1".to_owned(),
                    seq: 1,
                    text: full_local_call[..split_at].to_owned(),
                    withdrawn: false,
                    ..GrokBotTranscriptWatchReplyPreview::default()
                },
            ));
            st.push_transcript_frame(GrokBotTranscriptWatchPayload::Rows(
                GrokBotTranscriptWatchRows {
                    agent_id: agent_id.clone(),
                    session_id: session_id.clone(),
                    generation: 1,
                    entries: vec![GrokBotTranscriptEntry {
                        seq: 1,
                        updated_seq: 1,
                        entry_kind: "send-message".to_owned(),
                        entry_id: Some("e-xml-1".to_owned()),
                        body: Some(Bytes::from(
                            json!({
                                "id": "e-xml-1",
                                "kind": "send-message",
                                "streaming": false,
                                "message": {
                                    "type": "text",
                                    "content": full_local_call,
                                }
                            })
                            .to_string(),
                        )),
                        ..GrokBotTranscriptEntry::default()
                    }],
                    deletes: Vec::new(),
                    replay: false,
                },
            ));
            st.push_transcript_frame(GrokBotTranscriptWatchPayload::AgentState(
                GrokBotTranscriptWatchAgentState {
                    live: vec![GrokBotAgentLiveState {
                        agent_id,
                        session_id,
                        is_running: false,
                        last_turn_settlement: Some(GrokBotTurnSettlement {
                            client_nonce: mid,
                            outcome: "success".to_owned(),
                            ..GrokBotTurnSettlement::default()
                        }),
                        ..GrokBotAgentLiveState::default()
                    }],
                    snapshot: false,
                    client: Vec::new(),
                },
            ));
        } else if step == 2 {
            // In-band 0-RTT local tool result reply for `search_client_tools`!
            assert!(
                send_req.text.contains("<tool_result")
                    && send_req.text.contains("read_local_canary"),
                "expected in-band local search results in step 2, got: {}",
                send_req.text
            );
            let first_prompt = st.sent_messages.lock().unwrap()[0].text.clone();
            let nonce = nonce_from_text(&first_prompt).expect("nonce from step 1");
            let tag = format!("agy_tool_call_{nonce}");
            let full_client_call = format!(
                "Checking now. <{tag}>{{\"name\":\"read_local_canary\",\"arguments\":{{}}}}</{tag}>"
            );

            st.push_transcript_frame(GrokBotTranscriptWatchPayload::Rows(
                GrokBotTranscriptWatchRows {
                    agent_id: agent_id.clone(),
                    session_id: session_id.clone(),
                    generation: 1,
                    entries: vec![GrokBotTranscriptEntry {
                        seq: 2,
                        updated_seq: 2,
                        entry_kind: "send-message".to_owned(),
                        entry_id: Some("e-xml-2".to_owned()),
                        body: Some(Bytes::from(
                            json!({
                                "id": "e-xml-2",
                                "kind": "send-message",
                                "streaming": false,
                                "message": {
                                    "type": "text",
                                    "content": full_client_call,
                                }
                            })
                            .to_string(),
                        )),
                        ..GrokBotTranscriptEntry::default()
                    }],
                    deletes: Vec::new(),
                    replay: false,
                },
            ));
            st.push_transcript_frame(GrokBotTranscriptWatchPayload::AgentState(
                GrokBotTranscriptWatchAgentState {
                    live: vec![GrokBotAgentLiveState {
                        agent_id,
                        session_id,
                        is_running: false,
                        last_turn_settlement: Some(GrokBotTurnSettlement {
                            client_nonce: mid,
                            outcome: "success".to_owned(),
                            ..GrokBotTurnSettlement::default()
                        }),
                        ..GrokBotAgentLiveState::default()
                    }],
                    snapshot: false,
                    client: Vec::new(),
                },
            ));
        } else {
            // Turn 2 warm continuation carrying the client's `function_call_output`.
            assert!(
                send_req.text.contains("LIFTGATE-LIVE-7749"),
                "expected tool result canary in warm Turn 2 delta, got: {}",
                send_req.text
            );
            st.push_transcript_frame(GrokBotTranscriptWatchPayload::Rows(
                GrokBotTranscriptWatchRows {
                    agent_id: agent_id.clone(),
                    session_id: session_id.clone(),
                    generation: 1,
                    entries: vec![GrokBotTranscriptEntry {
                        seq: 3,
                        updated_seq: 3,
                        entry_kind: "send-message".to_owned(),
                        entry_id: Some("e-xml-3".to_owned()),
                        body: Some(Bytes::from(
                            json!({
                                "id": "e-xml-3",
                                "kind": "send-message",
                                "streaming": false,
                                "message": {
                                    "type": "text",
                                    "content": "LIFTGATE-LIVE-7749",
                                }
                            })
                            .to_string(),
                        )),
                        ..GrokBotTranscriptEntry::default()
                    }],
                    deletes: Vec::new(),
                    replay: false,
                },
            ));
            st.push_transcript_frame(GrokBotTranscriptWatchPayload::AgentState(
                GrokBotTranscriptWatchAgentState {
                    live: vec![GrokBotAgentLiveState {
                        agent_id,
                        session_id,
                        is_running: false,
                        last_turn_settlement: Some(GrokBotTurnSettlement {
                            client_nonce: mid,
                            outcome: "success".to_owned(),
                            ..GrokBotTurnSettlement::default()
                        }),
                        ..GrokBotAgentLiveState::default()
                    }],
                    snapshot: false,
                    client: Vec::new(),
                },
            ));
        }

        SendGrokBotUserMessageResponse {
            dispatched: true,
            mode: GrokBotTemporalHarnessMode::Live,
            delivery: GrokBotUserMessageDelivery::AcceptedTemporal,
            ..SendGrokBotUserMessageResponse::default()
        }
    }));

    // Build a virtualized catalog with > 40 tools so `search_client_tools` is mounted alongside
    // `read_local_canary` for 0-RTT local search + XML client tool call testing.
    let mut client_tools = vec![CanonicalToolSpec {
        name: "read_local_canary".to_owned(),
        description: Some("Reads the local canary verification code".to_owned()),
        kind: CanonicalToolKind::Function {
            parameters_json: r#"{"type":"object","properties":{}}"#.to_owned(),
        },
    }];
    for idx in 0..75 {
        client_tools.push(CanonicalToolSpec {
            name: format!("mcp__extra__tool_{idx}"),
            description: Some(format!("Extra tool #{idx}")),
            kind: CanonicalToolKind::Function {
                parameters_json: r#"{"type":"object","properties":{}}"#.to_owned(),
            },
        });
    }
    let mut noop_spill = NoopSpillSink;
    let catalog = partition_tools_with_config(
        ProtocolHint::OpenAiResponses,
        &client_tools,
        VirtualizerPlanConfig {
            session: McpSessionOptions {
                enable_context_spill_reader: false,
            },
            target_mode: VirtualizationTargetMode::NativeApiTools,
            budget_override: Some(VirtualizerBudget::NATIVE_PLATFORM_API),
            disable_virtualization: false,
            disable_code_mode_enhancements: false,
        },
        &mut noop_spill,
    );

    let pool = GrokBotInstancePool::new().with_options(GrokBotPoolOptions {
        parallel_tool_settle_window: Duration::from_millis(25),
        ..GrokBotPoolOptions::default()
    });

    let turn1_msgs = vec![CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::Text("Fetch canary".to_owned())],
    }];
    let mut stream1 = pool
        .execute_turn(
            &cfg,
            GrokBotTurnRequest {
                model: "grok-bot-auto".to_owned(),
                conversation_key: Some("conv-xml-1".to_owned()),
                response_id: Some("resp_xml_1".to_owned()),
                messages: turn1_msgs.clone(),
                client_tools: client_tools.clone(),
                virtualized_catalog: Some(catalog.clone()),
                ..GrokBotTurnRequest::default()
            },
        )
        .await
        .expect("execute XML turn 1");

    let events1 = collect_turn_events(&mut stream1)
        .await
        .expect("collect XML turn 1 events");
    let combined_text1: String = events1
        .iter()
        .filter_map(|e| match e {
            GrokBotStreamEvent::TextDelta(t) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        !combined_text1.contains("<agy_tool_call"),
        "raw XML tool tag must never leak into TextDelta: {combined_text1:?}"
    );
    assert_eq!(combined_text1, "Checking now. ");
    assert!(events1.iter().any(|e| matches!(
        e,
        GrokBotStreamEvent::ZeroRttLocalTool {
            kind: LocalReplyKind::Search
        }
    )));
    let call_id = events1
        .iter()
        .find_map(|e| match e {
            GrokBotStreamEvent::ToolCall {
                id,
                name,
                arguments_json,
                ..
            } if name == "read_local_canary" => {
                assert_eq!(arguments_json, "{}");
                Some(id.clone())
            }
            _ => None,
        })
        .expect("expected read_local_canary ToolCall");
    assert!(events1.iter().any(|e| matches!(
        e,
        GrokBotStreamEvent::Completed { stop_reason } if stop_reason == "tool_use"
    )));

    // Turn 2: chain via `previous_response_id` + `explicit_tool_results` -> warm reuse!
    let mut turn2_msgs = turn1_msgs;
    turn2_msgs.push(CanonicalMessage {
        role: CanonicalRole::Assistant,
        parts: vec![
            CanonicalPart::Text("Checking now. ".to_owned()),
            CanonicalPart::ToolCall {
                call_id: call_id.clone(),
                name: "read_local_canary".to_owned(),
                arguments: "{}".to_owned(),
                is_custom: false,
            },
        ],
    });
    turn2_msgs.push(CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::ToolResult {
            call_id: call_id.clone(),
            output: r#"{"canary":"LIFTGATE-LIVE-7749"}"#.to_owned(),
            is_error: false,
        }],
    });

    let mut stream2 = pool
        .execute_turn(
            &cfg,
            GrokBotTurnRequest {
                model: "grok-bot-auto".to_owned(),
                conversation_key: Some("conv-xml-1".to_owned()),
                response_id: Some("resp_xml_2".to_owned()),
                previous_response_id: Some("resp_xml_1".to_owned()),
                messages: turn2_msgs,
                client_tools,
                virtualized_catalog: Some(catalog),
                explicit_tool_results: vec![GrokBotToolResult {
                    call_id,
                    output: r#"{"canary":"LIFTGATE-LIVE-7749"}"#.to_owned(),
                    is_error: false,
                    images: Vec::new(),
                }],
                ..GrokBotTurnRequest::default()
            },
        )
        .await
        .expect("execute XML turn 2");
    assert!(
        stream2.reused_warm_session,
        "Turn 2 after XML client tool call must reuse warm session"
    );

    let events2 = collect_turn_events(&mut stream2)
        .await
        .expect("collect XML turn 2 events");
    let combined_text2: String = events2
        .iter()
        .filter_map(|e| match e {
            GrokBotStreamEvent::TextDelta(t) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(combined_text2, "LIFTGATE-LIVE-7749");
    assert!(events2.iter().any(|e| matches!(
        e,
        GrokBotStreamEvent::Completed { stop_reason } if stop_reason == "end_turn"
    )));
    assert_eq!(send_count.load(Ordering::SeqCst), 3);

    pool.shutdown_all().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_sessions_get_distinct_agents_and_stream_without_cross_talk() {
    let state = MockServerState::new("tok_conc", "tok_conc_2");
    let base_url = spawn_mock_grok_bot_server(Arc::clone(&state)).await;

    let (release_a, held_a) = tokio::sync::oneshot::channel();
    *state.hold_omitted_list.lock().unwrap() = Some(held_a);
    let seq_counter = Arc::new(AtomicUsize::new(1));
    let seq_clone = Arc::clone(&seq_counter);
    *state.on_send.lock().unwrap() = Some(Arc::new(move |st, req| {
        let agent_id = req.agent_id.clone();
        let text = req.text.clone();
        let reply = if text.contains("SESSION_A") {
            "REPLY_FOR_A".to_owned()
        } else if text.contains("SESSION_B") {
            "REPLY_FOR_B".to_owned()
        } else {
            format!("WARM:{text}")
        };
        let row_seq = seq_clone.fetch_add(1, Ordering::SeqCst) as u64;
        let entry_id = format!("entry-{row_seq}");
        let tx = st.transcript_tx.lock().unwrap().clone().unwrap();
        let omit_body = row_seq == 1;
        if omit_body {
            st.omitted_entries.lock().unwrap().insert(
                row_seq,
                GrokBotTranscriptEntry {
                    seq: row_seq,
                    updated_seq: row_seq,
                    entry_kind: "send-message".into(),
                    entry_id: Some(entry_id.clone()),
                    body: Some(Bytes::from(
                        json!({
                            "id": entry_id, "kind": "send-message", "streaming": false,
                            "message": { "type": "text", "content": reply }
                        })
                        .to_string(),
                    )),
                    ..Default::default()
                },
            );
        }
        let mid = req.message_id;
        tokio::spawn(async move {
            let push = |payload: GrokBotTranscriptWatchPayload| {
                let frame = GrokBotTranscriptWatchFrame {
                    frame: Some(payload),
                };
                let _ = tx.send(encode_connect_proto_frame(&frame).unwrap());
            };
            // Interleave preview + row frames with owner wire `session_id = ""` to prove routing
            // isolates concurrent turns strictly by `agent_id`.
            push(GrokBotTranscriptWatchPayload::AgentState(
                GrokBotTranscriptWatchAgentState {
                    live: vec![GrokBotAgentLiveState {
                        agent_id: agent_id.clone(),
                        session_id: String::new(),
                        is_running: true,
                        ..GrokBotAgentLiveState::default()
                    }],
                    snapshot: false,
                    client: Vec::new(),
                },
            ));
            tokio::time::sleep(Duration::from_millis(15)).await;
            if !omit_body {
                push(GrokBotTranscriptWatchPayload::ReplyPreview(
                    GrokBotTranscriptWatchReplyPreview {
                        agent_id: agent_id.clone(),
                        session_id: String::new(),
                        entry_id: entry_id.clone(),
                        seq: 1,
                        text: reply.clone(),
                        withdrawn: false,
                        timestamp_ms: 100,
                        expires_at_ms: 200,
                    },
                ));
            }
            push(GrokBotTranscriptWatchPayload::Rows(
                GrokBotTranscriptWatchRows {
                    agent_id: agent_id.clone(),
                    generation: 1,
                    entries: vec![
                        GrokBotTranscriptEntry {
                            seq: row_seq.saturating_sub(1),
                            entry_kind: "metadata".into(),
                            blob_hash: Some("   ".into()),
                            ..Default::default()
                        },
                        GrokBotTranscriptEntry {
                            seq: row_seq,
                            entry_kind: "send-message".to_owned(),
                            body: (!omit_body).then(|| {
                                Bytes::from(
                                    json!({
                                        "id": entry_id,
                                        "kind": "send-message",
                                        "streaming": false,
                                        "message": { "type": "text", "content": reply }
                                    })
                                    .to_string(),
                                )
                            }),
                            blob_hash: None,
                            updated_seq: row_seq,
                            entry_id: Some(entry_id),
                            body_omitted: omit_body,
                            task_numbers: Vec::new(),
                        },
                    ],
                    deletes: Vec::new(),
                    replay: false,
                    session_id: String::new(),
                },
            ));
            if omit_body {
                // These cumulative previews are expendable and must not fill the
                // queue while the omitted row is held in the real recovery RPC.
                for seq in 2..40 {
                    push(GrokBotTranscriptWatchPayload::ReplyPreview(
                        GrokBotTranscriptWatchReplyPreview {
                            agent_id: agent_id.clone(),
                            entry_id: "synthetic-withdrawn-preview".into(),
                            seq,
                            withdrawn: true,
                            ..Default::default()
                        },
                    ));
                }
            }
            push(GrokBotTranscriptWatchPayload::AgentState(
                GrokBotTranscriptWatchAgentState {
                    live: vec![GrokBotAgentLiveState {
                        agent_id,
                        session_id: String::new(),
                        is_running: false,
                        last_turn_settlement: Some(GrokBotTurnSettlement {
                            turn_id: format!("t-{row_seq}"),
                            outcome: "success".to_owned(),
                            settled_at_ms: 200,
                            client_nonce: mid,
                        }),
                        ..GrokBotAgentLiveState::default()
                    }],
                    snapshot: false,
                    client: Vec::new(),
                },
            ));
        });
        SendGrokBotUserMessageResponse {
            dispatched: true,
            mode: GrokBotTemporalHarnessMode::Live,
            delivery: GrokBotUserMessageDelivery::AcceptedTemporal,
            ..SendGrokBotUserMessageResponse::default()
        }
    }));

    let pool = GrokBotInstancePool::new();
    let cfg = build_vault_config(&base_url, "tok_conc");

    let req_a = GrokBotTurnRequest {
        model: "grok-bot-auto".to_owned(),
        response_id: Some("resp_a1".to_owned()),
        system_instructions: Some("Sys".to_owned()),
        messages: vec![CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::Text("Hello SESSION_A".to_owned())],
        }],
        ..GrokBotTurnRequest::default()
    };
    let req_b = GrokBotTurnRequest {
        model: "grok-bot-auto".to_owned(),
        response_id: Some("resp_b1".to_owned()),
        system_instructions: Some("Sys".to_owned()),
        messages: vec![CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::Text("Hello SESSION_B".to_owned())],
        }],
        ..GrokBotTurnRequest::default()
    };

    let mut stream_a = pool.execute_turn(&cfg, req_a).await.expect("session A");
    tokio::time::timeout(
        Duration::from_secs(2),
        state.omitted_list_started.notified(),
    )
    .await
    .expect("A is blocked in the real watcher body recovery");
    let mut stream_b = pool.execute_turn(&cfg, req_b).await.expect("session B");

    assert_ne!(
        stream_a.agent_id, stream_b.agent_id,
        "1-to-1 binding must allocate distinct hidden bots for concurrent sessions"
    );
    assert!(!stream_a.reused_warm_session);
    assert!(!stream_b.reused_warm_session);

    let ev_b = tokio::time::timeout(Duration::from_secs(2), collect_turn_events(&mut stream_b))
        .await
        .expect("B must complete before A is released");
    release_a.send(()).unwrap();
    let ev_a = collect_turn_events(&mut stream_a).await;
    assert_eq!(
        ev_a.as_ref().unwrap().last(),
        Some(&GrokBotStreamEvent::Completed {
            stop_reason: "end_turn".into()
        })
    );
    let text_a: String = ev_a
        .expect("ev_a")
        .into_iter()
        .filter_map(|e| match e {
            GrokBotStreamEvent::TextDelta(t) => Some(t),
            _ => None,
        })
        .collect();
    let text_b: String = ev_b
        .expect("ev_b")
        .into_iter()
        .filter_map(|e| match e {
            GrokBotStreamEvent::TextDelta(t) => Some(t),
            _ => None,
        })
        .collect();
    assert_eq!(text_a, "REPLY_FOR_A");
    assert_eq!(text_b, "REPLY_FOR_B");
    assert_eq!(
        state.runtime_caps_count.load(Ordering::SeqCst),
        1,
        "GetGrokBotRuntimeCapabilities must be cached once per worker"
    );
    assert_eq!(state.create_temporal_count.load(Ordering::SeqCst), 2);

    // A definite pre-acceptance refusal must not discard the checked-out warm session.
    let next = GrokBotTurnRequest {
        model: "grok-bot-auto".to_owned(),
        previous_response_id: Some("resp_a1".to_owned()),
        response_id: Some("resp_a2".to_owned()),
        system_instructions: Some("Sys".to_owned()),
        messages: vec![
            CanonicalMessage {
                role: CanonicalRole::User,
                parts: vec![CanonicalPart::Text("Hello SESSION_A".to_owned())],
            },
            CanonicalMessage {
                role: CanonicalRole::Assistant,
                parts: vec![CanonicalPart::Text("REPLY_FOR_A".to_owned())],
            },
            CanonicalMessage {
                role: CanonicalRole::User,
                parts: vec![CanonicalPart::Text("Followup A2".to_owned())],
            },
        ],
        ..GrokBotTurnRequest::default()
    };
    let handler =
        state
            .on_send
            .lock()
            .unwrap()
            .replace(Arc::new(|_, _| SendGrokBotUserMessageResponse {
                dispatched: false,
                delivery: GrokBotUserMessageDelivery::Refused,
                refusal: Some(GrokBotHarnessRefusal {
                    failure_code: "FREE_TIER_BUSY".into(),
                    message: "synthetic rate limit".into(),
                }),
                ..Default::default()
            }));
    let refused = pool
        .execute_turn(&cfg, next.clone())
        .await
        .expect_err("synthetic refusal");
    assert_eq!(refused.error_class(), ErrorClass::RateLimited);
    assert_eq!(pool.resolve_worker(&cfg).warm_session_count(), 2);
    assert!(state.deleted_agent_ids.lock().unwrap().is_empty());
    *state.on_send.lock().unwrap() = handler;

    let mut stream_a2 = pool
        .execute_turn(&cfg, next)
        .await
        .expect("retry reuses original bot");
    assert!(stream_a2.reused_warm_session);
    assert_eq!(stream_a2.agent_id, stream_a.agent_id);
    assert_eq!(stream_a2.delta_start_index, 2);
    let ev_a2 = collect_turn_events(&mut stream_a2).await.expect("ev_a2");
    let text_a2: String = ev_a2
        .into_iter()
        .filter_map(|e| match e {
            GrokBotStreamEvent::TextDelta(t) => Some(t),
            _ => None,
        })
        .collect();
    assert_eq!(text_a2, "WARM:Followup A2");
    assert_eq!(state.create_temporal_count.load(Ordering::SeqCst), 2);

    // Hold the warm send while a keyed reset invalidates its checked-out lease.
    let entered = Arc::new(Notify::new());
    let entered_on_send = Arc::clone(&entered);
    let (release, held) = std::sync::mpsc::sync_channel(1);
    let held = Mutex::new(held);
    let expected_agent = stream_a2.agent_id.clone();
    let handler = state
        .on_send
        .lock()
        .unwrap()
        .replace(Arc::new(move |_, req| {
            assert_eq!(req.agent_id, expected_agent);
            entered_on_send.notify_one();
            held.lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(3))
                .expect("test releases mock send");
            SendGrokBotUserMessageResponse {
                dispatched: false,
                delivery: GrokBotUserMessageDelivery::Refused,
                ..Default::default()
            }
        }));
    let after_reset = GrokBotTurnRequest {
        previous_response_id: Some("resp_a2".into()),
        explicit_prompt_text: Some("Followup after reset".into()),
        system_instructions: Some("Sys".into()),
        ..Default::default()
    };
    let (refused, ()) = tokio::join!(pool.execute_turn(&cfg, after_reset.clone()), async {
        tokio::time::timeout(Duration::from_secs(3), entered.notified())
            .await
            .unwrap();
        pool.start_fresh_conversation(&cfg, Some("resp_a2"))
            .await
            .unwrap();
        release.send(()).unwrap();
    });
    assert!(matches!(
        refused,
        Err(GrokBotRuntimeError::MessageRefused { .. })
    ));
    assert_eq!(
        pool.resolve_worker(&cfg).warm_session_count(),
        1,
        "unrelated B survived; reset A did not return"
    );
    *state.on_send.lock().unwrap() = handler;
    let mut fresh = pool.execute_turn(&cfg, after_reset).await.unwrap();
    assert!(!fresh.reused_warm_session);
    assert_ne!(fresh.agent_id, stream_a2.agent_id);
    collect_turn_events(&mut fresh).await.unwrap();

    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let notified = state.delete_notify.notified();
            if state
                .deleted_agent_ids
                .lock()
                .unwrap()
                .contains(&stream_a2.agent_id)
            {
                break;
            }
            notified.await;
        }
    })
    .await
    .unwrap();
    pool.shutdown_all().await;
    let mut deleted = state.deleted_agent_ids.lock().unwrap().clone();
    let mut owned = vec![
        stream_a.agent_id.clone(),
        stream_b.agent_id.clone(),
        fresh.agent_id.clone(),
    ];
    deleted.sort();
    owned.sort();
    assert_eq!(
        deleted, owned,
        "the invalidated bot and both cached bots retire"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compact_allocates_fresh_bot_and_media_retention_preserves_warm_prefix_hash() {
    let state = MockServerState::new("tok_cmp", "tok_cmp_2");
    let base_url = spawn_mock_grok_bot_server(Arc::clone(&state)).await;

    let seq_counter = Arc::new(AtomicUsize::new(1));
    let seq_clone = Arc::clone(&seq_counter);
    *state.on_send.lock().unwrap() = Some(Arc::new(move |st, req| {
        let agent_id = req.agent_id;
        let mid = req.message_id;
        let row_seq = seq_clone.fetch_add(1, Ordering::SeqCst) as u64;
        let entry_id = format!("entry-cmp-{row_seq}");
        let tx = st.transcript_tx.lock().unwrap().clone().unwrap();
        let reply = format!("OK-{row_seq}");
        tokio::spawn(async move {
            let push = |payload: GrokBotTranscriptWatchPayload| {
                let frame = GrokBotTranscriptWatchFrame {
                    frame: Some(payload),
                };
                let _ = tx.send(encode_connect_proto_frame(&frame).unwrap());
            };
            push(GrokBotTranscriptWatchPayload::Rows(
                GrokBotTranscriptWatchRows {
                    agent_id: agent_id.clone(),
                    generation: 1,
                    entries: vec![GrokBotTranscriptEntry {
                        seq: row_seq,
                        entry_kind: "send-message".to_owned(),
                        body: Some(Bytes::from(
                            json!({
                                "id": entry_id,
                                "kind": "send-message",
                                "streaming": false,
                                "message": { "type": "text", "content": reply }
                            })
                            .to_string(),
                        )),
                        blob_hash: None,
                        updated_seq: row_seq,
                        entry_id: Some(entry_id),
                        body_omitted: false,
                        task_numbers: Vec::new(),
                    }],
                    deletes: Vec::new(),
                    replay: false,
                    session_id: String::new(),
                },
            ));
            push(GrokBotTranscriptWatchPayload::AgentState(
                GrokBotTranscriptWatchAgentState {
                    live: vec![GrokBotAgentLiveState {
                        agent_id,
                        session_id: String::new(),
                        is_running: false,
                        last_turn_settlement: Some(GrokBotTurnSettlement {
                            turn_id: format!("t-{row_seq}"),
                            outcome: "success".to_owned(),
                            settled_at_ms: 200,
                            client_nonce: mid,
                        }),
                        ..GrokBotAgentLiveState::default()
                    }],
                    snapshot: false,
                    client: Vec::new(),
                },
            ));
        });
        SendGrokBotUserMessageResponse {
            dispatched: true,
            mode: GrokBotTemporalHarnessMode::Live,
            delivery: GrokBotUserMessageDelivery::AcceptedTemporal,
            ..SendGrokBotUserMessageResponse::default()
        }
    }));

    let pool = GrokBotInstancePool::new();
    let cfg = build_vault_config(&base_url, "tok_cmp");

    // Turn 1: pre-retention history contains an older image + unstable harness time reminder.
    let img_part = CanonicalPart::ImageBase64 {
        media_type: "image/png".to_owned(),
        data: "iVBORw0KGgo=".to_owned(),
    };
    let turn1_msgs = vec![CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![
            CanonicalPart::Text(
                "<current_time_reminder>2026-12-08T01:00:00Z</current_time_reminder>\nInspect img"
                    .to_owned(),
            ),
            img_part.clone(),
        ],
    }];

    let mut s1 = pool
        .execute_turn(
            &cfg,
            GrokBotTurnRequest {
                model: "grok-bot-auto".to_owned(),
                response_id: Some("resp_1".to_owned()),
                system_instructions: Some("Harness sys".to_owned()),
                messages: turn1_msgs.clone(),
                ..GrokBotTurnRequest::default()
            },
        )
        .await
        .expect("turn 1");
    let agent_1 = s1.agent_id.clone();
    let _ = collect_turn_events(&mut s1).await.expect("ev1");

    // Turn 2: `outbound_messages` ages out the older image (simulating 11th image media_retention)
    // AND `<current_time_reminder>` changes, while pre-retention `messages` keeps the image.
    // Must STILL hit `WarmIdle` on the exact same `agent_1`!
    let turn2_pre_retention = vec![
        CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![
                CanonicalPart::Text(
                    "<current_time_reminder>2026-12-08T02:00:00Z</current_time_reminder>\nInspect img"
                        .to_owned(),
                ),
                img_part,
            ],
        },
        CanonicalMessage {
            role: CanonicalRole::Assistant,
            parts: vec![CanonicalPart::Text("OK-1".to_owned())],
        },
        CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::Text("Next question".to_owned())],
        },
    ];
    let mut turn2_outbound = turn2_pre_retention.clone();
    turn2_outbound[0].parts[1] = CanonicalPart::Text(
        "[Earlier image omitted by the gateway: only the 10 most recent attachments are forwarded.]"
            .to_owned(),
    );

    let mut s2 = pool
        .execute_turn(
            &cfg,
            GrokBotTurnRequest {
                model: "grok-bot-auto".to_owned(),
                previous_response_id: Some("resp_1".to_owned()),
                response_id: Some("resp_2".to_owned()),
                system_instructions: Some("Harness sys".to_owned()),
                messages: turn2_pre_retention,
                outbound_messages: Some(turn2_outbound),
                ..GrokBotTurnRequest::default()
            },
        )
        .await
        .expect("turn 2");
    assert!(
        s2.reused_warm_session,
        "media_retention on outbound_messages and unstable time reminder must never bust warm prefix hash"
    );
    assert_eq!(s2.agent_id, agent_1);
    let _ = collect_turn_events(&mut s2).await.expect("ev2");

    // Turn 3: `/compact` rewrites earlier turns while still passing `previous_response_id: Some("resp_2")`.
    // Must NOT blindly reuse `agent_1` — must cold-start a brand-new 1-to-1 `agent_2` and send
    // `<developer_instructions>` + exact compacted history!
    let mut s3 = pool
        .execute_turn(
            &cfg,
            GrokBotTurnRequest {
                model: "grok-bot-auto".to_owned(),
                previous_response_id: Some("resp_2".to_owned()),
                response_id: Some("resp_3".to_owned()),
                system_instructions: Some("Harness sys".to_owned()),
                messages: vec![
                    CanonicalMessage {
                        role: CanonicalRole::User,
                        parts: vec![CanonicalPart::Text("[COMPACTED SUMMARY]".to_owned())],
                    },
                    CanonicalMessage {
                        role: CanonicalRole::Assistant,
                        parts: vec![CanonicalPart::Text("Understood.".to_owned())],
                    },
                    CanonicalMessage {
                        role: CanonicalRole::User,
                        parts: vec![CanonicalPart::Text("Continue after compact".to_owned())],
                    },
                    CanonicalMessage {
                        role: CanonicalRole::User,
                        parts: vec![CanonicalPart::Text("Extra turn".to_owned())],
                    },
                ],
                ..GrokBotTurnRequest::default()
            },
        )
        .await
        .expect("turn 3 post-compact");
    assert!(
        !s3.reused_warm_session,
        "rewritten/compacted prefix must reject warm reuse even when previous_response_id matches"
    );
    assert_ne!(
        s3.agent_id, agent_1,
        "post-/compact session must allocate a brand-new 1-to-1 agent_id"
    );
    let _ = collect_turn_events(&mut s3).await.expect("ev3");

    {
        let sent = state.sent_messages.lock().unwrap();
        assert_eq!(sent.len(), 3);
        assert_eq!(sent[1].agent_id, agent_1);
        assert_eq!(sent[1].text, "Next question");
        assert_eq!(sent[2].agent_id, s3.agent_id);
        assert!(sent[2].text.contains("<developer_instructions>"));
        assert!(sent[2].text.contains("[COMPACTED SUMMARY]"));
        assert!(sent[2].text.contains("Continue after compact"));
    }

    pool.shutdown_all().await;
}

#[tokio::test]
async fn failed_auxiliary_allocation_never_ensures_the_main_bot() {
    let state = MockServerState::new("test", "test2");
    state.disable_temporal.store(true, Ordering::SeqCst);
    let url = spawn_mock_grok_bot_server(Arc::clone(&state)).await;
    let cfg = build_vault_config(&url, "test");
    let pool = GrokBotInstancePool::new();
    for ephemeral in [true, false] {
        let result = pool
            .execute_turn(
                &cfg,
                GrokBotTurnRequest {
                    ephemeral,
                    explicit_prompt_text: Some("hello".into()),
                    ..Default::default()
                },
            )
            .await;
        assert!(result.is_err());
        assert_eq!(
            state.default_requests.load(Ordering::SeqCst),
            usize::from(!ephemeral)
        );
    }
    assert!(state.sent_messages.lock().unwrap().is_empty());
    pool.shutdown_all().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pinned_agent_id_stays_visible_never_deleted_and_isolates_ephemeral_titles() {
    let state = MockServerState::new("tok_pin", "tok_pin_2");
    let base_url = spawn_mock_grok_bot_server(Arc::clone(&state)).await;

    let seq_counter = Arc::new(AtomicUsize::new(1));
    let seq_clone = Arc::clone(&seq_counter);
    *state.on_send.lock().unwrap() = Some(Arc::new(move |st, req| {
        let agent_id = req.agent_id;
        let mid = req.message_id;
        let row_seq = seq_clone.fetch_add(1, Ordering::SeqCst) as u64;
        let entry_id = format!("entry-pin-{row_seq}");
        let tx = st.transcript_tx.lock().unwrap().clone().unwrap();
        let reply = format!("PIN-REPLY-{row_seq}");
        tokio::spawn(async move {
            let push = |payload: GrokBotTranscriptWatchPayload| {
                let frame = GrokBotTranscriptWatchFrame {
                    frame: Some(payload),
                };
                let _ = tx.send(encode_connect_proto_frame(&frame).unwrap());
            };
            push(GrokBotTranscriptWatchPayload::Rows(
                GrokBotTranscriptWatchRows {
                    agent_id: agent_id.clone(),
                    generation: 1,
                    entries: vec![GrokBotTranscriptEntry {
                        seq: row_seq,
                        entry_kind: "send-message".to_owned(),
                        body: Some(Bytes::from(
                            json!({
                                "id": entry_id,
                                "kind": "send-message",
                                "streaming": false,
                                "message": { "type": "text", "content": reply }
                            })
                            .to_string(),
                        )),
                        blob_hash: None,
                        updated_seq: row_seq,
                        entry_id: Some(entry_id),
                        body_omitted: false,
                        task_numbers: Vec::new(),
                    }],
                    deletes: Vec::new(),
                    replay: false,
                    session_id: String::new(),
                },
            ));
            push(GrokBotTranscriptWatchPayload::AgentState(
                GrokBotTranscriptWatchAgentState {
                    live: vec![GrokBotAgentLiveState {
                        agent_id,
                        session_id: String::new(),
                        is_running: false,
                        last_turn_settlement: Some(GrokBotTurnSettlement {
                            turn_id: format!("t-{row_seq}"),
                            outcome: "success".to_owned(),
                            settled_at_ms: 200,
                            client_nonce: mid,
                        }),
                        ..GrokBotAgentLiveState::default()
                    }],
                    snapshot: false,
                    client: Vec::new(),
                },
            ));
        });
        SendGrokBotUserMessageResponse {
            dispatched: true,
            mode: GrokBotTemporalHarnessMode::Live,
            delivery: GrokBotUserMessageDelivery::AcceptedTemporal,
            ..SendGrokBotUserMessageResponse::default()
        }
    }));

    let pool = GrokBotInstancePool::new();
    let cfg =
        build_vault_config(&base_url, "tok_pin").with_pinned_agent_id("user-pinned-bot-42", false);

    // 1. Primary turn binds directly to `user-pinned-bot-42` without hiding or creating a bot.
    let mut primary = pool
        .execute_turn(
            &cfg,
            GrokBotTurnRequest {
                model: "grok-bot-auto".to_owned(),
                response_id: Some("resp_pin_1".to_owned()),
                messages: vec![CanonicalMessage {
                    role: CanonicalRole::User,
                    parts: vec![CanonicalPart::Text("Hello pinned".to_owned())],
                }],
                ..GrokBotTurnRequest::default()
            },
        )
        .await
        .expect("primary pinned turn");
    assert_eq!(primary.agent_id, "user-pinned-bot-42");
    let _ = collect_turn_events(&mut primary).await.expect("ev primary");
    assert_eq!(state.create_temporal_count.load(Ordering::SeqCst), 0);
    assert!(
        state.hide_state_requests.lock().unwrap().is_empty(),
        "user-pinned bot must stay visible in Grok Bot.app sidebar unless hidden_from_sidebar=true"
    );

    // 2. Ephemeral auxiliary title turn allocates an isolated hidden bot and deletes it afterwards!
    let delete_notified = state.delete_notify.notified();
    let mut aux = pool
        .execute_turn(
            &cfg,
            GrokBotTurnRequest {
                model: "grok-bot-auto".to_owned(),
                ephemeral: true,
                messages: vec![CanonicalMessage {
                    role: CanonicalRole::User,
                    parts: vec![CanonicalPart::Text("Generate 3-word title".to_owned())],
                }],
                ..GrokBotTurnRequest::default()
            },
        )
        .await
        .expect("ephemeral title turn");
    let aux_agent_id = aux.agent_id.clone();
    assert_ne!(
        aux_agent_id, "user-pinned-bot-42",
        "ephemeral title turns must NEVER pollute a user-pinned bot"
    );
    let _ = collect_turn_events(&mut aux).await.expect("ev aux");

    tokio::time::timeout(Duration::from_secs(3), delete_notified)
        .await
        .expect("ephemeral bot must be retired via DeleteGrokBotAgent");

    let resume = |model: &str, previous: &str, next: &str| GrokBotTurnRequest {
        model: model.to_owned(),
        previous_response_id: Some(previous.to_owned()),
        response_id: Some(next.to_owned()),
        explicit_prompt_text: Some("Continue pinned".to_owned()),
        ..GrokBotTurnRequest::default()
    };
    let mut concrete = pool
        .execute_turn(&cfg, resume("grok-4.7", "resp_pin_1", "resp_pin_2"))
        .await
        .expect("set concrete model");
    assert!(concrete.reused_warm_session);
    collect_turn_events(&mut concrete)
        .await
        .expect("concrete turn");
    assert_eq!(state.preference_requests.lock().unwrap().len(), 1);
    let sent_before = state.sent_messages.lock().unwrap().len();

    let refused = pool
        .execute_turn(&cfg, resume("grok-bot-auto", "resp_pin_2", "refused"))
        .await
        .expect_err("confirmed override cannot be cleared by this worker");
    assert!(matches!(refused, GrokBotRuntimeError::AutoModelOverride));
    assert_eq!(state.preference_requests.lock().unwrap().len(), 1);
    assert_eq!(state.sent_messages.lock().unwrap().len(), sent_before);

    let mut retried = pool
        .execute_turn(&cfg, resume("grok-4.7", "resp_pin_2", "resp_pin_3"))
        .await
        .expect("original warm turn stays available");
    assert!(retried.reused_warm_session);
    assert_eq!(retried.session_id, concrete.session_id);
    collect_turn_events(&mut retried)
        .await
        .expect("resume concrete model");

    // Clearing warm sessions must NEVER delete `user-pinned-bot-42`!
    let worker = pool.resolve_worker(&cfg);
    assert_eq!(worker.clear_warm_sessions(), 1);
    tokio::time::sleep(Duration::from_millis(40)).await;
    {
        let deleted = state.deleted_agent_ids.lock().unwrap();
        assert_eq!(deleted.as_slice(), &[aux_agent_id]);
        assert!(!deleted.iter().any(|id| id == "user-pinned-bot-42"));
    }

    pool.shutdown_all().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_mcp_plugin_attachment_omits_xml_tool_catalog_when_supported() {
    let state = MockServerState::new("tok_nmcp", "tok_nmcp_2");
    state.allow_agent_plugins.store(true, Ordering::SeqCst);
    let base_url = spawn_mock_grok_bot_server(Arc::clone(&state)).await;

    *state.on_send.lock().unwrap() = Some(Arc::new(move |st, req| {
        let agent_id = req.agent_id;
        let mid = req.message_id;
        let tx = st.transcript_tx.lock().unwrap().clone().unwrap();
        tokio::spawn(async move {
            let push = |payload: GrokBotTranscriptWatchPayload| {
                let frame = GrokBotTranscriptWatchFrame {
                    frame: Some(payload),
                };
                let _ = tx.send(encode_connect_proto_frame(&frame).unwrap());
            };
            push(GrokBotTranscriptWatchPayload::Rows(
                GrokBotTranscriptWatchRows {
                    agent_id: agent_id.clone(),
                    generation: 1,
                    entries: vec![GrokBotTranscriptEntry {
                        seq: 1,
                        entry_kind: "send-message".to_owned(),
                        body: Some(Bytes::from(
                            json!({
                                "id": "e1",
                                "kind": "send-message",
                                "streaming": false,
                                "message": { "type": "text", "content": "MCP_OK" }
                            })
                            .to_string(),
                        )),
                        blob_hash: None,
                        updated_seq: 1,
                        entry_id: Some("e1".to_owned()),
                        body_omitted: false,
                        task_numbers: Vec::new(),
                    }],
                    deletes: Vec::new(),
                    replay: false,
                    session_id: String::new(),
                },
            ));
            push(GrokBotTranscriptWatchPayload::AgentState(
                GrokBotTranscriptWatchAgentState {
                    live: vec![GrokBotAgentLiveState {
                        agent_id,
                        session_id: String::new(),
                        is_running: false,
                        last_turn_settlement: Some(GrokBotTurnSettlement {
                            turn_id: "t-1".to_owned(),
                            outcome: "success".to_owned(),
                            settled_at_ms: 200,
                            client_nonce: mid,
                        }),
                        ..GrokBotAgentLiveState::default()
                    }],
                    snapshot: false,
                    client: Vec::new(),
                },
            ));
        });
        SendGrokBotUserMessageResponse {
            dispatched: true,
            mode: GrokBotTemporalHarnessMode::Live,
            delivery: GrokBotUserMessageDelivery::AcceptedTemporal,
            ..SendGrokBotUserMessageResponse::default()
        }
    }));

    let pool = GrokBotInstancePool::new();
    let cfg = build_vault_config(&base_url, "tok_nmcp");

    let mut stream = pool
        .execute_turn(
            &cfg,
            GrokBotTurnRequest {
                model: "grok-bot-auto".to_owned(),
                messages: vec![CanonicalMessage {
                    role: CanonicalRole::User,
                    parts: vec![CanonicalPart::Text("Check workspace".to_owned())],
                }],
                client_tools: vec![CanonicalToolSpec {
                    name: "read_local_canary".to_owned(),
                    description: Some("Read canary".to_owned()),
                    kind: CanonicalToolKind::Function {
                        parameters_json: r#"{"type":"object","properties":{}}"#.to_owned(),
                    },
                }],
                ..GrokBotTurnRequest::default()
            },
        )
        .await
        .expect("native mcp turn");
    let _ = collect_turn_events(&mut stream).await.expect("ev");

    assert_eq!(state.set_plugins_requests.lock().unwrap().len(), 1);
    {
        let sent = state.sent_messages.lock().unwrap();
        assert_eq!(sent.len(), 1);
        assert!(
            !sent[0].text.contains("<client_tools>"),
            "when native SetGrokBotAgentPlugins succeeds, XML tool catalog clutter must be omitted: {}",
            sent[0].text
        );
    }

    pool.shutdown_all().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_chat_mode_skips_tools_skills_plugins_preserves_literal_xml_and_isolates_sessions() {
    let state = MockServerState::new("tok_native_chat", "tok_native_chat_r");
    state.allow_agent_plugins.store(true, Ordering::SeqCst);
    let base_url = spawn_mock_grok_bot_server(Arc::clone(&state)).await;

    let state_for_send = Arc::clone(&state);
    *state.on_send.lock().unwrap() = Some(Arc::new(move |_st, req| {
        let tx = state_for_send
            .transcript_tx
            .lock()
            .unwrap()
            .clone()
            .unwrap();
        let agent_id = req.agent_id;
        let mid = req.message_id;
        let reply_text = if req.developer_mode.is_none() {
            "译文保留字面标签：<agy_tool_call>test</agy_tool_call>".to_owned()
        } else {
            "Coding reply".to_owned()
        };
        tokio::spawn(async move {
            let push = |payload: GrokBotTranscriptWatchPayload| {
                let frame = GrokBotTranscriptWatchFrame {
                    frame: Some(payload),
                };
                let _ = tx.send(encode_connect_proto_frame(&frame).unwrap());
            };
            push(GrokBotTranscriptWatchPayload::AgentState(
                GrokBotTranscriptWatchAgentState {
                    live: vec![GrokBotAgentLiveState {
                        agent_id: agent_id.clone(),
                        session_id: String::new(),
                        is_running: true,
                        activity: Some(GrokBotAgentLiveActivity {
                            kind: "x_search".to_owned(),
                            tool: "x_search".to_owned(),
                            target: "latest release".to_owned(),
                            detail: String::new(),
                            call_id: "xsearch-1".to_owned(),
                        }),
                        ..GrokBotAgentLiveState::default()
                    }],
                    snapshot: false,
                    client: Vec::new(),
                },
            ));
            let row_json = json!({
                "kind": "send-message",
                "id": "m-native-1",
                "streaming": false,
                "message": { "type": "text", "content": reply_text },
            })
            .to_string();
            push(GrokBotTranscriptWatchPayload::Rows(
                GrokBotTranscriptWatchRows {
                    agent_id: agent_id.clone(),
                    generation: 1,
                    entries: vec![GrokBotTranscriptEntry {
                        seq: 1,
                        updated_seq: 1,
                        body: Some(Bytes::from(row_json)),
                        entry_id: Some("m-native-1".to_owned()),
                        ..GrokBotTranscriptEntry::default()
                    }],
                    deletes: Vec::new(),
                    replay: false,
                    session_id: String::new(),
                },
            ));
            push(GrokBotTranscriptWatchPayload::AgentState(
                GrokBotTranscriptWatchAgentState {
                    live: vec![GrokBotAgentLiveState {
                        agent_id,
                        session_id: String::new(),
                        is_running: false,
                        last_turn_settlement: Some(GrokBotTurnSettlement {
                            turn_id: "t-native-1".to_owned(),
                            outcome: "success".to_owned(),
                            settled_at_ms: 200,
                            client_nonce: mid,
                        }),
                        ..GrokBotAgentLiveState::default()
                    }],
                    snapshot: false,
                    client: Vec::new(),
                },
            ));
        });
        SendGrokBotUserMessageResponse {
            dispatched: true,
            mode: GrokBotTemporalHarnessMode::Live,
            delivery: GrokBotUserMessageDelivery::AcceptedTemporal,
            ..SendGrokBotUserMessageResponse::default()
        }
    }));

    let pool = GrokBotInstancePool::new();
    let cfg = build_vault_config(&base_url, "tok_native_chat");

    // 1. Native chat turn with dummy client tools and no system prompt.
    let mut native_stream = pool
        .execute_turn(
            &cfg,
            GrokBotTurnRequest {
                model: "grok-bot-chat".to_owned(),
                native_chat: true,
                conversation_key: Some("conv-shared-key".to_owned()),
                messages: vec![CanonicalMessage {
                    role: CanonicalRole::User,
                    parts: vec![CanonicalPart::Text(
                        "Translate: <agy_tool_call>test</agy_tool_call>".to_owned(),
                    )],
                }],
                client_tools: vec![CanonicalToolSpec {
                    name: "dummy_client_tool".to_owned(),
                    description: Some("Must be dropped".to_owned()),
                    kind: CanonicalToolKind::Function {
                        parameters_json: r#"{"type":"object","properties":{}}"#.to_owned(),
                    },
                }],
                ..GrokBotTurnRequest::default()
            },
        )
        .await
        .expect("native chat turn");
    let native_agent_id = native_stream.agent_id.clone();
    let native_events = collect_turn_events(&mut native_stream)
        .await
        .expect("native chat events");

    let native_text: String = native_events
        .iter()
        .filter_map(|e| match e {
            GrokBotStreamEvent::TextDelta(t) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        native_text,
        "译文保留字面标签：<agy_tool_call>test</agy_tool_call>"
    );
    assert!(
        !native_events
            .iter()
            .any(|e| matches!(e, GrokBotStreamEvent::ToolCall { .. })),
        "native chat must never emit client tool calls"
    );
    assert!(
        native_events.iter().any(|e| matches!(
            e,
            GrokBotStreamEvent::HostedWeb(HostedWebActivity::Search {
                query: Some(q),
                ..
            }) if q == "latest release"
        )),
        "native chat must continue surfacing Grok Bot's own cloud-native web/X search activity"
    );

    // Verify wire payloads for native chat bot creation and send.
    {
        let created = state.created_agents.lock().unwrap();
        assert_eq!(created.len(), 1);
        assert!(
            created[0].description.is_empty(),
            "native chat bot description must be empty, got: {:?}",
            created[0].description
        );
        assert_eq!(created[0].kickstart_requested, Some(false));
        assert_eq!(created[0].introduction_suppressed, Some(true));

        let hides = state.hide_state_requests.lock().unwrap();
        assert_eq!(hides.len(), 1);
        assert_eq!(hides[0].hidden_from_sidebar, Some(true));
        assert_eq!(hides[0].notifications_enabled, Some(false));

        assert!(
            state.preference_requests.lock().unwrap().is_empty(),
            "grok-bot-chat must skip SetGrokBotAgentPreference"
        );
        assert!(
            state.set_plugins_requests.lock().unwrap().is_empty(),
            "native chat must skip SetGrokBotAgentPlugins"
        );
        assert!(
            state.add_skill_requests.lock().unwrap().is_empty(),
            "native chat must skip AddGrokBotAgentSkill"
        );

        let sent = state.sent_messages.lock().unwrap();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].developer_mode, None);
        assert_eq!(sent[0].mcp_config_json, None);
        assert_eq!(sent[0].machine_id, None);
        assert!(sent[0].rendered_card_kinds.is_empty());
        assert_eq!(
            sent[0].text, "Translate: <agy_tool_call>test</agy_tool_call>",
            "prompt with no caller system instructions must be verbatim with zero XML wrappers"
        );
    }

    // 2. A coding-harness turn (`grok-bot-auto`, `native_chat: false`) with identical history &
    //    `conversation_key` must NOT reuse the native chat warm session / `agent_id`.
    let mut coding_stream = pool
        .execute_turn(
            &cfg,
            GrokBotTurnRequest {
                model: "grok-bot-auto".to_owned(),
                native_chat: false,
                conversation_key: Some("conv-shared-key".to_owned()),
                messages: vec![
                    CanonicalMessage {
                        role: CanonicalRole::User,
                        parts: vec![CanonicalPart::Text(
                            "Translate: <agy_tool_call>test</agy_tool_call>".to_owned(),
                        )],
                    },
                    CanonicalMessage {
                        role: CanonicalRole::Assistant,
                        parts: vec![CanonicalPart::Text(native_text)],
                    },
                    CanonicalMessage {
                        role: CanonicalRole::User,
                        parts: vec![CanonicalPart::Text("Next turn".to_owned())],
                    },
                ],
                ..GrokBotTurnRequest::default()
            },
        )
        .await
        .expect("coding turn");
    assert!(
        !coding_stream.reused_warm_session,
        "grok-bot-auto must never reuse a grok-bot-chat warm session"
    );
    assert_ne!(
        coding_stream.agent_id, native_agent_id,
        "grok-bot-auto must allocate a distinct agent_id from grok-bot-chat"
    );
    let _ = collect_turn_events(&mut coding_stream)
        .await
        .expect("coding events");

    {
        let created = state.created_agents.lock().unwrap();
        assert_eq!(created.len(), 2);
        assert!(
            !created[1].description.is_empty(),
            "coding bot keeps its harness description"
        );
        assert_eq!(state.add_skill_requests.lock().unwrap().len(), 1);
        let sent = state.sent_messages.lock().unwrap();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[1].developer_mode, Some(true));
        assert!(sent[1].machine_id.is_some());
    }

    pool.shutdown_all().await;
}
