//! Lossless spill persistence, UTF-8/line truncation, and terminal control noise scrubbing.

use sha2::{Digest, Sha256};

/// Pluggable sink that persists the complete, un-truncated UTF-8 payload to a local file
/// before any head+tail truncation, schema compaction, or archival turn omission is applied.
///
/// Implementations return the normalized local filesystem path so inline omission markers
/// can tell client agents (`Read`, `Grep`, `rg`, shell tools) exactly where the lossless
/// content is stored on disk.
pub trait TruncationSpillSink {
    /// How this session advertises the context reader in generated hints.
    fn spill_reader(&self) -> SpillReaderName {
        SpillReaderName::default()
    }

    fn spill_truncated_content(&mut self, kind_label: &str, full_content: &str) -> Option<String>;

    /// Report the exact allocation when the planner clipped to a byte budget.
    fn spill_for_budget(&mut self, kind: &str, text: &str, _budget: usize) -> Option<String> {
        self.spill_truncated_content(kind, text)
    }

    /// Stages the excerpt that replaced a persisted tool result; a later budget pass that rewrites
    /// the excerpt again discards it.
    fn record_spilled_tool_result(&mut self, _call_id: &str, _forwarded: &str) {}

    /// How many excerpts are staged; a position to discard from later.
    fn observation_checkpoint(&self) -> usize {
        0
    }

    /// Drops the excerpts staged between two [`Self::observation_checkpoint`]s.
    fn discard_observations(&mut self, _staged: std::ops::Range<usize>) {}

    /// Drops every excerpt staged since `checkpoint`.
    fn discard_observations_since(&mut self, checkpoint: usize) {
        let end = self.observation_checkpoint();
        self.discard_observations(checkpoint..end);
    }
}

/// Reference a context reader by its fixed display name or its MCP-local name
/// when the host supplies the server separately.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SpillReaderName {
    #[default]
    Qualified,
    Local,
}

impl SpillReaderName {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Qualified => "mcp_lg_read_context_spill",
            Self::Local => "read_context_spill",
        }
    }
}

/// No-op [`TruncationSpillSink`] used when local spill persistence is not configured.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopSpillSink;

impl TruncationSpillSink for NoopSpillSink {
    fn spill_truncated_content(
        &mut self,
        _kind_label: &str,
        _full_content: &str,
    ) -> Option<String> {
        None
    }
}

impl<S: TruncationSpillSink + ?Sized> TruncationSpillSink for &mut S {
    fn spill_reader(&self) -> SpillReaderName {
        (**self).spill_reader()
    }

    fn spill_for_budget(&mut self, kind: &str, text: &str, budget: usize) -> Option<String> {
        (**self).spill_for_budget(kind, text, budget)
    }

    fn spill_truncated_content(&mut self, kind_label: &str, full_content: &str) -> Option<String> {
        (**self).spill_truncated_content(kind_label, full_content)
    }

    fn record_spilled_tool_result(&mut self, call_id: &str, forwarded: &str) {
        (**self).record_spilled_tool_result(call_id, forwarded);
    }

    fn observation_checkpoint(&self) -> usize {
        (**self).observation_checkpoint()
    }

    fn discard_observations(&mut self, staged: std::ops::Range<usize>) {
        (**self).discard_observations(staged);
    }
}

impl<S: TruncationSpillSink> TruncationSpillSink for Option<S> {
    fn spill_reader(&self) -> SpillReaderName {
        self.as_ref()
            .map(TruncationSpillSink::spill_reader)
            .unwrap_or_default()
    }

    fn spill_for_budget(&mut self, kind: &str, text: &str, budget: usize) -> Option<String> {
        self.as_mut()
            .and_then(|sink| sink.spill_for_budget(kind, text, budget))
    }

    fn spill_truncated_content(&mut self, kind_label: &str, full_content: &str) -> Option<String> {
        self.as_mut()
            .and_then(|inner| inner.spill_truncated_content(kind_label, full_content))
    }

    fn record_spilled_tool_result(&mut self, call_id: &str, forwarded: &str) {
        if let Some(inner) = self.as_mut() {
            inner.record_spilled_tool_result(call_id, forwarded);
        }
    }

    fn observation_checkpoint(&self) -> usize {
        self.as_ref()
            .map_or(0, TruncationSpillSink::observation_checkpoint)
    }

    fn discard_observations(&mut self, staged: std::ops::Range<usize>) {
        if let Some(inner) = self {
            inner.discard_observations(staged);
        }
    }
}

/// Formats a deterministic, content-addressed spill filename (`<slug>-<sha256_16>.<ext>`)
/// so identical payloads across turns or retries deduplicate cleanly and preserve prompt
/// determinism for upstream KV prefix caching.
#[must_use]
pub fn format_content_addressed_spill_filename(kind_label: &str, full_content: &str) -> String {
    let mut slug = String::with_capacity(kind_label.len().min(40));
    let mut prev_dash = false;
    for ch in kind_label.chars() {
        if slug.len() >= 40 {
            break;
        }
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !slug.is_empty() && !prev_dash {
            slug.push('-');
            prev_dash = true;
        }
    }
    while slug.ends_with('-') {
        let _ = slug.pop();
    }
    if slug.is_empty() {
        slug.push_str("payload");
    }

    let digest = Sha256::digest(full_content.as_bytes());
    let mut hash_hex = String::with_capacity(16);
    for &byte in digest.get(..8).unwrap_or(&[]) {
        use std::fmt::Write as _;
        let _ = write!(&mut hash_hex, "{byte:02x}");
    }

    let trimmed = full_content.trim();
    let ext = if (trimmed.starts_with('{') || trimmed.starts_with('['))
        && serde_json::from_str::<serde::de::IgnoredAny>(trimmed).is_ok()
    {
        "json"
    } else {
        "txt"
    };

    format!("{slug}-{hash_hex}.{ext}")
}

/// In-memory [`TruncationSpillSink`] for deterministic unit and integration assertions.
#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Debug, Default)]
pub struct MemorySpillSink {
    base_dir: String,
    files: std::collections::BTreeMap<String, String>,
}

#[cfg(any(test, feature = "test-support"))]
impl MemorySpillSink {
    #[must_use]
    pub fn new(base_dir: impl Into<String>) -> Self {
        let mut dir = base_dir.into().replace('\\', "/");
        while dir.ends_with('/') {
            let _ = dir.pop();
        }
        Self {
            base_dir: dir,
            files: std::collections::BTreeMap::new(),
        }
    }

    #[must_use]
    pub const fn files(&self) -> &std::collections::BTreeMap<String, String> {
        &self.files
    }
}

#[cfg(any(test, feature = "test-support"))]
impl TruncationSpillSink for MemorySpillSink {
    fn spill_truncated_content(&mut self, kind_label: &str, full_content: &str) -> Option<String> {
        let file_name = format_content_addressed_spill_filename(kind_label, full_content);
        let full_path = format!("{}/{file_name}", self.base_dir);
        self.files
            .insert(full_path.clone(), full_content.to_owned());
        Some(full_path)
    }
}

pub(super) fn compact_middle_chars(input: &str, max_chars: usize) -> (String, bool) {
    let total_chars = input.chars().count();
    if total_chars <= max_chars {
        return (input.to_owned(), false);
    }
    const MARKER: &str = " ... ";
    let marker_chars = 5usize;
    if max_chars <= marker_chars + 4 {
        let head: String = input.chars().take(max_chars.saturating_sub(3)).collect();
        return (format!("{head}..."), true);
    }
    let usable = max_chars.saturating_sub(marker_chars);
    let head_chars = (usable * 3) / 5;
    let tail_chars = usable.saturating_sub(head_chars);
    let head: String = input.chars().take(head_chars).collect();
    let tail_skip = total_chars.saturating_sub(tail_chars);
    let tail: String = input.chars().skip(tail_skip).collect();
    (
        format!("{}{MARKER}{}", head.trim_end(), tail.trim_start()),
        true,
    )
}

pub(super) fn floor_utf8_boundary(s: &str, max_byte: usize) -> usize {
    let mut idx = max_byte.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

pub(super) fn ceil_utf8_boundary(s: &str, min_byte: usize) -> usize {
    let mut idx = min_byte.min(s.len());
    while idx < s.len() && !s.is_char_boundary(idx) {
        idx += 1;
    }
    idx
}

pub(super) fn count_logical_lines(s: &str) -> usize {
    if s.is_empty() {
        0
    } else {
        s.bytes().filter(|&b| b == b'\n').count() + usize::from(!s.ends_with('\n'))
    }
}

// A cut through a line leaves fragments in the preview. Include that
// line in the next read. The head ends before its newline, the tail
// starts after it, and both cuts can move to make room for diagnostics.
fn omitted_lines(
    lines: std::ops::RangeInclusive<usize>,
    head: &str,
    middle: &str,
    tail: &str,
) -> (usize, usize) {
    let whole_head = !head.is_empty() && (middle.starts_with('\n') || middle.starts_with("\r\n"));
    let partial_tail = !tail.is_empty() && !middle.ends_with('\n');
    let first =
        lines.start() + head.bytes().filter(|&b| b == b'\n').count() + usize::from(whole_head);
    let last = lines.end().saturating_sub(count_logical_lines(tail)) + usize::from(partial_tail);
    (first, last)
}

/// Truncates an oversized UTF-8 payload in the middle while preserving a generous head (~55%)
/// and tail (~45%) snapped cleanly to line boundaries, inserting a structured diagnostic marker
/// with exact byte and 1-based line ranges so coding agents understand that the middle was
/// omitted and can inspect a targeted range if needed.
#[must_use]
pub fn truncate_head_tail_lines(input: &str, max_bytes: usize, kind_label: &str) -> String {
    truncate_head_tail_lines_with_spill(input, max_bytes, kind_label, &mut NoopSpillSink)
}

/// Like [`truncate_head_tail_lines`], persisting the full un-truncated `input` to a local file
/// via `spill` and referencing its path directly inside the middle omission notice.
#[must_use]
pub fn truncate_head_tail_lines_with_spill<S: TruncationSpillSink>(
    input: &str,
    max_bytes: usize,
    kind_label: &str,
    spill: &mut S,
) -> String {
    truncate_head_tail_lines_from_source(input, input, None, max_bytes, kind_label, spill)
}

/// Enough for a numbered diagnostic and its immediate context.
const DIAGNOSTIC_WITH_CONTEXT_BYTES: usize = 160;
const EXCERPT_LINE_BYTES: usize = 260;

/// Fit a large Codex cell to the provider's existing byte limit. Save the
/// original once, and only when a complete rendering does not fit. The same
/// offsets work with ACP's disk reader and HTTP's request-local reader.
/// Returns the forwarded text and any saved reference. A single plain
/// result or stale item boundaries use the ordinary tool-output policy.
#[must_use]
pub fn fit_codex_tool_result(
    input: &str,
    layout: &crate::canonical::CodexOutputLayout,
    limit: usize,
    reader: SpillReaderName,
    save: impl FnOnce() -> Option<String>,
) -> Option<(String, Option<String>)> {
    if input.len() <= limit {
        return None;
    }
    let batch = layout.batch(input)?;
    if let Some(compact) = batch.compact(limit) {
        return Some((compact, None));
    }
    let path = save();
    let notice = path.as_ref().map_or_else(
        || "\n[Full output could not be saved. Narrow the next query.]".to_owned(),
        |path| {
            format!(
                "\n[Full cell output: `{}` with path `{path}`, start_line and max_lines.]",
                reader.as_str()
            )
        },
    );
    let preview = batch.preview(
        limit.saturating_sub(notice.len()),
        |part, lines, offset, cap| {
            // Both ends of the missing span are at most the last line.
            // Reserve their digits before choosing the two cuts.
            let mut marker = if let Some(offset) = offset {
                format!(
                    "\n[… start_line {} byte_offset {offset} …]\n",
                    lines.start()
                )
            } else if lines.start() == lines.end() {
                format!("\n[… L{}–L{} …]\n", lines.start(), lines.end())
            } else {
                format!("\n[gap L{}–L{}]\n", lines.end(), lines.end())
            };
            let room = cap.saturating_sub(marker.len());
            // The whole output may fit once command metadata moves to the spill.
            if part.len() <= room {
                return format!("{part}{marker}");
            }
            // Keep at least a third for the head and tail. Wide batches
            // may have room for just one numbered failure without context.
            let budget = (room / 5)
                .max(DIAGNOSTIC_WITH_CONTEXT_BYTES)
                .min(room - room / 3);
            let (head, middle, tail, diagnostic) =
                preview_with_diagnostics(part, room, *lines.start(), budget, 0);
            if lines.start() != lines.end() {
                use std::fmt::Write as _;

                let (first, last) = omitted_lines(lines, head, middle, tail);
                marker.clear();
                let _ = writeln!(marker, "\n[gap L{first}–L{last}]");
            }
            let diagnostic = diagnostic.as_deref().unwrap_or_default();
            format!("{head}{marker}{diagnostic}{tail}")
        },
    );
    let mut text = match preview {
        Some(text) => text,
        None if limit >= notice.len() + 80 => {
            truncate_middle_utf8_bytes_pre_spilled(input, limit - notice.len(), 11, 20, None)
        }
        None => {
            let text =
                truncate_middle_utf8_bytes_pre_spilled(input, limit, 11, 20, path.as_deref());
            return Some((text, path));
        }
    };
    text.push_str(&notice);
    Some((text, path))
}

/// Strips terminal ANSI escape sequences (`CSI`, `OSC`, `DCS`, 2-byte `ESC`), backspace
/// overstrikes, and line-local carriage-return (`\r`) progress-bar overwrites while preserving
/// `\r\n` / `\r\r\n` line endings and UTF-8 integrity. Returns `Cow::Borrowed` with zero
/// allocation when no terminal control noise is present.
#[must_use]
pub fn scrub_terminal_control_noise(input: &str) -> std::borrow::Cow<'_, str> {
    if !has_terminal_control_noise(input) {
        return std::borrow::Cow::Borrowed(input);
    }

    let mut out = String::with_capacity(input.len());
    let mut line_start = 0usize;
    let mut pending_cr = false;
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            '\x1b' => match chars.peek().copied() {
                Some('[') => {
                    let _ = chars.next();
                    let mut csi_param = String::new();
                    while let Some(&b) = chars.peek() {
                        if ('\x20'..='\x3f').contains(&b) {
                            if csi_param.len() < 8 {
                                csi_param.push(b);
                            }
                            let _ = chars.next();
                        } else {
                            break;
                        }
                    }
                    if let Some(&final_ch) = chars.peek()
                        && ('\x40'..='\x7e').contains(&final_ch)
                    {
                        let _ = chars.next();
                        if final_ch == 'K'
                            && (csi_param == "2"
                                || (pending_cr && (csi_param.is_empty() || csi_param == "0")))
                        {
                            out.truncate(line_start);
                            pending_cr = false;
                        }
                    }
                }
                Some(']') => {
                    let _ = chars.next();
                    while let Some(osc_ch) = chars.next() {
                        if osc_ch == '\x07' {
                            break;
                        }
                        if osc_ch == '\x1b' && chars.peek() == Some(&'\\') {
                            let _ = chars.next();
                            break;
                        }
                    }
                }
                Some('P' | 'X' | '^' | '_') => {
                    let _ = chars.next();
                    while let Some(st_ch) = chars.next() {
                        if st_ch == '\x1b' && chars.peek() == Some(&'\\') {
                            let _ = chars.next();
                            break;
                        }
                    }
                }
                Some('(' | ')') => {
                    let _ = chars.next();
                    let _ = chars.next();
                }
                Some(esc_next) if ('\x40'..='\x5f').contains(&esc_next) => {
                    let _ = chars.next();
                }
                _ => {}
            },
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    let _ = chars.next();
                    pending_cr = false;
                    out.push('\n');
                    line_start = out.len();
                } else {
                    pending_cr = true;
                }
            }
            '\n' => {
                pending_cr = false;
                out.push('\n');
                line_start = out.len();
            }
            '\x08' => {
                if !pending_cr && out.len() > line_start {
                    let _ = out.pop();
                }
            }
            other => {
                if pending_cr {
                    out.truncate(line_start);
                    pending_cr = false;
                }
                out.push(other);
            }
        }
    }

    std::borrow::Cow::Owned(out)
}

fn has_terminal_control_noise(input: &str) -> bool {
    let mut iter = input.as_bytes().iter().copied().peekable();
    while let Some(b) = iter.next() {
        if b == 0x1b || b == 0x08 {
            return true;
        }
        if b == b'\r' && iter.peek().copied() != Some(b'\n') {
            return true;
        }
    }
    false
}

fn contains_ascii_case_insensitive(haystack: &str, needle_lower: &str) -> bool {
    find_ascii_case_insensitive(haystack, needle_lower).is_some()
}

fn find_ascii_case_insensitive(haystack: &str, needle_lower: &str) -> Option<usize> {
    let n_bytes = needle_lower.as_bytes();
    if n_bytes.is_empty() {
        return Some(0);
    }
    haystack
        .as_bytes()
        .windows(n_bytes.len())
        .position(|win| win.eq_ignore_ascii_case(n_bytes))
}

fn is_diagnostic_noise_line(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return true;
    }
    if trimmed.as_bytes().contains(&b'[')
        && (contains_ascii_case_insensitive(trimmed, "[error] to see the full stack trace")
            || contains_ascii_case_insensitive(trimmed, "[error] re-run maven")
            || contains_ascii_case_insensitive(trimmed, "[error] for more information")
            || contains_ascii_case_insensitive(trimmed, "-> [help 1]"))
    {
        return true;
    }
    let is_json_info = trimmed.starts_with('{')
        && (contains_ascii_case_insensitive(trimmed, "\"level\":10")
            || contains_ascii_case_insensitive(trimmed, "\"level\":20")
            || contains_ascii_case_insensitive(trimmed, "\"level\":30")
            || contains_ascii_case_insensitive(trimmed, "\"level\":\"info\"")
            || contains_ascii_case_insensitive(trimmed, "\"level\":\"debug\"")
            || contains_ascii_case_insensitive(trimmed, "\"level\":\"trace\""));
    if is_json_info {
        return !contains_ascii_case_insensitive(trimmed, "error")
            && !contains_ascii_case_insensitive(trimmed, "exception")
            && !contains_ascii_case_insensitive(trimmed, "fatal");
    }
    false
}

/// Byte offset of the diagnostic and number of following context lines.
fn diagnostic_match(line: &str) -> Option<(usize, usize)> {
    if line.len() < 6 || is_diagnostic_noise_line(line) {
        return None;
    }
    let trimmed = line.trim();
    // Bit order is diagnostic priority. Preserve the first match of the
    // highest-priority pattern even when a lower-priority one appears earlier.
    const MARKERS: &[(&str, usize)] = &[
        ("caused by:", 5),
        ("panicked at", 5),
        ("application failed to start", 5),
        ("compilation error", 5),
        ("traceback (most recent call last)", 5),
        ("failures:", 5),
        ("failed tests", 5),
        ("error:", 3),
        ("error[", 3),
        ("fatal:", 3),
        ("fatal error:", 3),
        ("npm err!", 3),
        ("--- fail:", 3),
        ("[  failed  ]", 3),
        ("build failed", 3),
        ("compilation failed", 3),
        ("undefined reference to", 3),
        ("assertion failed", 3),
        ("assertionerror", 3),
        ("syntaxerror:", 3),
        ("typeerror:", 3),
        ("referenceerror:", 3),
    ];
    // Five bits fold ASCII letter case. A pair is only a prefilter; check
    // the whole marker before accepting a hit, including for non-ASCII logs.
    const fn prefix(a: u8, b: u8) -> usize {
        ((a as usize & 31) << 5) | (b as usize & 31)
    }
    static CANDIDATES: [u32; 1024] = {
        assert!(MARKERS.len() <= u32::BITS as usize);
        let mut table = [0; 1024];
        let mut i = 0;
        while i < MARKERS.len() {
            let s = MARKERS[i].0.as_bytes();
            table[prefix(s[0], s[1])] |= 1 << i;
            i += 1;
        }
        table
    };
    let mut eligible = u32::MAX;
    let mut best = None;
    let bytes = line.as_bytes();
    for (offset, &[a, b]) in bytes.array_windows().enumerate() {
        let mut candidates = CANDIDATES[prefix(a, b)] & eligible;
        while candidates != 0 {
            let rank = candidates.trailing_zeros();
            let (pattern, context) = MARKERS.get(rank as usize)?;
            if bytes
                .get(offset..offset + pattern.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(pattern.as_bytes()))
            {
                best = Some((offset, *context));
                eligible = (1 << rank) - 1;
                if eligible == 0 {
                    return best;
                }
                break;
            }
            candidates &= candidates - 1;
        }
    }
    if best.is_some() {
        return best;
    }
    if trimmed
        .get(trimmed.len().saturating_sub(10)..)
        .is_some_and(|tail| tail.eq_ignore_ascii_case("... failed"))
        && contains_ascii_case_insensitive(trimmed, "test ")
    {
        return Some((line.trim_end().len().saturating_sub(10), 3));
    }
    trimmed
        .get(..7)
        .is_some_and(|head| head.eq_ignore_ascii_case("failed "))
        .then(|| (line.len() - line.trim_start().len(), 3))
}

// Short CLI records use a leading field ("key: value") or an event with
// attributes ("EVENT key=value"). Ignore prose and partial fields.
fn result_marker(line: &str) -> Option<(usize, usize)> {
    if line.len() > EXCERPT_LINE_BYTES {
        return None;
    }
    let mut words = line.split_ascii_whitespace();
    let label = words.next()?;
    let value = words.next()?;
    let key = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|c| c.is_ascii_alphabetic() || matches!(c, b'_' | b'-'))
    };
    let field = label.strip_suffix(':').is_some_and(key);
    let event = label.bytes().all(|c| c.is_ascii_uppercase())
        && value
            .split_once('=')
            .is_some_and(|(k, v)| key(k) && !v.is_empty());
    (field || event).then(|| (line.len() - line.trim_start().len(), 0))
}

/// Reserve only the bytes used by the excerpt. A secondary CLI receipt must
/// never displace a compiler or test failure at either cut.
fn preview_with_diagnostics(
    input: &str,
    usable: usize,
    first_line: usize,
    budget: usize,
    overhead: usize,
) -> (&str, &str, &str, Option<String>) {
    let (head, middle, tail) = slice_head_tail_on_lines(input, usable);
    let plain = (head, middle, tail, None);
    if budget == 0 {
        return plain;
    }
    // The omitted slice starts before the separator. lines() advances the
    // number itself when it encounters that initial empty fragment.
    let first = first_line + head.bytes().filter(|&b| b == b'\n').count();
    let mut has_marker = false;
    let primary = diagnostic_excerpt(middle, first, budget, |line| {
        has_marker = has_marker || result_marker(line).is_some();
        diagnostic_match(line)
    });
    let fallback = primary.is_none();
    let Some(excerpt) = primary.or_else(|| {
        if !has_marker {
            return None;
        }
        // Neither edge of a clipped line is a complete CLI record.
        let (_, remainder) = middle.split_once('\n')?;
        let (body, _) = remainder.rsplit_once('\n')?;
        diagnostic_excerpt(body, first + 1, budget, result_marker)
    }) else {
        return plain;
    };
    let remaining = usable.saturating_sub(excerpt.len() + overhead);
    let (prefix, omitted, suffix) = slice_head_tail_on_lines(input, remaining);
    if fallback {
        // Include the boundary lines in case a cut splits a long message.
        let left = prefix.rfind('\n').unwrap_or(0);
        let right =
            tail.len().saturating_sub(suffix.len()) + suffix.find('\n').unwrap_or(suffix.len());
        let failure = |s: &str| s.lines().any(|line| diagnostic_match(line).is_some());
        if (head.len() > prefix.len() && head.get(left..).is_some_and(failure))
            || (tail.len() > suffix.len() && tail.get(..right).is_some_and(failure))
        {
            return plain;
        }
    }
    (prefix, omitted, suffix, Some(excerpt))
}

fn diagnostic_excerpt(
    omitted_slice: &str,
    first_omitted_line: usize,
    max_excerpt_bytes: usize,
    mut classify: impl FnMut(&str) -> Option<(usize, usize)>,
) -> Option<String> {
    // A line number, two ellipses and a useful piece of the message.
    const MIN_MESSAGE: usize = 48;
    let single_line = max_excerpt_bytes < DIAGNOSTIC_WITH_CONTEXT_BYTES;
    if max_excerpt_bytes < MIN_MESSAGE + 12 {
        return None;
    }
    // One line of lookahead keeps the line before a diagnostic without
    // indexing an entire log for each clipped item.
    let mut lines = omitted_slice
        .lines()
        .enumerate()
        .map(|(i, line)| (i, line, classify(line)))
        .peekable();
    let mut keep_until = 0;
    let mut out = String::new();
    let mut prev_idx: Option<usize> = None;
    while let Some((idx, raw_line, diagnostic)) = lines.next() {
        if single_line && diagnostic.is_none() {
            continue;
        }
        if let Some((_, after)) = diagnostic {
            keep_until = keep_until.max(idx + after + 1);
        }
        if (idx >= keep_until && !matches!(lines.peek(), Some((_, _, Some(_)))))
            || is_diagnostic_noise_line(raw_line)
        {
            continue;
        }
        // A long context line before the first failure must not consume
        // the space needed to show the failure itself.
        if prev_idx.is_none()
            && diagnostic.is_none()
            && raw_line.len().min(EXCERPT_LINE_BYTES) > max_excerpt_bytes / 3
        {
            continue;
        }
        if let Some(prev) = prev_idx
            && idx > prev + 1
        {
            let gap = "  ...\n";
            if out.len() + gap.len() > max_excerpt_bytes {
                break;
            }
            out.push_str(gap);
        }
        use std::fmt::Write as _;
        let checkpoint = out.len();
        let _ = write!(out, "  L{}: ", first_omitted_line + idx);
        let room = max_excerpt_bytes
            .saturating_sub(out.len() + 1)
            .min(EXCERPT_LINE_BYTES);
        let line = raw_line.trim_end();
        if line.len() <= room {
            out.push_str(line);
        } else if room >= 64 || (single_line && room >= MIN_MESSAGE) {
            // Serialized commands escape newlines. Keep the actual failure
            // and some preceding context even far into one physical line.
            let offset = diagnostic.map_or(0, |(pos, _)| pos);
            let start = line.floor_char_boundary(offset.saturating_sub(room / 3));
            if start > 0 {
                out.push_str("...");
            }
            let end = line.floor_char_boundary(start + room - if start > 0 { 6 } else { 3 });
            out.push_str(line.get(start..end).unwrap_or(""));
            if end < line.len() {
                out.push_str("...");
            }
        } else {
            out.truncate(checkpoint);
            break;
        }
        out.push('\n');
        if single_line {
            break;
        }
        prev_idx = Some(idx);
    }

    if out.is_empty() { None } else { Some(out) }
}

fn slice_head_tail_on_lines(input: &str, usable: usize) -> (&str, &str, &str) {
    let total_bytes = input.len();
    let head_budget = usable.saturating_mul(11) / 20;
    let tail_budget = usable.saturating_sub(head_budget);

    let raw_head_end = floor_utf8_boundary(input, head_budget);
    let min_head_snap = input.ceil_char_boundary((head_budget * 4) / 5);
    let head_end = input
        .get(min_head_snap..raw_head_end)
        .and_then(|win| win.rfind('\n').map(|pos| min_head_snap + pos))
        .unwrap_or(raw_head_end);

    let raw_tail_start =
        ceil_utf8_boundary(input, total_bytes.saturating_sub(tail_budget)).max(head_end);
    let max_tail_snap = input
        .floor_char_boundary(total_bytes.saturating_sub((tail_budget * 4) / 5))
        .max(raw_tail_start);
    let tail_start = input
        .get(raw_tail_start..max_tail_snap)
        .and_then(|win| win.find('\n').map(|pos| raw_tail_start + pos + 1))
        .unwrap_or(raw_tail_start)
        .max(head_end);

    let head = input
        .get(..head_end)
        .unwrap_or("")
        .trim_end_matches(['\r', '\n']);
    let tail = input
        .get(tail_start..)
        .unwrap_or("")
        .trim_start_matches(['\r', '\n']);
    let omitted_end = total_bytes.saturating_sub(tail.len()).max(head.len());
    let omitted_slice = input.get(head.len()..omitted_end).unwrap_or("");
    (head, omitted_slice, tail)
}

pub(super) fn truncate_head_tail_lines_from_source<S: TruncationSpillSink>(
    input: &str,
    full_source_for_spill: &str,
    pre_spilled_path: Option<&str>,
    max_bytes: usize,
    kind_label: &str,
    spill: &mut S,
) -> String {
    if input.len() <= max_bytes {
        return input.to_owned();
    }
    let spilled_path = pre_spilled_path
        .map(str::to_owned)
        .or_else(|| spill.spill_for_budget(kind_label, full_source_for_spill, max_bytes));

    let path_extra = spilled_path.as_deref().map_or(0, |p| p.len() * 2 + 160);
    let marker_reserve = 380usize.saturating_add(path_extra);
    if max_bytes <= marker_reserve.saturating_add(64) {
        return truncate_middle_utf8_bytes_pre_spilled(
            input,
            max_bytes,
            11,
            20,
            spilled_path.as_deref(),
        );
    }

    let total_bytes = input.len();
    let usable = max_bytes.saturating_sub(marker_reserve);
    let diag_cap = if (matches!(kind_label, "tool output" | "archival tool output")
        || kind_label.starts_with("tool_result:"))
        && usable >= 2_400
    {
        (usable / 5).min(4_096)
    } else {
        0
    };
    let (head, omitted_slice, tail, diag_excerpt) =
        preview_with_diagnostics(input, usable, 1, diag_cap, 96);

    let omitted_bytes = omitted_slice.len();

    let reader = spill.spill_reader().as_str();
    let mut notice = if omitted_slice.contains('\n') {
        let total_lines = count_logical_lines(input);
        let (first_omitted, last_omitted) =
            omitted_lines(1..=total_lines, head, omitted_slice, tail);
        let omitted_lines = last_omitted.saturating_sub(first_omitted) + 1;
        if let Some(path) = &spilled_path {
            format!(
                "\n... [Gateway truncated {kind_label}: {total_bytes} bytes ({total_lines} lines) total; omitted middle {omitted_bytes} bytes ({omitted_lines} lines, lines {first_omitted}..={last_omitted}) to fit single-turn limit. Full lossless content saved locally at `{path}` — beginning and end are preserved intact; inspect `{path}` (e.g. lines {first_omitted}..={last_omitted}, or in 0-RTT via `{reader}`) if the omitted middle section is needed (always read omitted lines before patching across them).] ...\n"
            )
        } else {
            format!(
                "\n... [Gateway truncated {kind_label}: {total_bytes} bytes ({total_lines} lines) total; omitted middle {omitted_bytes} bytes ({omitted_lines} lines, lines {first_omitted}..={last_omitted}) to fit single-turn limit. Beginning and end are preserved intact; query that specific line range or filter output if the middle section is needed.] ...\n"
            )
        }
    } else if let Some(path) = &spilled_path {
        format!(
            "\n... [Gateway truncated {kind_label}: {total_bytes} bytes total; omitted middle {omitted_bytes} bytes to fit single-turn limit. Full lossless content saved locally at `{path}` — beginning and end are preserved intact; inspect `{path}` (or query via `{reader}`) if the omitted middle section is needed.] ...\n"
        )
    } else {
        format!(
            "\n... [Gateway truncated {kind_label}: {total_bytes} bytes total; omitted middle {omitted_bytes} bytes to fit single-turn limit. Beginning and end are preserved intact.] ...\n"
        )
    };
    if let Some(excerpt) = diag_excerpt {
        notice.push_str("[Diagnostics extracted from omitted middle:]\n");
        notice.push_str(&excerpt);
        notice.push_str("[End extracted diagnostics]\n");
    }

    let mut out = String::with_capacity(head.len() + notice.len() + tail.len());
    out.push_str(head);
    out.push_str(&notice);
    out.push_str(tail);
    if out.len() > max_bytes {
        truncate_middle_utf8_bytes_pre_spilled(input, max_bytes, 11, 20, spilled_path.as_deref())
    } else {
        out
    }
}

pub(super) fn truncate_middle_utf8_bytes_with_spill<S: TruncationSpillSink>(
    input: &str,
    max_bytes: usize,
    head_num: usize,
    denom: usize,
    kind_label: &str,
    spill: &mut S,
) -> String {
    if input.len() <= max_bytes {
        return input.to_owned();
    }
    let spilled = spill.spill_for_budget(kind_label, input, max_bytes);
    truncate_middle_utf8_bytes_pre_spilled(input, max_bytes, head_num, denom, spilled.as_deref())
}

pub(super) fn truncate_middle_utf8_bytes_pre_spilled(
    input: &str,
    max_bytes: usize,
    head_num: usize,
    denom: usize,
    spilled_path: Option<&str>,
) -> String {
    if input.len() <= max_bytes {
        return input.to_owned();
    }

    if let Some(path) = spilled_path {
        let full_marker_overhead = path.len().saturating_add(74);
        if max_bytes >= full_marker_overhead.saturating_add(16) {
            let usable = max_bytes.saturating_sub(full_marker_overhead);
            let safe_denom = denom.max(1);
            let head_budget = usable.saturating_mul(head_num.min(safe_denom)) / safe_denom;
            let tail_budget = usable.saturating_sub(head_budget);

            let head_end = floor_utf8_boundary(input, head_budget);
            let tail_start =
                ceil_utf8_boundary(input, input.len().saturating_sub(tail_budget)).max(head_end);
            let head = input.get(..head_end).unwrap_or("").trim_end();
            let tail = input.get(tail_start..).unwrap_or("").trim_start();
            let omitted_bytes = tail_start.saturating_sub(head_end);
            let marker = format!(
                "\n...[omitted {omitted_bytes} bytes; full content saved at `{path}`]...\n"
            );
            let mut out = String::with_capacity(head.len() + marker.len() + tail.len());
            out.push_str(head);
            out.push_str(&marker);
            out.push_str(tail);
            return out;
        }
        let compact_notice = format!("...[omitted; full: `{path}`]");
        if max_bytes >= compact_notice.len() {
            let head_end =
                floor_utf8_boundary(input, max_bytes.saturating_sub(compact_notice.len()));
            let head = input.get(..head_end).unwrap_or("").trim_end();
            return format!("{head}{compact_notice}");
        }
    }

    if max_bytes <= 80 {
        let head_end = floor_utf8_boundary(input, max_bytes.saturating_sub(3));
        let head = input.get(..head_end).unwrap_or("");
        return format!("{head}...");
    }

    let marker_overhead = 56usize;
    let usable = max_bytes.saturating_sub(marker_overhead);
    let safe_denom = denom.max(1);
    let head_budget = usable.saturating_mul(head_num.min(safe_denom)) / safe_denom;
    let tail_budget = usable.saturating_sub(head_budget);

    let head_end = floor_utf8_boundary(input, head_budget);
    let tail_start =
        ceil_utf8_boundary(input, input.len().saturating_sub(tail_budget)).max(head_end);

    let head = input.get(..head_end).unwrap_or("").trim_end();
    let tail = input.get(tail_start..).unwrap_or("").trim_start();
    let omitted_bytes = tail_start.saturating_sub(head_end);

    let mut out = String::with_capacity(head.len() + tail.len() + marker_overhead);
    out.push_str(head);
    out.push_str(&format!("\n...[omitted {omitted_bytes} bytes]...\n"));
    out.push_str(tail);
    out
}
