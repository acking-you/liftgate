//! Connect Protocol v1 binary Protobuf client (`GrokBotRpcClient`) supporting unary RPCs,
//! 401/`Unauthenticated` single-flight token refresh retry, 16 MiB server-streaming envelope
//! decoding, and presigned attachment/blob store transfers.

use std::collections::BTreeMap;
use std::marker::PhantomData;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use liftgate_grok_bot_auth::{
    GrokBotAuthCache, GrokBotAuthError, GrokBotAuthRequest, GrokBotAuthSession, GrokBotAuthSource,
    detect_installed_grok_bot_version,
};
use liftgate_grok_bot_proto::{
    ConnectEnvelopeDecoder, ConnectErrorCode, ConnectFrame, ConnectWireError, GrokBotClientOs,
    GrokBotHeaderOptions, GrokBotRpcWireKind, ProtoMessage, build_grok_bot_headers,
    build_grok_bot_rpc_url, encode_connect_proto_frame,
};
use liftgate_http_transport::{
    DefaultHttpTransport, HttpBinaryTransport, HttpByteStream, HttpRequestSpec, HttpSseTransport,
    error::PlatformApiError,
};
use liftgate_types::{
    config::ProxyUrl,
    provider::{ApiKeySource, ProviderId, ProviderProfileConfig},
};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use crate::error::GrokBotRuntimeError;

/// Safety cap (`16 MiB`) per Connect server-streaming envelope frame (both compressed and decompressed).
pub const MAX_CONNECT_STREAM_FRAME_BYTES: usize = 16 * 1024 * 1024;
/// Default TCP/TLS connection establishment timeout (`15 seconds`).
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Default unary Connect RPC total deadline (`30 seconds`).
pub const DEFAULT_UNARY_RPC_TIMEOUT: Duration = Duration::from_secs(30);
/// Default long-lived Connect watch stream total lifetime (`24 hours`, matching background multiplexers).
pub const DEFAULT_WATCH_STREAM_TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);

const _: () = assert!(
    MAX_CONNECT_STREAM_FRAME_BYTES > 262_144,
    "Connect stream frame limit must comfortably exceed WatchGrokBotTranscripts inline_body_max_bytes (256 KiB)"
);

type ClockFn = Arc<dyn Fn() -> u64 + Send + Sync>;

fn system_unix_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Resolved connection, authentication, and proxy parameters for one Grok Bot provider instance.
#[derive(Clone, Debug)]
pub struct GrokBotInstanceConfig {
    /// Liftgate provider instance ID (`"grok-bot"`, `"grok-bot-2"`, ...).
    pub instance_id: ProviderId,
    /// Upstream Connect RPC origin (default `"https://api2.cursor.sh"`).
    pub endpoint: String,
    /// Credential backing source (`Desktop` `sand-secrets.json` or isolated `Vault` bundle).
    pub auth_source: GrokBotAuthSource,
    /// Effective outbound proxy URL, if any.
    pub proxy: Option<ProxyUrl>,
    /// Whether inherited environment proxy variables must be bypassed.
    pub force_direct_proxy: bool,
    /// Value sent in `x-ghost-mode` (default `true` for privacy-safe coding turns).
    pub ghost_mode: bool,
    /// Optional IANA timezone forwarded in `x-cursor-timezone` on user-message dispatch.
    pub timezone: Option<String>,
    /// Optional existing Grok Bot `agent_id` explicitly pinned by the user (`extra.agent_id` /
    /// `extra.bot_id`). When `None` (default), each Liftgate coding session mints its own
    /// dedicated 1-to-1 hidden bot for strict cross-session and post-`/compact` isolation.
    pub pinned_agent_id: Option<String>,
    /// Whether to hide an explicitly pinned bot from the `Grok Bot.app` sidebar
    /// (`extra.hidden_from_sidebar == true`). Auto-created 1-to-1 bots are always hidden.
    pub pinned_hide_from_sidebar: bool,
}

impl GrokBotInstanceConfig {
    /// Builds a desktop-backed instance configuration reading `sand-secrets.json`.
    #[must_use]
    pub fn desktop(
        instance_id: ProviderId,
        endpoint: impl Into<String>,
        user_data_dir: Option<PathBuf>,
    ) -> Self {
        Self {
            instance_id,
            endpoint: endpoint.into(),
            auth_source: GrokBotAuthSource::Desktop { user_data_dir },
            proxy: None,
            force_direct_proxy: false,
            ghost_mode: true,
            timezone: None,
            pinned_agent_id: None,
            pinned_hide_from_sidebar: false,
        }
    }

    /// Builds a vault-backed instance configuration using a stored PKCE JSON bundle or Bearer JWT.
    #[must_use]
    pub fn vault(
        instance_id: ProviderId,
        endpoint: impl Into<String>,
        raw_value: impl Into<String>,
    ) -> Self {
        Self {
            instance_id,
            endpoint: endpoint.into(),
            auth_source: GrokBotAuthSource::Vault {
                raw_value: raw_value.into(),
            },
            proxy: None,
            force_direct_proxy: false,
            ghost_mode: true,
            timezone: None,
            pinned_agent_id: None,
            pinned_hide_from_sidebar: false,
        }
    }

    /// Pins this instance to an existing Grok Bot `agent_id` (optionally hiding it from the sidebar).
    #[must_use]
    pub fn with_pinned_agent_id(
        mut self,
        agent_id: impl Into<String>,
        hide_from_sidebar: bool,
    ) -> Self {
        let trimmed = agent_id.into();
        let trimmed = trimmed.trim();
        self.pinned_agent_id = (!trimmed.is_empty()).then(|| trimmed.to_owned());
        self.pinned_hide_from_sidebar = hide_from_sidebar;
        self
    }

    /// Resolves a [`GrokBotInstanceConfig`] from a [`ProviderProfileConfig`], its resolved
    /// vault/environment credential (when `profile.auth` is `Stored` or `Env`), and its effective proxy.
    pub fn from_profile(
        profile: &ProviderProfileConfig,
        resolved_credential: Option<&str>,
        effective_proxy: Option<ProxyUrl>,
    ) -> Result<Self, GrokBotRuntimeError> {
        let endpoint = profile
            .effective_endpoint()
            .map(|ep| ep.trim().trim_end_matches('/').to_owned())
            .filter(|ep| !ep.is_empty())
            .ok_or_else(|| GrokBotRuntimeError::MissingEndpoint {
                instance_id: profile.id.as_str().to_owned(),
            })?;

        let auth_source = match &profile.auth {
            ApiKeySource::None => GrokBotAuthSource::Desktop {
                user_data_dir: profile.explicit_data_dir().map(PathBuf::from),
            },
            ApiKeySource::Stored | ApiKeySource::Env { .. } => {
                let raw = resolved_credential
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| GrokBotRuntimeError::Auth {
                        source: GrokBotAuthError::MissingCredentials {
                            instance_id: profile.id.as_str().to_owned(),
                        },
                    })?;
                GrokBotAuthSource::Vault {
                    raw_value: raw.to_owned(),
                }
            }
        };

        let ghost_mode = profile
            .extra
            .get("ghost_mode")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true);
        let timezone = profile
            .extra
            .get("timezone")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let pinned_agent_id = profile
            .extra
            .get("agent_id")
            .or_else(|| profile.extra.get("bot_id"))
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let pinned_hide_from_sidebar = profile
            .extra
            .get("hidden_from_sidebar")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);

        Ok(Self {
            instance_id: profile.id.clone(),
            endpoint,
            auth_source,
            proxy: effective_proxy,
            force_direct_proxy: profile.force_direct_proxy,
            ghost_mode,
            timezone,
            pinned_agent_id,
            pinned_hide_from_sidebar,
        })
    }

    /// Builds the [`GrokBotAuthRequest`] used by [`GrokBotAuthCache::resolve`].
    #[must_use]
    pub fn auth_request(&self) -> GrokBotAuthRequest {
        GrokBotAuthRequest {
            instance_id: self.instance_id.as_str().to_owned(),
            source: self.auth_source.clone(),
            api_url: self.endpoint.clone(),
            proxy: self.proxy.clone(),
            force_direct_proxy: self.force_direct_proxy,
        }
    }

    /// Computes a deterministic SHA-256 hex revision covering every configuration input that
    /// requires recycling an active [`crate::worker::GrokBotInstanceWorker`] (`endpoint`,
    /// `auth_source` policy / explicit `data_dir` / vault credential, effective `proxy`,
    /// `force_direct_proxy`, and `ghost_mode`).
    #[must_use]
    pub fn revision(&self) -> String {
        let mut hasher = Sha256::new();
        hasher.update(b"grok-bot-rev-v1\0");
        hasher.update(self.instance_id.as_str().as_bytes());
        hasher.update(b"\0");
        hasher.update(self.endpoint.trim().trim_end_matches('/').as_bytes());
        hasher.update(b"\0");
        match &self.auth_source {
            GrokBotAuthSource::Desktop { user_data_dir } => {
                hasher.update(b"desktop:");
                if let Some(dir) = user_data_dir {
                    hasher.update(dir.to_string_lossy().as_bytes());
                }
            }
            GrokBotAuthSource::Vault { raw_value } => {
                hasher.update(b"vault:");
                hasher.update(raw_value.trim().as_bytes());
            }
        }
        hasher.update(b"\0");
        if let Some(ref p) = self.proxy {
            hasher.update(p.as_str().as_bytes());
        }
        hasher.update(if self.force_direct_proxy {
            b"\0direct:1"
        } else {
            b"\0direct:0"
        });
        hasher.update(if self.ghost_mode {
            b"\0ghost:1"
        } else {
            b"\0ghost:0"
        });
        hasher.update(b"\0pinned:");
        if let Some(ref pinned) = self.pinned_agent_id {
            hasher.update(pinned.trim().as_bytes());
        }
        hasher.update(if self.pinned_hide_from_sidebar {
            b"\0pin_hide:1"
        } else {
            b"\0pin_hide:0"
        });
        hasher.update(b"\0timezone:");
        if let Some(timezone) = self.timezone.as_deref() {
            hasher.update(timezone.trim().as_bytes());
        }
        let digest = hasher.finalize();
        encode_hex(digest.as_slice())
    }
}

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for &b in bytes {
        let hi = usize::from(b >> 4);
        let lo = usize::from(b & 0x0f);
        if let Some(&c) = HEX.get(hi) {
            out.push(char::from(c));
        }
        if let Some(&c) = HEX.get(lo) {
            out.push(char::from(c));
        }
    }
    out
}

/// Optional per-call overrides for unary Connect RPC calls.
#[derive(Clone, Debug, Default)]
pub struct UnaryCallOptions<'a> {
    pub timezone: Option<&'a str>,
    pub total_timeout: Option<Duration>,
}

/// Typed Connect server-streaming response reader piped through a 16 MiB [`ConnectEnvelopeDecoder`].
///
/// Dropping [`ConnectServerStream`] immediately drops the inner [`HttpByteStream`], firing its
/// `CancellationToken` drop guard to abort the underlying TCP stream or supervised `curl` group.
pub struct ConnectServerStream<Resp, T: HttpSseTransport = DefaultHttpTransport> {
    rpc_path: &'static str,
    instance_id: String,
    access_token: String,
    auth_cache: Arc<GrokBotAuthCache<T>>,
    byte_stream: HttpByteStream,
    decoder: ConnectEnvelopeDecoder,
    ended: bool,
    _marker: PhantomData<fn() -> Resp>,
}

impl<Resp, T: HttpSseTransport> std::fmt::Debug for ConnectServerStream<Resp, T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectServerStream")
            .field("rpc_path", &self.rpc_path)
            .field("instance_id", &self.instance_id)
            .field("status", &self.byte_stream.status)
            .field("ended", &self.ended)
            .finish_non_exhaustive()
    }
}

impl<Resp: ProtoMessage, T: HttpSseTransport> ConnectServerStream<Resp, T> {
    /// Cancel-safe reader yielding the next decoded Protobuf message from the Connect stream,
    /// or `Ok(None)` when the stream terminates cleanly (`EndStreamResponse` without error or clean EOF).
    ///
    /// The only `.await` point inside this method is `tokio::sync::mpsc::Receiver::recv`, making
    /// `next_message` strictly cancel-safe for use inside `tokio::select! { biased; ... }`.
    pub async fn next_message(&mut self) -> Result<Option<Resp>, GrokBotRuntimeError> {
        if self.ended {
            return Ok(None);
        }

        loop {
            match self
                .decoder
                .next_frame()
                .map_err(|source| GrokBotRuntimeError::Codec {
                    rpc_path: self.rpc_path,
                    source,
                })? {
                Some(ConnectFrame::Message(payload)) => {
                    let decoded = Resp::decode(&payload).map_err(|source| {
                        GrokBotRuntimeError::ProtoDecode {
                            rpc_path: self.rpc_path,
                            source,
                        }
                    })?;
                    return Ok(Some(decoded));
                }
                Some(ConnectFrame::EndStream(end)) => {
                    self.ended = true;
                    if let Some(err) = end.error {
                        if err.code == ConnectErrorCode::Unauthenticated {
                            self.auth_cache
                                .note_unauthenticated(&self.instance_id, &self.access_token);
                        }
                        return Err(GrokBotRuntimeError::ConnectRpc {
                            rpc_path: self.rpc_path,
                            error: Box::new(err),
                        });
                    }
                    return Ok(None);
                }
                None => {}
            }

            match self.byte_stream.chunks_rx.recv().await {
                Some(Ok(chunk)) => {
                    self.decoder.push_chunk(&chunk).map_err(|source| {
                        self.ended = true;
                        GrokBotRuntimeError::Codec {
                            rpc_path: self.rpc_path,
                            source,
                        }
                    })?;
                }
                Some(Err(source)) => {
                    self.ended = true;
                    if matches!(
                        source,
                        PlatformApiError::AuthenticationFailed { status: 401, .. }
                    ) {
                        self.auth_cache
                            .note_unauthenticated(&self.instance_id, &self.access_token);
                    }
                    return Err(GrokBotRuntimeError::Transport {
                        rpc_path: self.rpc_path,
                        source: Box::new(source),
                    });
                }
                None => {
                    self.ended = true;
                    self.decoder
                        .finish()
                        .map_err(|source| GrokBotRuntimeError::Codec {
                            rpc_path: self.rpc_path,
                            source,
                        })?;
                    return Ok(None);
                }
            }
        }
    }
}

/// Connect Protocol v1 binary Protobuf RPC client parameterized over [`HttpBinaryTransport`] + [`HttpSseTransport`].
pub struct GrokBotRpcClient<
    T: HttpBinaryTransport + HttpSseTransport + Clone = DefaultHttpTransport,
> {
    transport: T,
    auth_cache: Arc<GrokBotAuthCache<T>>,
    client_version: Arc<str>,
    client_os: GrokBotClientOs,
    clock: ClockFn,
    connect_timeout: Duration,
    unary_timeout: Duration,
    stream_timeout: Duration,
    max_stream_frame_bytes: usize,
}

impl<T: HttpBinaryTransport + HttpSseTransport + Clone> Clone for GrokBotRpcClient<T> {
    fn clone(&self) -> Self {
        Self {
            transport: self.transport.clone(),
            auth_cache: Arc::clone(&self.auth_cache),
            client_version: Arc::clone(&self.client_version),
            client_os: self.client_os,
            clock: Arc::clone(&self.clock),
            connect_timeout: self.connect_timeout,
            unary_timeout: self.unary_timeout,
            stream_timeout: self.stream_timeout,
            max_stream_frame_bytes: self.max_stream_frame_bytes,
        }
    }
}

impl<T: HttpBinaryTransport + HttpSseTransport + Clone> std::fmt::Debug for GrokBotRpcClient<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GrokBotRpcClient")
            .field("client_version", &self.client_version)
            .field("client_os", &self.client_os)
            .field("max_stream_frame_bytes", &self.max_stream_frame_bytes)
            .finish_non_exhaustive()
    }
}

impl Default for GrokBotRpcClient<DefaultHttpTransport> {
    fn default() -> Self {
        Self::new()
    }
}

impl GrokBotRpcClient<DefaultHttpTransport> {
    /// Creates a production [`GrokBotRpcClient`] using [`DefaultHttpTransport`] and a fresh [`GrokBotAuthCache`].
    #[must_use]
    pub fn new() -> Self {
        let auth_cache = Arc::new(GrokBotAuthCache::new());
        Self::with_transport_and_auth(DefaultHttpTransport, auth_cache)
    }

    /// Creates a production [`GrokBotRpcClient`] sharing an existing [`GrokBotAuthCache`].
    #[must_use]
    pub fn with_auth_cache(auth_cache: Arc<GrokBotAuthCache<DefaultHttpTransport>>) -> Self {
        Self::with_transport_and_auth(DefaultHttpTransport, auth_cache)
    }
}

impl<T: HttpBinaryTransport + HttpSseTransport + Clone> GrokBotRpcClient<T> {
    /// Creates a [`GrokBotRpcClient`] with a custom transport and a fresh [`GrokBotAuthCache`].
    #[must_use]
    pub fn with_transport(transport: T) -> Self {
        let auth_cache = Arc::new(GrokBotAuthCache::with_transport(transport.clone()));
        Self::with_transport_and_auth(transport, auth_cache)
    }

    /// Creates a [`GrokBotRpcClient`] with both a custom transport and shared [`GrokBotAuthCache`].
    #[must_use]
    pub fn with_transport_and_auth(transport: T, auth_cache: Arc<GrokBotAuthCache<T>>) -> Self {
        let detected_version = detect_installed_grok_bot_version();
        Self {
            transport,
            auth_cache,
            client_version: Arc::from(detected_version),
            client_os: GrokBotClientOs::current(),
            clock: Arc::new(system_unix_now_ms),
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            unary_timeout: DEFAULT_UNARY_RPC_TIMEOUT,
            stream_timeout: DEFAULT_WATCH_STREAM_TIMEOUT,
            max_stream_frame_bytes: MAX_CONNECT_STREAM_FRAME_BYTES,
        }
    }

    #[must_use]
    pub fn transport(&self) -> &T {
        &self.transport
    }

    #[must_use]
    pub fn auth_cache(&self) -> &Arc<GrokBotAuthCache<T>> {
        &self.auth_cache
    }

    #[must_use]
    pub fn now_ms(&self) -> u64 {
        (self.clock)()
    }

    /// Overrides the clock used for `x-cursor-checksum` and timestamps.
    #[must_use]
    pub fn with_clock(mut self, clock: ClockFn) -> Self {
        self.clock = clock;
        self
    }

    /// Overrides the connect and unary RPC timeouts.
    #[must_use]
    pub const fn with_timeouts(
        mut self,
        connect_timeout: Duration,
        unary_timeout: Duration,
        stream_timeout: Duration,
    ) -> Self {
        self.connect_timeout = connect_timeout;
        self.unary_timeout = unary_timeout;
        self.stream_timeout = stream_timeout;
        self
    }

    /// Overrides the maximum Connect streaming frame byte limit (defaults to `16 MiB`).
    #[must_use]
    pub fn with_max_stream_frame_bytes(mut self, max_bytes: usize) -> Self {
        self.max_stream_frame_bytes = max_bytes.max(1024);
        self
    }

    /// Overrides the advertised `x-cursor-client-version` and `user-agent` Sand version.
    #[must_use]
    pub fn with_client_version(mut self, version: impl Into<Arc<str>>) -> Self {
        self.client_version = version.into();
        self
    }

    fn build_headers(
        &self,
        target: &GrokBotInstanceConfig,
        session: &GrokBotAuthSession,
        wire_kind: GrokBotRpcWireKind,
        timezone_override: Option<&str>,
    ) -> Vec<(String, String)> {
        let request_id = Uuid::new_v4().to_string();
        let team_id_i32 = session
            .team_id
            .and_then(|id| i32::try_from(id).ok())
            .filter(|&id| id > 0);
        let tz = timezone_override.or(target.timezone.as_deref());
        let opts = GrokBotHeaderOptions::new(&session.machine_id, self.now_ms(), &request_id)
            .with_wire_kind(wire_kind)
            .with_access_token(Some(&session.access_token))
            .with_team_id(team_id_i32)
            .with_ghost_mode(target.ghost_mode)
            .with_timezone(tz)
            .with_client_version(&self.client_version)
            .with_client_os(self.client_os);
        build_grok_bot_headers(&opts)
    }

    /// Executes a unary Connect Protobuf RPC (`POST <endpoint><rpc_path>`, `Content-Type: application/proto`).
    ///
    /// On HTTP `401` or `ConnectErrorCode::Unauthenticated`, marks the token rejected in
    /// [`GrokBotAuthCache`] and retries once with a refreshed session.
    pub async fn call_unary<Req: ProtoMessage, Resp: ProtoMessage>(
        &self,
        target: &GrokBotInstanceConfig,
        rpc_path: &'static str,
        req: &Req,
    ) -> Result<Resp, GrokBotRuntimeError> {
        let (resp, _) = self
            .call_unary_with_session(target, rpc_path, req, UnaryCallOptions::default())
            .await?;
        Ok(resp)
    }

    /// Executes a unary Connect Protobuf RPC with custom [`UnaryCallOptions`], returning both the
    /// decoded response and the resolved [`GrokBotAuthSession`].
    pub async fn call_unary_with_session<Req: ProtoMessage, Resp: ProtoMessage>(
        &self,
        target: &GrokBotInstanceConfig,
        rpc_path: &'static str,
        req: &Req,
        opts: UnaryCallOptions<'_>,
    ) -> Result<(Resp, GrokBotAuthSession), GrokBotRuntimeError> {
        let auth_req = target.auth_request();
        let url = build_grok_bot_rpc_url(&target.endpoint, rpc_path);
        let body = req.encode_to_bytes();
        let total_timeout = opts.total_timeout.unwrap_or(self.unary_timeout);

        let mut session = self.auth_cache.resolve(&auth_req).await?;
        for attempt in 0..2u8 {
            let headers = self.build_headers(
                target,
                &session,
                GrokBotRpcWireKind::UnaryProto,
                opts.timezone,
            );
            let spec = HttpRequestSpec {
                method: "POST",
                url: url.clone(),
                headers,
                body: Some(body.clone()),
                proxy: target.proxy.clone(),
                force_direct_proxy: target.force_direct_proxy,
                connect_timeout: self.connect_timeout.min(total_timeout),
                total_timeout,
            };

            let resp = self.transport.send_bytes(spec).await.map_err(|source| {
                GrokBotRuntimeError::Transport {
                    rpc_path,
                    source: Box::new(source),
                }
            })?;

            if (200..300).contains(&resp.status) {
                let decoded = Resp::decode(&resp.body)
                    .map_err(|source| GrokBotRuntimeError::ProtoDecode { rpc_path, source })?;
                return Ok((decoded, session));
            }

            let wire_err =
                ConnectWireError::from_http_response(resp.status, resp.retry_after_ms, &resp.body);
            let is_unauth =
                resp.status == 401 || wire_err.code == ConnectErrorCode::Unauthenticated;
            if is_unauth && attempt == 0 {
                self.auth_cache
                    .note_unauthenticated(target.instance_id.as_str(), &session.access_token);
                session = self.auth_cache.resolve(&auth_req).await?;
                continue;
            }

            return Err(GrokBotRuntimeError::ConnectRpc {
                rpc_path,
                error: Box::new(wire_err),
            });
        }

        Err(GrokBotRuntimeError::Stopped)
    }

    /// Opens a server-streaming Connect Protobuf RPC (`POST <endpoint><rpc_path>`,
    /// `Content-Type: application/connect+proto`, 5-byte envelope request body, `16 MiB` frame cap).
    ///
    /// Retries once with a refreshed token if the initial stream handshake returns HTTP `401`.
    pub async fn open_server_stream<Req: ProtoMessage, Resp: ProtoMessage>(
        &self,
        target: &GrokBotInstanceConfig,
        rpc_path: &'static str,
        req: &Req,
    ) -> Result<(ConnectServerStream<Resp, T>, GrokBotAuthSession), GrokBotRuntimeError> {
        let auth_req = target.auth_request();
        let url = build_grok_bot_rpc_url(&target.endpoint, rpc_path);
        let framed_body = encode_connect_proto_frame(req)
            .map_err(|source| GrokBotRuntimeError::Codec { rpc_path, source })?;

        let mut session = self.auth_cache.resolve(&auth_req).await?;
        for attempt in 0..2u8 {
            let headers = self.build_headers(
                target,
                &session,
                GrokBotRpcWireKind::StreamingConnectProto,
                None,
            );
            let spec = HttpRequestSpec {
                method: "POST",
                url: url.clone(),
                headers,
                body: Some(framed_body.clone()),
                proxy: target.proxy.clone(),
                force_direct_proxy: target.force_direct_proxy,
                connect_timeout: self.connect_timeout,
                total_timeout: self.stream_timeout,
            };

            match self.transport.open_byte_stream(spec).await {
                Ok(byte_stream) => {
                    let access_token = session.access_token.clone();
                    let stream = ConnectServerStream {
                        rpc_path,
                        instance_id: target.instance_id.as_str().to_owned(),
                        access_token,
                        auth_cache: Arc::clone(&self.auth_cache),
                        byte_stream,
                        decoder: ConnectEnvelopeDecoder::with_max_frame_bytes(
                            self.max_stream_frame_bytes,
                        ),
                        ended: false,
                        _marker: PhantomData,
                    };
                    return Ok((stream, session));
                }
                Err(PlatformApiError::AuthenticationFailed { status: 401, .. }) if attempt == 0 => {
                    self.auth_cache
                        .note_unauthenticated(target.instance_id.as_str(), &session.access_token);
                    session = self.auth_cache.resolve(&auth_req).await?;
                }
                Err(source) => {
                    return Err(GrokBotRuntimeError::Transport {
                        rpc_path,
                        source: Box::new(source),
                    });
                }
            }
        }

        Err(GrokBotRuntimeError::Stopped)
    }

    /// Downloads raw object bytes from a presigned sandbox store URL (`PresignSandBoxStoreReads`),
    /// intentionally omitting Cursor `Authorization` headers so bearer tokens never leak to object storage.
    pub async fn fetch_presigned_bytes(
        &self,
        target: &GrokBotInstanceConfig,
        presigned_url: &str,
    ) -> Result<Bytes, GrokBotRuntimeError> {
        let spec = HttpRequestSpec {
            method: "GET",
            url: presigned_url.to_owned(),
            headers: Vec::new(),
            body: None,
            proxy: target.proxy.clone(),
            force_direct_proxy: target.force_direct_proxy,
            connect_timeout: self.connect_timeout,
            total_timeout: self.unary_timeout,
        };
        let resp = self.transport.send_bytes(spec).await.map_err(|source| {
            GrokBotRuntimeError::Transport {
                rpc_path: "PresignSandBoxStoreReads/GET",
                source: Box::new(source),
            }
        })?;
        if !(200..300).contains(&resp.status) {
            return Err(GrokBotRuntimeError::AttachmentTransfer {
                stage: "presigned_blob_get",
                detail: format!("HTTP {}", resp.status),
            });
        }
        Ok(resp.body)
    }

    /// Uploads raw attachment bytes to a presigned `PUT` target (`BeginGrokBotAttachmentUpload`),
    /// forwarding only the storage-requested `headers` and never attaching Cursor `Authorization`.
    pub async fn put_presigned_bytes(
        &self,
        target: &GrokBotInstanceConfig,
        put_url: &str,
        put_headers: &BTreeMap<String, String>,
        payload: Bytes,
    ) -> Result<(), GrokBotRuntimeError> {
        let headers: Vec<(String, String)> = put_headers
            .iter()
            .filter(|(k, _)| !k.eq_ignore_ascii_case("authorization"))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let spec = HttpRequestSpec {
            method: "PUT",
            url: put_url.to_owned(),
            headers,
            body: Some(payload),
            proxy: target.proxy.clone(),
            force_direct_proxy: target.force_direct_proxy,
            connect_timeout: self.connect_timeout,
            total_timeout: self.unary_timeout,
        };
        let resp = self.transport.send_bytes(spec).await.map_err(|source| {
            GrokBotRuntimeError::Transport {
                rpc_path: "BeginGrokBotAttachmentUpload/PUT",
                source: Box::new(source),
            }
        })?;
        if !(200..300).contains(&resp.status) {
            return Err(GrokBotRuntimeError::AttachmentTransfer {
                stage: "presigned_attachment_put",
                detail: format!("HTTP {}", resp.status),
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(s: &str) -> ProviderId {
        ProviderId::try_new(s).expect("valid test provider id")
    }

    #[test]
    fn revision_changes_with_every_worker_input_and_never_leaks_credentials() {
        let base = GrokBotInstanceConfig::desktop(id("grok-bot"), "https://api2.cursor.sh", None);
        let rev = base.revision();
        assert_eq!(rev.len(), 64);
        assert_eq!(
            rev,
            GrokBotInstanceConfig::desktop(id("grok-bot"), "https://api2.cursor.sh/", None)
                .revision(),
            "trailing slash must not recycle the worker"
        );

        let mut endpoint = base.clone();
        endpoint.endpoint = "https://example.invalid".to_owned();
        let data_dir = GrokBotInstanceConfig::desktop(
            id("grok-bot"),
            "https://api2.cursor.sh",
            Some(PathBuf::from("/tmp/grok-bot-data")),
        );
        let vault_a =
            GrokBotInstanceConfig::vault(id("grok-bot"), "https://api2.cursor.sh", "tok-a");
        let vault_b =
            GrokBotInstanceConfig::vault(id("grok-bot"), "https://api2.cursor.sh", "tok-b");
        let mut direct = base.clone();
        direct.force_direct_proxy = true;
        let mut ghost = base.clone();
        ghost.ghost_mode = false;
        let pinned_a = base.clone().with_pinned_agent_id("bot-a", false);
        let pinned_a_hidden = base.clone().with_pinned_agent_id("bot-a", true);
        let pinned_b = base.clone().with_pinned_agent_id("bot-b", false);
        let other_id =
            GrokBotInstanceConfig::desktop(id("grok-bot-2"), "https://api2.cursor.sh", None);

        let revisions = [
            rev.clone(),
            endpoint.revision(),
            data_dir.revision(),
            vault_a.revision(),
            vault_b.revision(),
            direct.revision(),
            ghost.revision(),
            pinned_a.revision(),
            pinned_a_hidden.revision(),
            pinned_b.revision(),
            other_id.revision(),
        ];
        for (i, a) in revisions.iter().enumerate() {
            for b in revisions.iter().skip(i + 1) {
                assert_ne!(a, b);
            }
        }

        let debug = format!("{vault_a:?}");
        assert!(!debug.contains("tok-a"), "Debug leaked credential: {debug}");
        assert!(!vault_a.revision().contains("tok-a"));
    }
}
