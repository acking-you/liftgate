//! Dual-mode streaming HTTP/SSE client:
//! - Pure-Rust cancel-safe tokio::net::TcpStream HTTP/1.1 client for direct http:// endpoints.
//! - Supervised curl -sS -N -D - --config - client for https:// (HTTP/2 ALPN) and proxied traffic.
//!
//! Both read a response the same way: the head first, then the body through its framing
//! (chunked, `Content-Length` or until EOF), under the request's deadline and with every line
//! and buffer bounded.

use std::future::Future;
use std::pin::Pin;
use std::process::Stdio;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use liftgate_process_group::{ProcessGroupGuard, configure_command_group};
use liftgate_types::config::ProxyUrl;
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader, ReadBuf},
    net::TcpStream,
    process::{ChildStdout, Command},
    sync::mpsc,
    time::{Instant, timeout, timeout_at},
};
use tokio_util::sync::{CancellationToken, DropGuard};
use uuid::Uuid;

use crate::{
    error::PlatformApiError,
    sse::{SseDecoder, SseFrame},
};

const MAX_HEADER_LINE_BYTES: usize = 16 * 1024;
const MAX_RESPONSE_HEADER_LINES: usize = 256;
const MAX_CHUNK_LINE_BYTES: usize = 256;
const MAX_HTTP_CHUNK_BYTES: usize = 16 * 1024 * 1024;
const MAX_SSE_LINE_BYTES: usize = 8 * 1024 * 1024;
/// Largest response body that `send_buffered` and `send_bytes` keep.
const MAX_BUFFERED_BODY_BYTES: usize = 4 * 1024 * 1024;
/// Largest error body read from a stream whose status is not 2xx.
const MAX_ERROR_BODY_BYTES: usize = 64 * 1024;
/// How long such an error body may take to arrive.
const ERROR_BODY_TIMEOUT: Duration = Duration::from_secs(10);
/// Frames or chunks a stream holds before it stops reading from upstream.
const STREAM_CHANNEL_CAPACITY: usize = 128;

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
    _cancel_guard: DropGuard,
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

/// Buffered binary HTTP response, returned as `Ok` for every HTTP status so the caller reads
/// error payloads (such as Connect JSON errors) itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpBytesResponse {
    pub status: u16,
    pub retry_after_ms: Option<u64>,
    pub body: Bytes,
}

/// Streaming binary HTTP response, returned as `Ok` for every HTTP status.
///
/// A 2xx stream yields the body as it arrives and ends, or yields one error when the transfer
/// fails. Any other status yields its error body (at most 64 KiB) and ends. Dropping the stream
/// stops the transfer: the connection closes, or curl is killed.
pub struct HttpByteStream {
    pub status: u16,
    pub retry_after_ms: Option<u64>,
    pub chunks_rx: mpsc::Receiver<Result<Bytes, PlatformApiError>>,
    _transfer: Option<DropGuard>,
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
        // A direct connection waits for the head up to the connect timeout; curl waits until
        // the deadline, its own `--connect-timeout` bounding the connection setup.
        let head_timeout = (!uses_curl(&parsed, &req)).then_some(req.connect_timeout);
        let mut response = open(&parsed, &req, head_timeout).await?;
        let ParsedResponseHeaders {
            status,
            retry_after_ms,
            ..
        } = response.head;
        if !(200..300).contains(&status) {
            let body = response.error_body().await;
            return Err(PlatformApiError::from_http_status(
                status,
                retry_after_ms,
                &String::from_utf8_lossy(&body),
            ));
        }
        let (tx, frames_rx) = mpsc::channel(STREAM_CHANNEL_CAPACITY);
        let cancel_guard = spawn_until_dropped(async move {
            let ended = match pump_sse(&mut response.body, &tx).await {
                Ok(()) => response.finish().await,
                Err(err) => Err(err),
            };
            if let Err(err) = ended {
                let _ = tx.send(Err(err)).await;
            }
        });
        Ok(HttpSseStream {
            status,
            frames_rx,
            _cancel_guard: cancel_guard,
        })
    }

    async fn send_buffered(
        &self,
        req: HttpRequestSpec,
    ) -> Result<HttpJsonResponse, PlatformApiError> {
        let parsed = parse_http_url(&req.url)?;
        if uses_curl(&parsed, &req) {
            return send_curl_buffered(req).await;
        }
        let mut response = open(&parsed, &req, None).await?;
        let body = response
            .body
            .read_to_end(MAX_BUFFERED_BODY_BYTES, Overflow::Truncate)
            .await?;
        Ok(HttpJsonResponse {
            status: response.head.status,
            retry_after_ms: response.head.retry_after_ms,
            body: String::from_utf8_lossy(&body).into_owned(),
        })
    }

    async fn send_head(
        &self,
        mut req: HttpRequestSpec,
    ) -> Result<HttpHeadResponse, PlatformApiError> {
        req.method = "HEAD";
        req.body = None;
        let parsed = parse_http_url(&req.url)?;
        if uses_curl(&parsed, &req) {
            return send_curl_head(req).await;
        }
        let ParsedResponseHeaders {
            status,
            location,
            retry_after_ms,
            ..
        } = open(&parsed, &req, None).await?.head;
        Ok(HttpHeadResponse {
            status,
            location,
            retry_after_ms,
        })
    }
}

impl DefaultHttpTransport {
    /// Sends `req` and buffers the binary response body (at most 4 MiB) for every HTTP status.
    ///
    /// A body that ends early is an error, never a short body: a cut `Content-Length` or
    /// chunked body, or a curl transfer that did not exit cleanly.
    pub async fn send_bytes(
        &self,
        req: HttpRequestSpec,
    ) -> Result<HttpBytesResponse, PlatformApiError> {
        let mut response = open(&parse_http_url(&req.url)?, &req, None).await?;
        let body = response
            .body
            .read_to_end(MAX_BUFFERED_BODY_BYTES, Overflow::Reject)
            .await?;
        let ParsedResponseHeaders {
            status,
            retry_after_ms,
            ..
        } = response.head;
        response.finish().await?;
        Ok(HttpBytesResponse {
            status,
            retry_after_ms,
            body: Bytes::from(body),
        })
    }

    /// Opens a streaming request for every HTTP status: see [`HttpByteStream`].
    ///
    /// The response head must arrive within the connect timeout of the request going out; the
    /// body may take until the total timeout.
    pub async fn open_byte_stream(
        &self,
        req: HttpRequestSpec,
    ) -> Result<HttpByteStream, PlatformApiError> {
        let parsed = parse_http_url(&req.url)?;
        let mut response = open(&parsed, &req, Some(req.connect_timeout)).await?;
        let ParsedResponseHeaders {
            status,
            retry_after_ms,
            ..
        } = response.head;
        let (tx, chunks_rx) = mpsc::channel(STREAM_CHANNEL_CAPACITY);
        let transfer = if (200..300).contains(&status) {
            Some(spawn_until_dropped(async move {
                let ended = match pump_bytes(&mut response.body, &tx).await {
                    Ok(()) => response.finish().await,
                    Err(err) => Err(err),
                };
                if let Err(err) = ended {
                    let _ = tx.send(Err(err)).await;
                }
            }))
        } else {
            let body = response.error_body().await;
            if !body.is_empty() {
                // The channel is new and empty, so this cannot fail.
                let _ = tx.try_send(Ok(Bytes::from(body)));
            }
            None
        };
        Ok(HttpByteStream {
            status,
            retry_after_ms,
            chunks_rx,
            _transfer: transfer,
        })
    }
}

#[derive(Debug, Default)]
struct ParsedResponseHeaders {
    status: u16,
    chunked: bool,
    content_length: Option<usize>,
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

/// Buffered input that lines and bodies are read from: the connection, or a response body on
/// top of it.
trait BufSource {
    /// Returns the buffered bytes, reading more when none are; empty once the input has ended.
    async fn fill(&mut self) -> Result<&[u8], PlatformApiError>;

    /// Marks the first `amount` bytes returned by `fill` as read.
    fn advance(&mut self, amount: usize);
}

impl<R: AsyncRead + Unpin> BufSource for BufReader<R> {
    async fn fill(&mut self) -> Result<&[u8], PlatformApiError> {
        self.fill_buf()
            .await
            .map_err(|e| PlatformApiError::Transport {
                message: "stream read failed".to_owned(),
                source: Some(e),
            })
    }

    fn advance(&mut self, amount: usize) {
        self.consume(amount);
    }
}

/// Reads one line into `out`, without its LF, and returns the bytes it took (0 at the end of
/// the input). A line longer than `max_bytes`, LF included, is an error.
async fn read_bounded_line<S: BufSource>(
    source: &mut S,
    out: &mut String,
    max_bytes: usize,
) -> Result<usize, PlatformApiError> {
    let mut raw = Vec::new();
    loop {
        let available = source.fill().await?;
        let (take, complete) = match available.iter().position(|&b| b == b'\n') {
            Some(newline) => (newline + 1, true),
            None if available.is_empty() => break,
            None => (available.len(), false),
        };
        if raw.len().saturating_add(take) > max_bytes {
            return Err(PlatformApiError::Protocol {
                message: format!("HTTP/SSE line exceeded {max_bytes} byte safety bound"),
            });
        }
        raw.extend_from_slice(available.get(..take).unwrap_or_default());
        source.advance(take);
        if complete {
            break;
        }
    }
    let total = raw.len();
    if raw.last() == Some(&b'\n') {
        raw.pop();
    }
    out.push_str(&String::from_utf8_lossy(&raw));
    Ok(total)
}

/// How a response body is delimited (RFC 9112 §6.3), and how far reading has got.
#[derive(Clone, Copy, Debug)]
enum Framing {
    /// Until the connection closes.
    UntilEof,
    /// This many bytes remain (`Content-Length`).
    Length(usize),
    /// A chunk-size line comes next.
    ChunkSize,
    /// This many bytes of the current chunk remain.
    Chunk(usize),
    /// The line break that closes a chunk comes next.
    ChunkEnd,
    /// The body has ended. A chunked body's trailers are never read.
    Done,
}

impl Framing {
    fn of(head: &ParsedResponseHeaders, method: &str) -> Self {
        if method.eq_ignore_ascii_case("HEAD") || matches!(head.status, 204 | 304) {
            Self::Done
        } else if head.chunked {
            Self::ChunkSize
        } else {
            head.content_length.map_or(Self::UntilEof, Self::Length)
        }
    }
}

/// What to do with a body longer than its limit.
#[derive(Clone, Copy, Debug)]
enum Overflow {
    /// Keep the first bytes, up to the limit.
    Truncate,
    /// Fail the request.
    Reject,
}

/// A response body read through its framing, every read bounded by the deadline.
struct Body<R> {
    reader: BufReader<R>,
    framing: Framing,
    deadline: Deadline,
    /// The chunk-size line being read.
    line: String,
}

impl<R: AsyncRead + Unpin> Body<R> {
    fn new(reader: BufReader<R>, framing: Framing, deadline: Deadline) -> Self {
        Self {
            reader,
            framing,
            deadline,
            line: String::new(),
        }
    }

    /// Reads the rest of the body, keeping at most `max_bytes`: a longer body is cut short or
    /// rejected, as `overflow` says.
    async fn read_to_end(
        &mut self,
        max_bytes: usize,
        overflow: Overflow,
    ) -> Result<Vec<u8>, PlatformApiError> {
        let mut body = Vec::new();
        loop {
            let available = self.fill().await?;
            if available.is_empty() {
                return Ok(body);
            }
            let room = max_bytes.saturating_sub(body.len());
            if available.len() > room {
                return match overflow {
                    Overflow::Truncate => {
                        body.extend_from_slice(available.get(..room).unwrap_or_default());
                        Ok(body)
                    }
                    Overflow::Reject => Err(PlatformApiError::Protocol {
                        message: format!(
                            "HTTP response body exceeded {max_bytes} byte safety bound"
                        ),
                    }),
                };
            }
            body.extend_from_slice(available);
            let read = available.len();
            self.advance(read);
        }
    }

    /// Reads a chunk-size line, or the line break after a chunk, into `self.line`.
    async fn read_chunk_line(&mut self) -> Result<(), PlatformApiError> {
        self.line.clear();
        let read = read_bounded_line(&mut self.reader, &mut self.line, MAX_CHUNK_LINE_BYTES);
        if self.deadline.bound(read).await?? == 0 {
            return Err(truncated_body());
        }
        Ok(())
    }
}

impl<R: AsyncRead + Unpin> BufSource for Body<R> {
    async fn fill(&mut self) -> Result<&[u8], PlatformApiError> {
        loop {
            let limit = match self.framing {
                Framing::Done | Framing::Length(0) => return Ok(&[]),
                Framing::ChunkSize => {
                    self.read_chunk_line().await?;
                    self.framing = chunk_size(&self.line)?;
                    continue;
                }
                Framing::ChunkEnd => {
                    self.read_chunk_line().await?;
                    if !self.line.trim().is_empty() {
                        return Err(PlatformApiError::Protocol {
                            message: "HTTP chunk did not end with a line break".to_owned(),
                        });
                    }
                    self.framing = Framing::ChunkSize;
                    continue;
                }
                Framing::UntilEof => None,
                Framing::Length(left) | Framing::Chunk(left) => Some(left),
            };
            let available = self.deadline.bound(self.reader.fill()).await??;
            if available.is_empty() {
                return match limit {
                    None => Ok(&[]),
                    Some(_) => Err(truncated_body()),
                };
            }
            let len = limit.map_or(available.len(), |left| left.min(available.len()));
            return Ok(available.get(..len).unwrap_or(available));
        }
    }

    fn advance(&mut self, amount: usize) {
        self.reader.consume(amount);
        match &mut self.framing {
            Framing::Length(left) => *left = left.saturating_sub(amount),
            Framing::Chunk(left) if *left > amount => *left -= amount,
            Framing::Chunk(_) => self.framing = Framing::ChunkEnd,
            Framing::UntilEof | Framing::ChunkSize | Framing::ChunkEnd | Framing::Done => {}
        }
    }
}

/// Parses a chunk-size line (`1a;name=value`); size 0 ends the body.
fn chunk_size(line: &str) -> Result<Framing, PlatformApiError> {
    let size = line.split(';').next().unwrap_or_default().trim();
    match usize::from_str_radix(size, 16) {
        Ok(0) => Ok(Framing::Done),
        Ok(len) if len <= MAX_HTTP_CHUNK_BYTES => Ok(Framing::Chunk(len)),
        Ok(len) => Err(PlatformApiError::Protocol {
            message: format!(
                "HTTP chunk size {len} exceeded {MAX_HTTP_CHUNK_BYTES} byte safety bound"
            ),
        }),
        Err(_) => Err(PlatformApiError::Protocol {
            message: format!("invalid HTTP chunk size `{size}`"),
        }),
    }
}

fn truncated_body() -> PlatformApiError {
    PlatformApiError::Transport {
        message: "HTTP response body ended early".to_owned(),
        source: None,
    }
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

/// When a request must be done by, computed once as it starts.
#[derive(Clone, Copy, Debug)]
struct Deadline {
    at: Instant,
    /// What the deadline allowed, reported by a timeout.
    budget: Duration,
}

impl Deadline {
    fn after(budget: Duration) -> Self {
        Self {
            at: Instant::now() + budget,
            budget,
        }
    }

    /// A deadline `limit` from now, but no later than this one.
    fn within(self, limit: Duration) -> Self {
        let at = Instant::now() + limit;
        if at < self.at {
            Self { at, budget: limit }
        } else {
            self
        }
    }

    fn remaining(self) -> Duration {
        self.at.saturating_duration_since(Instant::now())
    }

    fn timeout_error(self) -> PlatformApiError {
        PlatformApiError::Timeout {
            elapsed_ms: u64::try_from(self.budget.as_millis()).unwrap_or(u64::MAX),
        }
    }

    /// Runs `fut`, failing with a timeout once the deadline passes.
    async fn bound<F: Future>(self, fut: F) -> Result<F::Output, PlatformApiError> {
        timeout_at(self.at, fut)
            .await
            .map_err(|_| self.timeout_error())
    }
}

/// Whether `req` goes through curl: HTTPS, or anything through a proxy.
fn uses_curl(parsed: &ParsedHttpUrl, req: &HttpRequestSpec) -> bool {
    parsed.is_https || req.proxy.is_some()
}

/// A response whose head has been read; its body follows.
struct Response {
    head: ParsedResponseHeaders,
    body: Body<Upstream>,
    /// The curl process the body comes from, when the request went through curl.
    curl: Option<CurlProcess>,
}

impl Response {
    /// The error body of a stream whose status is not 2xx, best effort: at most 64 KiB, read
    /// for at most 10 s.
    async fn error_body(&mut self) -> Vec<u8> {
        self.body.deadline = self.body.deadline.within(ERROR_BODY_TIMEOUT);
        self.body
            .read_to_end(MAX_ERROR_BODY_BYTES, Overflow::Truncate)
            .await
            .unwrap_or_default()
    }

    /// Ends a transfer whose body was read to its end: curl must also have exited cleanly, or
    /// the body may have been cut short.
    async fn finish(self) -> Result<(), PlatformApiError> {
        match self.curl {
            Some(curl) => curl.wait(self.body.deadline).await,
            None => Ok(()),
        }
    }
}

/// Sends `req` and reads the response head, which must arrive within `head_timeout` of the
/// request going out, when one is given, and before the request's deadline.
async fn open(
    parsed: &ParsedHttpUrl,
    req: &HttpRequestSpec,
    head_timeout: Option<Duration>,
) -> Result<Response, PlatformApiError> {
    let deadline = Deadline::after(req.total_timeout);
    if uses_curl(parsed, req) {
        open_curl(req, parsed.is_https, deadline, head_timeout).await
    } else {
        open_tcp(parsed, req, deadline, head_timeout).await
    }
}

async fn open_tcp(
    parsed: &ParsedHttpUrl,
    req: &HttpRequestSpec,
    deadline: Deadline,
    head_timeout: Option<Duration>,
) -> Result<Response, PlatformApiError> {
    let mut stream = deadline
        .within(req.connect_timeout)
        .bound(TcpStream::connect((parsed.host.as_str(), parsed.port)))
        .await?
        .map_err(|e| PlatformApiError::Transport {
            message: format!("connect failed to {}:{}", parsed.host, parsed.port),
            source: Some(e),
        })?;
    let _ = stream.set_nodelay(true);
    deadline
        .bound(write_http1_request(&mut stream, parsed, req))
        .await??;
    let mut reader = BufReader::new(Upstream::Tcp(stream));
    let head = head_timeout
        .map_or(deadline, |limit| deadline.within(limit))
        .bound(read_http_response_headers(&mut reader))
        .await??;
    let body = Body::new(reader, Framing::of(&head, req.method), deadline);
    Ok(Response {
        head,
        body,
        curl: None,
    })
}

/// Where a response is read from: a direct connection, or curl's output.
enum Upstream {
    Tcp(TcpStream),
    Curl(ChildStdout),
}

impl AsyncRead for Upstream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Tcp(stream) => Pin::new(stream).poll_read(cx, buf),
            Self::Curl(stdout) => Pin::new(stdout).poll_read(cx, buf),
        }
    }
}

/// Decodes the body as server-sent events into `tx`, until the body ends or `tx` closes.
async fn pump_sse<R: AsyncRead + Unpin>(
    body: &mut Body<R>,
    tx: &mpsc::Sender<Result<SseFrame, PlatformApiError>>,
) -> Result<(), PlatformApiError> {
    let mut decoder = SseDecoder::new();
    let mut line = String::new();
    loop {
        line.clear();
        if read_bounded_line(body, &mut line, MAX_SSE_LINE_BYTES).await? == 0 {
            break;
        }
        let maybe_frame = decoder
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
    if let Some(tail_frame) = decoder.finish() {
        let _ = tx.send(Ok(tail_frame)).await;
    }
    Ok(())
}

/// Forwards the body to `tx` as it arrives, until it ends or `tx` closes.
async fn pump_bytes<R: AsyncRead + Unpin>(
    body: &mut Body<R>,
    tx: &mpsc::Sender<Result<Bytes, PlatformApiError>>,
) -> Result<(), PlatformApiError> {
    loop {
        let available = body.fill().await?;
        if available.is_empty() {
            return Ok(());
        }
        let chunk = Bytes::copy_from_slice(available);
        body.advance(chunk.len());
        if tx.send(Ok(chunk)).await.is_err() {
            return Ok(());
        }
    }
}

/// Runs `task` in the background until it finishes or the returned guard is dropped.
fn spawn_until_dropped(task: impl Future<Output = ()> + Send + 'static) -> DropGuard {
    let cancel = CancellationToken::new();
    let cancelled = cancel.clone();
    tokio::spawn(async move {
        tokio::select! {
            biased;
            () = cancelled.cancelled() => {}
            () = task => {}
        }
    });
    cancel.drop_guard()
}

mod curl;
use curl::*;

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::SocketAddr;
    use tokio::{net::TcpListener, sync::oneshot};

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

    /// Reads one request off `sock`: its head, and a body of its `Content-Length`.
    async fn read_request(sock: &mut TcpStream) -> (String, Vec<u8>) {
        let mut raw = Vec::new();
        let mut scratch = [0u8; 4096];
        let head_end = loop {
            let n = sock.read(&mut scratch).await.expect("read request");
            assert!(n > 0, "request ended inside its head");
            raw.extend_from_slice(&scratch[..n]);
            if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let head = String::from_utf8_lossy(&raw[..head_end]).into_owned();
        let body_len = head
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().expect("content-length"))
            })
            .unwrap_or(0);
        while raw.len() < head_end + body_len {
            let n = sock.read(&mut scratch).await.expect("read request body");
            assert!(n > 0, "request ended inside its body");
            raw.extend_from_slice(&scratch[..n]);
        }
        (head, raw[head_end..head_end + body_len].to_vec())
    }

    /// A plain-HTTP request through a loopback "proxy" that answers it as the origin would, so
    /// it goes through curl.
    fn via_curl(proxy: SocketAddr, path: &str, body: &'static [u8]) -> HttpRequestSpec {
        HttpRequestSpec {
            method: "POST",
            url: format!("http://liftgate-test.invalid{path}"),
            headers: vec![("Content-Type".to_owned(), "application/proto".to_owned())],
            body: Some(Bytes::from_static(body)),
            proxy: Some(ProxyUrl::try_new(format!("http://{proxy}")).expect("proxy URL")),
            force_direct_proxy: false,
            connect_timeout: Duration::from_secs(5),
            total_timeout: Duration::from_secs(10),
        }
    }

    /// The binary paths replace a removed `Send` trait bound, so their futures must stay `Send`.
    fn require_send<F: Future + Send>(future: F) -> F {
        future
    }

    #[tokio::test]
    async fn send_bytes_over_curl_returns_every_status_and_rejects_cut_bodies() {
        const REQUEST: &[u8] = &[0x00, 0x0a, 0x05, 0xff, 0x80, b'\r', b'\n', 0x00, 0xfe];
        const REPLY: &[u8] = &[0x00, 0x00, 0x00, 0x00, 0x08, 0x96, 0x01, 0xff, 0x00, 0xfe];
        const ERROR: &[u8] = br#"{"code":"resource_exhausted","message":"slow down"}"#;
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let proxy = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.expect("accept");
            let (head, body) = read_request(&mut sock).await;
            assert!(head.starts_with("POST http://liftgate-test.invalid/ok HTTP/1.1\r\n"));
            assert_eq!(body, REQUEST);
            let reply_head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", REPLY.len());
            sock.write_all(reply_head.as_bytes()).await.expect("head");
            sock.write_all(REPLY).await.expect("body");

            let (mut sock, _) = listener.accept().await.expect("accept");
            read_request(&mut sock).await;
            let error_head = format!(
                "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 4\r\nContent-Length: {}\r\n\r\n",
                ERROR.len()
            );
            sock.write_all(error_head.as_bytes()).await.expect("head");
            sock.write_all(ERROR).await.expect("body");

            // Cut off inside a chunk: curl's output just ends, but curl exits with an error.
            let (mut sock, _) = listener.accept().await.expect("accept");
            read_request(&mut sock).await;
            sock.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n10\r\nshort")
                .await
                .expect("cut body");
        });

        let ok = require_send(DefaultHttpTransport.send_bytes(via_curl(proxy, "/ok", REQUEST)))
            .await
            .expect("200");
        assert_eq!((ok.status, ok.body.as_ref()), (200, REPLY));
        let limited = DefaultHttpTransport
            .send_bytes(via_curl(proxy, "/limited", b""))
            .await
            .expect("a 429 is still Ok");
        assert_eq!(
            limited,
            HttpBytesResponse {
                status: 429,
                retry_after_ms: Some(4_000),
                body: Bytes::from_static(ERROR),
            }
        );
        let cut = DefaultHttpTransport
            .send_bytes(via_curl(proxy, "/cut", b""))
            .await;
        assert!(
            matches!(cut, Err(PlatformApiError::Transport { .. })),
            "{cut:?}"
        );
        server.await.expect("server");
    }

    #[tokio::test]
    async fn open_byte_stream_over_curl_streams_caps_error_bodies_and_stops_on_drop() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let proxy = listener.local_addr().expect("addr");
        let (next_tx, next_rx) = oneshot::channel::<()>();
        let (closed_tx, closed_rx) = oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            // The second chunk is sent only once the client has read the first.
            let (mut sock, _) = listener.accept().await.expect("accept");
            read_request(&mut sock).await;
            sock.write_all(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\n\x00\x01\xff\r\n",
            )
            .await
            .expect("first chunk");
            next_rx.await.expect("first chunk read");
            sock.write_all(b"2\r\n{}\r\n0\r\n\r\n")
                .await
                .expect("last chunk");
            drop(sock);

            let (mut sock, _) = listener.accept().await.expect("accept");
            read_request(&mut sock).await;
            let body = vec![b'x'; MAX_ERROR_BODY_BYTES + 1024];
            let head = format!(
                "HTTP/1.1 401 Unauthorized\r\nContent-Length: {}\r\n\r\n",
                body.len()
            );
            sock.write_all(head.as_bytes()).await.expect("head");
            // curl may be gone before all of it is written.
            let _ = sock.write_all(&body).await;
            drop(sock);

            // Endless: the connection closes only when curl dies.
            let (mut sock, _) = listener.accept().await.expect("accept");
            read_request(&mut sock).await;
            sock.write_all(b"HTTP/1.1 200 OK\r\n\r\nfirst")
                .await
                .expect("first bytes");
            let mut probe = [0u8; 64];
            while sock.read(&mut probe).await.is_ok_and(|n| n > 0) {}
            closed_tx.send(()).expect("closed");
        });

        let mut stream =
            require_send(DefaultHttpTransport.open_byte_stream(via_curl(proxy, "/watch", &[0; 5])))
                .await
                .expect("200");
        assert_eq!(stream.status, 200);
        let first = stream.chunks_rx.recv().await.expect("first chunk");
        assert_eq!(first.expect("first chunk").as_ref(), [0x00, 0x01, 0xff]);
        next_tx.send(()).expect("server waits");
        let mut rest = Vec::new();
        while let Some(chunk) = stream.chunks_rx.recv().await {
            rest.extend_from_slice(&chunk.expect("chunk"));
        }
        assert_eq!(rest, b"{}");

        let mut denied = DefaultHttpTransport
            .open_byte_stream(via_curl(proxy, "/denied", b""))
            .await
            .expect("a 401 is still Ok");
        assert_eq!((denied.status, denied.retry_after_ms), (401, None));
        let mut error_body = Vec::new();
        while let Some(chunk) = denied.chunks_rx.recv().await {
            error_body.extend_from_slice(&chunk.expect("error body"));
        }
        assert_eq!(error_body, vec![b'x'; MAX_ERROR_BODY_BYTES]);

        let mut endless = DefaultHttpTransport
            .open_byte_stream(via_curl(proxy, "/endless", b""))
            .await
            .expect("200");
        let first = endless.chunks_rx.recv().await.expect("first bytes");
        assert_eq!(first.expect("first bytes").as_ref(), b"first");
        drop(endless);
        timeout(Duration::from_secs(5), closed_rx)
            .await
            .expect("dropping the stream must kill curl")
            .expect("server saw the close");
        server.await.expect("server");
    }
}
