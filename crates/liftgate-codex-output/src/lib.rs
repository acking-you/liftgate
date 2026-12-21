//! Preserve the native text() boundaries of Codex exec and wait replies.
//! No inserted delimiters, extra JavaScript or changes to the cached history.

use std::borrow::Cow;
use std::fmt::Write as _;
use std::ops::RangeInclusive;

use serde::Deserialize;

mod listings;
pub use listings::ListingBatch;

/// Keep space for a useful excerpt per section even at the ACP inline limit.
/// A loop emitting many items is grouped into contiguous runs.
const MAX_SECTIONS: usize = 48;
const MAX_HEADER_BYTES: usize = 640;
/// Below this share, the normal head can end inside the command fields.
const NARROW_ITEM_BYTES: usize = 512;

/// Byte offsets in the existing newline-joined canonical result.
#[derive(Clone, Debug)]
pub struct OutputLayout {
    ends: Box<[usize]>,
}

impl OutputLayout {
    /// Use actual item boundaries first. Some scripts instead assemble one
    /// report with several `=== title ===` headings.
    #[must_use]
    pub fn capture(items: &[&str], joined: &str) -> Option<Self> {
        let (first, body) = items.split_first()?;
        if !first.starts_with("Script ") {
            return None;
        }
        let prefix = first.get(..first.floor_char_boundary(MAX_HEADER_BYTES))?;
        let status = prefix.split_once('\n')?.0;
        if !matches!(status, "Script completed" | "Script failed")
            && !status.starts_with("Script running with cell ID ")
        {
            return None;
        }
        let (header, trailing) = prefix.split_once("\nOutput:\n")?;
        let header_end = header.len() + "\nOutput:".len();
        if !header.contains("\nWall time ") || (!body.is_empty() && first.len() != header_end + 1) {
            return None;
        }

        let mut ends = Vec::new();
        if body.len() <= 1 && joined.contains("=== ") {
            let mut start = 0usize;
            for line in joined.split_inclusive('\n') {
                let title = line.trim_end();
                if (9..=160).contains(&title.len())
                    && title.starts_with("=== ")
                    && title.ends_with(" ===")
                {
                    ends.push(start.checked_sub(1)?);
                    if ends.len() == MAX_SECTIONS {
                        break;
                    }
                }
                start += line.len();
            }
            if ends.len() > 1 {
                // A large preamble needs its own share of the budget too.
                if ends.first().is_some_and(|&end| end > MAX_HEADER_BYTES) {
                    ends.insert(
                        0,
                        if body.is_empty() {
                            header_end
                        } else {
                            first.len()
                        },
                    );
                    ends.truncate(MAX_SECTIONS);
                }
                ends.push(joined.len());
            } else {
                ends.clear();
            }
        }
        if ends.is_empty()
            && body.is_empty()
            && (trailing.starts_with(COMMAND_PREFIX) || trailing.starts_with(COMMAND_ARRAY_PREFIX))
        {
            ends.extend([header_end, joined.len()]);
        }
        if ends.is_empty() && !body.is_empty() {
            ends.push(first.len());
            let mut offset = first.len();
            for group in body.chunks(body.len().div_ceil(MAX_SECTIONS)) {
                for item in group {
                    offset = offset.checked_add(1)?.checked_add(item.len())?;
                }
                ends.push(offset);
            }
        }
        (ends.len() >= 2 && ends.last() == Some(&joined.len())).then(|| Self {
            ends: ends.into_boxed_slice(),
        })
    }

    /// If a scrubber removed bytes, verify that the cleaned items still
    /// exactly compose the cleaned reply. A control sequence spanning two
    /// items, for example, must fall back to ordinary whole-result clipping.
    #[must_use]
    pub fn after_cleanup(
        &self,
        raw: &str,
        cleaned: &str,
        clean: impl Fn(&str) -> String,
    ) -> Option<Self> {
        let header = self.header(raw)?;
        let mut rest = cleaned.strip_prefix(header)?;
        let mut ends = Vec::with_capacity(self.ends.len());
        ends.push(header.len());
        for part in self.items(raw) {
            rest = rest.strip_prefix('\n')?.strip_prefix(&clean(part?))?;
            ends.push(cleaned.len() - rest.len());
        }
        rest.is_empty().then(|| Self {
            ends: ends.into_boxed_slice(),
        })
    }

    fn header<'a>(&self, input: &'a str) -> Option<&'a str> {
        if self.ends.last().copied()? != input.len() {
            return None;
        }
        input.get(..*self.ends.first()?)
    }

    fn items<'a>(&self, input: &'a str) -> impl ExactSizeIterator<Item = Option<&'a str>> {
        self.ends
            .array_windows()
            .map(move |&[start, end]| input.get(start..end)?.strip_prefix('\n'))
    }

    /// Only expand command arrays after validating the cleaned text boundaries.
    /// Leave a slot for every subsequent text item, including a final summary.
    #[must_use]
    pub fn batch<'a>(&self, input: &'a str) -> Option<Batch<'a>> {
        let header = self.header(input)?;
        let mut items = self.items(input);
        let mut parts = Vec::with_capacity(items.len());
        while let Some(item) = items.next() {
            let text = item?;
            let available = MAX_SECTIONS.checked_sub(parts.len() + items.len())?;
            if let Some(commands) = command_array_parts(text, available) {
                parts.extend(commands);
            } else {
                parts.push(Part { text, member: None });
            }
        }
        // A lone serialized command can also hide a diagnostic half way
        // through its one physical line. Unknown results keep the ordinary
        // output policy, including arrays we could not validate.
        if let [part] = parts.as_slice()
            && Command::from_text(part.text).is_none()
        {
            return None;
        }
        Some(Batch { header, parts })
    }
}

/// A single exec or wait reply, in emission order.
pub struct Batch<'a> {
    header: &'a str,
    parts: Vec<Part<'a>>,
}

struct Part<'a> {
    text: &'a str,
    member: Option<ArrayMember>,
}

#[derive(Clone, Copy)]
struct ArrayMember {
    offset: usize,
    last: bool,
}

impl Batch<'_> {
    /// text(await tools.exec_command(...)) escapes every newline and quote.
    /// Only reformat known envelopes if this keeps the complete output inline.
    /// Retain status, running handles, timing and original token counts.
    #[must_use]
    pub fn compact(&self, limit: usize) -> Option<String> {
        if !self
            .parts
            .iter()
            .any(|s| s.text.starts_with(COMMAND_PREFIX))
        {
            return None;
        }
        let mut out = String::with_capacity(limit.min(self.header.len() + 512));
        out.push_str(self.header);
        let mut changed = false;
        for item in &self.parts {
            let part = item.text;
            out.push('\n');
            if let Some((command, output)) = Command::parse(part, limit.checked_sub(out.len())?) {
                let _ = write!(
                    out,
                    "[chunk_id={} wall_time_seconds={}",
                    command.chunk_id, command.wall_time_seconds
                );
                if let Some(code) = command.exit_code {
                    let _ = write!(out, " exit_code={code}");
                }
                if let Some(id) = command.session_id {
                    let _ = write!(out, " session_id={id}");
                }
                if let Some(tokens) = command.original_token_count {
                    let _ = write!(out, " original_token_count={tokens}");
                }
                out.push_str("]\n");
                if out.len() + output.len() > limit {
                    return None;
                }
                out.push_str(&output);
                changed = true;
            } else if item.member.is_some() {
                return None;
            } else {
                if out.len() + part.len() > limit {
                    return None;
                }
                out.push_str(part);
            }
        }
        changed.then_some(out)
    }

    /// Water filling assigns unused space from short items to larger items.
    /// The clipping callback gets one-based lines in the original spill,
    /// including the status header, any empty items and inter-item newlines.
    /// Array members share one line and use a zero-based byte offset on it.
    #[must_use]
    pub fn preview(
        &self,
        limit: usize,
        mut clip: impl FnMut(&str, RangeInclusive<usize>, Option<usize>, usize) -> String,
    ) -> Option<String> {
        // One separator per part and a pair of brackets per array.
        let arrays = self
            .parts
            .iter()
            .filter(|p| p.member.is_some_and(|m| m.last))
            .count();
        let mut left = limit.checked_sub(self.header.len() + self.parts.len() + arrays * 2)?;
        let mut lengths: Vec<_> = self.parts.iter().map(|s| s.text.len()).collect();
        lengths.sort_unstable();
        let mut cap = 0;
        for (i, &len) in lengths.iter().enumerate() {
            cap = left / (lengths.len() - i);
            if len >= cap {
                break;
            }
            left -= len;
        }
        if cap < 96 {
            return None;
        }
        let mut out = String::with_capacity(limit);
        out.push_str(self.header);
        let mut line = self.header.bytes().filter(|&c| c == b'\n').count() + 2;
        for item in &self.parts {
            let part = item.text;
            let offset = item.member.map(|m| m.offset);
            out.push_str(match offset {
                None => "\n",
                Some(1) => "\n[",
                Some(_) => ",",
            });
            let last = if offset.is_some() {
                line
            } else {
                line + part.bytes().filter(|&c| c == b'\n').count()
            };
            if part.len() <= cap {
                out.push_str(part);
            } else {
                // A narrow slice of a serialized command may contain only
                // metadata. Keep its status and clip the original, escaped
                // output on the same physical line. Offsets still point to
                // the complete envelope in the saved cell.
                let start = out.len();
                let body = if cap < NARROW_ITEM_BYTES
                    && line == last
                    && let Some(cmd) = Command::from_text(part)
                {
                    if let Some(code) = cmd.exit_code {
                        let _ = write!(out, "exit_code={code} ");
                    }
                    if let Some(id) = cmd.session_id {
                        let _ = write!(out, "session_id={id} ");
                    }
                    cmd.output.get()
                } else {
                    part
                };
                let room = cap.checked_sub(out.len() - start)?;
                let end = last - usize::from(body.ends_with('\n'));
                let excerpt = clip(body, line..=end, offset, room);
                if excerpt.len() > room {
                    return None;
                }
                out.push_str(&excerpt);
            }
            if let Some(member) = item.member {
                if !member.last {
                    continue;
                }
                out.push(']');
            }
            line = last + 1;
        }
        Some(out)
    }
}

const COMMAND_PREFIX: &str = "{\"chunk_id\":";
const COMMAND_ARRAY_PREFIX: &str = "[{\"chunk_id\":";

fn command_array_parts(text: &str, available: usize) -> Option<Vec<Part<'_>>> {
    if available < 2 || !text.starts_with(COMMAND_ARRAY_PREFIX) || text.contains(['\r', '\n']) {
        return None;
    }
    let mut input = text.strip_prefix('[')?.strip_suffix(']')?;
    let mut parts = Vec::new();
    loop {
        if parts.len() == available || !input.starts_with(COMMAND_PREFIX) {
            return None;
        }
        // Borrow the encoded output even for a very large escaped log.
        let mut stream = serde_json::Deserializer::from_str(input).into_iter::<Command<'_>>();
        if !stream.next()?.ok()?.is_command() {
            return None;
        }
        let (item, rest) = input.split_at_checked(stream.byte_offset())?;
        parts.push(Part {
            text: item,
            member: Some(ArrayMember {
                offset: text.len() - input.len() - 1, // exclude the closing bracket
                last: rest.is_empty(),
            }),
        });
        if rest.is_empty() {
            return (parts.len() > 1).then_some(parts);
        }
        input = rest.strip_prefix(',')?;
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Command<'a> {
    chunk_id: &'a str,
    wall_time_seconds: f64,
    exit_code: Option<i32>,
    session_id: Option<u64>,
    original_token_count: Option<u64>,
    #[serde(borrow)]
    output: &'a serde_json::value::RawValue,
}

impl<'a> Command<'a> {
    fn is_command(&self) -> bool {
        self.chunk_id.len() == 6
            && self.chunk_id.bytes().all(|b| b.is_ascii_hexdigit())
            && (self.exit_code.is_some() || self.session_id.is_some())
            && self.output.get().starts_with('"')
    }

    fn from_text(text: &'a str) -> Option<Self> {
        if !text.starts_with(COMMAND_PREFIX) {
            return None;
        }
        let command: Self = serde_json::from_str(text).ok()?;
        command.is_command().then_some(command)
    }

    fn parse(text: &'a str, remaining: usize) -> Option<(Self, Cow<'a, str>)> {
        #[derive(Deserialize)]
        struct Output<'a>(#[serde(borrow)] Cow<'a, str>);

        // An escaped code point costs at most six bytes per decoded byte.
        // Avoid allocating a megabyte-sized string just to reject it.
        if text.len() > remaining.saturating_mul(6).saturating_add(256) {
            return None;
        }
        let value = Self::from_text(text)?;
        let Output(output) = serde_json::from_str(value.output.get()).ok()?;
        (!output
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\t')))
        .then_some((value, output))
    }
}
