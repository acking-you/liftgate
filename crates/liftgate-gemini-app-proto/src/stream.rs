//! Streaming frame reader, `StreamGenerate` event decoder, and `GetUserStatus` parser.

use std::collections::HashMap;

use serde_json::Value;

use crate::RPC_GET_USER_STATUS;
use crate::error::{AccountStatus, GeminiAppErrorCode};

const ANTI_XSSI_PREFIX: &str = ")]}'";

/// Incremental reader for Google's length-prefixed UTF-16 streaming reply frames.
pub struct FrameReader {
    buffer: String,
    expected_units: Option<usize>,
    payload_start: usize,
    scanned_chars: usize,
    scanned_units: usize,
    prefix_checked: bool,
}

impl FrameReader {
    #[must_use]
    pub fn new() -> Self {
        Self {
            buffer: String::new(),
            expected_units: None,
            payload_start: 0,
            scanned_chars: 0,
            scanned_units: 0,
            prefix_checked: false,
        }
    }

    /// Appends decoded text and returns every complete frame's parsed parts, flattening
    /// each frame's top-level JSON array (a non-array frame is returned as one item).
    /// Frames that fail JSON parsing are skipped (no error), like the reference client.
    pub fn feed(&mut self, text: &str) -> Vec<Value> {
        self.buffer.push_str(text);
        self.drain_complete()
    }

    /// Feeds nothing; returns any frame completed by text already buffered.
    pub fn finish(&mut self) -> Vec<Value> {
        self.drain_complete()
    }

    fn drain_complete(&mut self) -> Vec<Value> {
        let mut parts = Vec::new();
        loop {
            if !self.prefix_checked {
                if self.buffer.starts_with(ANTI_XSSI_PREFIX) {
                    let rest = self.buffer[ANTI_XSSI_PREFIX.len()..].trim_start();
                    self.buffer = rest.to_owned();
                    self.prefix_checked = true;
                } else if ANTI_XSSI_PREFIX.starts_with(&self.buffer) {
                    // Wait for more bytes to decide whether the prefix is present.
                    break;
                } else {
                    self.prefix_checked = true;
                }
            }

            if self.expected_units.is_none() {
                let trimmed_len = self.buffer.len()
                    - self
                        .buffer
                        .trim_start_matches(|c: char| c.is_ascii_whitespace())
                        .len();
                if trimmed_len > 0 {
                    self.buffer.drain(..trimmed_len);
                }
                let Some(newline_idx) = self.buffer.find('\n') else {
                    break;
                };
                let digits = &self.buffer[..newline_idx];
                if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                    // Not a valid length marker; drop up to newline and continue.
                    self.buffer.drain(..=newline_idx);
                    continue;
                }
                let Ok(units) = digits.parse::<usize>() else {
                    self.buffer.drain(..=newline_idx);
                    continue;
                };
                self.expected_units = Some(units);
                // The length prefix counts UTF-16 units of `\n<json>\n`
                // (including the newline right after the digits and the trailing newline).
                self.payload_start = newline_idx;
                self.scanned_chars = 0;
                self.scanned_units = 0;
            }

            let expected = self.expected_units.unwrap_or(0);
            let tail = &self.buffer[self.payload_start + self.scanned_chars..];
            for ch in tail.chars() {
                let ch_units = if (ch as u32) > 0xFFFF { 2 } else { 1 };
                if self.scanned_units + ch_units > expected {
                    break;
                }
                self.scanned_units += ch_units;
                self.scanned_chars += ch.len_utf8();
                if self.scanned_units == expected {
                    break;
                }
            }

            if self.scanned_units < expected {
                break;
            }

            let payload_end = self.payload_start + self.scanned_chars;
            let payload = self.buffer[self.payload_start..payload_end].trim();
            if !payload.is_empty()
                && let Ok(parsed) = serde_json::from_str::<Value>(payload)
            {
                match parsed {
                    Value::Array(items) => parts.extend(items),
                    other => parts.push(other),
                }
            }

            self.buffer.drain(..payload_end);
            self.expected_units = None;
            self.payload_start = 0;
            self.scanned_chars = 0;
            self.scanned_units = 0;
        }
        parts
    }
}

impl Default for FrameReader {
    fn default() -> Self {
        Self::new()
    }
}

/// One semantic update decoded from a `StreamGenerate` reply stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StreamEvent {
    /// New text appended to the candidate's reply (cumulative text in the wire is
    /// turned into deltas here).
    TextDelta { rcid: String, delta: String },
    /// New reasoning/thought text for the candidate (slot `candidate[37][0][0]`).
    ThoughtDelta { rcid: String, delta: String },
    /// The conversation metadata the server assigned (`part_json[1]`) or saved context
    /// (`part_json[25]`), and `rcid` from the candidate that carried it ("" if none).
    Conversation { metadata: Value, rcid: String },
    /// The reply is complete: a candidate reported indicator `candidate[8][0] == 2`, or a
    /// part carried the saved-context string `part_json[25]`. Emitted at most once.
    Completed,
    /// The server reported an error code inside a part (`part[5][2][0][1][0]`).
    Error(GeminiAppErrorCode),
}

/// Incremental decoder for `StreamGenerate` replies.
pub struct StreamParser {
    reader: FrameReader,
    last_text: HashMap<String, String>,
    last_thought: HashMap<String, String>,
    completed: bool,
}

impl StreamParser {
    #[must_use]
    pub fn new() -> Self {
        Self {
            reader: FrameReader::new(),
            last_text: HashMap::new(),
            last_thought: HashMap::new(),
            completed: false,
        }
    }

    pub fn feed(&mut self, text: &str) -> Vec<StreamEvent> {
        let parts = self.reader.feed(text);
        self.decode_parts(parts)
    }

    pub fn finish(&mut self) -> Vec<StreamEvent> {
        let parts = self.reader.finish();
        self.decode_parts(parts)
    }

    fn decode_parts(&mut self, parts: Vec<Value>) -> Vec<StreamEvent> {
        let mut events = Vec::new();
        for part in parts {
            if let Some(code) = part
                .get(5)
                .and_then(|v| v.get(2))
                .and_then(|v| v.get(0))
                .and_then(|v| v.get(1))
                .and_then(|v| v.get(0))
                .and_then(Value::as_i64)
            {
                events.push(StreamEvent::Error(GeminiAppErrorCode::from_code(code)));
                continue;
            }

            let Some(inner_str) = part.get(2).and_then(Value::as_str) else {
                continue;
            };
            let Ok(part_json) = serde_json::from_str::<Value>(inner_str) else {
                continue;
            };

            let meta = part_json.get(1).filter(|v| v.is_array()).cloned();

            let mut last_rcid = String::new();
            let mut saw_indicator_two = false;

            if let Some(candidates) = part_json.get(4).and_then(Value::as_array) {
                for candidate in candidates {
                    let Some(rcid) = candidate.get(0).and_then(Value::as_str) else {
                        continue;
                    };
                    if rcid.is_empty() {
                        continue;
                    }
                    last_rcid = rcid.to_owned();

                    let text = candidate
                        .get(1)
                        .and_then(|v| v.get(0))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let thoughts = candidate
                        .get(37)
                        .and_then(|v| v.get(0))
                        .and_then(|v| v.get(0))
                        .and_then(Value::as_str)
                        .unwrap_or("");

                    if candidate
                        .get(8)
                        .and_then(|v| v.get(0))
                        .and_then(Value::as_i64)
                        == Some(2)
                    {
                        saw_indicator_two = true;
                    }

                    let text_delta = compute_delta(&mut self.last_text, rcid, text);
                    if !text_delta.is_empty() {
                        events.push(StreamEvent::TextDelta {
                            rcid: rcid.to_owned(),
                            delta: text_delta,
                        });
                    }

                    let thought_delta = compute_delta(&mut self.last_thought, rcid, thoughts);
                    if !thought_delta.is_empty() {
                        events.push(StreamEvent::ThoughtDelta {
                            rcid: rcid.to_owned(),
                            delta: thought_delta,
                        });
                    }
                }
            }

            if let Some(metadata) = meta {
                events.push(StreamEvent::Conversation {
                    metadata,
                    rcid: last_rcid.clone(),
                });
            }

            let saved_context = part_json.get(25).and_then(Value::as_str);
            if let Some(ctx) = saved_context {
                events.push(StreamEvent::Conversation {
                    metadata: serde_json::json!([
                        null, null, null, null, null, null, null, null, null, ctx
                    ]),
                    rcid: last_rcid,
                });
            }

            let has_saved_context = saved_context.is_some();
            if !self.completed && (saw_indicator_two || has_saved_context) {
                self.completed = true;
                events.push(StreamEvent::Completed);
            }
        }
        events
    }
}

impl Default for StreamParser {
    fn default() -> Self {
        Self::new()
    }
}

fn compute_delta(map: &mut HashMap<String, String>, rcid: &str, current: &str) -> String {
    if current.is_empty() {
        return String::new();
    }
    let delta = match map.get(rcid) {
        Some(last) if current.starts_with(last.as_str()) => current[last.len()..].to_owned(),
        Some(last) if last.starts_with(current) => String::new(),
        _ => current.to_owned(),
    };
    map.insert(rcid.to_owned(), current.to_owned());
    delta
}

/// Reads the `GetUserStatus` result from a batchexecute reply's parts (after
/// `FrameReader`). `part[1] == "otAQ7b"`; `part[5][0] == 7` means the cookie was rejected
/// (`Unauthenticated`); otherwise `part[2]` is a JSON string whose `[14]` is the status code
/// (or `null` when the account is available with no restriction code).
/// Returns `None` when no matching part is present.
#[must_use]
pub fn parse_user_status(parts: &[Value]) -> Option<AccountStatus> {
    for part in parts {
        if part.get(1).and_then(Value::as_str) != Some(RPC_GET_USER_STATUS) {
            continue;
        }
        if part.get(5).and_then(|v| v.get(0)).and_then(Value::as_i64) == Some(7) {
            return Some(AccountStatus::Unauthenticated);
        }
        let body_str = part.get(2).and_then(Value::as_str)?;
        let body: Value = serde_json::from_str(body_str).ok()?;
        let slot14 = body.get(14).or_else(|| body.get("14"))?;
        if slot14.is_null() {
            return Some(AccountStatus::Available);
        }
        let code = slot14.as_i64()?;
        return Some(AccountStatus::from_code(code));
    }
    None
}
