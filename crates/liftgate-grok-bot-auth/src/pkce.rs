//! Official browser OAuth PKCE sign-in flow (`/loginDeepControl` + `GET /auth/poll`).

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use liftgate_http_transport::transport::{HttpRequestSpec, HttpSseTransport};
use liftgate_types::config::ProxyUrl;
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

use crate::error::GrokBotAuthError;
use crate::vault::{STORED_GROK_BOT_CREDENTIALS_VERSION, StoredGrokBotCredentials, jwt_claims};

/// Default browser sign-in origin (`https://cursor.com`).
pub const DEFAULT_CURSOR_WEBSITE_URL: &str = "https://cursor.com";

/// Default backend API base URL (`https://api2.cursor.sh`).
pub const DEFAULT_CURSOR_API_URL: &str = "https://api2.cursor.sh";

/// Client application header sent on OAuth poll and refresh requests.
pub const CURSOR_CLIENT_APP_HEADER: (&str, &str) = ("x-cursor-client-app", "grok-bot-desktop");

/// Client type header sent on OAuth poll and refresh requests.
pub const CURSOR_CLIENT_TYPE_HEADER: (&str, &str) = ("x-cursor-client-type", "sand");

/// Prepared PKCE browser login session parameters.
#[derive(Clone, PartialEq, Eq)]
pub struct PkceLoginSession {
    /// Base64URL-encoded 32-byte random PKCE code verifier.
    pub verifier: String,
    /// Base64URL-encoded `SHA-256(verifier)` PKCE code challenge.
    pub challenge: String,
    /// Unique login session UUID v4.
    pub uuid: String,
    /// Full browser sign-in URL (`<website_url>/loginDeepControl?...`).
    pub login_url: String,
}

impl fmt::Debug for PkceLoginSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PkceLoginSession")
            .field("verifier", &"[REDACTED]")
            .field("challenge", &self.challenge)
            .field("uuid", &self.uuid)
            .field("login_url", &self.login_url)
            .finish()
    }
}

/// Completed OAuth tokens returned once the user finishes browser PKCE sign-in.
#[derive(Clone, PartialEq, Eq)]
pub struct PkceLoginTokens {
    pub access_token: String,
    pub refresh_token: String,
    pub team_id: Option<i64>,
    pub email: Option<String>,
    pub expires_at_ms: Option<u64>,
}

impl fmt::Debug for PkceLoginTokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PkceLoginTokens")
            .field("access_token", &"[REDACTED]")
            .field("refresh_token", &"[REDACTED]")
            .field("team_id", &self.team_id)
            .field("email", &self.email)
            .field("expires_at_ms", &self.expires_at_ms)
            .finish()
    }
}

impl PkceLoginTokens {
    /// Converts these PKCE tokens into [`StoredGrokBotCredentials`] ready for vault persistence.
    #[must_use]
    pub fn into_stored_credentials(self, machine_id: Option<String>) -> StoredGrokBotCredentials {
        let machine_id = machine_id
            .map(|m| m.trim().to_owned())
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        StoredGrokBotCredentials {
            v: STORED_GROK_BOT_CREDENTIALS_VERSION,
            access_token: self.access_token,
            refresh_token: Some(self.refresh_token),
            team_id: self.team_id,
            machine_id,
            email: self.email,
        }
    }
}

/// Polling timeouts, retry budget, and proxy options for [`poll_pkce_login`].
#[derive(Clone, Debug)]
pub struct PkcePollOptions {
    pub proxy: Option<ProxyUrl>,
    pub force_direct_proxy: bool,
    pub request_timeout: Duration,
    pub total_timeout: Duration,
    pub initial_backoff: Duration,
    pub max_backoff: Duration,
    pub max_attempts: u32,
    pub max_consecutive_failures: u32,
}

impl Default for PkcePollOptions {
    fn default() -> Self {
        Self {
            proxy: None,
            force_direct_proxy: false,
            request_timeout: Duration::from_secs(15),
            total_timeout: Duration::from_secs(20 * 60),
            initial_backoff: Duration::from_millis(1_000),
            max_backoff: Duration::from_millis(10_000),
            max_attempts: 150,
            max_consecutive_failures: 3,
        }
    }
}

/// Generates 32 uniform random bytes from three OS-CSPRNG UUID v4 draws mixed via SHA-256.
fn generate_pkce_random_32() -> [u8; 32] {
    let mut hasher = Sha256::new();
    for _ in 0..3 {
        hasher.update(Uuid::new_v4().as_bytes());
    }
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    for (dst, &src) in out.iter_mut().zip(digest.as_slice()) {
        *dst = src;
    }
    out
}

/// Prepares a new PKCE browser login session (`verifier`, `challenge = base64url(SHA256(verifier))`,
/// `uuid`, and `<website_url>/loginDeepControl?...`).
#[must_use]
pub fn prepare_pkce_login(website_url: &str) -> PkceLoginSession {
    let random_bytes = generate_pkce_random_32();
    let verifier = URL_SAFE_NO_PAD.encode(random_bytes);
    let challenge_digest = Sha256::digest(verifier.as_bytes());
    let challenge = URL_SAFE_NO_PAD.encode(challenge_digest);
    let session_uuid = Uuid::new_v4().to_string();

    let raw_base = {
        let t = website_url.trim();
        if t.is_empty() {
            DEFAULT_CURSOR_WEBSITE_URL
        } else {
            t
        }
    };

    let login_url = build_login_deep_control_url(raw_base, &challenge, &session_uuid);
    PkceLoginSession {
        verifier,
        challenge,
        uuid: session_uuid,
        login_url,
    }
}

/// Fallible variant of [`prepare_pkce_login`] that validates `website_url` is an `http(s)://` URL.
pub fn try_prepare_pkce_login(website_url: &str) -> Result<PkceLoginSession, GrokBotAuthError> {
    let parsed = parse_http_base_url(website_url)?;
    Ok(prepare_pkce_login(parsed.as_str()))
}

fn build_login_deep_control_url(website_url: &str, challenge: &str, session_uuid: &str) -> String {
    let trimmed = website_url.trim().trim_end_matches('/');
    if let Ok(mut parsed) = Url::parse(trimmed)
        && matches!(parsed.scheme(), "http" | "https")
    {
        let existing_path = parsed.path().trim_end_matches('/');
        let next_path = format!("{existing_path}/loginDeepControl");
        parsed.set_path(&next_path);
        parsed.set_query(None);
        {
            let mut qp = parsed.query_pairs_mut();
            qp.append_pair("challenge", challenge);
            qp.append_pair("uuid", session_uuid);
            qp.append_pair("mode", "login");
            qp.append_pair("redirectTarget", "sand");
            qp.append_pair("supportsSelectedTeamLogin", "true");
        }
        return parsed.into();
    }

    format!(
        "{trimmed}/loginDeepControl?challenge={challenge}&uuid={session_uuid}&mode=login&redirectTarget=sand&supportsSelectedTeamLogin=true"
    )
}

pub(crate) fn parse_http_base_url(raw: &str) -> Result<Url, GrokBotAuthError> {
    let trimmed = raw.trim();
    let parsed = Url::parse(trimmed).map_err(|source| GrokBotAuthError::InvalidUrl {
        url: trimmed.to_owned(),
        source,
    })?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(GrokBotAuthError::UnsupportedUrl {
            url: trimmed.to_owned(),
            reason: "URL must use http:// or https:// with a valid host",
        });
    }
    Ok(parsed)
}

pub(crate) fn join_endpoint_url(
    base_url: &str,
    suffix_path: &str,
) -> Result<Url, GrokBotAuthError> {
    let mut url = parse_http_base_url(base_url)?;
    let existing = url.path().trim_end_matches('/');
    let suffix = suffix_path.trim_start_matches('/');
    let combined = format!("{existing}/{suffix}");
    url.set_path(&combined);
    url.set_query(None);
    Ok(url)
}

#[derive(Deserialize)]
struct PollDeliveredBody {
    #[serde(rename = "accessToken", alias = "access_token", default)]
    access_token: Option<String>,
    #[serde(rename = "refreshToken", alias = "refresh_token", default)]
    refresh_token: Option<String>,
    #[serde(
        rename = "selectedTeamId",
        alias = "selected_team_id",
        alias = "team_id",
        default
    )]
    selected_team_id: Option<i64>,
}

/// Polls `GET <api_url>/auth/poll?uuid=<uuid>&verifier=<verifier>` until sign-in completes (`200`),
/// policy refuses (`403`), cancellation triggers, or the retry/time budget expires.
pub async fn poll_pkce_login<T: HttpSseTransport>(
    transport: &T,
    api_url: &str,
    session: &PkceLoginSession,
    options: &PkcePollOptions,
    cancel: &CancellationToken,
) -> Result<PkceLoginTokens, GrokBotAuthError> {
    let mut poll_url = join_endpoint_url(api_url, "/auth/poll")?;
    {
        let mut qp = poll_url.query_pairs_mut();
        qp.append_pair("uuid", &session.uuid);
        qp.append_pair("verifier", &session.verifier);
    }
    let poll_url_str: String = poll_url.into();

    let started = Instant::now();
    let deadline = started + options.total_timeout;
    let max_attempts = options.max_attempts.max(1);
    let max_failures = options.max_consecutive_failures.max(1);
    let mut consecutive_failures = 0u32;

    let initial_ms = u64::try_from(options.initial_backoff.as_millis())
        .unwrap_or(1_000)
        .max(1);
    let max_backoff_ms = u64::try_from(options.max_backoff.as_millis())
        .unwrap_or(10_000)
        .max(initial_ms);
    let mut current_backoff_ms = initial_ms;

    for attempt in 0..max_attempts {
        if cancel.is_cancelled() {
            return Err(GrokBotAuthError::PkceCancelled);
        }
        let now = Instant::now();
        if now >= deadline {
            let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            return Err(GrokBotAuthError::PkceTimedOut {
                elapsed_ms,
                attempts: attempt,
            });
        }
        let remaining = deadline.saturating_duration_since(now);
        let attempt_timeout = options.request_timeout.min(remaining);

        let req = HttpRequestSpec {
            method: "GET",
            url: poll_url_str.clone(),
            headers: vec![
                ("accept".to_owned(), "application/json".to_owned()),
                ("content-type".to_owned(), "application/json".to_owned()),
                (
                    CURSOR_CLIENT_APP_HEADER.0.to_owned(),
                    CURSOR_CLIENT_APP_HEADER.1.to_owned(),
                ),
                (
                    CURSOR_CLIENT_TYPE_HEADER.0.to_owned(),
                    CURSOR_CLIENT_TYPE_HEADER.1.to_owned(),
                ),
            ],
            body: None,
            proxy: options.proxy.clone(),
            force_direct_proxy: options.force_direct_proxy,
            connect_timeout: attempt_timeout,
            total_timeout: attempt_timeout,
        };

        let send_res = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(GrokBotAuthError::PkceCancelled),
            res = transport.send_buffered(req) => res,
        };

        match send_res {
            Ok(resp) if resp.status == 200 => {
                let parsed: PollDeliveredBody = serde_json::from_str(&resp.body).map_err(|_| {
                    GrokBotAuthError::OAuthMalformedResponse {
                        endpoint: "/auth/poll",
                        reason: "invalid JSON in HTTP 200 response",
                    }
                })?;
                let access_token = parsed
                    .access_token
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .ok_or(GrokBotAuthError::OAuthMalformedResponse {
                        endpoint: "/auth/poll",
                        reason: "missing accessToken in HTTP 200 response",
                    })?;
                let refresh_token = parsed
                    .refresh_token
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .ok_or(GrokBotAuthError::OAuthMalformedResponse {
                        endpoint: "/auth/poll",
                        reason: "missing refreshToken in HTTP 200 response",
                    })?;
                let team_id = parsed.selected_team_id.filter(|&id| id > 0);
                let claims = jwt_claims(&access_token);
                return Ok(PkceLoginTokens {
                    access_token,
                    refresh_token,
                    team_id,
                    email: claims.as_ref().and_then(|c| c.email.clone()),
                    expires_at_ms: claims.and_then(|c| c.expires_at_ms),
                });
            }
            Ok(resp) if resp.status == 404 => {
                consecutive_failures = 0;
            }
            Ok(resp) if resp.status == 403 => {
                return Err(GrokBotAuthError::PolicyRefused { status: 403 });
            }
            Ok(resp) => {
                let err = GrokBotAuthError::UpstreamHttp {
                    endpoint: "/auth/poll",
                    status: resp.status,
                    retry_after_ms: resp.retry_after_ms,
                };
                if !err.is_retryable() {
                    return Err(err);
                }
                consecutive_failures = consecutive_failures.saturating_add(1);
                if consecutive_failures >= max_failures {
                    return Err(err);
                }
            }
            Err(transport_err) => {
                let retryable = transport_err.is_retryable();
                let err = GrokBotAuthError::Transport {
                    endpoint: "/auth/poll",
                    source: Arc::new(transport_err),
                };
                if !retryable {
                    return Err(err);
                }
                consecutive_failures = consecutive_failures.saturating_add(1);
                if consecutive_failures >= max_failures {
                    return Err(err);
                }
            }
        }

        if attempt.saturating_add(1) >= max_attempts {
            break;
        }

        let jittered_ms = jitter_backoff_ms(current_backoff_ms);
        current_backoff_ms = current_backoff_ms
            .saturating_mul(6)
            .saturating_div(5)
            .max(initial_ms)
            .min(max_backoff_ms);

        let now_after = Instant::now();
        if now_after >= deadline {
            let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            return Err(GrokBotAuthError::PkceTimedOut {
                elapsed_ms,
                attempts: attempt.saturating_add(1),
            });
        }
        let sleep_dur = Duration::from_millis(jittered_ms).min(deadline - now_after);
        tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(GrokBotAuthError::PkceCancelled),
            () = tokio::time::sleep(sleep_dur) => {}
        }
    }

    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    Err(GrokBotAuthError::PkceTimedOut {
        elapsed_ms,
        attempts: max_attempts,
    })
}

/// Applies `[75%, 100%]` jitter to `base_ms` so concurrent polling sessions do not synchronize.
fn jitter_backoff_ms(base_ms: u64) -> u64 {
    if base_ms <= 4 {
        return base_ms;
    }
    let rand_byte = Uuid::new_v4().as_bytes().first().copied().unwrap_or(128);
    let quarter = base_ms / 4;
    let floor = base_ms.saturating_sub(quarter);
    let jitter = quarter
        .saturating_mul(u64::from(rand_byte))
        .saturating_div(255);
    floor.saturating_add(jitter)
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use liftgate_http_transport::error::PlatformApiError;
    use liftgate_http_transport::transport::{HttpHeadResponse, HttpJsonResponse, HttpSseStream};

    use super::*;

    struct MockTransport {
        responses: Mutex<VecDeque<Result<HttpJsonResponse, PlatformApiError>>>,
        seen_requests: Mutex<Vec<HttpRequestSpec>>,
    }

    impl MockTransport {
        fn new(responses: Vec<Result<HttpJsonResponse, PlatformApiError>>) -> Self {
            Self {
                responses: Mutex::new(responses.into()),
                seen_requests: Mutex::new(Vec::new()),
            }
        }
    }

    impl HttpSseTransport for MockTransport {
        async fn open_sse(&self, _req: HttpRequestSpec) -> Result<HttpSseStream, PlatformApiError> {
            Err(PlatformApiError::Protocol {
                message: "unused in pkce tests".to_owned(),
            })
        }

        async fn send_buffered(
            &self,
            req: HttpRequestSpec,
        ) -> Result<HttpJsonResponse, PlatformApiError> {
            self.seen_requests.lock().expect("lock").push(req);
            self.responses
                .lock()
                .expect("lock")
                .pop_front()
                .unwrap_or_else(|| {
                    Ok(HttpJsonResponse {
                        status: 404,
                        retry_after_ms: None,
                        body: String::new(),
                    })
                })
        }

        async fn send_head(
            &self,
            _req: HttpRequestSpec,
        ) -> Result<HttpHeadResponse, PlatformApiError> {
            Err(PlatformApiError::Protocol {
                message: "unused in pkce tests".to_owned(),
            })
        }
    }

    #[test]
    fn prepare_pkce_login_computes_s256_challenge_and_sand_login_url() {
        let session = prepare_pkce_login("https://cursor.com/");
        let raw_verifier = URL_SAFE_NO_PAD.decode(&session.verifier).expect("b64url");
        assert_eq!(raw_verifier.len(), 32);

        let expected_challenge =
            URL_SAFE_NO_PAD.encode(Sha256::digest(session.verifier.as_bytes()));
        assert_eq!(session.challenge, expected_challenge);
        assert!(Uuid::parse_str(&session.uuid).is_ok());

        let parsed = Url::parse(&session.login_url).expect("valid login url");
        assert_eq!(parsed.origin().ascii_serialization(), "https://cursor.com");
        assert_eq!(parsed.path(), "/loginDeepControl");
        let params: std::collections::BTreeMap<String, String> =
            parsed.query_pairs().into_owned().collect();
        assert_eq!(params.get("challenge"), Some(&session.challenge));
        assert_eq!(params.get("uuid"), Some(&session.uuid));
        assert_eq!(params.get("mode").map(String::as_str), Some("login"));
        assert_eq!(
            params.get("redirectTarget").map(String::as_str),
            Some("sand")
        );
        assert_eq!(
            params.get("supportsSelectedTeamLogin").map(String::as_str),
            Some("true")
        );

        let invalid_err = try_prepare_pkce_login("://bad-url").expect_err("invalid url");
        assert!(matches!(invalid_err, GrokBotAuthError::InvalidUrl { .. }));
        assert!(std::error::Error::source(&invalid_err).is_some());

        let scheme_err = try_prepare_pkce_login("ftp://cursor.com").expect_err("ftp scheme");
        assert!(matches!(
            scheme_err,
            GrokBotAuthError::UnsupportedUrl { .. }
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn poll_pkce_login_handles_404_backoff_200_delivery_403_policy_and_cancel() {
        let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"HS256"}"#);
        let payload =
            URL_SAFE_NO_PAD.encode(br#"{"sub":"u1","email":"pkce@example.com","exp":1990000000}"#);
        let jwt = format!("{header}.{payload}.sig");

        let transport = MockTransport::new(vec![
            Ok(HttpJsonResponse {
                status: 404,
                retry_after_ms: None,
                body: "{}".to_owned(),
            }),
            Ok(HttpJsonResponse {
                status: 502,
                retry_after_ms: None,
                body: "bad gateway".to_owned(),
            }),
            Ok(HttpJsonResponse {
                status: 200,
                retry_after_ms: None,
                body: serde_json::json!({
                    "accessToken": jwt,
                    "refreshToken": "rt_pkce_1",
                    "selectedTeamId": 99,
                })
                .to_string(),
            }),
        ]);

        let session = prepare_pkce_login("https://cursor.com");
        let cancel = CancellationToken::new();
        let tokens = poll_pkce_login(
            &transport,
            "https://api2.cursor.sh",
            &session,
            &PkcePollOptions::default(),
            &cancel,
        )
        .await
        .expect("pkce delivered");

        assert_eq!(tokens.access_token, jwt);
        assert_eq!(tokens.refresh_token, "rt_pkce_1");
        assert_eq!(tokens.team_id, Some(99));
        assert_eq!(tokens.email.as_deref(), Some("pkce@example.com"));
        assert_eq!(tokens.expires_at_ms, Some(1_990_000_000_000));

        {
            let reqs = transport.seen_requests.lock().expect("lock");
            assert_eq!(reqs.len(), 3);
            assert!(
                reqs[0]
                    .headers
                    .iter()
                    .any(|(k, v)| k == "x-cursor-client-app" && v == "grok-bot-desktop")
            );
        }

        // 403 policy refusal stops immediately
        let transport_403 = MockTransport::new(vec![Ok(HttpJsonResponse {
            status: 403,
            retry_after_ms: None,
            body: r#"{"error":"team_blocked"}"#.to_owned(),
        })]);
        let err_403 = poll_pkce_login(
            &transport_403,
            "https://api2.cursor.sh",
            &session,
            &PkcePollOptions::default(),
            &cancel,
        )
        .await
        .expect_err("403");
        assert!(matches!(
            err_403,
            GrokBotAuthError::PolicyRefused { status: 403 }
        ));

        // Pre-cancelled token exits immediately without issuing HTTP calls
        let pre_cancelled = CancellationToken::new();
        pre_cancelled.cancel();
        let transport_cancel = MockTransport::new(vec![]);
        let err_cancel = poll_pkce_login(
            &transport_cancel,
            "https://api2.cursor.sh",
            &session,
            &PkcePollOptions::default(),
            &pre_cancelled,
        )
        .await
        .expect_err("cancelled");
        assert!(matches!(err_cancel, GrokBotAuthError::PkceCancelled));
        assert!(
            transport_cancel
                .seen_requests
                .lock()
                .expect("lock")
                .is_empty()
        );
    }
}
