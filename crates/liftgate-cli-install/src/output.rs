//! An installer's output as the dashboard shows it: its last lines without terminal escapes,
//! bounded, with the proxy's address hidden, and the stage and percentage it reports.

use std::collections::VecDeque;

use liftgate_transfer_progress::TransferStage;

/// Lines kept for the page.
pub(crate) const MAX_LINES: usize = 40;
/// Characters kept of a line.
const MAX_LINE_CHARS: usize = 240;
/// Bytes a line may gather before it is cut (an installer that never ends one).
const MAX_PENDING_BYTES: usize = 4096;

/// One stream's output not yet ended by a newline.
#[derive(Default)]
struct Pending {
    bytes: Vec<u8>,
    /// The line a carriage return keeps rewriting (a progress bar), shown last.
    live: Option<String>,
}

#[derive(Default)]
pub(crate) struct OutputLog {
    lines: VecDeque<String>,
    pending: [Pending; 2],
    /// Text never shown: the proxy's address, which may hold a password.
    hidden: Vec<String>,
}

/// What a piece of output said about the run: the stage it last named, and the percentage it
/// last gave in that stage.
#[derive(Default)]
pub(crate) struct Heard {
    pub stage: Option<TransferStage>,
    pub percent: Option<f32>,
}

impl OutputLog {
    pub(crate) fn hiding(hidden: Vec<String>) -> Self {
        Self {
            hidden: hidden.into_iter().filter(|s| !s.is_empty()).collect(),
            ..Self::default()
        }
    }

    /// The lines to show, the rewritten ones last.
    pub(crate) fn lines(&self) -> VecDeque<String> {
        let mut lines = self.lines.clone();
        for live in self
            .pending
            .iter()
            .filter_map(|pending| pending.live.as_ref())
        {
            if lines.len() >= MAX_LINES {
                lines.pop_front();
            }
            lines.push_back(live.clone());
        }
        lines
    }

    /// Takes `chunk` of stream `stream` (0 stdout, 1 stderr).
    pub(crate) fn feed(&mut self, stream: usize, chunk: &[u8]) -> Heard {
        let mut heard = Heard::default();
        let Some(pending) = self.pending.get_mut(stream) else {
            return heard;
        };
        let mut ended: Vec<(Vec<u8>, bool)> = Vec::new();
        let mut live = pending.live.take();
        for &byte in chunk {
            match byte {
                b'\n' => ended.push((std::mem::take(&mut pending.bytes), true)),
                b'\r' => ended.push((std::mem::take(&mut pending.bytes), false)),
                _ if pending.bytes.len() < MAX_PENDING_BYTES => pending.bytes.push(byte),
                _ => {
                    ended.push((std::mem::take(&mut pending.bytes), true));
                    pending.bytes.push(byte);
                }
            }
        }
        for (bytes, newline) in ended {
            let line = self.clean(&bytes);
            hear(&line, &mut heard);
            let blank = line.trim().is_empty();
            if !newline {
                if !blank {
                    live = Some(line);
                }
                continue;
            }
            // A newline ends the line, or the progress line a carriage return left (`\r\n`).
            let rewritten = live.take();
            let finished = if blank { rewritten } else { Some(line) };
            if let Some(finished) = finished {
                if self.lines.len() >= MAX_LINES {
                    self.lines.pop_front();
                }
                self.lines.push_back(finished);
            }
        }
        if let Some(pending) = self.pending.get_mut(stream) {
            pending.live = live;
        }
        heard
    }

    /// Ends both streams: what they left without a newline becomes a line.
    pub(crate) fn finish(&mut self) {
        for stream in 0..2 {
            self.feed(stream, b"\n");
        }
    }

    fn clean(&self, bytes: &[u8]) -> String {
        let text = String::from_utf8_lossy(bytes);
        let mut line = strip_escapes(&text);
        for hidden in &self.hidden {
            if line.contains(hidden.as_str()) {
                line = line.replace(hidden.as_str(), "<proxy>");
            }
        }
        if line.chars().count() > MAX_LINE_CHARS {
            line = line.chars().take(MAX_LINE_CHARS).chain(['…']).collect();
        }
        line
    }
}

/// `text` without terminal control sequences (colours, cursor moves, titles) or other control
/// characters.
fn strip_escapes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next() {
                // CSI: parameters, then one final byte.
                Some('[') => {
                    for c in chars.by_ref() {
                        if ('\u{40}'..='\u{7e}').contains(&c) {
                            break;
                        }
                    }
                }
                // OSC: until BEL or ESC \.
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' || (c == '\u{1b}' && chars.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                }
                // nF, such as `ESC ( B` from `tput sgr0`: intermediates, then one final byte.
                Some('\u{20}'..='\u{2f}') => {
                    for c in chars.by_ref() {
                        if !('\u{20}'..='\u{2f}').contains(&c) {
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\t' => out.push(' '),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// What `line` says of the stage and the percentage done.
fn hear(line: &str, heard: &mut Heard) {
    let percent = last_percent(line);
    let lower = line.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    let stage = if has(&["verif", "checksum", "sha256", "signature"]) {
        Some(TransferStage::Verifying)
    } else if has(&["extract", "unpack", "decompress"]) {
        Some(TransferStage::Extracting)
    } else if has(&["download", "fetch", "npm http "]) {
        Some(TransferStage::Downloading)
    } else if has(&[
        "install", "added ", "linked", "changed ", "copying", "moving",
    ]) {
        Some(TransferStage::Installing)
    } else {
        None
    };
    // A stage's percentage is the one said since it began.
    if stage.is_some() {
        heard.stage = stage;
        heard.percent = percent;
    } else if percent.is_some() {
        heard.percent = percent;
    }
}

/// The last `NN%` or `NN.N%` in `line`, when it is between 0 and 100.
fn last_percent(line: &str) -> Option<f32> {
    line.match_indices('%').rev().find_map(|(at, _)| {
        let before = line.get(..at)?;
        let start = before
            .char_indices()
            .rev()
            .take_while(|(_, c)| c.is_ascii_digit() || *c == '.')
            .last()
            .map(|(i, _)| i)?;
        let value: f32 = before.get(start..)?.parse().ok()?;
        (0.0..=100.0).contains(&value).then_some(value)
    })
}
