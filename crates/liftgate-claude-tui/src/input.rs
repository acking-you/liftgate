//! Treat the terminal as a control surface. Never interpret assistant answers here.

use crate::Error;
use std::fmt::Write as _;
use std::num::NonZeroU16;
use unicode_normalization::UnicodeNormalization;

pub(crate) const ROWS: u16 = 50;
pub(crate) const COLS: u16 = 200;
/// Transport ceiling. A separate per-model budget includes the request's
/// system instructions, images, tool schemas and reserved generation tokens.
pub const MAX_INPUT: usize = 1024 * 1024;
pub const MAX_IMAGES: usize = 16;
pub const MAX_IMAGE_BYTES: usize = 24 * 1024 * 1024;

fn too_large(actual: usize) -> Error {
    Error::InputLimit {
        field: "prompt bytes",
        actual,
        limit: MAX_INPUT,
    }
}

/// Both supported CLIs represent pasted images in UserPromptSubmit. The
/// observed attachment labels and our own private filenames are the only
/// prefixes accepted. Never skip an arbitrary number of lines in the prompt.
pub(crate) struct Expected {
    pub text: String,
    pub labels: String,
    pub paths: String,
}

impl Expected {
    pub(crate) fn strip_images<'a>(&self, prompt: &'a str) -> Option<&'a str> {
        prompt.strip_prefix(&self.labels).or_else(|| {
            if self.paths.is_empty() {
                None
            } else {
                prompt.strip_prefix(&self.paths)
            }
        })
    }

    pub fn matches(&self, prompt: &str) -> bool {
        prompt.strip_prefix(&self.labels) == Some(&self.text)
            || (!self.paths.is_empty() && prompt.strip_prefix(&self.paths) == Some(&self.text))
    }
}

/// The counter and the terminal use the same conversion. After exceeding
/// the ceiling only count bytes, never allocate an oversized paste buffer.
fn measure(text: &str) -> (usize, String) {
    let mut result = String::with_capacity(text.len().min(MAX_INPUT));
    let mut size = 0usize;
    let mut trimmed = 0usize;
    let mut prefix = String::new();
    let mut started = false;
    for ch in text.replace("\r\n", "\n").nfc() {
        let ch = match ch {
            '\n' | '\r' => '\n',
            '\t' => '\t',
            '\u{ad}'
            | '\u{61c}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}' => continue,
            c if c.is_control() => continue,
            c => c,
        };
        size = size.saturating_add(if ch == '\t' { 4 } else { ch.len_utf8() });
        if !ch.is_whitespace() {
            trimmed = size;
            started = true;
        }
        if started && prefix.len() < 12 {
            prefix.push(ch);
        }
        if size <= MAX_INPUT {
            if ch == '\t' {
                result.push_str("    ");
            } else {
                result.push(ch);
            }
        }
    }
    result.truncate(trimmed);
    let first = prefix.trim_end();
    let protect = first.starts_with(['!', '/', '#', '~', '@'])
        || first.starts_with("./")
        || first.starts_with("../")
        || first.starts_with("file:")
        || first.starts_with(['\'', '"'])
        || (result.trim_start().len() <= 7
            && trimmed <= MAX_INPUT
            && matches!(
                result.trim_start().to_ascii_lowercase().as_str(),
                "exit" | "quit" | ":q" | ":q!" | ":wq" | ":quit" | "logout"
            ));
    if protect {
        const PREFIX: &str = "[user message]\n";
        trimmed = trimmed.saturating_add(PREFIX.len());
        if trimmed <= MAX_INPUT {
            result.insert_str(0, PREFIX);
        }
    }
    (trimmed, result)
}

pub fn normalized_bytes(text: &str) -> usize {
    measure(text).0
}

pub(crate) fn normalize(text: &str) -> Result<String, Error> {
    let (size, result) = measure(text);
    if size > MAX_INPUT {
        return Err(too_large(size));
    }
    if result.is_empty() {
        return Err(Error::Input);
    }
    Ok(result)
}

/// An earlier </user> can be visible for several redraws after the last
/// PTY write. For repeated markup wait for a distinct penultimate frame,
/// then append the original final byte. Do not inject sentinel text.
pub(crate) fn repeated_end(text: &str) -> Option<&str> {
    let (prior, end) = text.rsplit_once('\n')?;
    let tag = end.strip_prefix("</")?.strip_suffix('>')?;
    if tag.is_empty()
        || tag.len() > 12
        || !tag.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
    {
        return None;
    }
    let incomplete = end.strip_suffix('>')?;
    if prior.lines().any(|s| s.ends_with(end))
        && !prior.lines().any(|s| s.trim_end().ends_with(incomplete))
    {
        text.strip_suffix('>')
    } else {
        None
    }
}

/// Split at scalar boundaries and count UTF-16 units as the CLI does. Limit
/// newlines separately to avoid turning the paste into an attachment.
pub(crate) fn chunk(text: &str) -> (&str, &str) {
    let mut units = 0;
    let mut lines = 0;
    for (i, ch) in text.char_indices() {
        // Pasting a single path can attach a local image, even in the
        // middle of a longer message. Never paste a path separator and
        // the file name together at a possible path boundary. Only our
        // separate image path in prepare_input may use that shortcut.
        if matches!(ch, '/' | '\\')
            && (i == 0
                || text
                    .get(..i)
                    .and_then(|s| s.chars().next_back())
                    .is_some_and(|c| {
                        c.is_whitespace()
                            || matches!(c, '\'' | '"' | '.' | '~' | ':' | '(' | '[' | '@')
                    }))
        {
            return text.split_at(if i == 0 { 1 } else { i });
        }
        lines += usize::from(ch == '\n');
        units += ch.len_utf16();
        if units > 780 || lines > 2 {
            return text.split_at(i);
        }
    }
    (text, "")
}

/// One PTY write can carry multiple *separate* bracketed pastes. Keep the
/// literal path, line and UTF-16 guards on each part. No user data is ever
/// typed outside a bracket. Bound both the batch and outstanding PTY writes.
pub(crate) fn paste_batch<'a>(mut text: &'a str, batch: &mut String, large: bool) -> &'a str {
    batch.clear();
    for _ in 0..if large { 32 } else { 1 } {
        let (part, next) = chunk(text);
        batch.push_str("\x1b[200~");
        batch.push_str(part);
        batch.push_str("\x1b[201~");
        text = next;
        if text.is_empty() || batch.len() >= 6 * 1024 {
            break;
        }
    }
    text
}

#[derive(Default)]
struct Replies(String);

impl vt100::Callbacks for Replies {
    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        first: Option<u8>,
        _: Option<u8>,
        params: &[&[u16]],
        command: char,
    ) {
        if self.0.len() > 1024 {
            return;
        }
        match (command, first, params.first().and_then(|p| p.first())) {
            ('n', None, Some(6)) => {
                let (y, x) = screen.cursor_position();
                let _ = write!(self.0, "\x1b[{};{}R", y + 1, x + 1);
            }
            ('n', None, Some(5)) => self.0.push_str("\x1b[0n"),
            ('c', None, _) => self.0.push_str("\x1b[?1;2c"),
            ('c', Some(b'>'), _) => self.0.push_str("\x1b[>0;276;0c"),
            _ => {}
        }
    }
    fn unhandled_osc(&mut self, _: &mut vt100::Screen, params: &[&[u8]]) {
        if self.0.len() > 1024 {
            return;
        }
        match params {
            [b"10", b"?"] => self.0.push_str("\x1b]10;rgb:ffff/ffff/ffff\x1b\\"),
            [b"11", b"?"] => self.0.push_str("\x1b]11;rgb:0000/0000/0000\x1b\\"),
            _ => {}
        }
    }
}

pub(crate) struct Screen(vt100::Parser<Replies>);

impl Screen {
    pub fn new() -> Self {
        Self(vt100::Parser::new_with_callbacks(
            NonZeroU16::new(ROWS).unwrap_or(NonZeroU16::MIN),
            NonZeroU16::new(COLS).unwrap_or(NonZeroU16::MIN),
            0,
            Replies::default(),
        ))
    }

    pub fn process(&mut self, bytes: &[u8]) -> String {
        self.0.process(bytes);
        std::mem::take(&mut self.0.callbacks_mut().0)
    }

    pub fn ready(&self) -> bool {
        let screen = self.0.screen();
        let text = screen.contents();
        let bottom = text.trim_end().lines().rev().take(5);
        screen.bracketed_paste()
            && bottom.into_iter().any(|s| {
                let line = s.trim();
                line == "❯" || line.starts_with("❯ Try ") || line.starts_with("❯ Ask ")
            })
            && !self.dialog()
    }

    pub fn dialog(&self) -> bool {
        let text = self.0.screen().contents();
        let mut bottom = text.trim_end().lines().rev().take(6);
        bottom.any(|line| {
            let line = line.trim();
            // Restored answers can quote the choices verbatim. A real
            // selection row or confirmation footer remains a hard stop.
            if line.starts_with(['⏺', '›']) {
                return false;
            }
            let line = line.to_ascii_lowercase();
            line.starts_with("❯ 1.")
                || line.starts_with("❯ 2.")
                || (!line.starts_with("❯ ")
                    && (line.contains("enter to confirm")
                        || line.contains("enter to continue")
                        || line.contains("yes, i trust")
                        || line.contains("yes, turn on code mode")))
        })
    }

    pub fn mode(&self) -> Option<bool> {
        // Only the startup banner states the mode. A resumed conversation
        // can quote either label, including the opposite of the active mode.
        let contents = self.0.screen().contents();
        for line in contents.lines().take(16) {
            let line = line.trim().trim_matches(['│', '┃']).trim();
            if line.starts_with(['❯', '⏺', '●', '›']) {
                break;
            }
            // Claude Code 2.1.358 prefixes its startup status with a warning
            // symbol. Strip only that decoration, never arbitrary prose.
            let line = line
                .strip_prefix('⚠')
                .map_or(line, |s| s.trim_start_matches('\u{fe0f}').trim_start());
            let label = line.split_once(" · ").map_or(line, |(label, _)| label);
            let label = label.trim_end_matches('.').to_ascii_lowercase();
            match label.as_str() {
                "code mode (experimental) is on"
                | "code mode is on"
                | "code mode on"
                | "code mode enabled" => return Some(true),
                "ordinary"
                | "ordinary mode"
                | "code mode (experimental) is off"
                | "code mode is off"
                | "code mode off"
                | "code mode disabled"
                | "code mode is not available"
                | "code mode isn't available" => return Some(false),
                _ if label.starts_with("code mode (experimental) isn't available")
                    || label.starts_with("code mode is not available:") =>
                {
                    return Some(false);
                }
                _ => {}
            }
        }
        None
    }

    pub fn has_suffix(&self, prompt: &str, stale: Option<&str>) -> bool {
        let suffix = prompt.trim_end().lines().next_back().unwrap_or("");
        let stale = stale.and_then(|s| s.lines().next_back());
        let len = suffix.char_indices().rev().nth(15).map_or(0, |(i, _)| i);
        let suffix = suffix.get(len..).unwrap_or(suffix);
        let screen = self.0.screen();
        if !screen.bracketed_paste() || suffix.is_empty() {
            return false;
        }
        let text = screen.contents();
        let mut rows = text.trim_end().lines().rev().take(6).peekable();
        while let Some(row) = rows.next() {
            let row = row.trim_end();
            // Prefer the newest row. Older copies of the same closing tag
            // may still be in view below the usual line-wrap boundary.
            if stale.is_some_and(|s| row.ends_with(s)) {
                return false;
            }
            if row.ends_with(suffix) {
                return true;
            }
            // Ink can redraw a wrapped line as two separate rows. Allow the
            // suffix to straddle the wrap. The hook still checks the whole input.
            if let Some(prefix) = suffix.strip_suffix(row.trim_start())
                && !row.trim().is_empty()
                && rows
                    .peek()
                    .is_some_and(|above| above.trim_end().ends_with(prefix.trim_end()))
            {
                return true;
            }
        }
        false
    }

    pub fn images(&self) -> (usize, Option<u32>) {
        let text = self.0.screen().contents();
        let mut count = 0;
        let mut last = None;
        for part in text.split("[Image #").skip(1) {
            if let Some((n, _)) = part.split_once(']')
                && let Ok(id) = n.parse()
            {
                count += 1;
                last = Some(id);
            }
        }
        (count, last)
    }
}

#[cfg(test)]
mod limits {
    use super::*;

    #[test]
    fn repeated_tags_wait_for_two_distinct_terminal_frames() {
        let text = "<user>\n第一段\n</user>\n<user>\n\n🤖\n</user>";
        let before = repeated_end(text).unwrap();
        assert_eq!(format!("{before}>"), text);
        assert_eq!(repeated_end("user\n</user>"), None);
        assert_eq!(repeated_end("a\n</user\n</user>\n</user>"), None);
        let mut screen = Screen::new();
        let _ = screen.process(b"\x1b[?2004h\r\n</user>\r\n");
        assert!(!screen.has_suffix(before, None));
        let _ = screen.process(b"</user");
        assert!(screen.has_suffix(before, None));
        assert!(!screen.has_suffix(text, Some(before)));
        let _ = screen.process(b">");
        assert!(screen.has_suffix(text, Some(before)));
    }

    #[test]
    fn measures_the_actual_normalized_paste_including_tab_and_prefix_at_the_boundary() {
        let text = format!("{}\tend\r\n", "x".repeat(MAX_INPUT - 7));
        assert_eq!(normalized_bytes(&text), MAX_INPUT);
        assert_eq!(normalize(&text).unwrap().len(), MAX_INPUT);
        let over = format!("/{}", "x".repeat(MAX_INPUT - 15));
        assert_eq!(normalized_bytes(&over), MAX_INPUT + 1);
        assert!(
            matches!(normalize(&over),Err(Error::InputLimit{actual,limit,..}) if actual==MAX_INPUT+1&&limit==MAX_INPUT)
        );
        let diacritics = "e\u{301}\r\n\u{200b}\tA";
        assert_eq!(normalize(diacritics).unwrap(), "é\n    A");
        assert_eq!(
            normalized_bytes(diacritics),
            normalize(diacritics).unwrap().len()
        );
        for original in [
            "exit",
            " ./safe",
            "🦀\u{200f}",
            "\u{1b}[200~u",
            "  \n\tX",
            "x\t  ",
        ] {
            assert_eq!(
                normalized_bytes(original),
                normalize(original).unwrap().len()
            );
        }
    }

    #[test]
    fn bounded_literal_batches_preserve_unicode_and_path_guards() {
        let text = "看 /one.png\n../two\\name\nand end 🦀\n".repeat(7200);
        let mut remaining = text.as_str();
        let mut batch = String::new();
        let mut recovered = String::new();
        while !remaining.is_empty() {
            remaining = paste_batch(remaining, &mut batch, true);
            assert!(batch.len() < 10 * 1024);
            for item in batch.split_terminator("\x1b[201~") {
                let part = item.strip_prefix("\x1b[200~").unwrap();
                assert!(part.encode_utf16().count() <= 780);
                assert!(part.matches('\n').count() <= 2);
                assert!(!part.contains("/one.png"));
                recovered.push_str(part);
            }
        }
        assert_eq!(recovered, text);
    }
}
