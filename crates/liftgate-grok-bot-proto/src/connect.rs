//! Connect protocol v1: unary error bodies, the 5-byte stream envelope and the end-of-stream
//! trailer.

use std::fmt;
use std::io::Read as _;

use base64::Engine as _;
use bytes::{Buf as _, Bytes, BytesMut};
use flate2::read::GzDecoder;
use prost::Message as _;
use serde::Deserialize;

use crate::messages::ErrorDetails;

/// `content-type` of a unary binary request.
pub const CONTENT_TYPE_UNARY: &str = "application/proto";
/// `content-type` of a streaming binary request.
pub const CONTENT_TYPE_STREAM: &str = "application/connect+proto";

const FLAG_COMPRESSED: u8 = 0x01;
const FLAG_END_STREAM: u8 = 0x02;
const HEADER_BYTES: usize = 5;

/// The Connect error codes.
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
    /// The wire name; anything unrecognised is [`Self::Unknown`].
    #[must_use]
    pub fn from_wire(raw: &str) -> Self {
        match raw.trim() {
            "canceled" | "cancelled" => Self::Canceled,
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

    /// The code Connect assigns an HTTP status that carries no Connect error body.
    #[must_use]
    pub const fn from_http_status(status: u16) -> Self {
        match status {
            400 | 415 => Self::Internal,
            401 => Self::Unauthenticated,
            403 => Self::PermissionDenied,
            404 | 501 => Self::Unimplemented,
            408 => Self::DeadlineExceeded,
            409 => Self::Aborted,
            412 => Self::FailedPrecondition,
            413 | 429 | 431 => Self::ResourceExhausted,
            502..=504 => Self::Unavailable,
            _ => Self::Unknown,
        }
    }

    const fn as_str(self) -> &'static str {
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
}

impl fmt::Display for ConnectErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A Connect error from a unary response or a stream trailer.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
#[error("Connect `{code}` error: {message}")]
pub struct ConnectError {
    pub code: ConnectErrorCode,
    /// The server's message, kept for display only.
    pub message: String,
    pub http_status: Option<u16>,
    pub retry_after_ms: Option<u64>,
    /// The decoded `aiserver.v1.ErrorDetails` among the error's details.
    pub details: Vec<ErrorDetails>,
}

#[derive(Deserialize)]
struct RawError {
    #[serde(default)]
    code: String,
    #[serde(default)]
    message: String,
    #[serde(default)]
    details: Vec<RawDetail>,
}

#[derive(Deserialize)]
struct RawDetail {
    #[serde(rename = "type", default)]
    type_url: String,
    #[serde(default)]
    value: String,
}

impl RawError {
    fn into_error(self, http_status: Option<u16>, retry_after_ms: Option<u64>) -> ConnectError {
        let code = if self.code.trim().is_empty() {
            http_status.map_or(
                ConnectErrorCode::Unknown,
                ConnectErrorCode::from_http_status,
            )
        } else {
            ConnectErrorCode::from_wire(&self.code)
        };
        let details = self
            .details
            .iter()
            .filter(|d| d.type_url.trim().ends_with("aiserver.v1.ErrorDetails"))
            .filter_map(|d| {
                let raw = base64::engine::general_purpose::STANDARD_NO_PAD
                    .decode(d.value.trim().trim_end_matches('='))
                    .ok()?;
                ErrorDetails::decode(raw.as_slice()).ok()
            })
            .collect();
        ConnectError {
            code,
            message: self.message.trim().to_owned(),
            http_status,
            retry_after_ms,
            details,
        }
    }
}

impl ConnectError {
    /// The error a unary call answered with a non-2xx `status`: its Connect JSON body, or the
    /// code Connect assigns the status when the body is not one.
    #[must_use]
    pub fn from_http(status: u16, retry_after_ms: Option<u64>, body: &[u8]) -> Self {
        serde_json::from_slice::<RawError>(body).map_or_else(
            |_| Self {
                code: ConnectErrorCode::from_http_status(status),
                message: format!("HTTP {status}"),
                http_status: Some(status),
                retry_after_ms,
                details: Vec::new(),
            },
            |raw| raw.into_error(Some(status), retry_after_ms),
        )
    }
}

/// Why a Connect stream could not be framed or decoded.
#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    #[error("Connect frame of {len} bytes exceeds the {max} byte limit")]
    TooLarge { len: usize, max: usize },
    #[error("unsupported Connect envelope flags 0x{flags:02x}")]
    UnsupportedFlags { flags: u8 },
    #[error("Connect gzip frame failed to decompress")]
    Gzip {
        #[source]
        source: std::io::Error,
    },
    #[error("invalid Connect end-of-stream JSON")]
    EndStreamJson {
        #[source]
        source: serde_json::Error,
    },
    #[error("Connect stream sent {len} bytes after its end-of-stream frame")]
    TrailingBytes { len: usize },
    #[error("Connect stream closed inside a frame ({len} bytes buffered)")]
    Truncated { len: usize },
    #[error("invalid Protobuf in a Connect frame")]
    Decode {
        #[from]
        source: prost::DecodeError,
    },
}

/// Wraps `msg` in an uncompressed stream envelope.
pub fn encode_frame(msg: &impl prost::Message) -> Result<Bytes, FrameError> {
    let len = msg.encoded_len();
    let too_large = FrameError::TooLarge {
        len,
        max: u32::MAX as usize,
    };
    let len32 = u32::try_from(len).map_err(|_| too_large)?;
    let mut out = BytesMut::with_capacity(HEADER_BYTES.saturating_add(len));
    out.extend_from_slice(&[0]);
    out.extend_from_slice(&len32.to_be_bytes());
    msg.encode_raw(&mut out);
    Ok(out.freeze())
}

/// One decoded stream frame.
#[derive(Debug)]
pub enum Frame {
    Message(Bytes),
    /// The end of the stream, with the error it ended on, if any.
    End(Option<ConnectError>),
}

/// Reassembles stream frames from transport chunks, holding at most one frame of
/// `max_frame_bytes` (compressed or decompressed) at a time.
#[derive(Debug)]
pub struct FrameDecoder {
    buf: BytesMut,
    max_frame_bytes: usize,
    ended: bool,
}

impl FrameDecoder {
    #[must_use]
    pub fn new(max_frame_bytes: usize) -> Self {
        Self {
            buf: BytesMut::new(),
            max_frame_bytes,
            ended: false,
        }
    }

    /// Appends transport bytes; [`Self::next_frame`] then yields the complete frames.
    pub fn push(&mut self, chunk: &[u8]) {
        self.buf.extend_from_slice(chunk);
    }

    /// The next complete frame, or `None` until more bytes arrive.
    pub fn next_frame(&mut self) -> Result<Option<Frame>, FrameError> {
        if self.ended {
            return if self.buf.is_empty() {
                Ok(None)
            } else {
                Err(FrameError::TrailingBytes {
                    len: self.buf.len(),
                })
            };
        }
        let Some(&[flags, b0, b1, b2, b3]) = self.buf.get(..HEADER_BYTES) else {
            return Ok(None);
        };
        if flags & !(FLAG_COMPRESSED | FLAG_END_STREAM) != 0 {
            return Err(FrameError::UnsupportedFlags { flags });
        }
        let len = usize::try_from(u32::from_be_bytes([b0, b1, b2, b3])).unwrap_or(usize::MAX);
        if len > self.max_frame_bytes {
            return Err(FrameError::TooLarge {
                len,
                max: self.max_frame_bytes,
            });
        }
        if self.buf.len() < HEADER_BYTES.saturating_add(len) {
            return Ok(None);
        }
        self.buf.advance(HEADER_BYTES);
        let raw = self.buf.split_to(len).freeze();
        let payload = if flags & FLAG_COMPRESSED == 0 {
            raw
        } else {
            gunzip(&raw, self.max_frame_bytes)?
        };
        if flags & FLAG_END_STREAM == 0 {
            return Ok(Some(Frame::Message(payload)));
        }
        self.ended = true;
        #[derive(Deserialize)]
        struct EndStream {
            #[serde(default)]
            error: Option<RawError>,
        }
        let end: EndStream = if payload.iter().all(u8::is_ascii_whitespace) {
            EndStream { error: None }
        } else {
            serde_json::from_slice(&payload)
                .map_err(|source| FrameError::EndStreamJson { source })?
        };
        Ok(Some(Frame::End(
            end.error.map(|e| e.into_error(None, None)),
        )))
    }

    /// Checks that the stream did not close inside a frame.
    pub fn finish(&self) -> Result<(), FrameError> {
        if self.buf.is_empty() {
            Ok(())
        } else {
            Err(FrameError::Truncated {
                len: self.buf.len(),
            })
        }
    }
}

fn gunzip(compressed: &[u8], max: usize) -> Result<Bytes, FrameError> {
    let limit = u64::try_from(max).unwrap_or(u64::MAX).saturating_add(1);
    let mut out = Vec::new();
    GzDecoder::new(compressed)
        .take(limit)
        .read_to_end(&mut out)
        .map_err(|source| FrameError::Gzip { source })?;
    if out.len() > max {
        return Err(FrameError::TooLarge {
            len: out.len(),
            max,
        });
    }
    Ok(Bytes::from(out))
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;
    use crate::messages::{ErrorDetailsCode, TranscriptCursor};

    fn gzip(data: &[u8]) -> Vec<u8> {
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(data).expect("gzip into memory");
        enc.finish().expect("gzip into memory")
    }

    fn envelope(flags: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![flags];
        out.extend_from_slice(&u32::try_from(payload.len()).expect("small").to_be_bytes());
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn decodes_split_frames_gzip_and_a_typed_end_stream_error() {
        let msg = TranscriptCursor {
            agent_id: "a".into(),
            generation: 2,
            after_updated_seq: 3,
            session_id: String::new(),
        };
        let detail = ErrorDetails {
            error: ErrorDetailsCode::ProUserUsageLimit.into(),
            details: None,
        };
        let detail_b64 = base64::engine::general_purpose::STANDARD.encode(detail.encode_to_vec());
        let trailer = format!(
            r#"{{"error":{{"code":"resource_exhausted","message":"weekly limit","details":[{{"type":"aiserver.v1.ErrorDetails","value":"{detail_b64}"}}]}}}}"#
        );
        let mut wire = encode_frame(&msg).expect("small frame").to_vec();
        wire.extend(envelope(FLAG_COMPRESSED, &gzip(&msg.encode_to_vec())));
        wire.extend(envelope(
            FLAG_END_STREAM | FLAG_COMPRESSED,
            &gzip(trailer.as_bytes()),
        ));

        let mut dec = FrameDecoder::new(1024);
        let mut frames = Vec::new();
        for byte in wire {
            dec.push(&[byte]);
            while let Some(frame) = dec.next_frame().expect("valid stream") {
                frames.push(frame);
            }
        }
        dec.finish().expect("clean end");
        let [Frame::Message(a), Frame::Message(b), Frame::End(Some(err))] = frames.as_slice()
        else {
            panic!("unexpected frames {frames:?}");
        };
        assert_eq!(TranscriptCursor::decode(a.clone()).expect("proto"), msg);
        assert_eq!(a, b);
        assert_eq!(err.code, ConnectErrorCode::ResourceExhausted);
        assert_eq!(err.details, vec![detail]);
    }

    #[test]
    fn bounds_compressed_and_decompressed_frames() {
        let mut dec = FrameDecoder::new(64);
        dec.push(&[0, 0, 0, 1, 0]);
        assert!(matches!(
            dec.next_frame(),
            Err(FrameError::TooLarge { len: 256, max: 64 })
        ));

        let bomb = gzip(&[0; 4096]);
        assert!(bomb.len() < 64);
        let mut dec = FrameDecoder::new(64);
        dec.push(&envelope(FLAG_COMPRESSED, &bomb));
        assert!(matches!(
            dec.next_frame(),
            Err(FrameError::TooLarge { max: 64, .. })
        ));
    }
}
