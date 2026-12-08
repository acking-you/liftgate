//! Connect Protocol v1 binary 5-byte envelope framing, bounded `gzip` decompression,
//! `EndStreamResponse` trailer JSON decoding, and exhaustive 16-code error classification.

use std::collections::BTreeMap;
use std::fmt;
use std::io::{Read as _, Write as _};

use base64::Engine as _;
use bytes::{Bytes, BytesMut};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;

use crate::wire::{ProtoDecodeError, ProtoMessage};

/// Connect Protocol v1 header name (`Connect-Protocol-Version`).
pub const CONNECT_PROTOCOL_VERSION_HEADER: &str = "connect-protocol-version";
/// Connect Protocol v1 version string (`"1"`).
pub const CONNECT_PROTOCOL_VERSION: &str = "1";
/// Unary binary Protobuf request/response `Content-Type`.
pub const CONTENT_TYPE_CONNECT_UNARY_PROTO: &str = "application/proto";
/// Streaming Connect binary Protobuf `Content-Type`.
pub const CONTENT_TYPE_CONNECT_STREAM_PROTO: &str = "application/connect+proto";
/// JSON `Content-Type` returned on Connect unary HTTP error responses.
pub const CONTENT_TYPE_JSON: &str = "application/json";

/// Connect envelope flag bit indicating payload compression (`gzip`).
pub const CONNECT_FLAG_COMPRESSED: u8 = 0x01;
/// Connect envelope flag bit indicating final `EndStreamResponse` JSON trailer frame.
pub const CONNECT_FLAG_END_STREAM: u8 = 0x02;
/// Fixed header size of a Connect streaming envelope (`[flags: u8][length: u32 BE]`).
pub const CONNECT_ENVELOPE_HEADER_BYTES: usize = 5;
/// Default safety cap per Connect envelope frame (both compressed and decompressed: 4 MiB).
pub const DEFAULT_MAX_CONNECT_FRAME_BYTES: usize = 4 * 1024 * 1024;

/// All 16 canonical Connect Protocol v1 error codes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConnectErrorCode {
    Canceled,
    Unknown,
    InvalidArgument,
    DeadlineExceeded,
    NotFound,
    AlreadyExists,
    PermissionDenied,
    ResourceExhausted,
    FailedPrecondition,
    Aborted,
    OutOfRange,
    Unimplemented,
    Internal,
    Unavailable,
    DataLoss,
    Unauthenticated,
}

impl ConnectErrorCode {
    /// Wire string representation defined by Connect Protocol v1.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Canceled => "canceled",
            Self::Unknown => "unknown",
            Self::InvalidArgument => "invalid_argument",
            Self::DeadlineExceeded => "deadline_exceeded",
            Self::NotFound => "not_found",
            Self::AlreadyExists => "already_exists",
            Self::PermissionDenied => "permission_denied",
            Self::ResourceExhausted => "resource_exhausted",
            Self::FailedPrecondition => "failed_precondition",
            Self::Aborted => "aborted",
            Self::OutOfRange => "out_of_range",
            Self::Unimplemented => "unimplemented",
            Self::Internal => "internal",
            Self::Unavailable => "unavailable",
            Self::DataLoss => "data_loss",
            Self::Unauthenticated => "unauthenticated",
        }
    }

    /// Parses a Connect error code wire string, falling back to [`Self::Unknown`] for unrecognized tags.
    #[must_use]
    pub fn from_wire_code(raw: &str) -> Self {
        match raw.trim() {
            "canceled" | "cancelled" => Self::Canceled,
            "unknown" => Self::Unknown,
            "invalid_argument" => Self::InvalidArgument,
            "deadline_exceeded" => Self::DeadlineExceeded,
            "not_found" => Self::NotFound,
            "already_exists" => Self::AlreadyExists,
            "permission_denied" => Self::PermissionDenied,
            "resource_exhausted" => Self::ResourceExhausted,
            "failed_precondition" => Self::FailedPrecondition,
            "aborted" => Self::Aborted,
            "out_of_range" => Self::OutOfRange,
            "unimplemented" => Self::Unimplemented,
            "internal" => Self::Internal,
            "unavailable" => Self::Unavailable,
            "data_loss" => Self::DataLoss,
            "unauthenticated" => Self::Unauthenticated,
            _ => Self::Unknown,
        }
    }

    /// Maps an HTTP status code to a Connect error code per the Connect v1 HTTP-to-Error-Code specification
    /// when an upstream proxy or origin returns a non-JSON error body.
    #[must_use]
    pub const fn from_http_status(status: u16) -> Self {
        match status {
            400 => Self::Internal,
            401 => Self::Unauthenticated,
            403 => Self::PermissionDenied,
            404 => Self::Unimplemented,
            408 => Self::DeadlineExceeded,
            409 => Self::Aborted,
            412 => Self::FailedPrecondition,
            413 | 429 | 431 => Self::ResourceExhausted,
            415 => Self::Internal,
            501 => Self::Unimplemented,
            502..=504 => Self::Unavailable,
            _ => Self::Unknown,
        }
    }

    /// Exhaustive retry classifier matching every variant with no `_` wildcard arm.
    ///
    /// Per repository invariants, `ResourceExhausted` (`429` / quota / capacity) is NEVER retried.
    #[must_use]
    pub const fn is_retryable(&self) -> bool {
        match self {
            Self::Unavailable => true,
            Self::Canceled
            | Self::Unknown
            | Self::InvalidArgument
            | Self::DeadlineExceeded
            | Self::NotFound
            | Self::AlreadyExists
            | Self::PermissionDenied
            | Self::ResourceExhausted
            | Self::FailedPrecondition
            | Self::Aborted
            | Self::OutOfRange
            | Self::Unimplemented
            | Self::Internal
            | Self::DataLoss
            | Self::Unauthenticated => false,
        }
    }
}

impl fmt::Display for ConnectErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for ConnectErrorCode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for ConnectErrorCode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Ok(Self::from_wire_code(&s))
    }
}

/// Connect JSON error detail entry (`{"type": "aiserver.v1.ErrorDetails", "value": "<base64>"}`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectErrorDetail {
    #[serde(rename = "type", default)]
    pub type_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub debug: Option<serde_json::Value>,
}

impl ConnectErrorDetail {
    /// Decodes the base64-encoded Protobuf `value` field (accepting both unpadded Connect standard base64
    /// and padded standard base64).
    pub fn decode_value_bytes(&self) -> Result<Option<Vec<u8>>, base64::DecodeError> {
        let Some(raw) = self.value.as_deref() else {
            return Ok(None);
        };
        let trimmed = raw.trim().trim_end_matches('=');
        base64::engine::general_purpose::STANDARD_NO_PAD
            .decode(trimmed)
            .map(Some)
    }

    /// Decodes this detail as `aiserver.v1.ErrorDetails` if `type_url` matches.
    pub fn decode_error_details(&self) -> Option<crate::messages::ErrorDetails> {
        let t = self.type_url.trim();
        if t != "aiserver.v1.ErrorDetails" && !t.ends_with("/aiserver.v1.ErrorDetails") {
            return None;
        }
        let bytes = self.decode_value_bytes().ok()??;
        crate::messages::ErrorDetails::decode(&bytes).ok()
    }
}

#[derive(Deserialize)]
struct RawConnectErrorJson {
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    details: Vec<ConnectErrorDetail>,
}

/// Typed Connect RPC error parsed from either a unary non-200 HTTP response or a streaming
/// `EndStreamResponse` trailer frame.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Error)]
#[error("Connect RPC error ({code}): {message}")]
pub struct ConnectWireError {
    pub code: ConnectErrorCode,
    #[serde(default)]
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub details: Vec<ConnectErrorDetail>,
}

impl ConnectWireError {
    #[must_use]
    pub const fn is_retryable(&self) -> bool {
        self.code.is_retryable()
    }

    /// Extracts any decoded `aiserver.v1.ErrorDetails` entries attached to `self.details`.
    #[must_use]
    pub fn find_error_details(&self) -> Vec<crate::messages::ErrorDetails> {
        self.details
            .iter()
            .filter_map(ConnectErrorDetail::decode_error_details)
            .collect()
    }

    /// Parses a Connect JSON error object (`{"code": "...", "message": "...", "details": [...]}`).
    pub fn from_json_slice(
        http_status: Option<u16>,
        retry_after_ms: Option<u64>,
        body: &[u8],
    ) -> Result<Self, serde_json::Error> {
        let raw: RawConnectErrorJson = serde_json::from_slice(body)?;
        let code = match raw.code.as_deref() {
            Some(c) if !c.trim().is_empty() => ConnectErrorCode::from_wire_code(c),
            _ => http_status.map_or(
                ConnectErrorCode::Unknown,
                ConnectErrorCode::from_http_status,
            ),
        };
        let message = raw
            .message
            .map(|m| m.trim().to_owned())
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| format!("upstream returned Connect error `{code}`"));
        Ok(Self {
            code,
            message,
            http_status,
            retry_after_ms,
            details: raw.details,
        })
    }

    /// Converts an HTTP non-200 unary response into a [`ConnectWireError`], parsing Connect JSON
    /// when valid and falling back to Connect HTTP status mapping otherwise.
    #[must_use]
    pub fn from_http_response(status: u16, retry_after_ms: Option<u64>, body: &[u8]) -> Self {
        if let Ok(parsed) = Self::from_json_slice(Some(status), retry_after_ms, body) {
            return parsed;
        }
        let code = ConnectErrorCode::from_http_status(status);
        let text = String::from_utf8_lossy(body);
        let trimmed = text.trim();
        let message = if trimmed.is_empty() {
            format!("HTTP {status} ({code})")
        } else {
            let mut snippet: String = trimmed.chars().take(512).collect();
            if trimmed.chars().count() > 512 {
                snippet.push_str("...");
            }
            snippet
        };
        Self {
            code,
            message,
            http_status: Some(status),
            retry_after_ms,
            details: Vec::new(),
        }
    }
}

/// Parsed `EndStreamResponse` JSON payload emitted at the end of a Connect stream (`flags & 0x02 != 0`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectEndStreamResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ConnectWireError>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub metadata: BTreeMap<String, Vec<String>>,
}

/// Decoded frame yielded by [`ConnectEnvelopeDecoder`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectFrame {
    /// Decompressed Protobuf message payload bytes.
    Message(Bytes),
    /// Terminal `EndStreamResponse` JSON trailer frame (`flags & 0x02 != 0`).
    EndStream(ConnectEndStreamResponse),
}

/// Typed Connect framing / compression / codec error.
#[derive(Debug, Error)]
pub enum ConnectCodecError {
    #[error("Connect envelope payload length {frame_bytes} exceeds {max_frame_bytes} byte limit")]
    FrameTooLarge {
        frame_bytes: usize,
        max_frame_bytes: usize,
    },

    #[error("decompressed Connect gzip frame exceeded {max_frame_bytes} byte limit")]
    DecompressedFrameTooLarge { max_frame_bytes: usize },

    #[error("Connect payload size {payload_bytes} exceeds 32-bit envelope limit")]
    OutboundPayloadOverflow { payload_bytes: usize },

    #[error("unsupported Connect envelope flags 0x{flags:02x}")]
    UnsupportedFlags { flags: u8 },

    #[error("Connect gzip compression/decompression failed")]
    GzipIo {
        #[source]
        source: std::io::Error,
    },

    #[error("invalid Connect EndStreamResponse JSON")]
    InvalidEndStreamJson {
        #[source]
        source: serde_json::Error,
    },

    #[error("Connect stream emitted {remaining_bytes} trailing bytes after EndStream frame")]
    TrailingBytesAfterEndStream { remaining_bytes: usize },

    #[error("Connect stream closed mid-frame with {buffered_bytes} buffered bytes")]
    TruncatedFrameAtEof { buffered_bytes: usize },

    #[error("failed decoding Protobuf message inside Connect frame")]
    ProtoDecode {
        #[from]
        source: ProtoDecodeError,
    },
}

impl ConnectCodecError {
    /// Exhaustive retry classifier matching every variant with no `_` wildcard arm.
    #[must_use]
    pub const fn is_retryable(&self) -> bool {
        match self {
            Self::FrameTooLarge { .. }
            | Self::DecompressedFrameTooLarge { .. }
            | Self::OutboundPayloadOverflow { .. }
            | Self::UnsupportedFlags { .. }
            | Self::GzipIo { .. }
            | Self::InvalidEndStreamJson { .. }
            | Self::TrailingBytesAfterEndStream { .. }
            | Self::TruncatedFrameAtEof { .. }
            | Self::ProtoDecode { .. } => false,
        }
    }
}

/// Encodes a Connect 5-byte envelope (`[flags: u8][len: u32 big-endian][payload]`).
pub fn encode_connect_envelope(flags: u8, payload: &[u8]) -> Result<Bytes, ConnectCodecError> {
    let len_u32 =
        u32::try_from(payload.len()).map_err(|_| ConnectCodecError::OutboundPayloadOverflow {
            payload_bytes: payload.len(),
        })?;
    let mut out = Vec::with_capacity(CONNECT_ENVELOPE_HEADER_BYTES.saturating_add(payload.len()));
    out.push(flags);
    out.extend_from_slice(&len_u32.to_be_bytes());
    out.extend_from_slice(payload);
    Ok(Bytes::from(out))
}

/// Encodes an uncompressed Connect binary Protobuf message envelope (`flags = 0x00`).
pub fn encode_connect_message_frame(payload: &[u8]) -> Result<Bytes, ConnectCodecError> {
    encode_connect_envelope(0x00, payload)
}

/// Encodes a `ProtoMessage` into an uncompressed Connect 5-byte envelope (`flags = 0x00`).
pub fn encode_connect_proto_frame<M: ProtoMessage>(msg: &M) -> Result<Bytes, ConnectCodecError> {
    let encoded = msg.encode_to_vec();
    encode_connect_message_frame(&encoded)
}

/// Compresses `payload` with `gzip` and wraps it in a Connect envelope (`flags | 0x01`).
pub fn encode_connect_gzip_envelope(
    extra_flags: u8,
    payload: &[u8],
) -> Result<Bytes, ConnectCodecError> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(payload)
        .map_err(|source| ConnectCodecError::GzipIo { source })?;
    let compressed = encoder
        .finish()
        .map_err(|source| ConnectCodecError::GzipIo { source })?;
    encode_connect_envelope(extra_flags | CONNECT_FLAG_COMPRESSED, &compressed)
}

fn decompress_gzip_bounded(
    compressed: &[u8],
    max_frame_bytes: usize,
) -> Result<Bytes, ConnectCodecError> {
    let cap = (max_frame_bytes as u64).saturating_add(1);
    let mut limited = GzDecoder::new(compressed).take(cap);
    let mut out = Vec::with_capacity(compressed.len().min(64 * 1024));
    let mut scratch = [0u8; 8 * 1024];
    loop {
        let n = limited
            .read(&mut scratch)
            .map_err(|source| ConnectCodecError::GzipIo { source })?;
        if n == 0 {
            break;
        }
        if out.len().saturating_add(n) > max_frame_bytes {
            return Err(ConnectCodecError::DecompressedFrameTooLarge { max_frame_bytes });
        }
        if let Some(slice) = scratch.get(..n) {
            out.extend_from_slice(slice);
        }
    }
    Ok(Bytes::from(out))
}

/// Resumable incremental Connect Protocol v1 5-byte envelope decoder reusing internal frame buffers.
#[derive(Debug)]
pub struct ConnectEnvelopeDecoder {
    buf: BytesMut,
    max_frame_bytes: usize,
    ended: bool,
}

impl Default for ConnectEnvelopeDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl ConnectEnvelopeDecoder {
    #[must_use]
    pub fn new() -> Self {
        Self::with_max_frame_bytes(DEFAULT_MAX_CONNECT_FRAME_BYTES)
    }

    #[must_use]
    pub fn with_max_frame_bytes(max_frame_bytes: usize) -> Self {
        Self {
            buf: BytesMut::new(),
            max_frame_bytes: max_frame_bytes.max(1),
            ended: false,
        }
    }

    #[must_use]
    pub fn buffered_bytes(&self) -> usize {
        self.buf.len()
    }

    #[must_use]
    pub const fn is_ended(&self) -> bool {
        self.ended
    }

    pub fn reset(&mut self) {
        self.buf.clear();
        self.ended = false;
    }

    /// Appends raw transport bytes into the decoder buffer.
    pub fn push_chunk(&mut self, chunk: &[u8]) -> Result<(), ConnectCodecError> {
        if chunk.is_empty() {
            return Ok(());
        }
        if self.ended {
            return Err(ConnectCodecError::TrailingBytesAfterEndStream {
                remaining_bytes: self.buf.len().saturating_add(chunk.len()),
            });
        }
        self.buf.extend_from_slice(chunk);
        Ok(())
    }

    /// Attempts to decode the next complete Connect frame from the accumulated buffer.
    pub fn next_frame(&mut self) -> Result<Option<ConnectFrame>, ConnectCodecError> {
        if self.ended {
            if !self.buf.is_empty() {
                return Err(ConnectCodecError::TrailingBytesAfterEndStream {
                    remaining_bytes: self.buf.len(),
                });
            }
            return Ok(None);
        }
        let Some(header_slice) = self.buf.get(..CONNECT_ENVELOPE_HEADER_BYTES) else {
            return Ok(None);
        };
        let &[flags, b0, b1, b2, b3] = header_slice else {
            return Ok(None);
        };
        let known_mask = CONNECT_FLAG_COMPRESSED | CONNECT_FLAG_END_STREAM;
        if flags & !known_mask != 0 {
            return Err(ConnectCodecError::UnsupportedFlags { flags });
        }
        let frame_len = u32::from_be_bytes([b0, b1, b2, b3]) as usize;
        if frame_len > self.max_frame_bytes {
            return Err(ConnectCodecError::FrameTooLarge {
                frame_bytes: frame_len,
                max_frame_bytes: self.max_frame_bytes,
            });
        }
        let total_needed = CONNECT_ENVELOPE_HEADER_BYTES.saturating_add(frame_len);
        if self.buf.len() < total_needed {
            return Ok(None);
        }

        let _ = self.buf.split_to(CONNECT_ENVELOPE_HEADER_BYTES);
        let raw_payload = self.buf.split_to(frame_len).freeze();
        let payload = if flags & CONNECT_FLAG_COMPRESSED != 0 {
            decompress_gzip_bounded(&raw_payload, self.max_frame_bytes)?
        } else {
            raw_payload
        };

        if flags & CONNECT_FLAG_END_STREAM != 0 {
            self.ended = true;
            if !self.buf.is_empty() {
                return Err(ConnectCodecError::TrailingBytesAfterEndStream {
                    remaining_bytes: self.buf.len(),
                });
            }
            let end: ConnectEndStreamResponse = if payload.iter().all(u8::is_ascii_whitespace) {
                ConnectEndStreamResponse::default()
            } else {
                serde_json::from_slice(&payload)
                    .map_err(|source| ConnectCodecError::InvalidEndStreamJson { source })?
            };
            Ok(Some(ConnectFrame::EndStream(end)))
        } else {
            Ok(Some(ConnectFrame::Message(payload)))
        }
    }

    /// Pushes `chunk` and drains all complete frames currently available.
    pub fn decode_chunk(&mut self, chunk: &[u8]) -> Result<Vec<ConnectFrame>, ConnectCodecError> {
        self.push_chunk(chunk)?;
        let mut frames = Vec::new();
        while let Some(frame) = self.next_frame()? {
            frames.push(frame);
        }
        Ok(frames)
    }

    /// Validates that no incomplete frame bytes remain buffered when the transport stream reaches EOF.
    pub fn finish(&self) -> Result<(), ConnectCodecError> {
        if self.buf.is_empty() {
            Ok(())
        } else {
            Err(ConnectCodecError::TruncatedFrameAtEof {
                buffered_bytes: self.buf.len(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connect_envelope_decoder_reassembles_split_frames_gzip_and_end_stream() {
        let f1 = encode_connect_message_frame(&[0x08, 0x96, 0x01, 0x00, 0xff]).expect("f1");
        let f2 = encode_connect_gzip_envelope(0x00, &[0x12, 0x04, b'g', b'r', b'o', b'k'])
            .expect("f2 gzip");
        let end_json = br#"{"error":{"code":"resource_exhausted","message":"weekly limit"},"metadata":{"x-trace":["abc"]}}"#;
        let f3 = encode_connect_gzip_envelope(CONNECT_FLAG_END_STREAM, end_json).expect("f3");

        let mut combined = Vec::new();
        combined.extend_from_slice(&f1);
        combined.extend_from_slice(&f2);
        combined.extend_from_slice(&f3);

        // Feed byte-by-byte to exercise every partial header/body resume boundary.
        let mut dec = ConnectEnvelopeDecoder::with_max_frame_bytes(1024);
        let mut decoded = Vec::new();
        for &byte in &combined {
            decoded.extend(dec.decode_chunk(&[byte]).expect("decode byte"));
        }
        dec.finish().expect("clean EOF");
        assert_eq!(decoded.len(), 3);
        assert_eq!(
            decoded[0],
            ConnectFrame::Message(Bytes::from_static(&[0x08, 0x96, 0x01, 0x00, 0xff]))
        );
        assert_eq!(
            decoded[1],
            ConnectFrame::Message(Bytes::from_static(&[0x12, 0x04, b'g', b'r', b'o', b'k']))
        );
        match &decoded[2] {
            ConnectFrame::EndStream(end) => {
                let err = end.error.as_ref().expect("trailer error");
                assert_eq!(err.code, ConnectErrorCode::ResourceExhausted);
                assert_eq!(err.message, "weekly limit");
                assert!(!err.is_retryable());
                assert_eq!(
                    end.metadata.get("x-trace").map(Vec::as_slice),
                    Some(&["abc".to_owned()][..])
                );
            }
            other => panic!("expected EndStream, got {other:?}"),
        }
    }

    #[test]
    fn connect_decoder_enforces_frame_and_gzip_decompression_bounds() {
        let mut dec = ConnectEnvelopeDecoder::with_max_frame_bytes(64);
        // Oversized uncompressed header
        let oversized_header = [0x00, 0x00, 0x00, 0x01, 0x00]; // 256 > 64
        assert!(matches!(
            dec.decode_chunk(&oversized_header),
            Err(ConnectCodecError::FrameTooLarge {
                frame_bytes: 256,
                max_frame_bytes: 64
            })
        ));

        // Gzip bomb: compressed < 64 bytes, decompressed == 512 bytes > 64
        let mut dec2 = ConnectEnvelopeDecoder::with_max_frame_bytes(64);
        let bomb = encode_connect_gzip_envelope(0x00, &[0u8; 512]).expect("encode bomb");
        assert!(bomb.len() < 64);
        assert!(matches!(
            dec2.decode_chunk(&bomb),
            Err(ConnectCodecError::DecompressedFrameTooLarge {
                max_frame_bytes: 64
            })
        ));
    }

    #[test]
    fn connect_error_codes_roundtrip_and_classify_retryability() {
        let all = [
            ConnectErrorCode::Canceled,
            ConnectErrorCode::Unknown,
            ConnectErrorCode::InvalidArgument,
            ConnectErrorCode::DeadlineExceeded,
            ConnectErrorCode::NotFound,
            ConnectErrorCode::AlreadyExists,
            ConnectErrorCode::PermissionDenied,
            ConnectErrorCode::ResourceExhausted,
            ConnectErrorCode::FailedPrecondition,
            ConnectErrorCode::Aborted,
            ConnectErrorCode::OutOfRange,
            ConnectErrorCode::Unimplemented,
            ConnectErrorCode::Internal,
            ConnectErrorCode::Unavailable,
            ConnectErrorCode::DataLoss,
            ConnectErrorCode::Unauthenticated,
        ];
        for code in all {
            assert_eq!(ConnectErrorCode::from_wire_code(code.as_str()), code);
            assert_eq!(
                code.is_retryable(),
                code == ConnectErrorCode::Unavailable,
                "unexpected retryable flag for {code}"
            );
        }

        let unary_err = ConnectWireError::from_http_response(
            401,
            None,
            br#"{"code":"unauthenticated","message":"invalid token"}"#,
        );
        assert_eq!(unary_err.code, ConnectErrorCode::Unauthenticated);
        assert_eq!(unary_err.http_status, Some(401));
        assert!(!unary_err.is_retryable());

        let gateway_err = ConnectWireError::from_http_response(503, Some(1500), b"Bad Gateway");
        assert_eq!(gateway_err.code, ConnectErrorCode::Unavailable);
        assert!(gateway_err.is_retryable());
    }
}
