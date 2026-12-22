//! A loopback Grok Bot server for tests: the RPCs liftgate uses, a bot that answers each
//! message as scripted, and a record of what liftgate sent.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use liftgate_grok_bot_proto::{
    desktop_mcp::{MCP_SERVER_ID, session_of},
    encode_frame,
    messages::{
        Agent, AgentLiveState, AgentStateFrame, CreateAgentResponse, DeleteAgentRequest,
        DesktopMcpOpFrame, Empty, GetRuntimeCapabilitiesResponse, GetSandAccessStatusResponse,
        GetSandUsageStatusResponse, IssueCredentialResponse, ListTranscriptEntriesRequest,
        ListTranscriptEntriesResponse, PendingRequests, PollUserComputerResponse,
        QueuedUserComputerRequest, ReplyPreview, RuntimeCapabilities, SandAccessState,
        SendUserMessageRequest, SendUserMessageResponse, SubmitUserComputerResponsesRequest,
        SubmitUserComputerResponsesResponse, TranscriptEntry, TranscriptRows, TranscriptWatchFrame,
        TranscriptWatchPayload, TurnSettlement, UserComputerEvent, UserComputerEventPayload,
        UserComputerRequestFrame, UserComputerRequestPayload, UserComputerResponseFrame,
        UserMessageDelivery,
    },
};
use liftgate_provider_chat::XmlFraming;
use liftgate_types::provider::ProviderId;
use prost::Message;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;

use crate::config::GrokBotInstanceConfig;

/// How the bot answers one message.
#[derive(Clone, Debug)]
pub enum Reply {
    Text(String),
    /// Settlement arrives, but the watch misses the message. Only a transcript read has it.
    TranscriptOnly(String),
    /// The preview is the only text delivered before settlement.
    PreviewOnly(String),
    /// Calls a harness tool over desktop MCP, then answers `then` once it gets the result.
    ToolCall {
        name: String,
        args: Value,
        then: String,
    },
    /// A normal message, then an XML call preview whose final row arrives only on readback.
    XmlReply {
        first: String,
        template: String,
    },
}

/// A running mock; stops when dropped.
pub struct MockGrokBot {
    pub url: String,
    state: Arc<State>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for MockGrokBot {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Default)]
struct State {
    replies: Mutex<Vec<Reply>>,
    last_row: Mutex<Option<(String, TranscriptEntry)>>,
    sent: Mutex<Vec<SendUserMessageRequest>>,
    submitted: Mutex<Vec<UserComputerResponseFrame>>,
    deleted: Mutex<Vec<String>>,
    created: AtomicU64,
    seq: AtomicU64,
    plugins_unimplemented: AtomicBool,
    refuse_with: Mutex<Option<String>>,
    queue: Mutex<Vec<QueuedUserComputerRequest>>,
    /// Waiting tool calls by request id: the bot and the message they belong to.
    waiting: Mutex<HashMap<String, (String, String, String)>>,
    transcripts: Mutex<Option<broadcast::Sender<TranscriptWatchFrame>>>,
    computer: Mutex<Option<broadcast::Sender<UserComputerEvent>>>,
}

impl MockGrokBot {
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let url = format!("http://{}", listener.local_addr().expect("local addr"));
        let state = Arc::new(State::default());
        *state.transcripts.lock().expect("lock") = Some(broadcast::channel(256).0);
        *state.computer.lock().expect("lock") = Some(broadcast::channel(64).0);
        let serving = Arc::clone(&state);
        let task = tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                tokio::spawn(serve(socket, Arc::clone(&serving)));
            }
        });
        Self { url, state, task }
    }

    /// An instance signed in with a stored token, talking to this mock.
    #[must_use]
    pub fn config(&self, id: &str) -> GrokBotInstanceConfig {
        GrokBotInstanceConfig {
            instance_id: ProviderId::try_new(id).expect("valid instance id"),
            endpoint: self.url.clone(),
            auth_source: liftgate_grok_bot_auth::GrokBotAuthSource::Vault {
                raw_value: "test-access-token".to_owned(),
            },
            proxy: None,
            force_direct_proxy: false,
            timezone: None,
        }
    }

    /// Queues the bot's answers to the next messages, in order.
    pub fn reply(&self, replies: impl IntoIterator<Item = Reply>) {
        self.state.replies.lock().expect("lock").extend(replies);
    }

    /// Makes `SetGrokBotAgentPlugins` unimplemented, as for accounts without desktop MCP.
    pub fn without_plugins(&self) {
        self.state
            .plugins_unimplemented
            .store(true, Ordering::Release);
    }

    /// Refuses the next messages with `failure_code`.
    pub fn refuse(&self, failure_code: &str) {
        *self.state.refuse_with.lock().expect("lock") = Some(failure_code.to_owned());
    }

    pub fn sent(&self) -> Vec<SendUserMessageRequest> {
        self.state.sent.lock().expect("lock").clone()
    }

    pub fn submitted(&self) -> Vec<UserComputerResponseFrame> {
        self.state.submitted.lock().expect("lock").clone()
    }

    pub fn deleted(&self) -> Vec<String> {
        self.state.deleted.lock().expect("lock").clone()
    }

    pub fn bots_created(&self) -> u64 {
        self.state.created.load(Ordering::Acquire)
    }
}

struct Request {
    path: String,
    body: Vec<u8>,
}

async fn read_request(stream: &mut BufReader<TcpStream>) -> Option<Request> {
    let mut line = String::new();
    stream.read_line(&mut line).await.ok()?;
    let path = line.split_whitespace().nth(1)?.to_owned();
    let mut len = 0usize;
    loop {
        let mut header = String::new();
        if stream.read_line(&mut header).await.ok()? == 0 || header.trim().is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.trim().eq_ignore_ascii_case("content-length")
        {
            len = value.trim().parse().ok()?;
        }
    }
    let mut body = vec![0; len];
    stream.read_exact(&mut body).await.ok()?;
    Some(Request { path, body })
}

async fn respond(stream: &mut BufReader<TcpStream>, status: u16, content_type: &str, body: &[u8]) {
    let head = format!(
        "HTTP/1.1 {status} X\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(body).await;
    let _ = stream.flush().await;
}

async fn unary(stream: &mut BufReader<TcpStream>, msg: &impl Message) {
    respond(stream, 200, "application/proto", &msg.encode_to_vec()).await;
}

/// Streams every message `rx` gets, after `first`, until the client goes away.
async fn stream_frames<M: Message + Clone>(
    stream: &mut BufReader<TcpStream>,
    first: M,
    mut rx: broadcast::Receiver<M>,
) {
    let head = "HTTP/1.1 200 OK\r\nContent-Type: application/connect+proto\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
    if stream.write_all(head.as_bytes()).await.is_err() {
        return;
    }
    let mut next = Some(first);
    loop {
        let msg = match next.take() {
            Some(msg) => msg,
            None => match rx.recv().await {
                Ok(msg) => msg,
                Err(_) => return,
            },
        };
        let Ok(frame) = encode_frame(&msg) else {
            return;
        };
        let chunk = [
            format!("{:X}\r\n", frame.len()).into_bytes(),
            frame.to_vec(),
            b"\r\n".to_vec(),
        ]
        .concat();
        if stream.write_all(&chunk).await.is_err() || stream.flush().await.is_err() {
            return;
        }
    }
}

async fn serve(socket: TcpStream, state: Arc<State>) {
    let mut stream = BufReader::new(socket);
    let Some(req) = read_request(&mut stream).await else {
        return;
    };
    let method = req.path.rsplit('/').next().unwrap_or_default().to_owned();
    match method.as_str() {
        "GetGrokBotRuntimeCapabilities" => {
            let caps = RuntimeCapabilities {
                temporal_creation_enabled: true,
            };
            unary(
                &mut stream,
                &GetRuntimeCapabilitiesResponse {
                    capabilities: Some(caps),
                },
            )
            .await;
        }
        "CreateGrokBotTemporalAgent" | "CreateGrokBotAgent" => {
            let n = state.created.fetch_add(1, Ordering::AcqRel) + 1;
            let agent = Agent {
                id: String::new(),
                agent_id: format!("bot-{n}"),
            };
            unary(&mut stream, &CreateAgentResponse { agent: Some(agent) }).await;
        }
        "SetGrokBotAgentPlugins" if state.plugins_unimplemented.load(Ordering::Acquire) => {
            let body = br#"{"code":"unimplemented","message":"plugins are not available"}"#;
            respond(&mut stream, 501, "application/json", body).await;
        }
        "ListGrokBotTranscriptEntries" => {
            let Ok(list) = ListTranscriptEntriesRequest::decode(req.body.as_slice()) else {
                return respond(&mut stream, 400, "application/json", b"{}").await;
            };
            let entries = state
                .last_row
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .filter(|(id, _)| *id == list.agent_id)
                .map(|(_, entry)| entry.clone())
                .collect();
            unary(
                &mut stream,
                &ListTranscriptEntriesResponse {
                    entries,
                    generation: 1,
                },
            )
            .await;
        }
        "DeleteGrokBotAgent" => {
            if let Ok(req) = DeleteAgentRequest::decode(req.body.as_slice()) {
                state.deleted.lock().expect("lock").push(req.id);
            }
            unary(&mut stream, &Empty {}).await;
        }
        "SendGrokBotUserMessage" => {
            let Ok(msg) = SendUserMessageRequest::decode(req.body.as_slice()) else {
                return respond(&mut stream, 400, "application/json", b"{}").await;
            };
            state.sent.lock().expect("lock").push(msg.clone());
            let refusal_code = state.refuse_with.lock().expect("lock").clone();
            if let Some(code) = refusal_code {
                let refusal = liftgate_grok_bot_proto::messages::HarnessRefusal {
                    failure_code: code,
                    message: String::new(),
                };
                let resp = SendUserMessageResponse {
                    delivery: UserMessageDelivery::Refused.into(),
                    refusal: Some(refusal),
                };
                return unary(&mut stream, &resp).await;
            }
            let resp = SendUserMessageResponse {
                delivery: UserMessageDelivery::AcceptedTemporal.into(),
                refusal: None,
            };
            unary(&mut stream, &resp).await;
            let reply = {
                let mut replies = state.replies.lock().expect("lock");
                (!replies.is_empty()).then(|| replies.remove(0))
            };
            if let Some(reply) = reply {
                answer(&state, &msg, reply);
            }
        }
        "SubmitGrokBotUserComputerResponses" => {
            let Ok(submit) = SubmitUserComputerResponsesRequest::decode(req.body.as_slice()) else {
                return;
            };
            let accepted_count = u32::try_from(submit.frames.len()).unwrap_or(u32::MAX);
            unary(
                &mut stream,
                &SubmitUserComputerResponsesResponse { accepted_count },
            )
            .await;
            for frame in submit.frames {
                let waiting = state
                    .waiting
                    .lock()
                    .expect("lock")
                    .remove(&frame.request_id);
                state.submitted.lock().expect("lock").push(frame);
                if let Some((agent_id, nonce, then)) = waiting {
                    finish_reply(&state, &agent_id, &nonce, &then);
                }
            }
        }
        "WatchGrokBotTranscripts" => {
            let rx = state
                .transcripts
                .lock()
                .expect("lock")
                .as_ref()
                .map(broadcast::Sender::subscribe);
            let Some(rx) = rx else {
                return;
            };
            let connected = TranscriptWatchFrame {
                frame: Some(TranscriptWatchPayload::Connected(Empty {})),
            };
            stream_frames(&mut stream, connected, rx).await;
        }
        "IssueGrokBotUserComputerCredential" => {
            unary(
                &mut stream,
                &IssueCredentialResponse {
                    credential: "credential".to_owned(),
                },
            )
            .await;
        }
        "WatchGrokBotUserComputerRequests" => {
            let rx = state
                .computer
                .lock()
                .expect("lock")
                .as_ref()
                .map(broadcast::Sender::subscribe);
            let Some(rx) = rx else {
                return;
            };
            let connected = UserComputerEvent {
                event: Some(UserComputerEventPayload::Connected(PendingRequests {
                    pending_request_count: 0,
                })),
            };
            stream_frames(&mut stream, connected, rx).await;
        }
        "PollGrokBotUserComputerRequests" => {
            let requests = std::mem::take(&mut *state.queue.lock().expect("lock"));
            unary(&mut stream, &PollUserComputerResponse { requests }).await;
        }
        "GetSandAccessStatus" => {
            let access = GetSandAccessStatusResponse {
                state: SandAccessState::Granted.into(),
                block_reason: 0,
                unified_access_paywall: None,
            };
            unary(&mut stream, &access).await;
        }
        "GetSandUsageStatus" => {
            let usage = GetSandUsageStatusResponse {
                usage_percent: Some(25.0),
                grok_plan_label: Some("SuperGrok".to_owned()),
                has_available_usage: true,
                ..GetSandUsageStatusResponse::default()
            };
            unary(&mut stream, &usage).await;
        }
        "SetGrokBotAgentClientState"
        | "AddGrokBotAgentSkill"
        | "SetGrokBotAgentPlugins"
        | "InterruptGrokBotAgentRun"
        | "WithdrawGrokBotUserComputerPresence" => unary(&mut stream, &Empty {}).await,
        _ => {
            respond(
                &mut stream,
                404,
                "application/json",
                br#"{"code":"unimplemented"}"#,
            )
            .await
        }
    }
}

fn transcript(state: &State, payload: TranscriptWatchPayload) {
    if let Some(tx) = state.transcripts.lock().expect("lock").as_ref() {
        let _ = tx.send(TranscriptWatchFrame {
            frame: Some(payload),
        });
    }
}

fn live(agent_id: &str, running: bool, nonce: Option<&str>) -> TranscriptWatchPayload {
    TranscriptWatchPayload::AgentState(AgentStateFrame {
        live: vec![AgentLiveState {
            agent_id: agent_id.to_owned(),
            is_running: running,
            last_turn_settlement: nonce.map(|n| TurnSettlement {
                client_nonce: n.to_owned(),
            }),
            ..AgentLiveState::default()
        }],
    })
}

fn answer(state: &State, msg: &SendUserMessageRequest, reply: Reply) {
    let agent_id = msg.agent_id.as_str();
    transcript(state, live(agent_id, true, None));
    match reply {
        Reply::Text(text) => finish_reply(state, agent_id, &msg.message_id, &text),
        Reply::TranscriptOnly(text) => {
            transcript_reply(state, agent_id, &msg.message_id, &text, false);
        }
        Reply::PreviewOnly(text) => {
            transcript(
                state,
                TranscriptWatchPayload::ReplyPreview(ReplyPreview {
                    agent_id: agent_id.to_owned(),
                    entry_id: format!("partial-{}", msg.message_id),
                    seq: 1,
                    text,
                    ..Default::default()
                }),
            );
            transcript(state, live(agent_id, false, Some(&msg.message_id)));
        }
        Reply::XmlReply { first, template } => {
            watch_reply(state, agent_id, &first);
            let session = msg
                .mcp_config_json
                .as_deref()
                .and_then(|cfg| serde_json::from_str::<Value>(cfg).ok())
                .and_then(|cfg| session_of(&cfg["mcpServers"][MCP_SERVER_ID]).map(str::to_owned))
                .unwrap_or_default();
            let text = template.replace("$nonce", XmlFraming::of_session(&session).nonce());
            transcript_reply(state, agent_id, &msg.message_id, &text, true);
        }
        Reply::ToolCall { name, args, then } => {
            let n = state.seq.fetch_add(1, Ordering::AcqRel) + 1;
            let request_id = format!("req-{n}");
            let server = msg
                .mcp_config_json
                .as_deref()
                .and_then(|cfg| serde_json::from_str::<Value>(cfg).ok())
                .map(|cfg| cfg["mcpServers"][MCP_SERVER_ID].clone())
                .unwrap_or_default();
            let op = json!({
                "kind": "call_tool",
                "serverIdentifier": MCP_SERVER_ID,
                "server": server,
                "toolName": name,
                "args": args,
                "toolCallId": format!("call-{n}"),
            });
            state.waiting.lock().expect("lock").insert(
                request_id.clone(),
                (agent_id.to_owned(), msg.message_id.clone(), then),
            );
            state
                .queue
                .lock()
                .expect("lock")
                .push(QueuedUserComputerRequest {
                    id: format!("queue-{n}"),
                    frame: Some(UserComputerRequestFrame {
                        request_id,
                        frame: Some(UserComputerRequestPayload::DesktopMcpOp(
                            DesktopMcpOpFrame {
                                op_json: op.to_string(),
                            },
                        )),
                    }),
                });
            if let Some(tx) = state.computer.lock().expect("lock").as_ref() {
                let _ = tx.send(UserComputerEvent {
                    event: Some(UserComputerEventPayload::Notify(Empty {})),
                });
            }
        }
    }
}

/// Streams `text` as a preview and a final row, then settles the run started by `nonce`.
fn finish_reply(state: &State, agent_id: &str, nonce: &str, text: &str) {
    watch_reply(state, agent_id, text);
    transcript(state, live(agent_id, false, Some(nonce)));
}

fn transcript_reply(state: &State, agent_id: &str, nonce: &str, text: &str, preview: bool) {
    let seq = state.seq.fetch_add(1, Ordering::AcqRel) + 1;
    let id = format!("entry-{seq}");
    if preview {
        transcript(
            state,
            TranscriptWatchPayload::ReplyPreview(ReplyPreview {
                agent_id: agent_id.to_owned(),
                entry_id: id.clone(),
                seq: 1,
                text: text.to_owned(),
                ..Default::default()
            }),
        );
    }
    let body =
        json!({"kind": "send-message", "id": id, "message": {"type": "text", "content": text}});
    let entry = TranscriptEntry {
        seq,
        updated_seq: seq,
        body: Some(Bytes::from(body.to_string())),
        ..Default::default()
    };
    *state
        .last_row
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((agent_id.to_owned(), entry));
    transcript(state, live(agent_id, false, Some(nonce)));
}

fn watch_reply(state: &State, agent_id: &str, text: &str) {
    let seq = state.seq.fetch_add(1, Ordering::AcqRel) + 1;
    let entry_id = format!("entry-{seq}");
    let half = text.split_once("<agy_tool_call_").map_or_else(
        || text.chars().take(text.chars().count() / 2).collect(),
        |(first, _)| format!("{first}<agy_tool_c"),
    );
    transcript(
        state,
        TranscriptWatchPayload::ReplyPreview(ReplyPreview {
            agent_id: agent_id.to_owned(),
            session_id: String::new(),
            entry_id: entry_id.clone(),
            seq: 1,
            text: half,
            withdrawn: false,
        }),
    );
    let body = json!({
        "kind": "send-message",
        "id": format!("message-{seq}"),
        "streaming": false,
        "message": { "type": "text", "content": text },
    });
    transcript(
        state,
        TranscriptWatchPayload::Rows(TranscriptRows {
            agent_id: agent_id.to_owned(),
            generation: 1,
            entries: vec![TranscriptEntry {
                seq,
                body: Some(Bytes::from(body.to_string())),
                updated_seq: seq.saturating_add(100),
                entry_id: Some(entry_id),
                ..TranscriptEntry::default()
            }],
            replay: false,
            session_id: String::new(),
        }),
    );
}
