//! The request headers `Grok Bot.app` 1.9.0 sends to `api2.cursor.sh`.

use base64::Engine as _;

use crate::connect::{CONTENT_TYPE_STREAM, CONTENT_TYPE_UNARY};

/// The Grok Bot Connect endpoint.
pub const DEFAULT_ENDPOINT: &str = "https://api2.cursor.sh";
/// The desktop app version sent when the app is not installed.
pub const DEFAULT_CLIENT_VERSION: &str = "1.9.0";

/// What one RPC call sends besides its body.
/// Not `Debug`: it holds the access token.
#[derive(Clone, Copy)]
pub struct RpcHeaders<'a> {
    pub streaming: bool,
    pub access_token: &'a str,
    pub team_id: Option<i64>,
    /// The sign-in's machine id, which seeds `x-cursor-checksum`.
    pub machine_id: &'a str,
    pub now_ms: u64,
    pub request_id: &'a str,
    pub ghost_mode: bool,
    pub timezone: Option<&'a str>,
    /// The installed desktop app's version, or [`DEFAULT_CLIENT_VERSION`].
    pub client_version: &'a str,
}

impl RpcHeaders<'_> {
    /// The header list, in the desktop app's order.
    #[must_use]
    pub fn build(&self) -> Vec<(String, String)> {
        let os = client_os();
        let mut headers = vec![
            (
                "content-type".to_owned(),
                if self.streaming {
                    CONTENT_TYPE_STREAM
                } else {
                    CONTENT_TYPE_UNARY
                }
                .to_owned(),
            ),
            ("connect-protocol-version".to_owned(), "1".to_owned()),
            (
                "authorization".to_owned(),
                format!("Bearer {}", self.access_token),
            ),
        ];
        if let Some(team_id) = self.team_id.filter(|&id| id > 0) {
            headers.push(("x-cursor-team-id".to_owned(), team_id.to_string()));
        }
        for (name, value) in [
            ("x-cursor-client-type", "sand"),
            ("x-cursor-client-app", "grok-bot-desktop"),
            ("x-cursor-client-version", self.client_version),
            ("x-cursor-client-source", "sand-desktop"),
            ("x-cursor-client-os", os.0),
            ("x-sand-box-namespace", "prod"),
        ] {
            headers.push((name.to_owned(), value.to_owned()));
        }
        if !self.machine_id.is_empty() {
            headers.push((
                "x-cursor-checksum".to_owned(),
                cursor_checksum(self.now_ms, self.machine_id),
            ));
        }
        headers.push(("x-ghost-mode".to_owned(), self.ghost_mode.to_string()));
        headers.push(("x-request-id".to_owned(), self.request_id.to_owned()));
        if let Some(tz) = self
            .timezone
            .map(str::trim)
            .filter(|tz| !tz.is_empty() && !tz.chars().any(char::is_control))
        {
            headers.push(("x-cursor-timezone".to_owned(), tz.to_owned()));
        }
        headers.push((
            "user-agent".to_owned(),
            format!(
                "Mozilla/5.0 {} AppleWebKit/537.36 (KHTML, like Gecko) Sand/{} Safari/537.36",
                os.1, self.client_version
            ),
        ));
        headers
    }
}

/// Node's `process.platform` and the matching Electron user-agent platform token.
const fn client_os() -> (&'static str, &'static str) {
    if cfg!(target_os = "macos") {
        ("darwin", "(Macintosh; Intel Mac OS X 10_15_7)")
    } else if cfg!(windows) {
        ("win32", "(Windows NT 10.0; Win64; x64)")
    } else {
        ("linux", "(X11; Linux x86_64)")
    }
}

/// `x-cursor-checksum`: the time in 1 000 000 ms buckets as six obfuscated bytes, URL-safe
/// Base64 without padding, followed by the machine id. The app writes the bytes as
/// `t>>40, t>>32, t>>24, t>>16, t>>8, t`, but JavaScript masks shift counts to five bits, so
/// the first two are really `t>>8` and `t`.
#[must_use]
pub fn cursor_checksum(now_ms: u64, machine_id: &str) -> String {
    let [b0, b1, b2, b3, ..] = (now_ms / 1_000_000).to_le_bytes();
    let mut bytes = [b1, b0, b3, b2, b1, b0];
    let mut prev: u8 = 165;
    for (i, b) in (0u8..).zip(bytes.iter_mut()) {
        *b = (*b ^ prev).wrapping_add(i);
        prev = *b;
    }
    let prefix = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
    format!("{prefix}{machine_id}")
}

/// `<endpoint>/<rpc path>` without doubled slashes.
#[must_use]
pub fn rpc_url(endpoint: &str, rpc_path: &str) -> String {
    format!(
        "{}/{}",
        endpoint.trim().trim_end_matches('/'),
        rpc_path.trim_start_matches('/')
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksum_matches_the_desktop_app() {
        // `Jv()` in Grok Bot.app 1.9.0 gives these for these times.
        assert_eq!(cursor_checksum(1_765_000_000_000, "m"), "S8TG3zXCm");
        assert_eq!(cursor_checksum(1_765_000_500_000, "m"), "S8TG3zXCm");
        assert_eq!(cursor_checksum(1_765_001_000_000, "m"), "S8PF4hCem");
    }
}
