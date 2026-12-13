//! Decode just the completed replies from the CLI's JSON lines. Pick the wire format
//! once per child. Pi and Oh My Pi share the same response format.
use std::sync::Arc;

use liftgate_assistant_sessions::{Harness, Session};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};
use tokio_util::task::TaskTracker;

use crate::{Events, Failure, Update::Live, bridge::Relay};

const MAX_OUTPUT: u64 = 64 * 1024 * 1024;
const MAX_LINE: u64 = 8 * 1024 * 1024;
const MAX_ANSWER: usize = 256 * 1024;

#[derive(Deserialize)]
struct Header<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    id: Option<&'a str>,
    thread_id: Option<&'a str>,
    #[serde(rename = "sessionID")]
    session_id: Option<&'a str>,
    #[serde(rename = "toolName")]
    tool: Option<&'a str>,
    #[serde(borrow, alias = "part")]
    item: Option<Activity<'a>>,
}

#[derive(Deserialize)]
struct Activity<'a> {
    #[serde(rename = "type")]
    kind: Option<&'a str>,
    tool: Option<&'a str>,
}

impl Header<'_> {
    // Surface native actions too. Do not copy command lines, tool arguments or
    // paths to the browser. The relay already reports each Liftgate operation.
    fn native_tool(&self) -> Option<&str> {
        let name = match self.kind {
            "tool_execution_start" => self.tool?,
            "item.started" => self.item.as_ref()?.kind.filter(|kind| {
                matches!(
                    *kind,
                    "command_execution"
                        | "file_change"
                        | "web_search"
                        | "collab_tool_call"
                        | "tool_call"
                )
            })?,
            "tool_use" => self.item.as_ref()?.tool?,
            _ => return None,
        };
        (!name.is_empty()
            && name.len() <= 128
            && !name.starts_with("lg_liftgate_")
            && !name.starts_with("liftgate_")
            && !name.starts_with("issue_")
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c)))
        .then_some(name)
    }
}

trait Reply: DeserializeOwned {
    const EVENT: &'static str;
    const FAILED: Option<&'static str> = None;
    fn session<'a>(header: &Header<'a>) -> Option<&'a str>;
    fn texts(self) -> Result<impl Iterator<Item = String> + Send, Failure>;
}

#[derive(Deserialize)]
struct Part {
    #[serde(rename = "type")]
    kind: String,
    text: Option<String>,
}

#[derive(Deserialize)]
struct Codex {
    item: Part,
}

impl Reply for Codex {
    const EVENT: &'static str = "item.completed";
    fn session<'a>(header: &Header<'a>) -> Option<&'a str> {
        (header.kind == "thread.started")
            .then_some(header.thread_id)
            .flatten()
    }

    // Codex can recover from an intermediate "error" by reconnecting.
    const FAILED: Option<&'static str> = Some("turn.failed");

    fn texts(self) -> Result<impl Iterator<Item = String>, Failure> {
        Ok(self
            .item
            .text
            .filter(|_| self.item.kind == "agent_message")
            .into_iter())
    }
}

#[derive(Deserialize)]
struct OpenCode {
    part: Part,
}

impl Reply for OpenCode {
    fn session<'a>(header: &Header<'a>) -> Option<&'a str> {
        header.session_id
    }

    const EVENT: &'static str = "text";
    const FAILED: Option<&'static str> = Some("error");

    fn texts(self) -> Result<impl Iterator<Item = String>, Failure> {
        Ok(self.part.text.into_iter())
    }
}

#[derive(Deserialize)]
struct Pi {
    message: Message,
}

#[derive(Deserialize)]
struct Message {
    role: String,
    #[serde(rename = "stopReason")]
    stop_reason: Option<String>,
    #[serde(default)]
    content: Vec<Part>,
}

impl Reply for Pi {
    fn session<'a>(header: &Header<'a>) -> Option<&'a str> {
        (header.kind == "session").then_some(header.id).flatten()
    }

    const EVENT: &'static str = "message_end";

    fn texts(self) -> Result<impl Iterator<Item = String>, Failure> {
        let assistant = self.message.role == "assistant";
        if assistant
            && matches!(
                self.message.stop_reason.as_deref(),
                Some("error" | "aborted")
            )
        {
            return Err(Failure::Child);
        }
        Ok(self
            .message
            .content
            .into_iter()
            .filter(move |part| assistant && part.kind == "text")
            .filter_map(|part| part.text))
    }
}

pub(super) struct Output<'a> {
    pub relay: &'a Relay,
    pub session: Arc<Session>,
    pub events: &'a Events,
    pub bindings: &'a TaskTracker,
}

impl Output<'_> {
    pub async fn read(
        self,
        harness: Harness,
        stdout: impl AsyncRead + Unpin,
    ) -> Result<bool, Failure> {
        match harness {
            Harness::Codex => self.collect::<Codex>(stdout).await,
            Harness::Pi | Harness::Omp => self.collect::<Pi>(stdout).await,
            Harness::Opencode => self.collect::<OpenCode>(stdout).await,
        }
    }

    async fn collect<T: Reply>(self, stdout: impl AsyncRead + Unpin) -> Result<bool, Failure> {
        // Bound the entire stream, including an unterminated last line.
        let mut output = BufReader::new(stdout.take(MAX_OUTPUT + 1));
        let mut bound = false;
        let mut line = Vec::new();
        let mut total = 0;
        let mut bytes = 0;
        loop {
            line.clear();
            let read = (&mut output)
                .take(MAX_LINE + 1)
                .read_until(b'\n', &mut line)
                .await?;
            if read == 0 {
                return Ok(bound && bytes != 0);
            }
            total += read as u64;
            if total > MAX_OUTPUT || read as u64 > MAX_LINE {
                return Err(Failure::Limit);
            }
            // Skip progress, tool output and partial deltas without building a JSON tree.
            let Ok(header) = serde_json::from_slice::<Header<'_>>(&line) else {
                continue;
            };
            if !bound && let Some(native) = T::session(&header) {
                let session = self.session.clone();
                let native = native.to_owned();
                self.bindings
                    .spawn_blocking(move || session.bind(&native))
                    .await
                    .map_err(|_| Failure::Supervision)??;
                bound = true;
                self.events
                    .send(Live(
                        json!({"kind":"session","resumed":self.session.native().is_some()}),
                    ))
                    .await
                    .map_err(|_| Failure::Closed)?;
            }
            if let Some(tool) = header.native_tool() {
                let _ = self
                    .events
                    .try_send(Live(json!({"kind":"tool","tool":tool})));
            }
            if T::FAILED == Some(header.kind) {
                return Err(Failure::Child);
            }
            if header.kind != T::EVENT {
                continue;
            }
            let Ok(reply) = serde_json::from_slice::<T>(&line) else {
                continue;
            };
            for text in reply.texts()?.filter(|t| !t.is_empty()) {
                if text.len() > MAX_ANSWER {
                    return Err(Failure::Limit);
                }
                let text = self.relay.clean(text, self.session.workspace());
                bytes += text.len();
                if bytes > MAX_ANSWER {
                    return Err(Failure::Limit);
                }
                if !self.relay.ready() {
                    return Err(Failure::NoTools);
                }
                let mut event = json!({"kind":"text"});
                event["text"] = Value::String(text);
                self.events
                    .send(Live(event))
                    .await
                    .map_err(|_| Failure::Closed)?;
            }
        }
    }
}
