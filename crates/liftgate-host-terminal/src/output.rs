use std::collections::VecDeque;

use serde::Serialize;

use super::TerminalError;

const PAGE: usize = 16 * 1024;

/// Cursors count bytes in the UTF-8 stream. A slow viewer gets an explicit gap.
#[derive(Serialize)]
pub struct Page {
    pub data: String,
    pub next: u64,
    pub dropped_bytes: u64,
    pub end: Option<End>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum End {
    Exit { code: Option<i32> },
    Closed,
}

pub(super) struct Output {
    bytes: VecDeque<u8>,
    limit: usize,
    next: u64,
    pub(super) end: Option<End>,
}

fn continuation(byte: u8) -> bool {
    byte & 0xc0 == 0x80
}

impl Output {
    pub(super) fn new(limit: usize) -> Self {
        Self {
            bytes: VecDeque::with_capacity(limit),
            limit,
            next: 0,
            end: None,
        }
    }

    pub(super) fn push(&mut self, text: &str) {
        self.next = self.next.saturating_add(text.len() as u64);
        let keep = self.limit.saturating_sub(text.len());
        self.bytes.drain(..self.bytes.len().saturating_sub(keep));
        let skip = text.len().saturating_sub(self.limit);
        self.bytes.extend(text.bytes().skip(skip));
        while self.bytes.front().copied().is_some_and(continuation) {
            self.bytes.pop_front();
        }
    }

    pub(super) fn caught_up(&self, after: u64) -> bool {
        self.end.is_none() && after == self.next
    }

    pub(super) fn page(&self, after: u64) -> Result<Page, TerminalError> {
        let first = self.next.saturating_sub(self.bytes.len() as u64);
        let begin =
            usize::try_from(after.saturating_sub(first)).map_err(|_| TerminalError::Cursor)?;
        if begin > self.bytes.len() || self.bytes.get(begin).copied().is_some_and(continuation) {
            return Err(TerminalError::Cursor);
        }
        let mut end = (begin + PAGE).min(self.bytes.len());
        while self.bytes.get(end).copied().is_some_and(continuation) {
            end -= 1;
        }
        let data = String::from_utf8(self.bytes.range(begin..end).copied().collect())
            .map_err(|_| TerminalError::Cursor)?;
        Ok(Page {
            data,
            next: first + end as u64,
            dropped_bytes: first.saturating_sub(after),
            end: self.end.filter(|_| end == self.bytes.len()),
        })
    }
}
