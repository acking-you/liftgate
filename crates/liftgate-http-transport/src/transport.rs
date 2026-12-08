//! Dual-mode streaming HTTP/SSE client:
//! - Pure-Rust cancel-safe tokio::net::TcpStream HTTP/1.1 client for direct http:// endpoints.
//! - Supervised curl -sS -N -D - --config - client for https:// (HTTP/2 ALPN) and proxied traffic.

use std::future::Future;
use std::process::Stdio;
use std::time::Duration;

use bytes::Bytes;
use liftgate_process_group::{ProcessGroupGuard, configure_command_group};
use liftgate_types::config::ProxyUrl;
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
    process::Command,
    sync::mpsc,
    time::{Instant, timeout, timeout_at},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    error::PlatformApiError,
    sse::{SseDecoder, SseFrame},
};

const MAX_HEADER_LINE_BYTES: usize = 16 * 1024;
const MAX_RESPONSE_HEADER_LINES: usize = 256;
const MAX_SSE_LINE_BYTES: usize = 8 * 1024 * 1024;
const MAX_ERROR_BODY_BYTES: usize = 64 * 1024;
const MAX_HTTP_CHUNK_BYTES: usize = 16 * 1024 * 1024;
const STREAM_READ_SCRATCH_BYTES: usize = 8 * 1024;

/// Maximum buffered unary HTTP response body size (4 MiB).
pub const MAX_BUFFERED_BODY_BYTES: usize = 4 * 1024 * 1024;

/// Outbound HTTP request descriptor.
#[derive(Clone, Debug)]
pub struct HttpRequestSpec {
    pub method: &'static str,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Bytes>,
    pub proxy: Option<ProxyUrl>,
    pub force_direct_proxy: bool,
    pub connect_timeout: Duration,
    pub total_timeout: Duration,
}

/// Streaming SSE response handle opened after upstream HTTP headers arrive with 2xx.
pub struct HttpSseStream {
    pub status: u16,
    pub frames_rx: mpsc::Receiver<Result<SseFrame, PlatformApiError>>,
    _cancel_guard: tokio_util::sync::DropGuard,
}

/// Plain buffered HTTP response (used by /models discovery and lg provider test).
#[derive(Clone, Debug)]
pub struct HttpJsonResponse {
    pub status: u16,
    pub retry_after_ms: Option<u64>,
    pub body: String,
}

/// Response headers from a non-following `HEAD` probe (`redirect: manual`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpHeadResponse {
    pub status: u16,
    pub location: Option<String>,
    pub retry_after_ms: Option<u64>,
}

/// Buffered binary HTTP response (used by unary Connect RPCs; returned as `Ok` for all HTTP statuses
/// so callers can inspect 4xx/5xx Connect JSON error payloads).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpBytesResponse {
    pub status: u16,
    pub retry_after_ms: Option<u64>,
    pub content_type: Option<String>,
    pub body: Bytes,
}

/// Streaming raw-byte HTTP response handle opened after upstream HTTP headers arrive with 2xx.
pub struct HttpByteStream {
    pub status: u16,
    pub content_type: Option<String>,
    pub chunks_rx: mpsc::Receiver<Result<Bytes, PlatformApiError>>,
    _cancel_guard: tokio_util::sync::DropGuard,
}

/// Static-dispatch trait for outbound HTTP/SSE execution (no `#[async_trait]`).
pub trait HttpSseTransport: Send + Sync + 'static {
    fn open_sse(
        &self,
        req: HttpRequestSpec,
    ) -> impl Future<Output = Result<HttpSseStream, PlatformApiError>> + Send;

    fn send_buffered(
        &self,
        req: HttpRequestSpec,
    ) -> impl Future<Output = Result<HttpJsonResponse, PlatformApiError>> + Send;

    fn send_head(
        &self,
        req: HttpRequestSpec,
    ) -> impl Future<Output = Result<HttpHeadResponse, PlatformApiError>> + Send;
}

/// Static-dispatch trait for binary HTTP requests and streaming Connect RPCs (no `#[async_trait]`).
pub trait HttpBinaryTransport: Send + Sync + 'static {
    fn send_bytes(
        &self,
        req: HttpRequestSpec,
    ) -> impl Future<Output = Result<HttpBytesResponse, PlatformApiError>> + Send;

    fn open_byte_stream(
        &self,
        req: HttpRequestSpec,
    ) -> impl Future<Output = Result<HttpByteStream, PlatformApiError>> + Send;
}

/// Production dual-mode transport.
#[derive(Clone, Copy, Debug, Default)]
pub struct DefaultHttpTransport;

#[derive(Clone, Debug)]
struct ParsedHttpUrl {
    is_https: bool,
    host: String,
    port: u16,
    host_header: String,
    path_and_query: String,
}

fn parse_http_url(raw: &str) -> Result<ParsedHttpUrl, PlatformApiError> {
    let trimmed = raw.trim();
    let (is_https, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(PlatformApiError::InvalidUrl {
            url: trimmed.to_owned(),
            reason: "URL must start with http:// or https://".to_owned(),
        });
    };

    let (authority, path_part) = match rest.find('/') {
        Some(idx) => {
            let (auth, tail) = rest.split_at(idx);
            (auth, tail)
        }
        None => (rest, "/"),
    };
    if authority.is_empty() || authority.contains('@') {
        return Err(PlatformApiError::InvalidUrl {
            url: trimmed.to_owned(),
            reason: "invalid URL authority".to_owned(),
        });
    }

    let default_port = if is_https { 443 } else { 80 };
    let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
        let Some((ipv6_host, after_bracket)) = bracketed.split_once(']') else {
            return Err(PlatformApiError::InvalidUrl {
                url: trimmed.to_owned(),
                reason: "unclosed IPv6 bracket".to_owned(),
            });
        };
        let port = if let Some(port_str) = after_bracket.strip_prefix(':') {
            port_str
                .parse::<u16>()
                .map_err(|_| PlatformApiError::InvalidUrl {
                    url: trimmed.to_owned(),
                    reason: "invalid port".to_owned(),
                })?
        } else if after_bracket.is_empty() {
            default_port
        } else {
            return Err(PlatformApiError::InvalidUrl {
                url: trimmed.to_owned(),
                reason: "unexpected characters after IPv6 host".to_owned(),
            });
        };
        (ipv6_host.to_owned(), port)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        let port = p.parse::<u16>().map_err(|_| PlatformApiError::InvalidUrl {
            url: trimmed.to_owned(),
            reason: "invalid port".to_owned(),
        })?;
        (h.to_owned(), port)
    } else {
        (authority.to_owned(), default_port)
    };

    if host.is_empty() {
        return Err(PlatformApiError::InvalidUrl {
            url: trimmed.to_owned(),
            reason: "empty host".to_owned(),
        });
    }

    Ok(ParsedHttpUrl {
        is_https,
        host,
        port,
        host_header: authority.to_owned(),
        path_and_query: path_part.to_owned(),
    })
}

impl HttpSseTransport for DefaultHttpTransport {
    async fn open_sse(&self, req: HttpRequestSpec) -> Result<HttpSseStream, PlatformApiError> {
        let parsed = parse_http_url(&req.url)?;
        let use_direct_tokio = !parsed.is_https && req.proxy.is_none();
        if use_direct_tokio {
            open_tokio_http1_sse(&parsed, req).await
        } else {
            open_curl_sse(req, parsed.is_https).await
        }
    }

    async fn send_buffered(
        &self,
        req: HttpRequestSpec,
    ) -> Result<HttpJsonResponse, PlatformApiError> {
        let parsed = parse_http_url(&req.url)?;
        let use_direct_tokio = !parsed.is_https && req.proxy.is_none();
        if use_direct_tokio {
            send_tokio_http1_buffered(&parsed, req).await
        } else {
            send_curl_buffered(req).await
        }
    }

    async fn send_head(
        &self,
        mut req: HttpRequestSpec,
    ) -> Result<HttpHeadResponse, PlatformApiError> {
        req.method = "HEAD";
        req.body = None;
        let parsed = parse_http_url(&req.url)?;
        let use_direct_tokio = !parsed.is_https && req.proxy.is_none();
        if use_direct_tokio {
            send_tokio_http1_head(&parsed, req).await
        } else {
            send_curl_head(req).await
        }
    }
}

impl HttpBinaryTransport for DefaultHttpTransport {
    async fn send_bytes(
        &self,
        req: HttpRequestSpec,
    ) -> Result<HttpBytesResponse, PlatformApiError> {
        let parsed = parse_http_url(&req.url)?;
        let use_direct_tokio = !parsed.is_https && req.proxy.is_none();
        if use_direct_tokio {
            send_tokio_http1_bytes(&parsed, req).await
        } else {
            send_curl_bytes(req, parsed.is_https).await
        }
    }

    async fn open_byte_stream(
        &self,
        req: HttpRequestSpec,
    ) -> Result<HttpByteStream, PlatformApiError> {
        let parsed = parse_http_url(&req.url)?;
        let use_direct_tokio = !parsed.is_https && req.proxy.is_none();
        if use_direct_tokio {
            open_tokio_http1_byte_stream(&parsed, req).await
        } else {
            open_curl_byte_stream(req, parsed.is_https).await
        }
    }
}

#[derive(Debug, Default)]
struct ParsedResponseHeaders {
    status: u16,
    chunked: bool,
    content_length: Option<usize>,
    content_type: Option<String>,
    location: Option<String>,
    retry_after_ms: Option<u64>,
}

async fn read_http_response_headers<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
) -> Result<ParsedResponseHeaders, PlatformApiError> {
    let mut line = String::new();
    let mut headers;

    loop {
        line.clear();
        let n = read_bounded_line(reader, &mut line, MAX_HEADER_LINE_BYTES).await?;
        if n == 0 {
            return Err(PlatformApiError::Transport {
                message: "connection closed before HTTP status line".to_owned(),
                source: None,
            });
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some(rest) = trimmed
            .strip_prefix("HTTP/1.1 ")
            .or_else(|| trimmed.strip_prefix("HTTP/1.0 "))
            .or_else(|| trimmed.strip_prefix("HTTP/2 "))
            .or_else(|| trimmed.strip_prefix("HTTP/2.0 "))
        else {
            continue;
        };
        let code_str = rest.split_whitespace().next().unwrap_or("");
        let Ok(status) = code_str.parse::<u16>() else {
            return Err(PlatformApiError::Protocol {
                message: format!("malformed HTTP status line: {trimmed}"),
            });
        };
        let is_connect_tunnel =
            status == 200 && rest.to_ascii_lowercase().contains("connection established");
        headers = ParsedResponseHeaders {
            status,
            ..ParsedResponseHeaders::default()
        };
        let mut header_count = 0usize;
        loop {
            line.clear();
            let hn = read_bounded_line(reader, &mut line, MAX_HEADER_LINE_BYTES).await?;
            if hn == 0 || line.trim().is_empty() {
                break;
            }
            header_count = header_count.saturating_add(1);
            if header_count > MAX_RESPONSE_HEADER_LINES {
                return Err(PlatformApiError::Protocol {
                    message: format!(
                        "HTTP response exceeded {MAX_RESPONSE_HEADER_LINES} header lines"
                    ),
                });
            }
            if let Some((k, v)) = line.split_once(':') {
                let name = k.trim();
                let val = v.trim();
                if name.eq_ignore_ascii_case("transfer-encoding")
                    && val.to_ascii_lowercase().contains("chunked")
                {
                    headers.chunked = true;
                } else if name.eq_ignore_ascii_case("content-length") {
                    headers.content_length = val.parse::<usize>().ok();
                } else if name.eq_ignore_ascii_case("content-type")
                    && headers.content_type.is_none()
                {
                    if !val.is_empty() {
                        headers.content_type = Some(val.to_owned());
                    }
                } else if name.eq_ignore_ascii_case("location") && headers.location.is_none() {
                    if !val.is_empty() {
                        headers.location = Some(val.to_owned());
                    }
                } else if name.eq_ignore_ascii_case("retry-after")
                    && let Ok(secs) = val.parse::<u64>()
                {
                    headers.retry_after_ms = Some(secs.saturating_mul(1_000).min(60_000));
                } else if name.eq_ignore_ascii_case("retry-after-ms")
                    && let Ok(ms) = val.parse::<u64>()
                {
                    headers.retry_after_ms = Some(ms.min(60_000));
                }
            }
        }
        if (100..200).contains(&headers.status) {
            continue;
        }
        // Skip HTTP CONNECT proxy tunnel establishment blocks (`HTTP/1.1 200 Connection established`)
        // if emitted ahead of the upstream TLS response headers.
        if is_connect_tunnel {
            continue;
        }
        return Ok(headers);
    }
}

async fn read_bounded_line<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
    out: &mut String,
    max_bytes: usize,
) -> Result<usize, PlatformApiError> {
    let mut raw = Vec::new();
    let mut total = 0usize;
    loop {
        let available = reader
            .fill_buf()
            .await
            .map_err(|e| PlatformApiError::Transport {
                message: "stream read failed".to_owned(),
                source: Some(e),
            })?;
        if available.is_empty() {
            break;
        }
        if let Some(nl_pos) = available.iter().position(|&b| b == b'\n') {
            let take = nl_pos + 1;
            if total.saturating_add(take) <= max_bytes
                && let Some(slice) = available.get(..take)
            {
                raw.extend_from_slice(slice);
            }
            reader.consume(take);
            total = total.saturating_add(take);
            break;
        }
        let len = available.len();
        if total.saturating_add(len) <= max_bytes {
            raw.extend_from_slice(available);
        }
        reader.consume(len);
        total = total.saturating_add(len);
        if total > max_bytes {
            return Err(PlatformApiError::Protocol {
                message: format!("HTTP/SSE line exceeded {max_bytes} byte safety bound"),
            });
        }
    }
    if !raw.is_empty() {
        out.push_str(&String::from_utf8_lossy(&raw));
        if out.ends_with('\n') {
            out.pop();
        }
    }
    Ok(total)
}

async fn read_http_body_bounded<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
    headers: &ParsedResponseHeaders,
    max_bytes: usize,
) -> Result<String, PlatformApiError> {
    let mut buf = Vec::new();
    if headers.chunked {
        let mut size_line = String::new();
        loop {
            size_line.clear();
            let n = read_bounded_line(reader, &mut size_line, 256).await?;
            if n == 0 {
                break;
            }
            let hex_part = size_line.trim().split(';').next().unwrap_or("").trim();
            if hex_part.is_empty() {
                continue;
            }
            let chunk_len =
                usize::from_str_radix(hex_part, 16).map_err(|_| PlatformApiError::Protocol {
                    message: format!("invalid chunk size `{hex_part}`"),
                })?;
            if chunk_len == 0 {
                let _ = read_bounded_line(reader, &mut size_line, 256).await;
                break;
            }
            if chunk_len > MAX_HTTP_CHUNK_BYTES {
                return Err(PlatformApiError::Protocol {
                    message: format!(
                        "HTTP chunk size {chunk_len} exceeded {MAX_HTTP_CHUNK_BYTES} byte safety bound"
                    ),
                });
            }
            let mut scratch = [0u8; STREAM_READ_SCRATCH_BYTES];
            let mut remaining = chunk_len;
            while remaining > 0 {
                let step = remaining.min(scratch.len());
                let Some(buf_slice) = scratch.get_mut(..step) else {
                    break;
                };
                reader
                    .read_exact(buf_slice)
                    .await
                    .map_err(|e| PlatformApiError::Transport {
                        message: "truncated HTTP chunk".to_owned(),
                        source: Some(e),
                    })?;
                let remaining_cap = max_bytes.saturating_sub(buf.len());
                if remaining_cap > 0
                    && let Some(keep) = buf_slice.get(..step.min(remaining_cap))
                {
                    buf.extend_from_slice(keep);
                }
                remaining -= step;
            }
            let mut crlf = [0u8; 2];
            let _ = reader.read_exact(&mut crlf).await;
        }
    } else if let Some(len) = headers.content_length {
        let to_read = len.min(max_bytes);
        buf.resize(to_read, 0);
        reader
            .read_exact(&mut buf)
            .await
            .map_err(|e| PlatformApiError::Transport {
                message: "truncated Content-Length body".to_owned(),
                source: Some(e),
            })?;
    } else {
        let mut limited = reader.take(max_bytes as u64);
        limited
            .read_to_end(&mut buf)
            .await
            .map_err(|e| PlatformApiError::Transport {
                message: "failed reading response body".to_owned(),
                source: Some(e),
            })?;
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

async fn read_http_bytes_bounded<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
    headers: &ParsedResponseHeaders,
    method: &str,
    max_bytes: usize,
) -> Result<Bytes, PlatformApiError> {
    if method.eq_ignore_ascii_case("HEAD") || matches!(headers.status, 204 | 304) {
        return Ok(Bytes::new());
    }
    let mut buf = Vec::new();
    if headers.chunked {
        let mut size_line = String::new();
        let mut scratch = [0u8; STREAM_READ_SCRATCH_BYTES];
        loop {
            size_line.clear();
            let n = read_bounded_line(reader, &mut size_line, 256).await?;
            if n == 0 {
                return Err(PlatformApiError::Transport {
                    message: "truncated chunked HTTP response body".to_owned(),
                    source: None,
                });
            }
            let hex_part = size_line.trim().split(';').next().unwrap_or("").trim();
            if hex_part.is_empty() {
                continue;
            }
            let chunk_len =
                usize::from_str_radix(hex_part, 16).map_err(|_| PlatformApiError::Protocol {
                    message: format!("invalid chunk size `{hex_part}`"),
                })?;
            if chunk_len == 0 {
                loop {
                    size_line.clear();
                    let tn =
                        read_bounded_line(reader, &mut size_line, MAX_HEADER_LINE_BYTES).await?;
                    if tn == 0 || size_line.trim().is_empty() {
                        break;
                    }
                }
                break;
            }
            if chunk_len > MAX_HTTP_CHUNK_BYTES {
                return Err(PlatformApiError::Protocol {
                    message: format!(
                        "HTTP chunk size {chunk_len} exceeded {MAX_HTTP_CHUNK_BYTES} byte safety bound"
                    ),
                });
            }
            if buf.len().saturating_add(chunk_len) > max_bytes {
                return Err(PlatformApiError::Protocol {
                    message: format!("HTTP response body exceeded {max_bytes} byte safety bound"),
                });
            }
            let mut remaining = chunk_len;
            while remaining > 0 {
                let step = remaining.min(scratch.len());
                let Some(buf_slice) = scratch.get_mut(..step) else {
                    break;
                };
                reader
                    .read_exact(buf_slice)
                    .await
                    .map_err(|e| PlatformApiError::Transport {
                        message: "truncated HTTP chunk".to_owned(),
                        source: Some(e),
                    })?;
                buf.extend_from_slice(buf_slice);
                remaining -= step;
            }
            let mut crlf = [0u8; 2];
            reader
                .read_exact(&mut crlf)
                .await
                .map_err(|e| PlatformApiError::Transport {
                    message: "missing chunk trailing CRLF".to_owned(),
                    source: Some(e),
                })?;
        }
    } else if let Some(len) = headers.content_length {
        if len > max_bytes {
            return Err(PlatformApiError::Protocol {
                message: format!(
                    "HTTP Content-Length {len} exceeded {max_bytes} byte safety bound"
                ),
            });
        }
        buf.reserve(len.min(64 * 1024));
        let mut scratch = [0u8; STREAM_READ_SCRATCH_BYTES];
        let mut remaining = len;
        while remaining > 0 {
            let step = remaining.min(scratch.len());
            let Some(buf_slice) = scratch.get_mut(..step) else {
                break;
            };
            let n = reader
                .read(buf_slice)
                .await
                .map_err(|e| PlatformApiError::Transport {
                    message: "failed reading Content-Length body".to_owned(),
                    source: Some(e),
                })?;
            if n == 0 {
                return Err(PlatformApiError::Transport {
                    message: "truncated Content-Length body".to_owned(),
                    source: None,
                });
            }
            if let Some(read_slice) = buf_slice.get(..n) {
                buf.extend_from_slice(read_slice);
            }
            remaining = remaining.saturating_sub(n);
        }
    } else {
        let mut scratch = [0u8; STREAM_READ_SCRATCH_BYTES];
        loop {
            let n = reader
                .read(&mut scratch)
                .await
                .map_err(|e| PlatformApiError::Transport {
                    message: "failed reading response body".to_owned(),
                    source: Some(e),
                })?;
            if n == 0 {
                break;
            }
            if buf.len().saturating_add(n) > max_bytes {
                return Err(PlatformApiError::Protocol {
                    message: format!("HTTP response body exceeded {max_bytes} byte safety bound"),
                });
            }
            if let Some(read_slice) = scratch.get(..n) {
                buf.extend_from_slice(read_slice);
            }
        }
    }
    Ok(Bytes::from(buf))
}

async fn write_http1_request(
    stream: &mut TcpStream,
    parsed: &ParsedHttpUrl,
    req: &HttpRequestSpec,
) -> Result<(), PlatformApiError> {
    let body_bytes = req.body.as_deref().unwrap_or(&[]);
    let mut head = String::with_capacity(512);
    head.push_str(&format!(
        "{} {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n",
        req.method, parsed.path_and_query, parsed.host_header
    ));
    let mut has_content_len = false;
    for (k, v) in &req.headers {
        if k.eq_ignore_ascii_case("host") || k.eq_ignore_ascii_case("connection") {
            continue;
        }
        if k.eq_ignore_ascii_case("content-length") {
            has_content_len = true;
        }
        head.push_str(k);
        head.push_str(": ");
        head.push_str(v);
        head.push_str("\r\n");
    }
    if !has_content_len && (!body_bytes.is_empty() || req.method == "POST") {
        head.push_str(&format!("Content-Length: {}\r\n", body_bytes.len()));
    }
    head.push_str("\r\n");

    stream
        .write_all(head.as_bytes())
        .await
        .map_err(|e| PlatformApiError::Transport {
            message: "failed writing HTTP request headers".to_owned(),
            source: Some(e),
        })?;
    if !body_bytes.is_empty() {
        stream
            .write_all(body_bytes)
            .await
            .map_err(|e| PlatformApiError::Transport {
                message: "failed writing HTTP request body".to_owned(),
                source: Some(e),
            })?;
    }
    stream
        .flush()
        .await
        .map_err(|e| PlatformApiError::Transport {
            message: "failed flushing HTTP request".to_owned(),
            source: Some(e),
        })
}

async fn open_tokio_http1_sse(
    parsed: &ParsedHttpUrl,
    req: HttpRequestSpec,
) -> Result<HttpSseStream, PlatformApiError> {
    let total_timeout_ms = u64::try_from(req.total_timeout.as_millis()).unwrap_or(u64::MAX);
    let deadline = Instant::now() + req.total_timeout;
    let connect_limit = req.connect_timeout.min(req.total_timeout);
    let connect_fut = TcpStream::connect((parsed.host.as_str(), parsed.port));
    let mut stream = timeout(connect_limit, connect_fut)
        .await
        .map_err(|_| PlatformApiError::Timeout {
            elapsed_ms: u64::try_from(connect_limit.as_millis()).unwrap_or(u64::MAX),
        })?
        .map_err(|e| PlatformApiError::Transport {
            message: format!("connect failed to {}:{}", parsed.host, parsed.port),
            source: Some(e),
        })?;
    let _ = stream.set_nodelay(true);

    timeout_at(deadline, write_http1_request(&mut stream, parsed, &req))
        .await
        .map_err(|_| PlatformApiError::Timeout {
            elapsed_ms: total_timeout_ms,
        })??;

    let mut reader = BufReader::new(stream);
    let header_deadline = Instant::now() + req.connect_timeout;
    let eff_header_deadline = header_deadline.min(deadline);
    let headers = timeout_at(eff_header_deadline, read_http_response_headers(&mut reader))
        .await
        .map_err(|_| PlatformApiError::Timeout {
            elapsed_ms: u64::try_from(req.connect_timeout.min(req.total_timeout).as_millis())
                .unwrap_or(u64::MAX),
        })??;

    if !(200..300).contains(&headers.status) {
        let err_body = timeout_at(
            deadline,
            read_http_body_bounded(&mut reader, &headers, MAX_ERROR_BODY_BYTES),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();
        return Err(PlatformApiError::from_http_status(
            headers.status,
            headers.retry_after_ms,
            &err_body,
        ));
    }

    let (tx, rx) = mpsc::channel(128);
    let cancel = CancellationToken::new();
    let cancel_child = cancel.clone();
    let cancel_guard = cancel.drop_guard();
    let is_chunked = headers.chunked;

    tokio::spawn(async move {
        let res = pump_http1_sse_body(
            &mut reader,
            is_chunked,
            deadline,
            total_timeout_ms,
            &tx,
            &cancel_child,
        )
        .await;
        if let Err(err) = res {
            let _ = tx.send(Err(err)).await;
        }
    });

    Ok(HttpSseStream {
        status: headers.status,
        frames_rx: rx,
        _cancel_guard: cancel_guard,
    })
}

async fn pump_http1_sse_body<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
    is_chunked: bool,
    deadline: Instant,
    total_timeout_ms: u64,
    tx: &mpsc::Sender<Result<SseFrame, PlatformApiError>>,
    cancel: &CancellationToken,
) -> Result<(), PlatformApiError> {
    let mut decoder = SseDecoder::new();
    if is_chunked {
        let mut size_line = String::new();
        let mut carry = Vec::<u8>::new();
        let mut scratch = [0u8; STREAM_READ_SCRATCH_BYTES];
        loop {
            size_line.clear();
            let read_fut = timeout_at(deadline, read_bounded_line(reader, &mut size_line, 256));
            let n = tokio::select! {
                biased;
                () = cancel.cancelled() => return Ok(()),
                r = read_fut => r.map_err(|_| PlatformApiError::Timeout { elapsed_ms: total_timeout_ms })??,
            };
            if n == 0 {
                break;
            }
            let hex_part = size_line.trim().split(';').next().unwrap_or("").trim();
            if hex_part.is_empty() {
                continue;
            }
            let chunk_len =
                usize::from_str_radix(hex_part, 16).map_err(|_| PlatformApiError::Protocol {
                    message: format!("invalid SSE chunk size `{hex_part}`"),
                })?;
            if chunk_len == 0 {
                break;
            }
            if chunk_len > MAX_HTTP_CHUNK_BYTES {
                return Err(PlatformApiError::Protocol {
                    message: format!(
                        "SSE chunk size {chunk_len} exceeded {MAX_HTTP_CHUNK_BYTES} byte safety bound"
                    ),
                });
            }
            let mut remaining = chunk_len;
            while remaining > 0 {
                let step = remaining.min(scratch.len());
                let Some(buf_slice) = scratch.get_mut(..step) else {
                    break;
                };
                let read_chunk = timeout_at(deadline, reader.read_exact(buf_slice));
                let read_res = tokio::select! {
                    biased;
                    () = cancel.cancelled() => return Ok(()),
                    r = read_chunk => r.map_err(|_| PlatformApiError::Timeout { elapsed_ms: total_timeout_ms })?,
                };
                read_res.map_err(|e| PlatformApiError::Transport {
                    message: "truncated SSE chunk".to_owned(),
                    source: Some(e),
                })?;
                remaining -= step;

                carry.extend_from_slice(buf_slice);
                while let Some(pos) = carry.iter().position(|&b| b == b'\n') {
                    let line_bytes: Vec<u8> = carry.drain(..=pos).collect();
                    let mut line_str = String::from_utf8_lossy(&line_bytes).into_owned();
                    if line_str.ends_with('\n') {
                        line_str.pop();
                    }
                    let maybe_frame = decoder.try_push_line(&line_str).map_err(|e| {
                        PlatformApiError::Protocol {
                            message: format!(
                                "SSE frame exceeded safety bound ({} bytes)",
                                e.attempted_bytes
                            ),
                        }
                    })?;
                    if let Some(frame) = maybe_frame
                        && tx.send(Ok(frame)).await.is_err()
                    {
                        return Ok(());
                    }
                }
                if carry.len() > MAX_SSE_LINE_BYTES {
                    return Err(PlatformApiError::Protocol {
                        message: "SSE line exceeded safety bound".to_owned(),
                    });
                }
            }
            let mut crlf = [0u8; 2];
            let _ = timeout_at(deadline, reader.read_exact(&mut crlf)).await;
        }
        if !carry.is_empty() {
            let tail = String::from_utf8_lossy(&carry);
            let maybe_frame =
                decoder
                    .try_push_line(&tail)
                    .map_err(|e| PlatformApiError::Protocol {
                        message: format!(
                            "SSE frame exceeded safety bound ({} bytes)",
                            e.attempted_bytes
                        ),
                    })?;
            if let Some(frame) = maybe_frame {
                let _ = tx.send(Ok(frame)).await;
            }
        }
    } else {
        let mut line = String::new();
        loop {
            line.clear();
            let read_fut = timeout_at(
                deadline,
                read_bounded_line(reader, &mut line, MAX_SSE_LINE_BYTES),
            );
            let n = tokio::select! {
                biased;
                () = cancel.cancelled() => return Ok(()),
                r = read_fut => r.map_err(|_| PlatformApiError::Timeout { elapsed_ms: total_timeout_ms })??,
            };
            if n == 0 {
                break;
            }
            let maybe_frame =
                decoder
                    .try_push_line(&line)
                    .map_err(|e| PlatformApiError::Protocol {
                        message: format!(
                            "SSE frame exceeded safety bound ({} bytes)",
                            e.attempted_bytes
                        ),
                    })?;
            if let Some(frame) = maybe_frame
                && tx.send(Ok(frame)).await.is_err()
            {
                return Ok(());
            }
        }
    }
    if let Some(tail_frame) = decoder.finish() {
        let _ = tx.send(Ok(tail_frame)).await;
    }
    Ok(())
}

async fn send_tokio_http1_headers(
    parsed: &ParsedHttpUrl,
    req: &HttpRequestSpec,
) -> Result<(BufReader<TcpStream>, ParsedResponseHeaders, Instant, u64), PlatformApiError> {
    let total_timeout_ms = u64::try_from(req.total_timeout.as_millis()).unwrap_or(u64::MAX);
    let deadline = Instant::now() + req.total_timeout;
    let connect_limit = req.connect_timeout.min(req.total_timeout);
    let connect_fut = TcpStream::connect((parsed.host.as_str(), parsed.port));
    let mut stream = timeout(connect_limit, connect_fut)
        .await
        .map_err(|_| PlatformApiError::Timeout {
            elapsed_ms: u64::try_from(connect_limit.as_millis()).unwrap_or(u64::MAX),
        })?
        .map_err(|e| PlatformApiError::Transport {
            message: format!("connect failed to {}:{}", parsed.host, parsed.port),
            source: Some(e),
        })?;
    timeout_at(deadline, write_http1_request(&mut stream, parsed, req))
        .await
        .map_err(|_| PlatformApiError::Timeout {
            elapsed_ms: total_timeout_ms,
        })??;
    let mut reader = BufReader::new(stream);
    let headers = timeout_at(deadline, read_http_response_headers(&mut reader))
        .await
        .map_err(|_| PlatformApiError::Timeout {
            elapsed_ms: total_timeout_ms,
        })??;
    Ok((reader, headers, deadline, total_timeout_ms))
}

async fn send_tokio_http1_buffered(
    parsed: &ParsedHttpUrl,
    req: HttpRequestSpec,
) -> Result<HttpJsonResponse, PlatformApiError> {
    let (mut reader, headers, deadline, total_timeout_ms) =
        send_tokio_http1_headers(parsed, &req).await?;
    let body = timeout_at(
        deadline,
        read_http_body_bounded(&mut reader, &headers, 4 * 1024 * 1024),
    )
    .await
    .map_err(|_| PlatformApiError::Timeout {
        elapsed_ms: total_timeout_ms,
    })??;
    Ok(HttpJsonResponse {
        status: headers.status,
        retry_after_ms: headers.retry_after_ms,
        body,
    })
}

async fn send_tokio_http1_head(
    parsed: &ParsedHttpUrl,
    req: HttpRequestSpec,
) -> Result<HttpHeadResponse, PlatformApiError> {
    let (_reader, headers, _, _) = send_tokio_http1_headers(parsed, &req).await?;
    Ok(HttpHeadResponse {
        status: headers.status,
        location: headers.location,
        retry_after_ms: headers.retry_after_ms,
    })
}

async fn send_tokio_http1_bytes(
    parsed: &ParsedHttpUrl,
    req: HttpRequestSpec,
) -> Result<HttpBytesResponse, PlatformApiError> {
    let (mut reader, headers, deadline, total_timeout_ms) =
        send_tokio_http1_headers(parsed, &req).await?;
    let body = timeout_at(
        deadline,
        read_http_bytes_bounded(&mut reader, &headers, req.method, MAX_BUFFERED_BODY_BYTES),
    )
    .await
    .map_err(|_| PlatformApiError::Timeout {
        elapsed_ms: total_timeout_ms,
    })??;
    Ok(HttpBytesResponse {
        status: headers.status,
        retry_after_ms: headers.retry_after_ms,
        content_type: headers.content_type,
        body,
    })
}

async fn open_tokio_http1_byte_stream(
    parsed: &ParsedHttpUrl,
    req: HttpRequestSpec,
) -> Result<HttpByteStream, PlatformApiError> {
    let total_timeout_ms = u64::try_from(req.total_timeout.as_millis()).unwrap_or(u64::MAX);
    let deadline = Instant::now() + req.total_timeout;
    let connect_limit = req.connect_timeout.min(req.total_timeout);
    let connect_fut = TcpStream::connect((parsed.host.as_str(), parsed.port));
    let mut stream = timeout(connect_limit, connect_fut)
        .await
        .map_err(|_| PlatformApiError::Timeout {
            elapsed_ms: u64::try_from(connect_limit.as_millis()).unwrap_or(u64::MAX),
        })?
        .map_err(|e| PlatformApiError::Transport {
            message: format!("connect failed to {}:{}", parsed.host, parsed.port),
            source: Some(e),
        })?;
    let _ = stream.set_nodelay(true);

    timeout_at(deadline, write_http1_request(&mut stream, parsed, &req))
        .await
        .map_err(|_| PlatformApiError::Timeout {
            elapsed_ms: total_timeout_ms,
        })??;

    let mut reader = BufReader::new(stream);
    let header_deadline = Instant::now() + req.connect_timeout;
    let eff_header_deadline = header_deadline.min(deadline);
    let headers = timeout_at(eff_header_deadline, read_http_response_headers(&mut reader))
        .await
        .map_err(|_| PlatformApiError::Timeout {
            elapsed_ms: u64::try_from(req.connect_timeout.min(req.total_timeout).as_millis())
                .unwrap_or(u64::MAX),
        })??;

    if !(200..300).contains(&headers.status) {
        let err_body = timeout_at(
            deadline,
            read_http_body_bounded(&mut reader, &headers, MAX_ERROR_BODY_BYTES),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();
        return Err(PlatformApiError::from_http_status(
            headers.status,
            headers.retry_after_ms,
            &err_body,
        ));
    }

    let (tx, rx) = mpsc::channel(128);
    let cancel = CancellationToken::new();
    let cancel_child = cancel.clone();
    let cancel_guard = cancel.drop_guard();
    let is_chunked = headers.chunked;
    let content_length = headers.content_length;
    let content_type = headers.content_type;

    tokio::spawn(async move {
        let res = pump_http1_byte_stream_body(
            &mut reader,
            is_chunked,
            content_length,
            deadline,
            total_timeout_ms,
            &tx,
            &cancel_child,
        )
        .await;
        if let Err(err) = res {
            let _ = tx.send(Err(err)).await;
        }
    });

    Ok(HttpByteStream {
        status: headers.status,
        content_type,
        chunks_rx: rx,
        _cancel_guard: cancel_guard,
    })
}

async fn cancel_safe_read_line_ascii<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
    out: &mut Vec<u8>,
    max_bytes: usize,
    deadline: Instant,
    total_timeout_ms: u64,
    cancel: &CancellationToken,
) -> Result<Option<usize>, PlatformApiError> {
    out.clear();
    let mut total = 0usize;
    loop {
        let fill_fut = timeout_at(deadline, reader.fill_buf());
        let available = tokio::select! {
            biased;
            () = cancel.cancelled() => return Ok(None),
            r = fill_fut => r
                .map_err(|_| PlatformApiError::Timeout { elapsed_ms: total_timeout_ms })?
                .map_err(|e| PlatformApiError::Transport {
                    message: "byte stream read failed".to_owned(),
                    source: Some(e),
                })?,
        };
        if available.is_empty() {
            break;
        }
        if let Some(nl_pos) = available.iter().position(|&b| b == b'\n') {
            let take = nl_pos + 1;
            if total.saturating_add(take) > max_bytes {
                reader.consume(take);
                return Err(PlatformApiError::Protocol {
                    message: format!("HTTP chunk header exceeded {max_bytes} byte safety bound"),
                });
            }
            if let Some(slice) = available.get(..take) {
                out.extend_from_slice(slice);
            }
            reader.consume(take);
            total = total.saturating_add(take);
            break;
        }
        let len = available.len();
        if total.saturating_add(len) > max_bytes {
            reader.consume(len);
            return Err(PlatformApiError::Protocol {
                message: format!("HTTP chunk header exceeded {max_bytes} byte safety bound"),
            });
        }
        out.extend_from_slice(available);
        reader.consume(len);
        total = total.saturating_add(len);
    }
    Ok(Some(total))
}

async fn pump_http1_byte_stream_body<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
    is_chunked: bool,
    content_length: Option<usize>,
    deadline: Instant,
    total_timeout_ms: u64,
    tx: &mpsc::Sender<Result<Bytes, PlatformApiError>>,
    cancel: &CancellationToken,
) -> Result<(), PlatformApiError> {
    if is_chunked {
        let mut line_buf = Vec::with_capacity(64);
        loop {
            let Some(n) = cancel_safe_read_line_ascii(
                reader,
                &mut line_buf,
                256,
                deadline,
                total_timeout_ms,
                cancel,
            )
            .await?
            else {
                return Ok(());
            };
            if n == 0 {
                return Err(PlatformApiError::Transport {
                    message: "truncated chunked HTTP byte stream".to_owned(),
                    source: None,
                });
            }
            let line_str =
                std::str::from_utf8(&line_buf).map_err(|_| PlatformApiError::Protocol {
                    message: "non-ASCII HTTP chunk size line".to_owned(),
                })?;
            let hex_part = line_str.trim().split(';').next().unwrap_or("").trim();
            if hex_part.is_empty() {
                continue;
            }
            let chunk_len =
                usize::from_str_radix(hex_part, 16).map_err(|_| PlatformApiError::Protocol {
                    message: format!("invalid HTTP chunk size `{hex_part}`"),
                })?;
            if chunk_len == 0 {
                loop {
                    let Some(tn) = cancel_safe_read_line_ascii(
                        reader,
                        &mut line_buf,
                        MAX_HEADER_LINE_BYTES,
                        deadline,
                        total_timeout_ms,
                        cancel,
                    )
                    .await?
                    else {
                        return Ok(());
                    };
                    if tn == 0 || line_buf.iter().all(u8::is_ascii_whitespace) {
                        break;
                    }
                }
                break;
            }
            if chunk_len > MAX_HTTP_CHUNK_BYTES {
                return Err(PlatformApiError::Protocol {
                    message: format!(
                        "HTTP chunk size {chunk_len} exceeded {MAX_HTTP_CHUNK_BYTES} byte safety bound"
                    ),
                });
            }
            let mut remaining = chunk_len;
            while remaining > 0 {
                let fill_fut = timeout_at(deadline, reader.fill_buf());
                let available = tokio::select! {
                    biased;
                    () = cancel.cancelled() => return Ok(()),
                    r = fill_fut => r
                        .map_err(|_| PlatformApiError::Timeout { elapsed_ms: total_timeout_ms })?
                        .map_err(|e| PlatformApiError::Transport {
                            message: "byte stream chunk read failed".to_owned(),
                            source: Some(e),
                        })?,
                };
                if available.is_empty() {
                    return Err(PlatformApiError::Transport {
                        message: "truncated HTTP chunk in byte stream".to_owned(),
                        source: None,
                    });
                }
                let step = remaining.min(available.len());
                let payload = match available.get(..step) {
                    Some(slice) => Bytes::copy_from_slice(slice),
                    None => break,
                };
                reader.consume(step);
                remaining -= step;
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => return Ok(()),
                    sent = tx.send(Ok(payload)) => {
                        if sent.is_err() {
                            return Ok(());
                        }
                    }
                }
            }
            // Consume trailing `\r\n` (or `\n`) after chunk payload.
            let Some(crlf_n) = cancel_safe_read_line_ascii(
                reader,
                &mut line_buf,
                16,
                deadline,
                total_timeout_ms,
                cancel,
            )
            .await?
            else {
                return Ok(());
            };
            if crlf_n == 0 {
                return Err(PlatformApiError::Transport {
                    message: "missing trailing CRLF after HTTP chunk".to_owned(),
                    source: None,
                });
            }
        }
    } else if let Some(mut remaining) = content_length {
        let mut scratch = [0u8; STREAM_READ_SCRATCH_BYTES];
        while remaining > 0 {
            let max_step = remaining.min(scratch.len());
            let Some(dst) = scratch.get_mut(..max_step) else {
                break;
            };
            let read_fut = timeout_at(deadline, reader.read(dst));
            let n = tokio::select! {
                biased;
                () = cancel.cancelled() => return Ok(()),
                r = read_fut => r
                    .map_err(|_| PlatformApiError::Timeout { elapsed_ms: total_timeout_ms })?
                    .map_err(|e| PlatformApiError::Transport {
                        message: "byte stream read failed".to_owned(),
                        source: Some(e),
                    })?,
            };
            if n == 0 {
                return Err(PlatformApiError::Transport {
                    message: "truncated Content-Length byte stream".to_owned(),
                    source: None,
                });
            }
            remaining = remaining.saturating_sub(n);
            if let Some(slice) = dst.get(..n) {
                let payload = Bytes::copy_from_slice(slice);
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => return Ok(()),
                    sent = tx.send(Ok(payload)) => {
                        if sent.is_err() {
                            return Ok(());
                        }
                    }
                }
            }
        }
    } else {
        let mut scratch = [0u8; STREAM_READ_SCRATCH_BYTES];
        loop {
            let read_fut = timeout_at(deadline, reader.read(&mut scratch));
            let n = tokio::select! {
                biased;
                () = cancel.cancelled() => return Ok(()),
                r = read_fut => r
                    .map_err(|_| PlatformApiError::Timeout { elapsed_ms: total_timeout_ms })?
                    .map_err(|e| PlatformApiError::Transport {
                        message: "byte stream read failed".to_owned(),
                        source: Some(e),
                    })?,
            };
            if n == 0 {
                break;
            }
            if let Some(slice) = scratch.get(..n) {
                let payload = Bytes::copy_from_slice(slice);
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => return Ok(()),
                    sent = tx.send(Ok(payload)) => {
                        if sent.is_err() {
                            return Ok(());
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

mod curl;
use curl::*;

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn send_head_reads_redirect_location_without_waiting_for_content_length_body() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.expect("accept");
            let mut buf = [0u8; 512];
            let n = sock.read(&mut buf).await.expect("read");
            let req_str = String::from_utf8_lossy(buf.get(..n).unwrap_or(&[]));
            assert!(req_str.starts_with("HEAD /grounding-api-redirect/tok HTTP/1.1\r\n"));
            // Keep socket open briefly with a non-zero Content-Length and no body (RFC 9110 HEAD)
            // to verify `send_head` completes immediately after headers.
            let resp = concat!(
                "HTTP/1.1 302 Found\r\n",
                "Location: https://doc.rust-lang.org/edition-guide/\r\n",
                "Content-Length: 251\r\n",
                "\r\n"
            );
            sock.write_all(resp.as_bytes()).await.expect("write");
            sock.flush().await.expect("flush");
        });

        let resp = DefaultHttpTransport
            .send_head(HttpRequestSpec {
                method: "HEAD",
                url: format!("http://{addr}/grounding-api-redirect/tok"),
                headers: Vec::new(),
                body: None,
                proxy: None,
                force_direct_proxy: true,
                connect_timeout: Duration::from_secs(2),
                total_timeout: Duration::from_secs(2),
            })
            .await
            .expect("send_head");
        assert_eq!(resp.status, 302);
        assert_eq!(
            resp.location.as_deref(),
            Some("https://doc.rust-lang.org/edition-guide/")
        );
        server.await.expect("server");
    }

    #[tokio::test]
    async fn send_curl_head_ignores_curlrc_location_and_never_contacts_destination() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let dest_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind dest");
        let dest_addr = dest_listener.local_addr().expect("dest addr");
        let dest_hits = Arc::new(AtomicUsize::new(0));
        let dest_hits_bg = Arc::clone(&dest_hits);
        let dest_server = tokio::spawn(async move {
            if let Ok((mut sock, _)) = dest_listener.accept().await {
                dest_hits_bg.fetch_add(1, Ordering::SeqCst);
                let _ = sock
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                    .await;
            }
        });

        let redirect_listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind redirect");
        let redirect_addr = redirect_listener.local_addr().expect("redirect addr");
        let redirect_server = tokio::spawn(async move {
            let (mut sock, _) = redirect_listener.accept().await.expect("accept redirect");
            let mut buf = [0u8; 512];
            let _ = sock.read(&mut buf).await.expect("read");
            let resp = format!(
                "HTTP/1.1 302 Found\r\nLocation: http://{dest_addr}/secret\r\nContent-Length: 0\r\n\r\n"
            );
            sock.write_all(resp.as_bytes()).await.expect("write");
            sock.flush().await.expect("flush");
        });

        let rc_dir = std::env::temp_dir().join(format!("lg-curlrc-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&rc_dir).expect("mkdir");
        for rc_name in [".curlrc", "_curlrc"] {
            std::fs::write(rc_dir.join(rc_name), "location\n").expect("write curlrc");
        }

        let res = send_curl_head_with_curl_home(
            HttpRequestSpec {
                method: "HEAD",
                url: format!("http://{redirect_addr}/grounding-api-redirect/tok"),
                headers: Vec::new(),
                body: None,
                proxy: None,
                force_direct_proxy: true,
                connect_timeout: Duration::from_secs(2),
                total_timeout: Duration::from_secs(3),
            },
            &rc_dir,
        )
        .await;
        let _ = std::fs::remove_dir_all(&rc_dir);
        dest_server.abort();

        let resp = res.expect("curl head must succeed");
        redirect_server.await.expect("redirect server");
        assert_eq!(resp.status, 302);
        assert_eq!(
            resp.location.as_deref(),
            Some(format!("http://{dest_addr}/secret").as_str())
        );
        assert_eq!(
            dest_hits.load(Ordering::SeqCst),
            0,
            "`--disable` must prevent `.curlrc` `location` from following redirects"
        );
    }

    async fn read_raw_http1_request(sock: &mut TcpStream) -> (String, Vec<u8>) {
        let mut raw = Vec::new();
        let mut scratch = [0u8; 4096];
        let header_end = loop {
            let n = sock.read(&mut scratch).await.expect("read req");
            assert!(n > 0, "unexpected EOF before request headers completed");
            raw.extend_from_slice(&scratch[..n]);
            if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let head_str = String::from_utf8_lossy(&raw[..header_end]).into_owned();
        let content_len = head_str
            .lines()
            .find_map(|line| {
                let (k, v) = line.split_once(':')?;
                k.trim()
                    .eq_ignore_ascii_case("content-length")
                    .then(|| v.trim().parse::<usize>().expect("parse content-length"))
            })
            .unwrap_or(0);
        while raw.len() < header_end + content_len {
            let n = sock.read(&mut scratch).await.expect("read req body");
            assert!(n > 0, "unexpected EOF while reading request body");
            raw.extend_from_slice(&scratch[..n]);
        }
        (head_str, raw[header_end..header_end + content_len].to_vec())
    }

    #[tokio::test]
    async fn send_bytes_preserves_binary_payloads_and_non_2xx_bodies_over_tcp_and_curl() {
        let req_payload =
            Bytes::from_static(&[0x00, 0x0a, 0x05, 0xff, 0x80, b'\r', b'\n', 0x00, 0xfe, 0x7f]);
        let resp_payload: Vec<u8> = vec![
            0x00, 0x00, 0x00, 0x00, 0x08, 0x08, 0x96, 0x01, 0xff, 0x00, 0xfe, 0x81, 0x00,
        ];

        // 1. Direct TcpStream Content-Length binary round-trip
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let expected_req = req_payload.clone();
        let reply_bytes = resp_payload.clone();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.expect("accept");
            let (head, body) = read_raw_http1_request(&mut sock).await;
            assert!(head.starts_with("POST /aiserver.v1.GrokBotService/Test HTTP/1.1\r\n"));
            assert_eq!(body.as_slice(), expected_req.as_ref());
            let resp_head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/proto\r\nContent-Length: {}\r\n\r\n",
                reply_bytes.len()
            );
            sock.write_all(resp_head.as_bytes()).await.expect("write");
            sock.write_all(&reply_bytes).await.expect("write body");
            sock.flush().await.expect("flush");
        });

        let resp = DefaultHttpTransport
            .send_bytes(HttpRequestSpec {
                method: "POST",
                url: format!("http://{addr}/aiserver.v1.GrokBotService/Test"),
                headers: vec![("Content-Type".to_owned(), "application/proto".to_owned())],
                body: Some(req_payload.clone()),
                proxy: None,
                force_direct_proxy: true,
                connect_timeout: Duration::from_secs(2),
                total_timeout: Duration::from_secs(3),
            })
            .await
            .expect("send_bytes tcp");
        server.await.expect("server");
        assert_eq!(resp.status, 200);
        assert_eq!(resp.content_type.as_deref(), Some("application/proto"));
        assert_eq!(resp.body.as_ref(), resp_payload.as_slice());

        // 2. Direct TcpStream chunked binary + 401 Connect JSON non-2xx returned as Ok
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let chunked_reply = resp_payload.clone();
        let server = tokio::spawn(async move {
            // First connection: chunked binary 200 with 0-byte request body
            let (mut sock1, _) = listener.accept().await.expect("accept 1");
            let (head1, body1) = read_raw_http1_request(&mut sock1).await;
            assert!(head1.to_ascii_lowercase().contains("content-length: 0\r\n"));
            assert!(body1.is_empty());
            sock1
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/proto\r\nTransfer-Encoding: chunked\r\n\r\n",
                )
                .await
                .expect("write h1");
            let mid = 5;
            sock1
                .write_all(format!("{mid:x}\r\n").as_bytes())
                .await
                .expect("c1");
            sock1.write_all(&chunked_reply[..mid]).await.expect("c1b");
            sock1.write_all(b"\r\n").await.expect("c1e");
            let rem = chunked_reply.len() - mid;
            sock1
                .write_all(format!("{rem:x};ext=1\r\n").as_bytes())
                .await
                .expect("c2");
            sock1.write_all(&chunked_reply[mid..]).await.expect("c2b");
            sock1
                .write_all(b"\r\n0\r\nX-Trailer: ok\r\n\r\n")
                .await
                .expect("c2e");

            // Second connection: 429 Connect JSON error returned as Ok(HttpBytesResponse)
            let (mut sock2, _) = listener.accept().await.expect("accept 2");
            let _ = read_raw_http1_request(&mut sock2).await;
            let err_json = br#"{"code":"resource_exhausted","message":"rate limited"}"#;
            let h2 = format!(
                "HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nRetry-After: 4\r\nContent-Length: {}\r\n\r\n",
                err_json.len()
            );
            sock2.write_all(h2.as_bytes()).await.expect("write h2");
            sock2.write_all(err_json).await.expect("write err");
        });

        let chunked_resp = DefaultHttpTransport
            .send_bytes(HttpRequestSpec {
                method: "POST",
                url: format!("http://{addr}/empty-req"),
                headers: vec![("Content-Type".to_owned(), "application/proto".to_owned())],
                body: Some(Bytes::new()),
                proxy: None,
                force_direct_proxy: true,
                connect_timeout: Duration::from_secs(2),
                total_timeout: Duration::from_secs(3),
            })
            .await
            .expect("chunked send_bytes");
        assert_eq!(chunked_resp.status, 200);
        assert_eq!(chunked_resp.body.as_ref(), resp_payload.as_slice());

        let err_resp = DefaultHttpTransport
            .send_bytes(HttpRequestSpec {
                method: "POST",
                url: format!("http://{addr}/err-req"),
                headers: Vec::new(),
                body: Some(Bytes::new()),
                proxy: None,
                force_direct_proxy: true,
                connect_timeout: Duration::from_secs(2),
                total_timeout: Duration::from_secs(3),
            })
            .await
            .expect("non-2xx send_bytes returns Ok");
        assert_eq!(err_resp.status, 429);
        assert_eq!(err_resp.retry_after_ms, Some(4_000));
        assert_eq!(err_resp.content_type.as_deref(), Some("application/json"));
        assert_eq!(
            err_resp.body.as_ref(),
            br#"{"code":"resource_exhausted","message":"rate limited"}"#
        );
        server.await.expect("server 2");

        // 3. Supervised curl binary round-trip (with 100 Continue + binary payload containing \0 and non-UTF8)
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind curl");
        let addr = listener.local_addr().expect("addr curl");
        let expected_req = req_payload.clone();
        let reply_bytes = resp_payload.clone();
        let curl_server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.expect("accept curl");
            let (_head, body) = read_raw_http1_request(&mut sock).await;
            assert_eq!(body.as_slice(), expected_req.as_ref());
            sock.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")
                .await
                .expect("100");
            let resp_head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/proto\r\nContent-Length: {}\r\n\r\n",
                reply_bytes.len()
            );
            sock.write_all(resp_head.as_bytes()).await.expect("200");
            sock.write_all(&reply_bytes).await.expect("body");
            sock.flush().await.expect("flush");
        });

        let curl_resp = send_curl_bytes(
            HttpRequestSpec {
                method: "POST",
                url: format!("http://{addr}/curl-binary"),
                headers: vec![("Content-Type".to_owned(), "application/proto".to_owned())],
                body: Some(req_payload),
                proxy: None,
                force_direct_proxy: true,
                connect_timeout: Duration::from_secs(2),
                total_timeout: Duration::from_secs(3),
            },
            false,
        )
        .await
        .expect("send_curl_bytes");
        curl_server.await.expect("curl server");
        assert_eq!(curl_resp.status, 200);
        assert_eq!(curl_resp.content_type.as_deref(), Some("application/proto"));
        assert_eq!(curl_resp.body.as_ref(), resp_payload.as_slice());
    }

    #[tokio::test]
    async fn open_byte_stream_streams_frames_handles_errors_and_cancels_on_drop() {
        let frame1: &[u8] = &[0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0xff, 0x80, 0x01];
        let frame2: &[u8] = &[0x02, 0x00, 0x00, 0x00, 0x02, b'{', b'}'];

        // 1. Direct TcpStream chunked Connect binary stream
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let f1 = frame1.to_vec();
        let f2 = frame2.to_vec();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.expect("accept");
            let _ = read_raw_http1_request(&mut sock).await;
            sock.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: application/connect+proto\r\nTransfer-Encoding: chunked\r\n\r\n",
            )
            .await
            .expect("headers");
            sock.write_all(format!("{:x}\r\n", f1.len()).as_bytes())
                .await
                .expect("f1 len");
            sock.write_all(&f1).await.expect("f1");
            sock.write_all(b"\r\n").await.expect("f1 crlf");
            sock.flush().await.expect("flush 1");

            sock.write_all(format!("{:x}\r\n", f2.len()).as_bytes())
                .await
                .expect("f2 len");
            sock.write_all(&f2).await.expect("f2");
            sock.write_all(b"\r\n0\r\n\r\n").await.expect("end");
            sock.flush().await.expect("flush 2");
        });

        let mut stream = DefaultHttpTransport
            .open_byte_stream(HttpRequestSpec {
                method: "POST",
                url: format!("http://{addr}/watch"),
                headers: vec![(
                    "Content-Type".to_owned(),
                    "application/connect+proto".to_owned(),
                )],
                body: Some(Bytes::from_static(&[0x00, 0x00, 0x00, 0x00, 0x00])),
                proxy: None,
                force_direct_proxy: true,
                connect_timeout: Duration::from_secs(2),
                total_timeout: Duration::from_secs(3),
            })
            .await
            .expect("open_byte_stream");
        assert_eq!(stream.status, 200);
        assert_eq!(
            stream.content_type.as_deref(),
            Some("application/connect+proto")
        );
        let mut collected = Vec::new();
        while let Some(item) = stream.chunks_rx.recv().await {
            collected.extend_from_slice(&item.expect("chunk ok"));
        }
        server.await.expect("server");
        let mut expected_total = Vec::from(frame1);
        expected_total.extend_from_slice(frame2);
        assert_eq!(collected, expected_total);

        // 2. Supervised curl streaming + non-2xx error + drop cancellation
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind curl stream");
        let addr = listener.local_addr().expect("addr curl stream");
        let (closed_tx, closed_rx) = tokio::sync::oneshot::channel::<()>();
        let f1_curl = frame1.to_vec();
        let curl_server = tokio::spawn(async move {
            // Connection 1: non-2xx 401
            let (mut sock1, _) = listener.accept().await.expect("accept 1");
            let _ = read_raw_http1_request(&mut sock1).await;
            let body = br#"{"code":"unauthenticated","message":"invalid token"}"#;
            sock1
                .write_all(
                    format!(
                        "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await
                .expect("401");
            sock1.write_all(body).await.expect("401 body");

            // Connection 2: long-lived stream cancelled by dropping HttpByteStream
            let (mut sock2, _) = listener.accept().await.expect("accept 2");
            let _ = read_raw_http1_request(&mut sock2).await;
            sock2
                .write_all(
                    b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nContent-Type: application/connect+proto\r\n\r\n",
                )
                .await
                .expect("200");
            sock2.write_all(&f1_curl).await.expect("f1");
            sock2.flush().await.expect("flush");
            let mut probe = [0u8; 16];
            let _ = sock2.read(&mut probe).await;
            let _ = closed_tx.send(());
        });

        let err = match open_curl_byte_stream(
            HttpRequestSpec {
                method: "POST",
                url: format!("http://{addr}/watch-401"),
                headers: Vec::new(),
                body: Some(Bytes::from_static(&[0x00, 0x00, 0x00, 0x00, 0x00])),
                proxy: None,
                force_direct_proxy: true,
                connect_timeout: Duration::from_secs(2),
                total_timeout: Duration::from_secs(3),
            },
            false,
        )
        .await
        {
            Ok(_) => panic!("expected 401 error"),
            Err(err) => err,
        };
        assert!(matches!(
            err,
            PlatformApiError::AuthenticationFailed { status: 401, .. }
        ));

        let mut live_stream = open_curl_byte_stream(
            HttpRequestSpec {
                method: "POST",
                url: format!("http://{addr}/watch-cancel"),
                headers: Vec::new(),
                body: Some(Bytes::from_static(&[0x00, 0x00, 0x00, 0x00, 0x00])),
                proxy: None,
                force_direct_proxy: true,
                connect_timeout: Duration::from_secs(2),
                total_timeout: Duration::from_secs(10),
            },
            false,
        )
        .await
        .expect("open_curl_byte_stream 200");
        let first_chunk = live_stream
            .chunks_rx
            .recv()
            .await
            .expect("first chunk present")
            .expect("first chunk ok");
        assert_eq!(first_chunk.as_ref(), frame1);

        // Drop the stream handle; _cancel_guard + ProcessGroupGuard must kill curl immediately.
        drop(live_stream);
        timeout(Duration::from_secs(3), closed_rx)
            .await
            .expect("curl stream socket must close promptly on drop")
            .expect("closed signal");
        curl_server.await.expect("curl server");

        // 3. Direct TcpStream Content-Length, EOF-delimited, 200 Connection established, and drop cancellation
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind tcp extra");
        let addr = listener.local_addr().expect("addr tcp extra");
        let (tcp_closed_tx, tcp_closed_rx) = tokio::sync::oneshot::channel::<()>();
        let f1_cl = frame1.to_vec();
        let f2_eof = frame2.to_vec();
        let tcp_server = tokio::spawn(async move {
            // Connection 1: 200 Connection established tunnel banner + Content-Length stream
            let (mut s1, _) = listener.accept().await.expect("accept s1");
            let _ = read_raw_http1_request(&mut s1).await;
            let h1 = format!(
                "HTTP/1.1 200 Connection established\r\nProxy-Agent: mock\r\n\r\nHTTP/1.1 200 OK\r\nContent-Type: application/connect+proto\r\nContent-Length: {}\r\n\r\n",
                f1_cl.len()
            );
            s1.write_all(h1.as_bytes()).await.expect("write h1");
            s1.write_all(&f1_cl).await.expect("write f1_cl");

            // Connection 2: EOF-delimited stream
            let (mut s2, _) = listener.accept().await.expect("accept s2");
            let _ = read_raw_http1_request(&mut s2).await;
            s2.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\n\r\n")
                .await
                .expect("write h2");
            s2.write_all(&f2_eof).await.expect("write f2_eof");
            drop(s2);

            // Connection 3: TCP stream drop cancellation
            let (mut s3, _) = listener.accept().await.expect("accept s3");
            let _ = read_raw_http1_request(&mut s3).await;
            s3.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/connect+proto\r\n\r\n\x01")
                .await
                .expect("write h3");
            s3.flush().await.expect("flush h3");
            let mut probe = [0u8; 8];
            let _ = s3.read(&mut probe).await;
            let _ = tcp_closed_tx.send(());
        });

        let mut s1 = DefaultHttpTransport
            .open_byte_stream(HttpRequestSpec {
                method: "POST",
                url: format!("http://{addr}/cl"),
                headers: Vec::new(),
                body: Some(Bytes::new()),
                proxy: None,
                force_direct_proxy: true,
                connect_timeout: Duration::from_secs(2),
                total_timeout: Duration::from_secs(3),
            })
            .await
            .expect("cl stream");
        let mut s1_bytes = Vec::new();
        while let Some(c) = s1.chunks_rx.recv().await {
            s1_bytes.extend_from_slice(&c.expect("s1 chunk"));
        }
        assert_eq!(s1_bytes, frame1);

        let mut s2 = DefaultHttpTransport
            .open_byte_stream(HttpRequestSpec {
                method: "POST",
                url: format!("http://{addr}/eof"),
                headers: Vec::new(),
                body: Some(Bytes::new()),
                proxy: None,
                force_direct_proxy: true,
                connect_timeout: Duration::from_secs(2),
                total_timeout: Duration::from_secs(3),
            })
            .await
            .expect("eof stream");
        let mut s2_bytes = Vec::new();
        while let Some(c) = s2.chunks_rx.recv().await {
            s2_bytes.extend_from_slice(&c.expect("s2 chunk"));
        }
        assert_eq!(s2_bytes, frame2);

        let mut s3 = DefaultHttpTransport
            .open_byte_stream(HttpRequestSpec {
                method: "POST",
                url: format!("http://{addr}/tcp-cancel"),
                headers: Vec::new(),
                body: Some(Bytes::new()),
                proxy: None,
                force_direct_proxy: true,
                connect_timeout: Duration::from_secs(2),
                total_timeout: Duration::from_secs(10),
            })
            .await
            .expect("tcp cancel stream");
        let first = s3.chunks_rx.recv().await.expect("chunk").expect("ok");
        assert_eq!(first.as_ref(), &[0x01]);
        drop(s3);
        timeout(Duration::from_secs(3), tcp_closed_rx)
            .await
            .expect("tcp socket must close promptly on drop")
            .expect("tcp closed signal");
        tcp_server.await.expect("tcp server");
    }
}
