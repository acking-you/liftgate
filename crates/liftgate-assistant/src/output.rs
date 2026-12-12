//! Decode just the completed replies from the CLI's JSON lines. Pick the wire format
//! once per child. Pi and Oh My Pi share the same response format.
use std::path::Path;

use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};

use crate::{Events, Failure, bridge::Relay, harness::Harness};

const MAX_OUTPUT: u64 = 4 * 1024 * 1024;
const MAX_ANSWER: usize = 256 * 1024;

#[derive(Deserialize)]
struct Header<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
}

trait Reply: DeserializeOwned {
    const EVENT: &'static str;
    const FAILED: Option<&'static str> = None;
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
    pub home: &'a Path,
    pub events: &'a Events,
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
        let mut line = Vec::new();
        let mut total = 0;
        let mut bytes = 0;
        loop {
            line.clear();
            let read = output.read_until(b'\n', &mut line).await?;
            if read == 0 {
                return Ok(bytes != 0);
            }
            total += read as u64;
            if total > MAX_OUTPUT {
                return Err(Failure::Limit);
            }
            // Skip progress, tool output and partial deltas without building a JSON tree.
            let Ok(header) = serde_json::from_slice::<Header<'_>>(&line) else {
                continue;
            };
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
                bytes += text.len();
                if bytes > MAX_ANSWER {
                    return Err(Failure::Limit);
                }
                if !self.relay.ready() {
                    return Err(Failure::NoTools);
                }
                let mut event = json!({"kind":"text"});
                event["text"] = Value::String(self.relay.clean(text, self.home));
                self.events.send(event).await.map_err(|_| Failure::Closed)?;
            }
        }
    }
}
