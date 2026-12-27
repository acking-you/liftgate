//! Treat the terminal as a control surface. Never interpret assistant answers here.

use crate::Error;
use std::fmt::Write as _;
use std::num::NonZeroU16;
use unicode_normalization::UnicodeNormalization;

pub(crate) const ROWS: u16 = 50;
pub(crate) const COLS: u16 = 200;
const MAX_INPUT: usize = 1024 * 1024;

/// Both supported CLIs represent pasted images in UserPromptSubmit. The
/// observed attachment labels and our own private filenames are the only
/// prefixes accepted. Never skip an arbitrary number of lines in the prompt.
pub(crate) struct Expected {
    pub text: String,
    pub labels: String,
    pub paths: String,
}

impl Expected {
    pub fn matches(&self, prompt: &str) -> bool {
        prompt.strip_prefix(&self.labels) == Some(&self.text)
            || (!self.paths.is_empty() && prompt.strip_prefix(&self.paths) == Some(&self.text))
    }
}

pub(crate) fn normalize(text: &str) -> Result<String, Error> {
    if text.len() > MAX_INPUT {
        return Err(Error::Overflow);
    }
    let mut result = String::with_capacity(text.len());
    for ch in text.replace("\r\n", "\n").nfc() {
        match ch {
            '\t' => result.push_str("    "),
            '\n' | '\r' => result.push('\n'),
            '\u{ad}'
            | '\u{61c}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}' => {}
            c if c.is_control() => {}
            c => result.push(c),
        }
    }
    result.truncate(result.trim_end().len());
    let first = result.trim_start();
    if first.is_empty() {
        return Err(Error::Input);
    }
    if first.starts_with(['!', '/', '#', '~', '@'])
        || first.starts_with("./")
        || first.starts_with("../")
        || first.starts_with("file:")
        || first.starts_with(['\'', '"'])
        || matches!(
            first.to_ascii_lowercase().as_str(),
            "exit" | "quit" | ":q" | ":q!" | ":wq" | ":quit" | "logout"
        )
    {
        result.insert_str(0, "[user message]\n");
    }
    if result.len() > MAX_INPUT {
        return Err(Error::Overflow);
    }
    Ok(result)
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

    pub fn has_suffix(&self, prompt: &str) -> bool {
        let suffix = prompt.trim_end().lines().next_back().unwrap_or("");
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
