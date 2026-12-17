//! HTTP/1.1 framing shared by the one-shot and event-stream clients.
use std::ops::Range;

use crate::error::GatewayTransportError as Error;

pub(super) struct Head {
    pub status: u16,
    pub body_start: usize,
    pub chunked: bool,
    length: Option<usize>,
}

fn header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

pub(super) fn head(buf: &[u8]) -> Result<Option<Head>, Error> {
    let Some(end) = header_end(buf) else {
        return Ok(None);
    };
    let headers = std::str::from_utf8(buf.get(..end).unwrap_or_default())
        .map_err(|_| Error::NonUtf8Headers)?;
    let mut lines = headers.split("\r\n");
    let status = lines
        .next()
        .ok_or(Error::MissingStatusLine)?
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or(Error::InvalidStatusCode)?;
    let mut chunked = false;
    let mut length = None;
    for (name, value) in lines.filter_map(|line| line.split_once(':')) {
        if name.trim().eq_ignore_ascii_case("transfer-encoding") {
            chunked |= value
                .split(',')
                .any(|v| v.trim().eq_ignore_ascii_case("chunked"));
        } else if name.trim().eq_ignore_ascii_case("content-length") {
            let n = value.trim().parse().map_err(|_| Error::ContentLength)?;
            if length.replace(n).is_some_and(|prior| prior != n) {
                return Err(Error::ContentLength);
            }
        }
    }
    Ok(Some(Head {
        status,
        body_start: end + 4,
        chunked,
        length,
    }))
}

/// A range is relative to the start of the chunk, excluding both CRLF pairs.
pub(super) enum Chunk {
    Incomplete,
    Data(Range<usize>),
    End,
}

pub(super) fn chunk(buf: &[u8]) -> Result<Chunk, Error> {
    let Some(crlf) = buf.windows(2).position(|w| w == b"\r\n") else {
        return Ok(Chunk::Incomplete);
    };
    let line = std::str::from_utf8(buf.get(..crlf).unwrap_or_default())
        .map_err(|_| Error::InvalidChunkHeader)?;
    let hex = line.split(';').next().unwrap_or_default().trim();
    let size = usize::from_str_radix(hex, 16).map_err(|_| Error::InvalidChunkLength)?;
    if size == 0 {
        // Allow optional trailers, but wait for the terminating blank line.
        return Ok(if header_end(buf).is_some() {
            Chunk::End
        } else {
            Chunk::Incomplete
        });
    }
    let start = crlf + 2;
    let end = start.checked_add(size).ok_or(Error::InvalidChunkLength)?;
    let Some(tail) = buf.get(end..).filter(|tail| tail.len() >= 2) else {
        return Ok(Chunk::Incomplete);
    };
    if !tail.starts_with(b"\r\n") {
        return Err(Error::TruncatedChunk);
    }
    Ok(Chunk::Data(start..end))
}

pub(super) fn finish(mut raw: Vec<u8>, method: &str) -> Result<(u16, Vec<u8>), Error> {
    let head = head(&raw)?.ok_or(Error::IncompleteHeaders)?;
    if method == "HEAD" || matches!(head.status, 204 | 304) {
        raw.clear();
    } else if head.chunked {
        // Every validated payload lies after the compacted prefix, so even an
        // 8 MiB snapshot needs only its original receive buffer.
        let mut read = head.body_start;
        let mut written = 0;
        loop {
            match chunk(raw.get(read..).ok_or(Error::TruncatedChunk)?)? {
                Chunk::Incomplete => return Err(Error::TruncatedChunk),
                Chunk::End => break,
                Chunk::Data(range) => {
                    raw.copy_within(read + range.start..read + range.end, written);
                    written += range.len();
                    read += range.end + 2;
                }
            }
        }
        raw.truncate(written);
    } else {
        raw.drain(..head.body_start);
        if head.length.is_some_and(|n| n != raw.len()) {
            return Err(Error::ContentLength);
        }
    }
    Ok((head.status, raw))
}
