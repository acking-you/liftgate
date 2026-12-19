//! Streaming `<agy_tool_call>` parser and V4A `apply_patch` preflight validator and repairer.

#![forbid(unsafe_code)]

use std::fmt::Write as _;
use std::mem;

use serde::Deserialize;
use serde_json::value::RawValue;

/// Parsed tool invocation extracted from an `<agy_tool_call_{nonce}>` block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedToolCall {
    pub name: String,
    /// Canonical JSON object string for function/tool_use calls, or raw string for custom tools.
    pub arguments: String,
    /// True if payload provided raw non-JSON or string `input` for a custom tool.
    pub is_raw_input: bool,
}

/// Incremental item emitted as `agent_message_chunk` text arrives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParsedStreamItem {
    TextDelta(String),
    /// Emitted once inside `<agy_tool_call_{nonce}>` as soon as a valid tool header is recognized,
    /// before the closing `</agy_tool_call_{nonce}>` arrives.
    ToolCallStart {
        name: String,
        /// `true` when the header commits to raw/freeform string input (`"input": "` or bare
        /// `*** Begin Patch` / `// @exec:`), enabling live `ToolCallDelta` chunks.
        is_raw_input: bool,
    },
    /// Incremental decoded raw-input slice for an active `is_raw_input == true` tool call.
    /// Concatenating all `ToolCallDelta` chunks for a call equals the final `ParsedToolCall.arguments`.
    ToolCallDelta(String),
    ToolCall(ParsedToolCall),
    /// Emitted if an already-started tool call (`ToolCallStart`) is truncated or corrupted before
    /// a valid tool payload completes.
    ToolCallAborted {
        name: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ParserMode {
    Text,
    /// Saw `<agy_tool_call_{nonce}` without its closing `>` yet (e.g. optional XML attributes).
    InOpenTagHeader,
    InTag,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum InTagProgress {
    #[default]
    ProbingHeader,
    WaitUntilClose,
    StartedBuffered {
        name: String,
    },
    StreamingQuotedInput {
        name: String,
        raw_cursor: usize,
        emitted_decoded_bytes: usize,
    },
    StreamingBareBody {
        name: String,
        raw_cursor: usize,
        emitted_decoded_bytes: usize,
    },
}

impl InTagProgress {
    fn started_name(&self) -> Option<&str> {
        match self {
            Self::ProbingHeader | Self::WaitUntilClose => None,
            Self::StartedBuffered { name }
            | Self::StreamingQuotedInput { name, .. }
            | Self::StreamingBareBody { name, .. } => Some(name.as_str()),
        }
    }

    fn emitted_decoded_bytes(&self) -> Option<usize> {
        match self {
            Self::StreamingQuotedInput {
                emitted_decoded_bytes,
                ..
            }
            | Self::StreamingBareBody {
                emitted_decoded_bytes,
                ..
            } => Some(*emitted_decoded_bytes),
            Self::ProbingHeader | Self::WaitUntilClose | Self::StartedBuffered { .. } => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClosingWrapper {
    InlineBacktick,
    CodeFence,
}

/// Resumable streaming parser that separates visible assistant text from
/// `<agy_tool_call_{nonce}...>...</agy_tool_call_{nonce}>` blocks without re-allocating per frame.
#[derive(Debug)]
pub struct IncrementalToolParser {
    open_prefix: String,
    open_tag: String,
    close_tag: String,
    enabled: bool,
    frame_aborted: bool,
    mode: ParserMode,
    in_tag_progress: InTagProgress,
    buffer: String,
    /// Tracks whether an odd number of single-backtick spans is currently open on the active line.
    line_single_backtick_open: bool,
    /// Markdown backtick or fence opener captured immediately before `<agy_tool_call_{nonce}>`.
    /// Discarded if the tag parses as a valid tool call; restored to text otherwise.
    pending_open_wrapper: String,
    /// Matching closing backtick or fence to strip immediately after a valid `ToolCall`.
    strip_closing_wrapper: Option<ClosingWrapper>,
}

impl IncrementalToolParser {
    #[must_use]
    pub fn new(nonce: &str, enabled: bool) -> Self {
        Self {
            open_prefix: format!("<agy_tool_call_{nonce}"),
            open_tag: format!("<agy_tool_call_{nonce}>"),
            close_tag: format!("</agy_tool_call_{nonce}>"),
            enabled,
            frame_aborted: false,
            mode: ParserMode::Text,
            in_tag_progress: InTagProgress::ProbingHeader,
            buffer: String::new(),
            line_single_backtick_open: false,
            pending_open_wrapper: String::new(),
            strip_closing_wrapper: None,
        }
    }

    #[must_use]
    pub fn open_tag(&self) -> &str {
        &self.open_tag
    }

    #[must_use]
    pub fn close_tag(&self) -> &str {
        &self.close_tag
    }

    /// Feeds a new UTF-8 text chunk and appends any decoded items into `out`.
    pub fn feed(&mut self, chunk: &str, out: &mut Vec<ParsedStreamItem>) {
        if chunk.is_empty() {
            return;
        }
        if !self.enabled {
            out.push(ParsedStreamItem::TextDelta(chunk.to_owned()));
            return;
        }

        self.buffer.push_str(chunk);
        self.drain_complete_segments::<false>(out);
    }

    // Buffer even a stale opener until its nonce has been checked. Keep
    // partial generic tags too, including an orphan closing delimiter.
    fn framed_suffix(&self, text: &str) -> usize {
        longest_tag_prefix_at_end(text, &self.open_prefix)
            .max(longest_tag_prefix_at_end(text, "</agy_tool_call"))
    }

    /// Only the prose before a possible invocation is stable in a cumulative
    /// preview. Wait for a final transcript row for the arguments.
    #[must_use]
    pub fn preview_prefix<'a>(&self, preview: &'a str) -> &'a str {
        if self.frame_aborted
            || self.mode != ParserMode::Text
            || self.framed_suffix(&self.buffer) != 0
            || self.buffer.ends_with(&self.open_prefix)
        {
            return "";
        }
        let end = preview
            .find("<agy_tool_call")
            .into_iter()
            .chain(preview.find("</agy_tool_call"))
            .min()
            .unwrap_or_else(|| preview.len().saturating_sub(self.framed_suffix(preview)));
        preview.get(..end).unwrap_or_default()
    }

    /// Grok Bot's transcript transport uses complete, nonce-framed calls. It does
    /// not consume partial argument events or fall back to showing an invalid
    /// invocation as prose. Other transports keep the default streaming behavior.
    pub fn feed_framed(&mut self, chunk: &str, out: &mut Vec<ParsedStreamItem>) {
        // A transcript entry is bounded by the transport. Carry the same bound
        // across rows, even if the bot never sends the closing delimiter.
        const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
        if self.frame_aborted {
            return;
        }
        if !self.enabled {
            self.feed(chunk, out);
            return;
        }
        if self.buffer.len().saturating_add(chunk.len()) > MAX_FRAME_BYTES
            || chunk.match_indices(&self.open_prefix).nth(128).is_some()
        {
            self.abort_frame(out);
            return;
        }
        self.buffer.push_str(chunk);
        self.drain_complete_segments::<true>(out);
    }

    /// An invocation may span several transcript rows, even after settlement.
    #[must_use]
    pub fn awaiting_frame(&self) -> bool {
        self.mode != ParserMode::Text
            || self.framed_suffix(&self.buffer) >= "<agy_tool_call".len()
            || self.buffer.contains(&self.open_prefix)
    }

    /// A missing closing tag must never execute a partial transcript.
    pub fn finish_framed(&mut self, out: &mut Vec<ParsedStreamItem>) {
        if !self.awaiting_frame() {
            self.finish(out);
        } else {
            self.abort_frame(out);
        }
    }

    fn abort_frame(&mut self, out: &mut Vec<ParsedStreamItem>) {
        self.frame_aborted = true;
        self.mode = ParserMode::Text;
        self.buffer.clear();
        self.pending_open_wrapper.clear();
        out.push(ParsedStreamItem::ToolCallAborted {
            name: String::new(),
        });
    }

    /// A tool reading the transcript may quote the delimiter inside a JSON string.
    /// Only skip it if it belongs to a JSON value, never join two malformed calls.
    fn closing_position<const FRAMED: bool>(&self) -> Option<usize> {
        let first = self.buffer.find(&self.close_tag)?;
        if !FRAMED {
            return Some(first);
        }
        let trimmed = self.buffer.trim_start();
        let body = trimmed
            .strip_prefix("```")
            .and_then(|fenced| fenced.split_once('\n'))
            .map_or(trimmed, |(_, json)| json.trim_start());
        if body.starts_with('{') {
            let mut values =
                serde_json::Deserializer::from_str(body).into_iter::<serde::de::IgnoredAny>();
            match values.next() {
                Some(Ok(_)) => {
                    let end = self.buffer.len() - body.len() + values.byte_offset();
                    if end > first {
                        return self
                            .buffer
                            .get(end..)?
                            .find(&self.close_tag)
                            .map(|n| end + n);
                    }
                }
                Some(Err(error)) if error.is_eof() => return None,
                // Non-strict envelopes (raw JS quotes or newlines) go through repair.
                _ => {}
            }
        }
        Some(first)
    }

    /// Flushes any buffered trailing text when the ACP turn finishes.
    pub fn finish(&mut self, out: &mut Vec<ParsedStreamItem>) {
        if self.strip_closing_wrapper.is_some() {
            let _ = self.consume_closing_wrapper(true);
        }
        if self.buffer.is_empty()
            && self.pending_open_wrapper.is_empty()
            && self.mode == ParserMode::Text
        {
            return;
        }
        let leftover = mem::take(&mut self.buffer);
        let pending_wrapper = mem::take(&mut self.pending_open_wrapper);
        match self.mode {
            ParserMode::Text => {
                if !pending_wrapper.is_empty() || !leftover.is_empty() {
                    let mut combined =
                        String::with_capacity(pending_wrapper.len() + leftover.len());
                    combined.push_str(&pending_wrapper);
                    combined.push_str(&leftover);
                    self.emit_text_delta(combined, out);
                }
            }
            ParserMode::InOpenTagHeader => {
                self.mode = ParserMode::Text;
                let mut raw = String::with_capacity(
                    pending_wrapper.len() + self.open_prefix.len() + leftover.len(),
                );
                raw.push_str(&pending_wrapper);
                raw.push_str(&self.open_prefix);
                raw.push_str(&leftover);
                self.emit_text_delta(raw, out);
            }
            ParserMode::InTag => {
                self.mode = ParserMode::Text;
                let progress = mem::take(&mut self.in_tag_progress);
                let allow_patch_rewrite = progress.emitted_decoded_bytes().is_none_or(|n| n == 0);
                if let Some(mut call) = parse_tool_call_body::<false>(&leftover) {
                    if allow_patch_rewrite && call.name == "apply_patch" {
                        call.arguments = normalize_apply_patch_text(&call.arguments);
                        call.is_raw_input = true;
                    }
                    if let Some(streamed_bytes) = progress.emitted_decoded_bytes()
                        && let Some(rem) = call.arguments.get(streamed_bytes..)
                        && !rem.is_empty()
                    {
                        out.push(ParsedStreamItem::ToolCallDelta(rem.to_owned()));
                    }
                    out.push(ParsedStreamItem::ToolCall(call));
                } else if let Some(call) = Self::salvage_open_buffered_call(&leftover, &progress) {
                    out.push(ParsedStreamItem::ToolCall(call));
                } else if let Some(started_name) = progress.started_name() {
                    out.push(ParsedStreamItem::ToolCallAborted {
                        name: started_name.to_owned(),
                    });
                } else {
                    let mut raw = String::with_capacity(
                        pending_wrapper.len() + self.open_tag.len() + leftover.len(),
                    );
                    raw.push_str(&pending_wrapper);
                    raw.push_str(&self.open_tag);
                    raw.push_str(&leftover);
                    self.emit_text_delta(raw, out);
                }
            }
        }
    }

    /// A buffered object payload keeps its whole body in `buffer`, so an upstream stream that
    /// stopped mid-JSON can still yield the call the model had already written.
    fn salvage_open_buffered_call(
        raw_body: &str,
        progress: &InTagProgress,
    ) -> Option<ParsedToolCall> {
        let InTagProgress::StartedBuffered { name } = progress else {
            return None;
        };
        salvage_truncated_buffered_call(raw_body, name)
    }

    fn emit_text_delta(&mut self, text: String, out: &mut Vec<ParsedStreamItem>) {
        if text.is_empty() {
            return;
        }
        advance_line_backtick_state(&mut self.line_single_backtick_open, &text);
        out.push(ParsedStreamItem::TextDelta(text));
    }

    /// Consumes a matching closing markdown wrapper immediately following `</agy_tool_call_{nonce}>`.
    /// Returns `true` if more bytes are needed before deciding; `false` once resolved.
    fn consume_closing_wrapper(&mut self, at_eof: bool) -> bool {
        let Some(kind) = self.strip_closing_wrapper else {
            return false;
        };
        match kind {
            ClosingWrapper::InlineBacktick => {
                if self.buffer.is_empty() {
                    if at_eof {
                        self.strip_closing_wrapper = None;
                        return false;
                    }
                    return true;
                }
                if self.buffer.starts_with('`')
                    && !self.buffer.starts_with("```")
                    && let Some((_, rest)) = self.buffer.split_at_checked(1)
                {
                    let owned = rest.to_owned();
                    self.buffer.clear();
                    self.buffer.push_str(&owned);
                }
                self.strip_closing_wrapper = None;
                false
            }
            ClosingWrapper::CodeFence => {
                let ws_len = self
                    .buffer
                    .bytes()
                    .take_while(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
                    .count();
                let Some((_, after_ws)) = self.buffer.split_at_checked(ws_len) else {
                    self.strip_closing_wrapper = None;
                    return false;
                };
                if after_ws.is_empty() || (after_ws == "`" || after_ws == "``") {
                    if at_eof || ws_len > 8 {
                        self.strip_closing_wrapper = None;
                        return false;
                    }
                    return true;
                }
                if let Some(after_fence) = after_ws.strip_prefix("```") {
                    let rest = after_fence
                        .strip_prefix("\r\n")
                        .or_else(|| after_fence.strip_prefix('\n'))
                        .unwrap_or(after_fence);
                    let owned = rest.to_owned();
                    self.buffer.clear();
                    self.buffer.push_str(&owned);
                }
                self.strip_closing_wrapper = None;
                false
            }
        }
    }

    fn emit_prefix_before_tag(&mut self, before: &str, out: &mut Vec<ParsedStreamItem>) {
        self.pending_open_wrapper.clear();
        if before.is_empty() {
            return;
        }
        if let Some((clean_before, wrapper)) =
            split_trailing_code_wrapper(before, self.line_single_backtick_open)
        {
            if !clean_before.is_empty() {
                self.emit_text_delta(clean_before.to_owned(), out);
            }
            self.pending_open_wrapper.push_str(wrapper);
        } else {
            self.emit_text_delta(before.to_owned(), out);
        }
    }

    fn drain_complete_segments<const FRAMED: bool>(&mut self, out: &mut Vec<ParsedStreamItem>) {
        loop {
            match self.mode {
                ParserMode::Text => {
                    if self.strip_closing_wrapper.is_some() && self.consume_closing_wrapper(false) {
                        break;
                    }
                    let next = self.buffer.find(&self.open_prefix);
                    if FRAMED {
                        let prose = self
                            .buffer
                            .get(..next.unwrap_or(self.buffer.len()))
                            .unwrap_or_default();
                        // A mismatched nonce can never become a call. An orphan
                        // close can mean a literal script included our delimiter.
                        if prose.contains("</agy_tool_call")
                            || prose
                                .rsplit_once("<agy_tool_call")
                                .is_some_and(|(before, _)| {
                                    before.contains("<agy_tool_call")
                                        || next.is_some()
                                        || !self.open_prefix.starts_with(
                                            prose.get(before.len()..).unwrap_or_default(),
                                        )
                                })
                        {
                            self.abort_frame(out);
                            break;
                        }
                    }
                    if let Some(tag_pos) = next {
                        let Some((before, rest_with_prefix)) =
                            self.buffer.split_at_checked(tag_pos)
                        else {
                            break;
                        };
                        let Some((_, after_prefix)) =
                            rest_with_prefix.split_at_checked(self.open_prefix.len())
                        else {
                            break;
                        };

                        // Verify boundary: either `>`, whitespace (attributes), or still arriving
                        let Some(next_ch) = after_prefix.chars().next() else {
                            if !before.is_empty() {
                                let before_owned = before.to_owned();
                                let keep = rest_with_prefix.to_owned();
                                self.emit_prefix_before_tag(&before_owned, out);
                                self.buffer.clear();
                                if !self.pending_open_wrapper.is_empty() {
                                    let pw = mem::take(&mut self.pending_open_wrapper);
                                    self.buffer.push_str(&pw);
                                }
                                self.buffer.push_str(&keep);
                            }
                            break;
                        };

                        if next_ch == '>' {
                            let before_owned = before.to_owned();
                            let Some((_, remainder)) = after_prefix.split_at_checked(1) else {
                                break;
                            };
                            let owned_rem = remainder.to_owned();
                            self.emit_prefix_before_tag(&before_owned, out);
                            self.buffer.clear();
                            self.buffer.push_str(&owned_rem);
                            self.mode = ParserMode::InTag;
                            self.in_tag_progress = InTagProgress::ProbingHeader;
                        } else if next_ch.is_ascii_whitespace() {
                            let before_owned = before.to_owned();
                            let owned_after = after_prefix.to_owned();
                            self.emit_prefix_before_tag(&before_owned, out);
                            self.buffer.clear();
                            self.buffer.push_str(&owned_after);
                            self.mode = ParserMode::InOpenTagHeader;
                        } else if FRAMED {
                            self.abort_frame(out);
                            break;
                        } else {
                            // False prefix (e.g. `<agy_tool_call_nonce_other`): emit through prefix
                            let emit_end = tag_pos + self.open_prefix.len();
                            let Some((emit_part, rem)) = self.buffer.split_at_checked(emit_end)
                            else {
                                break;
                            };
                            let emit_owned = emit_part.to_owned();
                            let owned_rem = rem.to_owned();
                            self.buffer.clear();
                            self.buffer.push_str(&owned_rem);
                            self.emit_text_delta(emit_owned, out);
                        }
                    } else {
                        let tag_hold = if FRAMED {
                            self.framed_suffix(&self.buffer)
                        } else {
                            longest_tag_prefix_at_end(&self.buffer, &self.open_prefix)
                        };
                        let candidate_len = self.buffer.len().saturating_sub(tag_hold);
                        let wrapper_hold = self
                            .buffer
                            .get(..candidate_len)
                            .and_then(|s| {
                                split_trailing_code_wrapper(s, self.line_single_backtick_open)
                            })
                            .map_or(0, |(_, w)| w.len());
                        // Two trailing backticks can be the start of a fenced tool block.
                        let wrapper_hold = if FRAMED
                            && wrapper_hold == 0
                            && self
                                .buffer
                                .get(..candidate_len)
                                .is_some_and(|s| s.ends_with("``"))
                        {
                            2
                        } else {
                            wrapper_hold
                        };
                        let emit_len = candidate_len.saturating_sub(wrapper_hold);
                        if emit_len == 0 {
                            break;
                        }
                        let Some((emit_part, keep_part)) = self.buffer.split_at_checked(emit_len)
                        else {
                            break;
                        };
                        let emit_owned = emit_part.to_owned();
                        let owned_keep = keep_part.to_owned();
                        self.buffer.clear();
                        self.buffer.push_str(&owned_keep);
                        self.emit_text_delta(emit_owned, out);
                        break;
                    }
                }
                ParserMode::InOpenTagHeader => {
                    if FRAMED && self.buffer.find('>').unwrap_or(self.buffer.len()) > 256 {
                        self.abort_frame(out);
                        break;
                    }
                    if let Some(gt_pos) = self.buffer.find('>') {
                        let Some((_, after_gt)) = self.buffer.split_at_checked(gt_pos + 1) else {
                            break;
                        };
                        let owned_rem = after_gt.to_owned();
                        self.buffer.clear();
                        self.buffer.push_str(&owned_rem);
                        self.mode = ParserMode::InTag;
                        self.in_tag_progress = InTagProgress::ProbingHeader;
                    } else if self.buffer.len() > 256 {
                        // Malformed header without `>` — flush as literal text
                        let leftover = mem::take(&mut self.buffer);
                        let pending_wrapper = mem::take(&mut self.pending_open_wrapper);
                        let mut raw = String::with_capacity(
                            pending_wrapper.len() + self.open_prefix.len() + leftover.len(),
                        );
                        raw.push_str(&pending_wrapper);
                        raw.push_str(&self.open_prefix);
                        raw.push_str(&leftover);
                        self.mode = ParserMode::Text;
                        self.emit_text_delta(raw, out);
                    } else {
                        break;
                    }
                }
                ParserMode::InTag => {
                    if let Some(close_pos) = self.closing_position::<FRAMED>() {
                        let Some((body, rest_with_close)) = self.buffer.split_at_checked(close_pos)
                        else {
                            break;
                        };
                        // A missing close before the next call would otherwise
                        // turn both calls into one executable freeform script.
                        // A valid JSON string may quote the delimiter.
                        if FRAMED
                            && (body.contains("<agy_tool_call") || body.contains("</agy_tool_call"))
                            && serde_json::from_str::<serde::de::IgnoredAny>(
                                strip_optional_code_fence(body),
                            )
                            .is_err()
                        {
                            self.abort_frame(out);
                            break;
                        }
                        let body_owned = body.to_owned();
                        let Some((_, remainder)) =
                            rest_with_close.split_at_checked(self.close_tag.len())
                        else {
                            break;
                        };
                        let owned_rem = remainder.to_owned();
                        self.buffer.clear();
                        self.buffer.push_str(&owned_rem);
                        self.mode = ParserMode::Text;
                        let progress = mem::take(&mut self.in_tag_progress);

                        let pending_wrapper = mem::take(&mut self.pending_open_wrapper);
                        let allow_patch_rewrite =
                            progress.emitted_decoded_bytes().is_none_or(|n| n == 0);
                        if let Some(mut call) = parse_tool_call_body::<FRAMED>(&body_owned) {
                            if allow_patch_rewrite
                                && call.name == "apply_patch"
                                && (!FRAMED || call.is_raw_input)
                            {
                                call.arguments = normalize_apply_patch_text(&call.arguments);
                                call.is_raw_input = true;
                            }
                            self.strip_closing_wrapper = classify_closing_wrapper(&pending_wrapper);
                            if let Some(streamed_bytes) = progress.emitted_decoded_bytes()
                                && let Some(rem) = call.arguments.get(streamed_bytes..)
                                && !rem.is_empty()
                            {
                                out.push(ParsedStreamItem::ToolCallDelta(rem.to_owned()));
                            }
                            out.push(ParsedStreamItem::ToolCall(call));
                        } else if FRAMED {
                            self.abort_frame(out);
                            break;
                        } else if let Some(started_name) = progress.started_name() {
                            out.push(ParsedStreamItem::ToolCallAborted {
                                name: started_name.to_owned(),
                            });
                        } else {
                            let mut raw = String::with_capacity(
                                pending_wrapper.len()
                                    + self.open_tag.len()
                                    + body_owned.len()
                                    + self.close_tag.len(),
                            );
                            raw.push_str(&pending_wrapper);
                            raw.push_str(&self.open_tag);
                            raw.push_str(&body_owned);
                            raw.push_str(&self.close_tag);
                            self.emit_text_delta(raw, out);
                        }
                    } else {
                        if !FRAMED {
                            self.advance_in_tag_streaming(out);
                        }
                        break;
                    }
                }
            }
        }
    }

    fn advance_in_tag_streaming(&mut self, out: &mut Vec<ParsedStreamItem>) {
        if self.in_tag_progress == InTagProgress::ProbingHeader {
            match probe_in_tag_header(&self.buffer) {
                HeaderProbe::NeedMoreBytes => return,
                HeaderProbe::WaitUntilClose => {
                    self.in_tag_progress = InTagProgress::WaitUntilClose;
                    return;
                }
                HeaderProbe::StartBuffered { name } => {
                    out.push(ParsedStreamItem::ToolCallStart {
                        name: name.clone(),
                        is_raw_input: false,
                    });
                    self.in_tag_progress = InTagProgress::StartedBuffered { name };
                    return;
                }
                HeaderProbe::StartStreamingQuotedInput { name, raw_cursor } => {
                    out.push(ParsedStreamItem::ToolCallStart {
                        name: name.clone(),
                        is_raw_input: true,
                    });
                    self.in_tag_progress = InTagProgress::StreamingQuotedInput {
                        name,
                        raw_cursor,
                        emitted_decoded_bytes: 0,
                    };
                }
                HeaderProbe::StartStreamingBareBody { name, raw_cursor } => {
                    out.push(ParsedStreamItem::ToolCallStart {
                        name: name.clone(),
                        is_raw_input: true,
                    });
                    self.in_tag_progress = InTagProgress::StreamingBareBody {
                        name,
                        raw_cursor,
                        emitted_decoded_bytes: 0,
                    };
                }
            }
        }

        let close_hold = longest_tag_prefix_at_end(&self.buffer, &self.close_tag);
        let inspect_end = self.buffer.len().saturating_sub(close_hold);

        match &mut self.in_tag_progress {
            InTagProgress::ProbingHeader
            | InTagProgress::WaitUntilClose
            | InTagProgress::StartedBuffered { .. } => {}
            InTagProgress::StreamingQuotedInput {
                raw_cursor,
                emitted_decoded_bytes,
                ..
            } => {
                if let Some(available) = self.buffer.get(*raw_cursor..inspect_end)
                    && !available.is_empty()
                {
                    let (decoded, consumed_raw) = decode_json_string_prefix(available);
                    *raw_cursor += consumed_raw;
                    if !decoded.is_empty() {
                        *emitted_decoded_bytes += decoded.len();
                        out.push(ParsedStreamItem::ToolCallDelta(decoded));
                    }
                }
            }
            InTagProgress::StreamingBareBody {
                raw_cursor,
                emitted_decoded_bytes,
                ..
            } => {
                if let Some(inspect_slice) = self.buffer.get(..inspect_end) {
                    let trimmed_slice =
                        inspect_slice.trim_end_matches(|c: char| c.is_whitespace() || c == '`');
                    if let Some(chunk_slice) = trimmed_slice.get(*raw_cursor..)
                        && !chunk_slice.is_empty()
                    {
                        *raw_cursor = trimmed_slice.len();
                        *emitted_decoded_bytes += chunk_slice.len();
                        out.push(ParsedStreamItem::ToolCallDelta(chunk_slice.to_owned()));
                    }
                }
            }
        }
    }
}

enum HeaderProbe {
    NeedMoreBytes,
    WaitUntilClose,
    StartBuffered { name: String },
    StartStreamingQuotedInput { name: String, raw_cursor: usize },
    StartStreamingBareBody { name: String, raw_cursor: usize },
}

pub use liftgate_codemode_js::{
    CodeModeJsOptions, normalize_code_mode_exec_js, normalize_code_mode_exec_js_with_options,
    normalize_dsh_run_code_ts,
};
pub use liftgate_v4a::{
    ApplyPatchPreflightError, normalize_apply_patch_text, validate_apply_patch_preflight,
};
use liftgate_v4a::{strip_optional_code_fence, unescape_lenient_json_string};

#[cfg(test)]
mod tests;

mod stream_header;
use stream_header::*;

mod envelope;
pub use envelope::normalize_framed_apply_patch;
use envelope::*;
