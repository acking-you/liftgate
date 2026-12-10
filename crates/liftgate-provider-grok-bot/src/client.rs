//! Connect calls: unary RPCs, server streams and presigned storage transfers, each signed in
//! through the shared [`GrokBotAuthCache`] and retried once after a rejected token.

use std::collections::BTreeMap;
use std::marker::PhantomData;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use liftgate_grok_bot_auth::{GrokBotAuthCache, GrokBotAuthSession};
use liftgate_grok_bot_proto::{
    ConnectError, ConnectErrorCode, Frame, FrameDecoder, encode_frame, headers::RpcHeaders,
    headers::rpc_url,
};
use liftgate_http_transport::{DefaultHttpTransport, HttpByteStream, HttpRequestSpec};
use prost::Message;
use tokio::time::Instant;

use crate::{config::GrokBotInstanceConfig, error::GrokBotRuntimeError};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// The default bound on one unary call, both attempts included.
pub(crate) const UNARY_TIMEOUT: Duration = Duration::from_secs(30);
/// Watch streams live until the worker stops; the transport still needs a bound.
const STREAM_LIFETIME: Duration = Duration::from_secs(24 * 60 * 60);
/// The largest stream frame accepted, compressed or not. Transcript rows inline bodies of up
/// to 256 KiB.
const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
/// The largest error body read from a failed stream.
const MAX_ERROR_BODY_BYTES: usize = 64 * 1024;

const _: () = assert!(
    MAX_FRAME_BYTES > 256 * 1024,
    "frames must hold inline transcript bodies"
);

/// Signs and sends Connect calls for any instance.
#[derive(Clone)]
pub(crate) struct RpcClient {
    auth: Arc<GrokBotAuthCache>,
    client_version: &'static str,
}

impl RpcClient {
    pub(crate) fn new(auth: Arc<GrokBotAuthCache>) -> Self {
        Self {
            auth,
            client_version: liftgate_grok_bot_auth::client_version(),
        }
    }

    pub(crate) fn auth(&self) -> &Arc<GrokBotAuthCache> {
        &self.auth
    }

    fn spec(
        &self,
        cfg: &GrokBotInstanceConfig,
        session: &GrokBotAuthSession,
        rpc: &'static str,
        streaming: bool,
        body: Bytes,
        timeout: Duration,
    ) -> HttpRequestSpec {
        let request_id = uuid::Uuid::new_v4().to_string();
        let headers = RpcHeaders {
            streaming,
            access_token: &session.access_token,
            team_id: session.team_id,
            machine_id: &session.machine_id,
            now_ms: now_ms(),
            request_id: &request_id,
            ghost_mode: true,
            timezone: cfg.timezone.as_deref(),
            client_version: self.client_version,
        };
        HttpRequestSpec {
            method: "POST",
            url: rpc_url(&cfg.endpoint, rpc),
            headers: headers.build(),
            body: Some(body),
            proxy: cfg.proxy.clone(),
            force_direct_proxy: cfg.force_direct_proxy,
            connect_timeout: CONNECT_TIMEOUT.min(timeout),
            total_timeout: timeout,
        }
    }

    /// One unary call within `timeout`, retried once with a fresh token after a 401.
    pub(crate) async fn unary<Resp: Message + Default>(
        &self,
        cfg: &GrokBotInstanceConfig,
        rpc: &'static str,
        req: &impl Message,
        timeout: Duration,
    ) -> Result<(Resp, GrokBotAuthSession), GrokBotRuntimeError> {
        let deadline = Instant::now() + timeout;
        let body = Bytes::from(req.encode_to_vec());
        let auth_req = cfg.auth_request();
        let mut retried = false;
        loop {
            let session = tokio::time::timeout_at(deadline, self.auth.resolve(&auth_req))
                .await
                .map_err(|_| timed_out(rpc, timeout))??;
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(timed_out(rpc, timeout));
            }
            let spec = self.spec(cfg, &session, rpc, false, body.clone(), remaining);
            let resp = DefaultHttpTransport
                .send_bytes(spec)
                .await
                .map_err(|source| GrokBotRuntimeError::Transport { rpc, source })?;
            if (200..300).contains(&resp.status) {
                let decoded = Resp::decode(resp.body)
                    .map_err(|source| GrokBotRuntimeError::Decode { rpc, source })?;
                return Ok((decoded, session));
            }
            let source = ConnectError::from_http(resp.status, resp.retry_after_ms, &resp.body);
            if !retried && is_unauthenticated(&source) {
                retried = true;
                self.auth
                    .note_unauthenticated(cfg.instance_id.as_str(), &session.access_token);
                continue;
            }
            return Err(GrokBotRuntimeError::Rpc { rpc, source });
        }
    }

    /// Opens a server stream, retried once with a fresh token after a 401.
    pub(crate) async fn stream<Resp: Message + Default>(
        &self,
        cfg: &GrokBotInstanceConfig,
        rpc: &'static str,
        req: &impl Message,
    ) -> Result<ServerStream<Resp>, GrokBotRuntimeError> {
        let body =
            encode_frame(req).map_err(|source| GrokBotRuntimeError::Frame { rpc, source })?;
        let auth_req = cfg.auth_request();
        let mut retried = false;
        loop {
            let session = self.auth.resolve(&auth_req).await?;
            let spec = self.spec(cfg, &session, rpc, true, body.clone(), STREAM_LIFETIME);
            let mut stream = DefaultHttpTransport
                .open_byte_stream(spec)
                .await
                .map_err(|source| GrokBotRuntimeError::Transport { rpc, source })?;
            if !(200..300).contains(&stream.status) {
                let body = drain(&mut stream).await;
                let source = ConnectError::from_http(stream.status, stream.retry_after_ms, &body);
                if !retried && is_unauthenticated(&source) {
                    retried = true;
                    self.auth
                        .note_unauthenticated(cfg.instance_id.as_str(), &session.access_token);
                    continue;
                }
                return Err(GrokBotRuntimeError::Rpc { rpc, source });
            }
            return Ok(ServerStream {
                rpc,
                bytes: stream,
                decoder: FrameDecoder::new(MAX_FRAME_BYTES),
                rejected: Rejected {
                    auth: Arc::clone(&self.auth),
                    instance_id: cfg.instance_id.as_str().to_owned(),
                    access_token: session.access_token,
                },
                _message: PhantomData,
            });
        }
    }

    /// Reads a presigned storage URL. Storage gets no Cursor credentials.
    pub(crate) async fn get_presigned(
        &self,
        cfg: &GrokBotInstanceConfig,
        url: &str,
    ) -> Result<Bytes, GrokBotRuntimeError> {
        const RPC: &str = "presigned GET";
        let resp = DefaultHttpTransport
            .send_bytes(storage_spec(cfg, "GET", url, BTreeMap::new(), None))
            .await
            .map_err(|source| GrokBotRuntimeError::Transport { rpc: RPC, source })?;
        if (200..300).contains(&resp.status) {
            Ok(resp.body)
        } else {
            Err(storage_error(
                RPC,
                resp.status,
                resp.retry_after_ms,
                &resp.body,
            ))
        }
    }

    /// Uploads to a presigned `PUT` with only the headers storage asked for.
    pub(crate) async fn put_presigned(
        &self,
        cfg: &GrokBotInstanceConfig,
        url: &str,
        headers: BTreeMap<String, String>,
        body: Bytes,
    ) -> Result<(), GrokBotRuntimeError> {
        const RPC: &str = "presigned PUT";
        let resp = DefaultHttpTransport
            .send_bytes(storage_spec(cfg, "PUT", url, headers, Some(body)))
            .await
            .map_err(|source| GrokBotRuntimeError::Transport { rpc: RPC, source })?;
        if (200..300).contains(&resp.status) {
            Ok(())
        } else {
            Err(storage_error(
                RPC,
                resp.status,
                resp.retry_after_ms,
                &resp.body,
            ))
        }
    }
}

fn storage_spec(
    cfg: &GrokBotInstanceConfig,
    method: &'static str,
    url: &str,
    headers: BTreeMap<String, String>,
    body: Option<Bytes>,
) -> HttpRequestSpec {
    HttpRequestSpec {
        method,
        url: url.to_owned(),
        headers: headers
            .into_iter()
            .filter(|(name, _)| !name.eq_ignore_ascii_case("authorization"))
            .collect(),
        body,
        proxy: cfg.proxy.clone(),
        force_direct_proxy: cfg.force_direct_proxy,
        connect_timeout: CONNECT_TIMEOUT,
        total_timeout: UNARY_TIMEOUT,
    }
}

fn storage_error(
    rpc: &'static str,
    status: u16,
    retry_after_ms: Option<u64>,
    body: &[u8],
) -> GrokBotRuntimeError {
    GrokBotRuntimeError::Rpc {
        rpc,
        source: ConnectError::from_http(status, retry_after_ms, body),
    }
}

fn is_unauthenticated(err: &ConnectError) -> bool {
    err.http_status == Some(401) || err.code == ConnectErrorCode::Unauthenticated
}

fn timed_out(stage: &'static str, timeout: Duration) -> GrokBotRuntimeError {
    GrokBotRuntimeError::Timeout {
        stage,
        elapsed_ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
    }
}

async fn drain(stream: &mut HttpByteStream) -> Vec<u8> {
    let mut body = Vec::new();
    while let Some(Ok(chunk)) = stream.chunks_rx.recv().await {
        let room = MAX_ERROR_BODY_BYTES.saturating_sub(body.len());
        body.extend_from_slice(chunk.get(..room.min(chunk.len())).unwrap_or_default());
        if body.len() >= MAX_ERROR_BODY_BYTES {
            break;
        }
    }
    body
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// A decoded server stream. Dropping it closes the connection.
pub(crate) struct ServerStream<Resp> {
    rpc: &'static str,
    bytes: HttpByteStream,
    decoder: FrameDecoder,
    rejected: Rejected,
    _message: PhantomData<fn() -> Resp>,
}

/// Where a stream reports that upstream ended it for its token, so the reconnect renews it.
struct Rejected {
    auth: Arc<GrokBotAuthCache>,
    instance_id: String,
    access_token: String,
}

impl<Resp: Message + Default> ServerStream<Resp> {
    /// The next message; `Ok(None)` once the stream ended cleanly. Cancel-safe: a dropped call
    /// loses nothing, because received bytes go into the decoder before the next await.
    pub(crate) async fn next(&mut self) -> Result<Option<Resp>, GrokBotRuntimeError> {
        let rpc = self.rpc;
        loop {
            match self
                .decoder
                .next_frame()
                .map_err(|source| GrokBotRuntimeError::Frame { rpc, source })?
            {
                Some(Frame::Message(payload)) => {
                    return Resp::decode(payload)
                        .map(Some)
                        .map_err(|source| GrokBotRuntimeError::Decode { rpc, source });
                }
                Some(Frame::End(None)) => return Ok(None),
                Some(Frame::End(Some(source))) => {
                    if is_unauthenticated(&source) {
                        let Rejected {
                            auth,
                            instance_id,
                            access_token,
                        } = &self.rejected;
                        auth.note_unauthenticated(instance_id, access_token);
                    }
                    return Err(GrokBotRuntimeError::Rpc { rpc, source });
                }
                None => {}
            }
            match self.bytes.chunks_rx.recv().await {
                Some(Ok(chunk)) => self.decoder.push(&chunk),
                Some(Err(source)) => return Err(GrokBotRuntimeError::Transport { rpc, source }),
                None => {
                    self.decoder
                        .finish()
                        .map_err(|source| GrokBotRuntimeError::Frame { rpc, source })?;
                    return Err(GrokBotRuntimeError::StreamTruncated { rpc });
                }
            }
        }
    }
}
