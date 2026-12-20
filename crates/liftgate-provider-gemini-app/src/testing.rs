//! Loopback fake Gemini App HTTP/1.1 peer for end-to-end tests.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use liftgate_gemini_app_proto::{
    BATCH_EXEC_PATH, BOOTSTRAP_PATH, GENERATE_PATH, RPC_GET_USER_STATUS,
};
use liftgate_types::provider::ProviderId;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

use crate::GeminiAppInstanceConfig;

const DEFAULT_BOOTSTRAP_HTML: &str = r#"<!doctype html><html><script>window.WIZ_global_data={"SNlM0e":"tok_test","cfb2h":"boq_test","FdrFJe":"sid_test","TuX5cc":"en"};</script></html>"#;

#[derive(Clone, Debug)]
pub struct RecordedRequest {
    pub path: String,
    pub query: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

#[derive(Clone, Debug)]
pub enum Reply {
    /// Streams `chunks` as cumulative TextDelta frames, with `metadata` on the first frame,
    /// then a final frame with indicator 2 (Completed).
    Text {
        chunks: Vec<String>,
        metadata: [String; 2],
    },
    /// Same as Text but the stream ends after the chunks without a Completed indicator.
    Truncated {
        chunks: Vec<String>,
        metadata: [String; 2],
    },
    /// Streams a tool call wrapped in `<agy_tool_call_{nonce}>...</agy_tool_call_{nonce}>`,
    /// where `nonce` is extracted from the incoming `f.req` prompt.
    ToolCallText {
        prefix: String,
        tool: String,
        args: serde_json::Value,
        suffix: String,
    },
    /// Streams a part carrying error code `code` (`part[5][2][0][1][0]`).
    Error { code: i64 },
    /// HTTP status with an empty body.
    Status(u16),
}

struct MockState {
    bootstrap_html: String,
    replies: VecDeque<Reply>,
    user_status_json: String,
    user_status_reject: bool,
    requests: Vec<RecordedRequest>,
}

pub struct MockGeminiApp {
    pub url: String,
    state: Arc<Mutex<MockState>>,
    _task: JoinHandle<()>,
}

impl Drop for MockGeminiApp {
    fn drop(&mut self) {
        self._task.abort();
    }
}

impl MockGeminiApp {
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let addr = listener.local_addr().expect("local_addr");
        let url = format!("http://{addr}");
        let state = Arc::new(Mutex::new(MockState {
            bootstrap_html: DEFAULT_BOOTSTRAP_HTML.to_owned(),
            replies: VecDeque::new(),
            user_status_json: r#"{"14":1000}"#.to_owned(),
            user_status_reject: false,
            requests: Vec::new(),
        }));
        let state_clone = Arc::clone(&state);
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let st = Arc::clone(&state_clone);
                tokio::spawn(async move {
                    let _ = handle_conn(stream, st).await;
                });
            }
        });
        Self {
            url,
            state,
            _task: task,
        }
    }

    pub fn set_bootstrap_html(&self, html: &str) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .bootstrap_html = html.to_owned();
    }

    pub fn reply(&self, replies: impl IntoIterator<Item = Reply>) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.replies.extend(replies);
    }

    pub fn set_user_status(&self, body_json: &str) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .user_status_json = body_json.to_owned();
    }

    pub fn set_user_status_reject(&self, reject: bool) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .user_status_reject = reject;
    }

    #[must_use]
    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .requests
            .clone()
    }

    #[must_use]
    pub fn config(&self, id: &str) -> GeminiAppInstanceConfig {
        GeminiAppInstanceConfig {
            instance_id: ProviderId::try_new(id).expect("valid provider id"),
            endpoint: self.url.clone(),
            credential: "__Secure-1PSID=test_psid; __Secure-1PSIDTS=test_psidts".to_owned(),
            proxy: None,
            force_direct_proxy: true,
            language: "en".to_owned(),
            model_selector: None,
        }
    }
}

async fn handle_conn(stream: TcpStream, state: Arc<Mutex<MockState>>) -> std::io::Result<()> {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).await? == 0 {
        return Ok(());
    }
    let mut parts = request_line.split_whitespace();
    let _method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("/");
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_owned(), q.to_owned()),
        None => (target.to_owned(), String::new()),
    };

    let mut headers = Vec::new();
    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).await?;
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let key = k.trim().to_owned();
            let val = v.trim().to_owned();
            if key.eq_ignore_ascii_case("content-length") {
                content_length = val.parse().unwrap_or(0);
            }
            headers.push((key, val));
        }
    }

    let mut body_bytes = vec![0u8; content_length];
    if content_length > 0 {
        reader.read_exact(&mut body_bytes).await?;
    }
    let body = String::from_utf8_lossy(&body_bytes).into_owned();

    let (status, resp_body) = {
        let mut guard = state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.requests.push(RecordedRequest {
            path: path.clone(),
            query,
            headers,
            body,
        });

        if path == BOOTSTRAP_PATH {
            (200u16, guard.bootstrap_html.clone())
        } else if path == BATCH_EXEC_PATH {
            let part = if guard.user_status_reject {
                json!([
                    "wrb.fr",
                    RPC_GET_USER_STATUS,
                    null,
                    null,
                    null,
                    [7],
                    "generic"
                ])
            } else {
                json!([
                    "wrb.fr",
                    RPC_GET_USER_STATUS,
                    guard.user_status_json,
                    null,
                    null,
                    null,
                    "generic"
                ])
            };
            let payload = format!(")]}}'\n{}", encode_frame(&json!([part])));
            (200u16, payload)
        } else if path == GENERATE_PATH {
            match guard.replies.pop_front() {
                Some(Reply::Text { chunks, metadata }) => {
                    (200u16, build_text_stream(&chunks, &metadata, true))
                }
                Some(Reply::ToolCallText {
                    prefix,
                    tool,
                    args,
                    suffix,
                }) => {
                    let nonce = guard
                        .requests
                        .last()
                        .and_then(|r| {
                            let idx = r.body.find("agy_tool_call_")?;
                            let after = &r.body[idx + "agy_tool_call_".len()..];
                            after.get(..8).map(str::to_owned)
                        })
                        .unwrap_or_else(|| "00000000".to_owned());
                    let call_json = serde_json::json!({ "name": tool, "arguments": args });
                    let text = format!(
                        "{prefix}<agy_tool_call_{nonce}>{call_json}</agy_tool_call_{nonce}>{suffix}"
                    );
                    let metadata = ["c_gw".to_owned(), "r_gw1".to_owned()];
                    (200u16, build_text_stream(&[text], &metadata, true))
                }
                Some(Reply::Truncated { chunks, metadata }) => {
                    (200u16, build_text_stream(&chunks, &metadata, false))
                }
                Some(Reply::Error { code }) => {
                    let part = json!([
                        "wrb.fr",
                        null,
                        null,
                        null,
                        null,
                        [null, null, [[null, [code]]]],
                        "generic"
                    ]);
                    let payload = format!(")]}}'\n{}", encode_frame(&json!([part])));
                    (200u16, payload)
                }
                Some(Reply::Status(s)) => (s, String::new()),
                None => (500u16, String::new()),
            }
        } else {
            (404u16, String::new())
        }
    };

    let resp = format!(
        "HTTP/1.1 {status} OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
        resp_body.len()
    );
    write_half.write_all(resp.as_bytes()).await?;
    write_half.shutdown().await?;
    Ok(())
}

fn encode_frame(parts: &Value) -> String {
    let json_str = serde_json::to_string(parts).expect("valid json");
    let utf16_len = json_str.encode_utf16().count() + 2;
    format!("{utf16_len}\n\n{json_str}\n")
}

fn build_text_stream(chunks: &[String], metadata: &[String; 2], complete: bool) -> String {
    let mut out = String::from(")]}}'\n");
    let meta_arr = json!([
        metadata[0],
        metadata[1],
        "rc_1",
        null,
        null,
        null,
        null,
        null,
        null,
        ""
    ]);
    for (idx, text) in chunks.iter().enumerate() {
        let is_last = idx + 1 == chunks.len();
        let mut inner = vec![Value::Null; 26];
        inner[1] = meta_arr.clone();
        let indicator = if is_last && complete { 2 } else { 1 };
        inner[4] = json!([[
            "rc_1",
            [text],
            null,
            null,
            null,
            null,
            null,
            null,
            [indicator]
        ]]);
        let inner_str = serde_json::to_string(&inner).expect("valid inner json");
        let part = json!(["wrb.fr", null, inner_str, null, null, null, "generic"]);
        out.push_str(&encode_frame(&json!([part])));
    }
    out
}
