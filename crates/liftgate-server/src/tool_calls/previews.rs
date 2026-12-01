use super::*;

pub(super) fn estimate_tokens(bytes: usize) -> u64 {
    u64::try_from(bytes.saturating_add(3) / 4).unwrap_or(u64::MAX)
}

/// One-line preview with whitespace runs collapsed.
pub(super) fn preview(text: &str) -> String {
    let mut out = String::with_capacity(PREVIEW_CHARS.min(text.len()) + 3);
    let mut chars = 0usize;
    let mut pending_space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if chars >= PREVIEW_CHARS {
            out.push('…');
            break;
        }
        if pending_space {
            out.push(' ');
            chars = chars.saturating_add(1);
            pending_space = false;
        }
        out.push(ch);
        chars = chars.saturating_add(1);
    }
    out
}

// ---------------------------------------------------------------------------
// Image header probing
// ---------------------------------------------------------------------------

fn base64_value(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' | b'-' => Some(62),
        b'/' | b'_' => Some(63),
        _ => None,
    }
}

/// Decodes the leading `max_chars` of a base64 string, skipping whitespace.
fn decode_base64_prefix(data: &str, max_chars: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(max_chars / 4 * 3);
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    for &byte in data.as_bytes().iter().take(max_chars) {
        if byte == b'=' {
            break;
        }
        let Some(value) = base64_value(byte) else {
            continue;
        };
        acc = (acc << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xFF) as u8);
        }
    }
    out
}

fn be_u16(bytes: &[u8], at: usize) -> Option<u32> {
    let b = bytes.get(at..at.checked_add(2)?)?;
    Some(u32::from(u16::from_be_bytes([*b.first()?, *b.get(1)?])))
}

fn le_u16(bytes: &[u8], at: usize) -> Option<u32> {
    let b = bytes.get(at..at.checked_add(2)?)?;
    Some(u32::from(u16::from_le_bytes([*b.first()?, *b.get(1)?])))
}

fn be_u32(bytes: &[u8], at: usize) -> Option<u32> {
    let b = bytes.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes([
        *b.first()?,
        *b.get(1)?,
        *b.get(2)?,
        *b.get(3)?,
    ]))
}

fn le_u24(bytes: &[u8], at: usize) -> Option<u32> {
    let b = bytes.get(at..at.checked_add(3)?)?;
    Some(u32::from(*b.first()?) | (u32::from(*b.get(1)?) << 8) | (u32::from(*b.get(2)?) << 16))
}

fn jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2usize;
    loop {
        if *bytes.get(i)? != 0xFF {
            i = i.checked_add(1)?;
            continue;
        }
        let marker = *bytes.get(i.checked_add(1)?)?;
        match marker {
            0xFF => i = i.checked_add(1)?,
            0xD8 | 0x01 | 0xD0..=0xD7 => i = i.checked_add(2)?,
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => {
                let height = be_u16(bytes, i.checked_add(5)?)?;
                let width = be_u16(bytes, i.checked_add(7)?)?;
                return Some((width, height));
            }
            _ => {
                let len = usize::try_from(be_u16(bytes, i.checked_add(2)?)?).ok()?;
                i = i.checked_add(2)?.checked_add(len)?;
            }
        }
    }
}

fn webp_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    match bytes.get(12..16)? {
        b"VP8 " => Some((le_u16(bytes, 26)? & 0x3FFF, le_u16(bytes, 28)? & 0x3FFF)),
        b"VP8L" => {
            let b1 = u32::from(*bytes.get(21)?);
            let b2 = u32::from(*bytes.get(22)?);
            let b3 = u32::from(*bytes.get(23)?);
            let b4 = u32::from(*bytes.get(24)?);
            let width = 1 + (b1 | ((b2 & 0x3F) << 8));
            let height = 1 + ((b2 >> 6) | (b3 << 2) | ((b4 & 0x0F) << 10));
            Some((width, height))
        }
        b"VP8X" => Some((1 + le_u24(bytes, 24)?, 1 + le_u24(bytes, 27)?)),
        _ => None,
    }
}

/// Width and height of a base64 PNG, GIF, JPEG or WebP image, read from its header only.
#[must_use]
pub fn image_dimensions(base64_data: &str) -> Option<(u32, u32)> {
    let bytes = decode_base64_prefix(base64_data, IMAGE_PROBE_BASE64_CHARS);
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some((be_u32(&bytes, 16)?, be_u32(&bytes, 20)?));
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some((le_u16(&bytes, 6)?, le_u16(&bytes, 8)?));
    }
    if bytes.starts_with(&[0xFF, 0xD8]) {
        return jpeg_dimensions(&bytes);
    }
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        return webp_dimensions(&bytes);
    }
    None
}
