//! The framing of a reply's body: a line with a length, then that much JSON, again and again.

use serde_json::Value;

/// The longest frame read, in UTF-16 units. Every frame repeats the answer so far.
pub(crate) const MAX_UNITS: usize = 16 * 1024 * 1024;

/// A frame longer than [`MAX_UNITS`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Oversized;

/// Splits a body into its frames as it arrives, in pieces cut anywhere.
#[derive(Debug, Default)]
pub(crate) struct FrameReader {
    buffer: Vec<u8>,
    frame: Option<Measured>,
}

/// The frame being read, as far as it was measured.
#[derive(Debug)]
struct Measured {
    /// UTF-16 units still to come.
    units: usize,
    /// Bytes measured; past the buffer's end while the last character is incomplete.
    end: usize,
}

impl FrameReader {
    pub(crate) fn push(&mut self, bytes: &[u8]) {
        self.buffer.extend_from_slice(bytes);
    }

    /// The next complete frame. One that is not JSON is skipped: the next one repeats its text.
    pub(crate) fn next(&mut self) -> Result<Option<Value>, Oversized> {
        let next = self.read();
        if next.is_err() {
            // Where the next frame starts is lost. Keep nothing, however much more arrives.
            *self = Self::default();
        }
        next
    }

    fn read(&mut self) -> Result<Option<Value>, Oversized> {
        loop {
            let Some(frame) = &mut self.frame else {
                let Some(newline) = self.buffer.iter().position(|b| *b == b'\n') else {
                    return if self.buffer.len() > MAX_UNITS {
                        Err(Oversized)
                    } else {
                        Ok(None)
                    };
                };
                let units = self
                    .buffer
                    .get(..newline)
                    .and_then(|line| std::str::from_utf8(line).ok())
                    .and_then(|line| line.trim().parse::<usize>().ok());
                match units {
                    Some(units) if units > MAX_UNITS => return Err(Oversized),
                    Some(units) => {
                        // The length counts the newline after it.
                        self.buffer.drain(..newline);
                        self.frame = Some(Measured { units, end: 0 });
                    }
                    // A blank line, or the `)]}'` guard the body starts with.
                    None => {
                        self.buffer.drain(..=newline);
                    }
                }
                continue;
            };
            while frame.units > 0 {
                let Some(lead) = self.buffer.get(frame.end) else {
                    return Ok(None);
                };
                let (bytes, units) = match lead {
                    0xC0..=0xDF => (2, 1),
                    0xE0..=0xEF => (3, 1),
                    0xF0..=0xF7 => (4, 2),
                    _ => (1, 1),
                };
                frame.end += bytes;
                frame.units = frame.units.saturating_sub(units);
            }
            let Some(json) = self.buffer.get(..frame.end) else {
                return Ok(None);
            };
            let parsed = serde_json::from_slice(json);
            self.buffer.drain(..frame.end);
            self.frame = None;
            if let Ok(frame) = parsed {
                return Ok(Some(frame));
            }
        }
    }
}
