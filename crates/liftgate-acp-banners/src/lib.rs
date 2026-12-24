//! Stateful ACP banner filtering shared by turn and MCP continuation streams.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpstreamBannerSignal {
    QuotaExhausted,
    ContextLengthExceeded,
    ContentPolicyRejected,
    RateLimited,
    FatalAgentError,
}

const MAX_SUPPRESSED_BANNERS: usize = 8;

/// Classifies an upstream `agy acp` banner, JSON-RPC error message, or stderr diagnostic line.
#[must_use]
pub fn classify_upstream_error_text(text: &str) -> Option<UpstreamBannerSignal> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();

    // 1. Account / subscription / model-tier quota exhaustion (must stop immediately without
    //    silent failover or retry loops).
    if lower.contains("individual quota")
        || lower.contains("quota reached")
        || lower.contains("quota_exhausted")
        || lower.contains("insufficient_quota")
        || lower.contains("quota exhausted")
        || lower.contains("quota exceeded")
        || lower.contains("quota limit")
        || lower.contains("quota will reset")
        || lower.contains("exhausted your quota")
        || lower.contains("exhausted your capacity")
        || lower.contains("upgrade your subscription")
        || lower.contains("increase your limits")
        || lower.contains("usage limit")
        || lower.contains("daily limit")
        || lower.contains("monthly limit")
        || lower.contains("credit balance")
        || lower.contains("billing hard limit")
        || (lower.contains("quota") && lower.contains("reset"))
        || trimmed.contains("额度")
        || trimmed.contains("配额")
    {
        return Some(UpstreamBannerSignal::QuotaExhausted);
    }

    // 2. Upstream model context-window overflow (must surface as a standard auto-compactable
    //    `context_length_exceeded` / `prompt is too long` error so Codex & Claude Code compact).
    if lower.contains("context_length_exceeded")
        || lower.contains("prompt is too long")
        || lower.contains("maximum context length")
        || lower.contains("exceeds the context window")
        || lower.contains("context window exceeded")
        || lower.contains("too many input tokens")
        || lower.contains("token count exceeds")
        || (lower.contains("input token") && lower.contains("exceed"))
    {
        return Some(UpstreamBannerSignal::ContextLengthExceeded);
    }

    // 3. Upstream content safety / policy rejection (non-retryable invalid request; must surface
    //    immediately as HTTP 400 `invalid_request_error` instead of falling through to a generic
    //    empty-response failure).
    if trimmed.contains("PROHIBITED_CONTENT")
        || lower.contains("a response attempt was blocked by content safety filters")
        || (lower.contains("the prompt could not be submitted")
            && lower.contains("prohibited use policy"))
        || lower.contains("the prompt contains sensitive words that violate")
    {
        return Some(UpstreamBannerSignal::ContentPolicyRejected);
    }

    // 4. Server-side capacity / rate-limit congestion (eligible for immediate model failover).
    //    Note: transient internal `agy acp` retry notices like `transient 503 — retrying in 1s...`
    //    are intentionally NOT matched here so recoverable 1s retries can complete normally.
    if trimmed.contains("RESOURCE_EXHAUSTED")
        || trimmed.contains("(code 429)")
        || trimmed.contains("MODEL_CAPACITY_EXHAUSTED")
        || lower.contains("no capacity available")
        || trimmed.contains("(code 503)")
        || trimmed.contains("Service Unavailable")
    {
        return Some(UpstreamBannerSignal::RateLimited);
    }

    // 3. Fatal agent / authentication errors.
    if trimmed.contains("Agent execution terminated due to error")
        || trimmed.contains("UNAUTHENTICATED")
        || trimmed.contains("PERMISSION_DENIED")
        || lower.contains("authentication failed")
        || lower.contains("not logged in")
        || lower.contains("please sign in")
    {
        return Some(UpstreamBannerSignal::FatalAgentError);
    }

    None
}

/// How long until the used-up quota of `text` comes back, when it says ("Resets in 73h3m40s.",
/// "will reset after 2 hours 5 minutes").
#[must_use]
pub fn quota_resets_in_ms(text: &str) -> Option<u64> {
    const SECOND: u64 = 1_000;
    let lower = text.to_ascii_lowercase();
    let (_, mut rest) = ["resets in ", "reset in ", "resets after ", "reset after "]
        .iter()
        .find_map(|marker| lower.split_once(marker))?;
    let mut total: u64 = 0;
    loop {
        rest = rest.trim_start_matches([' ', ',']);
        rest = rest.strip_prefix("and ").unwrap_or(rest).trim_start();
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let (count, tail) = rest.split_at_checked(digits)?;
        let Ok(count) = count.parse::<u64>() else {
            break;
        };
        let tail = tail.trim_start();
        let letters = tail.bytes().take_while(u8::is_ascii_alphabetic).count();
        let (unit, tail) = tail.split_at_checked(letters)?;
        let unit = match unit {
            "w" | "week" | "weeks" => 7 * 24 * 60 * 60 * SECOND,
            "d" | "day" | "days" => 24 * 60 * 60 * SECOND,
            "h" | "hr" | "hrs" | "hour" | "hours" => 60 * 60 * SECOND,
            "m" | "min" | "mins" | "minute" | "minutes" => 60 * SECOND,
            "s" | "sec" | "secs" | "second" | "seconds" => SECOND,
            _ => break,
        };
        total = total.saturating_add(count.saturating_mul(unit));
        rest = tail;
    }
    (total > 0).then_some(total)
}

pub fn is_malformed_function_call_banner(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.contains("Your previous response contained an improperly formatted function call")
        || trimmed.contains("Malformed function call:")
        || trimmed.starts_with("Please retry with a properly formatted function call")
        || trimmed.starts_with("Retries remaining:")
}

fn is_secondary_retry_continuation_line(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.starts_with("Please retry with a properly formatted function call")
        || trimmed.starts_with("Retries remaining:")
}

/// Stateful streaming filter that strips:
/// 1) transient `agy acp` retry / `MALFORMED_FUNCTION_CALL` banners across chunk splits,
/// 2) stray echoed transcript wrapper lines (`</client_tool_result>`, `</user>`, `<assistant>`)
///    at the start of an assistant reply before real content begins, AND
/// 3) surfaces upstream quota exhaustion, `429 RESOURCE_EXHAUSTED`, and fatal agent termination
///    banners immediately (0ms wait) so `run_turn_pipeline` can halt or fail over cleanly.
#[derive(Debug, Default)]
pub struct AcpBannerFilter {
    at_line_start: bool,
    suppressing_line: bool,
    has_emitted_non_ws: bool,
    saw_malformed_function_call_retry: bool,
    saw_transient_retry_banner: bool,
    in_tool_payload: bool,
    at_post_tool_boundary: bool,
    tool_open_tag: Option<String>,
    tool_close_tag: Option<String>,
    tag_ring_buf: String,
    hold_buf: String,
    midline_probe_buf: String,
    dropped_line_buf: String,
    signal: Option<(UpstreamBannerSignal, String)>,
    suppressed_banners: Vec<String>,
}

const ACP_BANNER_LINE_PREFIXES: [&str; 4] = [
    "⚠",
    "Your previous response contained an improperly formatted function call",
    "Please retry with a properly formatted function call",
    "Retries remaining:",
];

const POST_TOOL_MIDLINE_BANNER_PREFIXES: [&str; 6] = [
    "⚠ Your previous response",
    "⚠ API error (",
    "⚠ Individual quota",
    "⚠ Agent execution terminated",
    "⚠ Quota ",
    "⚠ agent executor error:",
];

const LEADING_STRAY_WRAPPER_LINES: [&str; 9] = [
    "</client_tool_result>",
    "[End Client Tool Result]",
    "</gateway_web_fetch_result>",
    "</user>",
    "<assistant>",
    "</conversation_history>",
    "--- End Prior Conversation Context ---",
    "### Current Caller Input (Respond ONLY for the current assistant step)",
    "### Prior Assistant Turn",
];

impl AcpBannerFilter {
    #[must_use]
    pub fn new() -> Self {
        Self {
            at_line_start: true,
            suppressing_line: false,
            has_emitted_non_ws: false,
            saw_malformed_function_call_retry: false,
            saw_transient_retry_banner: false,
            in_tool_payload: false,
            at_post_tool_boundary: false,
            tool_open_tag: None,
            tool_close_tag: None,
            tag_ring_buf: String::new(),
            hold_buf: String::new(),
            midline_probe_buf: String::new(),
            dropped_line_buf: String::new(),
            signal: None,
            suppressed_banners: Vec::new(),
        }
    }

    #[must_use]
    pub fn with_tool_nonce(nonce: &str) -> Self {
        let mut filter = Self::new();
        let trimmed = nonce.trim();
        if !trimmed.is_empty() {
            filter.tool_open_tag = Some(format!("<agy_tool_call_{trimmed}>"));
            filter.tool_close_tag = Some(format!("</agy_tool_call_{trimmed}>"));
        }
        filter
    }

    pub fn take_signal(&mut self) -> Option<(UpstreamBannerSignal, String)> {
        self.signal.take()
    }

    pub fn take_malformed_retry(&mut self) -> bool {
        std::mem::replace(&mut self.saw_malformed_function_call_retry, false)
    }

    pub fn take_transient_retry(&mut self) -> bool {
        std::mem::replace(&mut self.saw_transient_retry_banner, false)
    }

    pub fn take_suppressed_banners(&mut self) -> Vec<String> {
        std::mem::take(&mut self.suppressed_banners)
    }

    pub fn record_external_signal(&mut self, sig: UpstreamBannerSignal, detail: String) {
        let should_replace = match self.signal.as_ref() {
            None => true,
            Some((existing, _)) => {
                (*existing != UpstreamBannerSignal::QuotaExhausted
                    && sig == UpstreamBannerSignal::QuotaExhausted)
                    || (*existing == UpstreamBannerSignal::FatalAgentError
                        && sig != UpstreamBannerSignal::FatalAgentError)
            }
        };
        if should_replace {
            self.signal = Some((sig, detail));
        }
    }

    fn inspect_banner_line(banner: &str) -> Option<(UpstreamBannerSignal, String)> {
        let trimmed = banner.trim();
        classify_upstream_error_text(trimmed).map(|sig| (sig, trimmed.to_owned()))
    }

    fn record_dropped_banner(&mut self, raw_banner: &str) {
        let dropped = raw_banner.trim();
        if dropped.is_empty() {
            return;
        }
        if !is_secondary_retry_continuation_line(dropped)
            && self.suppressed_banners.len() < MAX_SUPPRESSED_BANNERS
        {
            self.suppressed_banners.push(dropped.to_owned());
        }

        if let Some((sig, detail)) = Self::inspect_banner_line(dropped) {
            self.record_external_signal(sig, detail);
            match sig {
                UpstreamBannerSignal::QuotaExhausted => {
                    tracing::warn!(
                        banner = %dropped,
                        "detected upstream Antigravity quota exhaustion banner"
                    );
                }
                UpstreamBannerSignal::ContextLengthExceeded => {
                    tracing::warn!(
                        banner = %dropped,
                        "detected upstream ACP context-length exceeded banner"
                    );
                }
                UpstreamBannerSignal::ContentPolicyRejected => {
                    tracing::warn!(
                        banner = %dropped,
                        "detected upstream ACP content safety policy rejection banner"
                    );
                }
                UpstreamBannerSignal::RateLimited | UpstreamBannerSignal::FatalAgentError => {
                    tracing::warn!(
                        banner = %dropped,
                        "detected upstream ACP rate-limit or fatal error banner"
                    );
                }
            }
            return;
        }

        if is_malformed_function_call_banner(dropped) {
            self.saw_malformed_function_call_retry = true;
            if is_secondary_retry_continuation_line(dropped) {
                tracing::debug!(
                    banner = %dropped,
                    "filtered continuation line of internal `agy acp` malformed-call retry banner"
                );
            } else {
                tracing::warn!(
                    banner = %dropped,
                    "filtered internal `agy acp` malformed-function-call retry banner"
                );
            }
            return;
        }

        self.saw_transient_retry_banner = true;
        tracing::warn!(
            banner = %dropped,
            "filtered internal `agy acp` retry/diagnostic banner from assistant stream"
        );
    }

    fn emit_char(&mut self, ch: char, out: &mut String) {
        if !ch.is_whitespace() {
            self.has_emitted_non_ws = true;
        }
        out.push(ch);
        self.at_line_start = ch == '\n';
        if ch == '\n' {
            self.at_post_tool_boundary = false;
        }

        let max_tag_len = self
            .tool_close_tag
            .as_ref()
            .map_or(0, String::len)
            .max(self.tool_open_tag.as_ref().map_or(0, String::len));
        if max_tag_len == 0 {
            return;
        }

        self.tag_ring_buf.push(ch);
        if self.tag_ring_buf.len() > max_tag_len {
            let min_drop = self.tag_ring_buf.len() - max_tag_len;
            let mut drop_idx = min_drop;
            while drop_idx < self.tag_ring_buf.len()
                && !self.tag_ring_buf.is_char_boundary(drop_idx)
            {
                drop_idx += 1;
            }
            self.tag_ring_buf.drain(..drop_idx);
        }

        if self
            .tool_close_tag
            .as_deref()
            .is_some_and(|close_tag| self.tag_ring_buf.ends_with(close_tag))
        {
            self.in_tool_payload = false;
            self.at_post_tool_boundary = true;
            self.tag_ring_buf.clear();
        } else if !self.in_tool_payload
            && self
                .tool_open_tag
                .as_deref()
                .is_some_and(|open_tag| self.tag_ring_buf.ends_with(open_tag))
        {
            self.in_tool_payload = true;
            self.at_post_tool_boundary = false;
            self.tag_ring_buf.clear();
        }
    }

    fn emit_str(&mut self, text: &str, out: &mut String) {
        for ch in text.chars() {
            self.emit_char(ch, out);
        }
    }

    pub fn feed(&mut self, chunk: &str, out: &mut String) {
        for ch in chunk.chars() {
            if self.in_tool_payload {
                self.emit_char(ch, out);
                continue;
            }

            if self.suppressing_line {
                if ch == '\n' {
                    let line = std::mem::take(&mut self.dropped_line_buf);
                    self.record_dropped_banner(&line);
                    self.suppressing_line = false;
                    self.at_line_start = true;
                    self.at_post_tool_boundary = false;
                } else if self.dropped_line_buf.len() < 512 {
                    self.dropped_line_buf.push(ch);
                }
                continue;
            }

            if self.at_line_start || !self.hold_buf.is_empty() {
                if ch == '\n' && self.hold_buf.is_empty() {
                    if self.has_emitted_non_ws {
                        self.emit_char('\n', out);
                    } else {
                        self.at_line_start = true;
                        self.at_post_tool_boundary = false;
                    }
                    continue;
                }
                self.at_line_start = false;
                self.hold_buf.push(ch);
                let trimmed_start = self.hold_buf.trim_start_matches([' ', '\r']);
                if trimmed_start.is_empty() {
                    if ch == '\n' {
                        let flushed = std::mem::take(&mut self.hold_buf);
                        if self.has_emitted_non_ws {
                            self.emit_str(&flushed, out);
                        } else {
                            self.at_line_start = true;
                            self.at_post_tool_boundary = false;
                        }
                    }
                    continue;
                }

                // Strip leading stray echoed wrapper tags (e.g. `</client_tool_result>\n\n</user>\n<assistant>\n`)
                if !self.has_emitted_non_ws {
                    let trimmed_line = trimmed_start.trim_end_matches(['\r', '\n']);
                    if ch == '\n' && LEADING_STRAY_WRAPPER_LINES.contains(&trimmed_line) {
                        tracing::warn!(
                            wrapper = %trimmed_line,
                            "stripped stray echoed wrapper tag at start of assistant reply"
                        );
                        self.hold_buf.clear();
                        self.at_line_start = true;
                        continue;
                    }
                    let could_match_wrapper = ch != '\n'
                        && LEADING_STRAY_WRAPPER_LINES
                            .iter()
                            .any(|w| w.starts_with(trimmed_start));
                    if could_match_wrapper {
                        continue;
                    }
                }

                if ACP_BANNER_LINE_PREFIXES
                    .iter()
                    .any(|pat| trimmed_start.starts_with(pat))
                {
                    if ch == '\n' {
                        let line = std::mem::take(&mut self.hold_buf);
                        self.record_dropped_banner(&line);
                        self.at_line_start = true;
                    } else {
                        self.dropped_line_buf.clear();
                        self.dropped_line_buf.push_str(trimmed_start);
                        self.hold_buf.clear();
                        self.suppressing_line = true;
                    }
                    continue;
                }

                let still_could_match = ch != '\n'
                    && ACP_BANNER_LINE_PREFIXES
                        .iter()
                        .any(|pat| pat.starts_with(trimmed_start));
                if !still_could_match {
                    let flushed = std::mem::take(&mut self.hold_buf);
                    self.emit_str(&flushed, out);
                }
                continue;
            }

            if self.midline_probe_buf.is_empty()
                && self.at_post_tool_boundary
                && (ch == ' ' || ch == '\t')
            {
                self.emit_char(ch, out);
                continue;
            }

            if !self.midline_probe_buf.is_empty() || (self.at_post_tool_boundary && ch == '⚠') {
                self.midline_probe_buf.push(ch);
                if POST_TOOL_MIDLINE_BANNER_PREFIXES
                    .iter()
                    .any(|pat| self.midline_probe_buf.starts_with(pat))
                {
                    self.at_post_tool_boundary = false;
                    if ch == '\n' {
                        let line = std::mem::take(&mut self.midline_probe_buf);
                        self.record_dropped_banner(&line);
                        self.at_line_start = true;
                    } else {
                        self.dropped_line_buf.clear();
                        self.dropped_line_buf.push_str(&self.midline_probe_buf);
                        self.midline_probe_buf.clear();
                        self.suppressing_line = true;
                    }
                    continue;
                }
                let still_could_match_midline = ch != '\n'
                    && POST_TOOL_MIDLINE_BANNER_PREFIXES
                        .iter()
                        .any(|pat| pat.starts_with(&self.midline_probe_buf));
                if still_could_match_midline {
                    continue;
                }
                self.at_post_tool_boundary = false;
                let flushed = std::mem::take(&mut self.midline_probe_buf);
                self.emit_str(&flushed, out);
                continue;
            }

            self.at_post_tool_boundary = false;
            self.emit_char(ch, out);
        }

        // Also inspect in-progress suppressed banner lines immediately (even if `agy acp`
        // emitted a quota / `429` / malformed-call chunk without a trailing newline right
        // before sleeping!).
        if self.suppressing_line {
            if self.signal.is_none()
                && let Some((sig, detail)) = Self::inspect_banner_line(&self.dropped_line_buf)
            {
                self.signal = Some((sig, detail));
            }
            if !self.saw_malformed_function_call_retry
                && is_malformed_function_call_banner(&self.dropped_line_buf)
            {
                self.saw_malformed_function_call_retry = true;
            }
            if !self.saw_transient_retry_banner
                && (self.dropped_line_buf.contains("API error")
                    || self.dropped_line_buf.contains("retrying in"))
            {
                self.saw_transient_retry_banner = true;
            }
        }
    }

    pub fn finish(&mut self, out: &mut String) {
        if self.suppressing_line {
            let line = std::mem::take(&mut self.dropped_line_buf);
            self.record_dropped_banner(&line);
            self.suppressing_line = false;
        }
        if !self.midline_probe_buf.is_empty() {
            let is_midline_banner = POST_TOOL_MIDLINE_BANNER_PREFIXES
                .iter()
                .any(|pat| self.midline_probe_buf.starts_with(pat));
            if is_midline_banner {
                let line = std::mem::take(&mut self.midline_probe_buf);
                self.record_dropped_banner(&line);
            } else {
                let flushed = std::mem::take(&mut self.midline_probe_buf);
                self.emit_str(&flushed, out);
            }
        }
        if !self.hold_buf.is_empty() {
            let trimmed = self.hold_buf.trim();
            let is_banner = ACP_BANNER_LINE_PREFIXES
                .iter()
                .any(|pat| trimmed.starts_with(pat));
            let is_wrapper =
                !self.has_emitted_non_ws && LEADING_STRAY_WRAPPER_LINES.contains(&trimmed);
            if is_banner {
                let line = std::mem::take(&mut self.hold_buf);
                self.record_dropped_banner(&line);
            } else if is_wrapper {
                self.hold_buf.clear();
            } else {
                let flushed = std::mem::take(&mut self.hold_buf);
                self.emit_str(&flushed, out);
            }
        }
        self.at_post_tool_boundary = false;
        self.at_line_start = true;
    }
}
