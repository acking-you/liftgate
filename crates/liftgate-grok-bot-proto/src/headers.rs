//! Grok Bot (`Grok Bot.app` / `com.anysphere.sand` v1.9.0) endpoints, `x-cursor-checksum`,
//! and Connect RPC request header builders.

use base64::Engine as _;

use crate::connect::{
    CONNECT_PROTOCOL_VERSION, CONNECT_PROTOCOL_VERSION_HEADER, CONTENT_TYPE_CONNECT_STREAM_PROTO,
    CONTENT_TYPE_CONNECT_UNARY_PROTO, CONTENT_TYPE_JSON,
};

/// Default Grok Bot Connect RPC backend endpoint (`SAND_BACKEND_URL` / `CURSOR_API_BASE_URL` default).
pub const DEFAULT_GROK_BOT_ENDPOINT: &str = "https://api2.cursor.sh";
/// Default Cursor OAuth / PKCE sign-in website base URL (`CURSOR_WEBSITE_URL` default).
pub const DEFAULT_CURSOR_WEBSITE_URL: &str = "https://cursor.com";
/// Default `Grok Bot.app` desktop client version advertised in `x-cursor-client-version` and `user-agent`.
pub const DEFAULT_GROK_BOT_CLIENT_VERSION: &str = "1.9.0";
/// Default synthetic auto-routed Grok Bot model identifier (coding-harness mode).
///
/// `GrokBotService` automatically selects the cloud backend model on standard accounts, so Liftgate
/// advertises `grok-bot-auto` rather than a colliding concrete `grok-4.x` ID.
pub const DEFAULT_GROK_BOT_MODEL_ID: &str = "grok-bot-auto";
/// Synthetic native pure-chat Grok Bot model identifier (zero client tools / bridge rules).
pub const GROK_BOT_CHAT_MODEL_ID: &str = "grok-bot-chat";

/// Constant client header values matching `Grok Bot.app` (`getSandBackendClientHeaders`).
pub const GROK_BOT_CLIENT_TYPE: &str = "sand";
pub const GROK_BOT_CLIENT_APP: &str = "grok-bot-desktop";
pub const GROK_BOT_CLIENT_SOURCE: &str = "sand-desktop";
pub const GROK_BOT_BOX_NAMESPACE: &str = "prod";

/// Client OS tag sent in `x-cursor-client-os` and `user-agent`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GrokBotClientOs {
    Darwin,
    Linux,
    Win32,
}

impl GrokBotClientOs {
    /// Detects the host OS matching Node `process.platform` values sent by `Grok Bot.app`.
    #[must_use]
    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::Darwin
        } else if cfg!(target_os = "windows") {
            Self::Win32
        } else {
            Self::Linux
        }
    }

    #[must_use]
    pub const fn as_header_value(self) -> &'static str {
        match self {
            Self::Darwin => "darwin",
            Self::Linux => "linux",
            Self::Win32 => "win32",
        }
    }

    #[must_use]
    pub const fn user_agent_platform_token(self) -> &'static str {
        match self {
            Self::Darwin => "(Macintosh; Intel Mac OS X 10_15_7)",
            Self::Win32 => "(Windows NT 10.0; Win64; x64)",
            Self::Linux => "(X11; Linux x86_64)",
        }
    }
}

impl Default for GrokBotClientOs {
    fn default() -> Self {
        Self::current()
    }
}

/// Outbound RPC framing flavor controlling `content-type` and `connect-protocol-version`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GrokBotRpcWireKind {
    /// Unary Connect binary Protobuf (`application/proto` + `connect-protocol-version: 1`).
    #[default]
    UnaryProto,
    /// Server-streaming Connect binary Protobuf (`application/connect+proto` + `connect-protocol-version: 1`).
    StreamingConnectProto,
    /// Plain JSON REST/OAuth call (`application/json`, no `connect-protocol-version`).
    Json,
}

/// Parameters used to build `Grok Bot.app` v1.9.0 request headers.
#[derive(Clone, Debug)]
pub struct GrokBotHeaderOptions<'a> {
    pub wire_kind: GrokBotRpcWireKind,
    pub access_token: Option<&'a str>,
    pub team_id: Option<i32>,
    pub machine_id: &'a str,
    pub now_ms: u64,
    pub request_id: &'a str,
    pub ghost_mode: bool,
    pub timezone: Option<&'a str>,
    pub client_version: &'a str,
    pub client_os: GrokBotClientOs,
    pub box_namespace: &'a str,
}

impl<'a> GrokBotHeaderOptions<'a> {
    #[must_use]
    pub fn new(machine_id: &'a str, now_ms: u64, request_id: &'a str) -> Self {
        Self {
            wire_kind: GrokBotRpcWireKind::UnaryProto,
            access_token: None,
            team_id: None,
            machine_id,
            now_ms,
            request_id,
            ghost_mode: true,
            timezone: None,
            client_version: DEFAULT_GROK_BOT_CLIENT_VERSION,
            client_os: GrokBotClientOs::current(),
            box_namespace: GROK_BOT_BOX_NAMESPACE,
        }
    }

    #[must_use]
    pub const fn with_wire_kind(mut self, wire_kind: GrokBotRpcWireKind) -> Self {
        self.wire_kind = wire_kind;
        self
    }

    #[must_use]
    pub const fn with_access_token(mut self, access_token: Option<&'a str>) -> Self {
        self.access_token = access_token;
        self
    }

    #[must_use]
    pub const fn with_team_id(mut self, team_id: Option<i32>) -> Self {
        self.team_id = team_id;
        self
    }

    #[must_use]
    pub const fn with_ghost_mode(mut self, ghost_mode: bool) -> Self {
        self.ghost_mode = ghost_mode;
        self
    }

    #[must_use]
    pub const fn with_timezone(mut self, timezone: Option<&'a str>) -> Self {
        self.timezone = timezone;
        self
    }

    #[must_use]
    pub const fn with_client_version(mut self, client_version: &'a str) -> Self {
        self.client_version = client_version;
        self
    }

    #[must_use]
    pub const fn with_client_os(mut self, client_os: GrokBotClientOs) -> Self {
        self.client_os = client_os;
        self
    }
}

/// Computes `x-cursor-checksum`: 6-byte obfuscated timestamp (`now_ms / 1_000_000`) encoded as
/// unpadded URL-safe Base64 concatenated with `machine_id`.
#[must_use]
pub fn create_cursor_checksum(now_ms: u64, machine_id: &str) -> String {
    let t = now_ms / 1_000_000;
    let mut buf = [
        ((t >> 40) & 0xff) as u8,
        ((t >> 32) & 0xff) as u8,
        ((t >> 24) & 0xff) as u8,
        ((t >> 16) & 0xff) as u8,
        ((t >> 8) & 0xff) as u8,
        (t & 0xff) as u8,
    ];
    let mut prev: u8 = 165;
    for (i, b) in buf.iter_mut().enumerate() {
        let idx = u8::try_from(i % 256).unwrap_or(0);
        *b = (*b ^ prev).wrapping_add(idx);
        prev = *b;
    }
    let prefix = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(buf);
    format!("{prefix}{machine_id}")
}

/// Formats the `Grok Bot.app` Electron `user-agent` header string.
#[must_use]
pub fn build_grok_bot_user_agent(client_os: GrokBotClientOs, client_version: &str) -> String {
    let version = if client_version.trim().is_empty() {
        DEFAULT_GROK_BOT_CLIENT_VERSION
    } else {
        client_version.trim()
    };
    format!(
        "Mozilla/5.0 {} AppleWebKit/537.36 (KHTML, like Gecko) Sand/{version} Safari/537.36",
        client_os.user_agent_platform_token()
    )
}

/// Builds the full header list sent by `Grok Bot.app` v1.9.0 to `api2.cursor.sh`.
#[must_use]
pub fn build_grok_bot_headers(opts: &GrokBotHeaderOptions<'_>) -> Vec<(String, String)> {
    let mut headers = Vec::with_capacity(14);
    match opts.wire_kind {
        GrokBotRpcWireKind::UnaryProto => {
            headers.push((
                "content-type".to_owned(),
                CONTENT_TYPE_CONNECT_UNARY_PROTO.to_owned(),
            ));
            headers.push((
                CONNECT_PROTOCOL_VERSION_HEADER.to_owned(),
                CONNECT_PROTOCOL_VERSION.to_owned(),
            ));
        }
        GrokBotRpcWireKind::StreamingConnectProto => {
            headers.push((
                "content-type".to_owned(),
                CONTENT_TYPE_CONNECT_STREAM_PROTO.to_owned(),
            ));
            headers.push((
                CONNECT_PROTOCOL_VERSION_HEADER.to_owned(),
                CONNECT_PROTOCOL_VERSION.to_owned(),
            ));
        }
        GrokBotRpcWireKind::Json => {
            headers.push(("content-type".to_owned(), CONTENT_TYPE_JSON.to_owned()));
        }
    }

    if let Some(token) = opts.access_token.map(str::trim).filter(|t| !t.is_empty()) {
        headers.push(("authorization".to_owned(), format!("Bearer {token}")));
    }
    if let Some(team_id) = opts.team_id.filter(|&id| id > 0) {
        headers.push(("x-cursor-team-id".to_owned(), team_id.to_string()));
    }

    let version = if opts.client_version.trim().is_empty() {
        DEFAULT_GROK_BOT_CLIENT_VERSION
    } else {
        opts.client_version.trim()
    };
    let namespace = if opts.box_namespace.trim().is_empty() {
        GROK_BOT_BOX_NAMESPACE
    } else {
        opts.box_namespace.trim()
    };

    headers.push((
        "x-cursor-client-type".to_owned(),
        GROK_BOT_CLIENT_TYPE.to_owned(),
    ));
    headers.push((
        "x-cursor-client-app".to_owned(),
        GROK_BOT_CLIENT_APP.to_owned(),
    ));
    headers.push(("x-cursor-client-version".to_owned(), version.to_owned()));
    headers.push((
        "x-cursor-client-source".to_owned(),
        GROK_BOT_CLIENT_SOURCE.to_owned(),
    ));
    headers.push((
        "x-cursor-client-os".to_owned(),
        opts.client_os.as_header_value().to_owned(),
    ));
    headers.push(("x-sand-box-namespace".to_owned(), namespace.to_owned()));

    let machine_id = opts.machine_id.trim();
    if !machine_id.is_empty() {
        headers.push((
            "x-cursor-checksum".to_owned(),
            create_cursor_checksum(opts.now_ms, machine_id),
        ));
    }

    headers.push((
        "x-ghost-mode".to_owned(),
        if opts.ghost_mode { "true" } else { "false" }.to_owned(),
    ));

    let req_id = opts.request_id.trim();
    if !req_id.is_empty() {
        headers.push(("x-request-id".to_owned(), req_id.to_owned()));
    }
    if let Some(tz) = opts.timezone.map(str::trim).filter(|tz| !tz.is_empty()) {
        headers.push(("x-cursor-timezone".to_owned(), tz.to_owned()));
    }

    headers.push((
        "user-agent".to_owned(),
        build_grok_bot_user_agent(opts.client_os, version),
    ));
    headers
}

/// Joins an endpoint base URL (e.g. `https://api2.cursor.sh`) with a Connect RPC path
/// (e.g. `/aiserver.v1.GrokBotService/SendGrokBotUserMessage`).
#[must_use]
pub fn build_grok_bot_rpc_url(base_url: &str, rpc_path: &str) -> String {
    let base = base_url.trim().trim_end_matches('/');
    let path = rpc_path.trim().trim_start_matches('/');
    format!("{base}/{path}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_checksum_produces_deterministic_8_char_prefix_plus_machine_id() {
        let machine_id = "2b1b5e2e-4f88-4c11-9d2a-8c0f1a2b3c4d";
        let cs1 = create_cursor_checksum(1_765_000_000_000, machine_id);
        let cs2 = create_cursor_checksum(1_765_000_500_000, machine_id);
        // Same 1_000_000 ms bucket -> identical checksum
        assert_eq!(cs1, cs2);
        assert!(cs1.ends_with(machine_id));
        assert_eq!(cs1.len(), 8 + machine_id.len());

        // Next bucket -> distinct prefix
        let cs3 = create_cursor_checksum(1_765_001_000_000, machine_id);
        assert_ne!(cs1, cs3);
        assert!(cs3.ends_with(machine_id));
    }

    #[test]
    fn build_grok_bot_headers_matches_sand_desktop_v1_9_0() {
        let opts = GrokBotHeaderOptions::new("mach-123", 1_765_000_000_000, "req-uuid-1")
            .with_wire_kind(GrokBotRpcWireKind::StreamingConnectProto)
            .with_access_token(Some("tok_abc"))
            .with_team_id(Some(42))
            .with_timezone(Some("Asia/Shanghai"))
            .with_client_os(GrokBotClientOs::Darwin);
        let headers = build_grok_bot_headers(&opts);
        let lookup = |name: &str| -> Option<&str> {
            headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.as_str())
        };

        assert_eq!(lookup("content-type"), Some("application/connect+proto"));
        assert_eq!(lookup("connect-protocol-version"), Some("1"));
        assert_eq!(lookup("authorization"), Some("Bearer tok_abc"));
        assert_eq!(lookup("x-cursor-team-id"), Some("42"));
        assert_eq!(lookup("x-cursor-client-type"), Some("sand"));
        assert_eq!(lookup("x-cursor-client-app"), Some("grok-bot-desktop"));
        assert_eq!(lookup("x-cursor-client-version"), Some("1.9.0"));
        assert_eq!(lookup("x-cursor-client-source"), Some("sand-desktop"));
        assert_eq!(lookup("x-cursor-client-os"), Some("darwin"));
        assert_eq!(lookup("x-sand-box-namespace"), Some("prod"));
        assert_eq!(lookup("x-ghost-mode"), Some("true"));
        assert_eq!(lookup("x-request-id"), Some("req-uuid-1"));
        assert_eq!(lookup("x-cursor-timezone"), Some("Asia/Shanghai"));
        assert_eq!(
            lookup("user-agent"),
            Some(
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Sand/1.9.0 Safari/537.36"
            )
        );
        assert!(
            lookup("x-cursor-checksum")
                .expect("checksum")
                .ends_with("mach-123")
        );

        // Non-positive team_id must be omitted (`Tu(id)` in Grok Bot.app requires `id > 0`).
        let no_team =
            GrokBotHeaderOptions::new("mach-123", 1_765_000_000_000, "req-2").with_team_id(Some(0));
        let h2 = build_grok_bot_headers(&no_team);
        assert!(!h2.iter().any(|(k, _)| k == "x-cursor-team-id"));
    }
}
