//! A loopback stand-in for `gemini.google.com`, for end-to-end tests.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use liftgate_gemini_app_proto::{BOOTSTRAP_PATH, GENERATE_PATH};
use percent_encoding::percent_decode_str;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

use crate::pool::lock;

/// A made-up session for tests.
pub const TEST_COOKIE: &str = "__Secure-1PSID=test_psid; __Secure-1PSIDTS=test_psidts";

/// What the peer does with one message.
#[derive(Clone, Debug)]
pub enum FakeReply {
    /// Answers in frames, each with the whole text so far. `$nonce` stands for the nonce the
    /// conversation frames its tool calls with.
    Answer(Vec<String>),
    /// The same, but the connection ends before the answer is marked complete.
    Cut(Vec<String>),
    /// Turns the message away with an error code.
    Refuse(i64),
}

impl FakeReply {
    /// An answer in one frame.
    #[must_use]
    pub fn answer(text: &str) -> Self {
        Self::Answer(vec![text.to_owned()])
    }
}

/// A message the peer received.
#[derive(Clone, Debug)]
pub struct Received {
    pub cookie: String,
    pub prompt: String,
    /// The ids of the conversation, the reply and the draft it continues; empty in a new one.
    pub continues: [String; 3],
}

#[derive(Default)]
struct State {
    /// How many tokens the page has handed out; only the latest is accepted.
    tokens: usize,
    signed_out: bool,
    nonce: String,
    replies: VecDeque<FakeReply>,
    received: Vec<Received>,
}

pub struct MockGeminiApp {
    pub url: String,
    state: Arc<Mutex<State>>,
    task: JoinHandle<()>,
}

impl Drop for MockGeminiApp {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl MockGeminiApp {
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let url = format!("http://{}", listener.local_addr().expect("local address"));
        let state = Arc::new(Mutex::new(State {
            tokens: 1,
            ..State::default()
        }));
        let shared = Arc::clone(&state);
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let state = Arc::clone(&shared);
                tokio::spawn(async move {
                    let _ = serve(stream, &state).await;
                });
            }
        });
        Self { url, state, task }
    }

    /// Queues what the next messages get.
    pub fn reply(&self, replies: impl IntoIterator<Item = FakeReply>) {
        lock(&self.state).replies.extend(replies);
    }

    /// The tokens handed out so far no longer work.
    pub fn expire_tokens(&self) {
        lock(&self.state).tokens += 1;
    }

    /// The page is served as to a signed-out browser.
    pub fn sign_out(&self) {
        let mut state = lock(&self.state);
        state.tokens += 1;
        state.signed_out = true;
    }

    #[must_use]
    pub fn received(&self) -> Vec<Received> {
        lock(&self.state).received.clone()
    }
}

struct HttpRequest {
    path: String,
    cookie: String,
    body: Vec<u8>,
}

async fn serve(stream: TcpStream, state: &Mutex<State>) -> std::io::Result<()> {
    let (read, mut write) = stream.into_split();
    let request = read_request(&mut BufReader::new(read)).await?;
    let (status, body) = answer(&mut lock(state), &request);
    let head = format!(
        "HTTP/1.1 {status} -\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    write.write_all(head.as_bytes()).await?;
    // Small writes, so that frames and characters arrive in pieces.
    for piece in body.as_bytes().chunks(61) {
        write.write_all(piece).await?;
        write.flush().await?;
        tokio::task::yield_now().await;
    }
    write.shutdown().await
}

async fn read_request(
    reader: &mut BufReader<impl tokio::io::AsyncRead + Unpin>,
) -> std::io::Result<HttpRequest> {
    let mut line = String::new();
    reader.read_line(&mut line).await?;
    let target = line.split_whitespace().nth(1).unwrap_or_default();
    let mut request = HttpRequest {
        path: target.split('?').next().unwrap_or_default().to_owned(),
        cookie: String::new(),
        body: Vec::new(),
    };
    loop {
        line.clear();
        reader.read_line(&mut line).await?;
        let Some((name, value)) = line.trim_end().split_once(':') else {
            break;
        };
        match name.to_ascii_lowercase().as_str() {
            "cookie" => value.trim().clone_into(&mut request.cookie),
            "content-length" => request.body = vec![0; value.trim().parse().unwrap_or(0)],
            _ => {}
        }
    }
    reader.read_exact(&mut request.body).await?;
    Ok(request)
}

fn answer(state: &mut State, request: &HttpRequest) -> (u16, String) {
    let token = format!("token_{}", state.tokens);
    if request.path == BOOTSTRAP_PATH {
        let token = if state.signed_out {
            String::new()
        } else {
            format!(r#""SNlM0e":"{token}","#)
        };
        return (
            200,
            format!(
                r#"<script>WIZ_global_data={{{token}"cfb2h":"build","FdrFJe":"-1"}};</script>"#
            ),
        );
    }
    if request.path != GENERATE_PATH {
        return (404, String::new());
    }
    let form = String::from_utf8_lossy(&request.body);
    let field = |name: &str| {
        form.split('&')
            .find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='))
            .map(|value| percent_decode_str(value).decode_utf8_lossy().into_owned())
            .unwrap_or_default()
    };
    if field("at") != token {
        return (400, String::new());
    }
    let request_fields: Value = serde_json::from_str::<Value>(&field("f.req"))
        .ok()
        .and_then(|outer| serde_json::from_str(outer.get(1)?.as_str()?).ok())
        .unwrap_or_default();
    let text = |pointer: &str| {
        request_fields
            .pointer(pointer)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let received = Received {
        cookie: request.cookie.clone(),
        prompt: text("/0/0"),
        continues: [text("/2/0"), text("/2/1"), text("/2/2")],
    };
    if let Some((_, rest)) = received.prompt.split_once("<agy_tool_call_") {
        rest.split('>')
            .next()
            .unwrap_or_default()
            .clone_into(&mut state.nonce);
    }
    let conversation = if received.continues[0].is_empty() {
        format!("c_{}", state.received.len() + 1)
    } else {
        received.continues[0].clone()
    };
    state.received.push(received);
    let turn = state.received.len();
    let ids = json!([conversation, format!("r_{turn}")]);
    let body = match state.replies.pop_front() {
        Some(FakeReply::Refuse(code)) => frame(&json!([[
            "wrb.fr",
            null,
            null,
            null,
            null,
            [13, null, [["type", [code]]]]
        ]])),
        Some(FakeReply::Answer(texts)) => {
            let texts = texts.iter().map(|t| t.replace("$nonce", &state.nonce));
            let last = texts.len();
            let frames = texts
                .enumerate()
                .map(|(i, t)| answer_frame(&ids, turn, &t, i + 1 == last));
            // The saved context comes after the answer, on its own.
            let mut saved = vec![Value::Null; 26];
            saved[25] = json!(format!("context_{turn}"));
            frames
                .chain([frame(&part(&Value::Array(saved)))])
                .collect::<String>()
        }
        Some(FakeReply::Cut(texts)) => texts
            .iter()
            .map(|t| answer_frame(&ids, turn, t, false))
            .collect(),
        None => return (500, String::new()),
    };
    (200, format!(")]}}'\n\n{body}"))
}

fn answer_frame(ids: &Value, turn: usize, text: &str, complete: bool) -> String {
    let mut draft = vec![Value::Null; 9];
    draft[0] = json!(format!("rc_{turn}"));
    draft[1] = json!([text]);
    draft[8] = json!([if complete { 2 } else { 1 }]);
    frame(&part(&json!([null, ids, null, null, [draft]])))
}

fn part(answer: &Value) -> Value {
    json!([["wrb.fr", null, answer.to_string()]])
}

/// The length counts the line breaks on both sides of the JSON.
fn frame(json: &Value) -> String {
    let json = json.to_string();
    format!("{}\n{json}\n", json.encode_utf16().count() + 2)
}
