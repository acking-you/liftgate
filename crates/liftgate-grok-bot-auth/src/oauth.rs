//! Cursor's browser sign-in (PKCE: the browser opens `/loginDeepControl` on cursor.com while
//! this polls `GET /auth/poll`) and its refresh grant (`POST /oauth/token`), sent with the
//! client headers Grok Bot.app sends.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use bytes::Bytes;
use liftgate_http_transport::error::PlatformApiError;
use liftgate_http_transport::transport::{
    DefaultHttpTransport, HttpJsonResponse, HttpRequestSpec, HttpSseTransport as _,
};
use liftgate_types::config::ProxyUrl;
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use tokio::time::Instant;
use uuid::Uuid;

use crate::error::GrokBotAuthError;
use crate::vault::{StoredGrokBotCredentials, bearer_token, random_32};

/// Where a browser signs in to Cursor, whatever API the instance uses.
const WEBSITE: &str = "https://cursor.com";
const POLL: &str = "/auth/poll";
const TOKEN: &str = "/oauth/token";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_POLL_TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);
/// Polls in a row that fail (server errors, lost connections) before the sign-in gives up.
const MAX_POLL_FAILURES: u32 = 3;

/// A browser sign-in in progress: open `login_url`, then wait for it with [`poll_pkce_login`].
/// `Debug` hides the PKCE verifier.
#[derive(Clone)]
pub struct PkceLogin {
    /// The page on cursor.com that signs the browser in.
    pub login_url: String,
    uuid: String,
    verifier: String,
}

impl fmt::Debug for PkceLogin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PkceLogin")
            .field("login_url", &self.login_url)
            .field("uuid", &self.uuid)
            .field("verifier", &"[REDACTED]")
            .finish()
    }
}

/// Starts a browser sign-in: a random verifier, its S256 challenge and a session UUID.
#[must_use]
pub fn prepare_pkce_login() -> PkceLogin {
    let verifier = URL_SAFE_NO_PAD.encode(random_32());
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let uuid = Uuid::new_v4().hyphenated().to_string();
    let login_url = format!(
        "{WEBSITE}/loginDeepControl?challenge={challenge}&uuid={uuid}&mode=login&redirectTarget=sand&supportsSelectedTeamLogin=true"
    );
    PkceLogin {
        login_url,
        uuid,
        verifier,
    }
}

/// How [`poll_pkce_login`] waits.
#[derive(Clone, Debug)]
pub struct PkcePollOptions {
    pub proxy: Option<ProxyUrl>,
    pub force_direct_proxy: bool,
    /// How long the person has to finish signing in.
    pub timeout: Duration,
    /// The first pause between polls; pauses grow to `max_backoff`.
    pub initial_backoff: Duration,
    pub max_backoff: Duration,
}

impl Default for PkcePollOptions {
    fn default() -> Self {
        Self {
            proxy: None,
            force_direct_proxy: false,
            timeout: Duration::from_secs(20 * 60),
            initial_backoff: Duration::from_secs(1),
            max_backoff: Duration::from_secs(10),
        }
    }
}

#[derive(Deserialize)]
struct Delivered {
    #[serde(default, rename = "accessToken", alias = "access_token")]
    access_token: Option<String>,
    #[serde(default, rename = "refreshToken", alias = "refresh_token")]
    refresh_token: Option<String>,
    #[serde(default, rename = "selectedTeamId", alias = "selected_team_id")]
    team_id: Option<i64>,
}

/// Polls `api_url`'s `/auth/poll` until the person finishes signing in, and returns the new
/// sign-in with a machine identifier of its own. Rate limits wait (`Retry-After` honoured);
/// three failed polls in a row, a refusal or the timeout end it. Cancel it by dropping it.
pub async fn poll_pkce_login(
    api_url: &str,
    login: &PkceLogin,
    options: &PkcePollOptions,
) -> Result<StoredGrokBotCredentials, GrokBotAuthError> {
    let url = format!(
        "{}{POLL}?uuid={}&verifier={}",
        base(api_url),
        login.uuid,
        login.verifier
    );
    let deadline = Instant::now() + options.timeout.min(MAX_POLL_TIMEOUT);
    let timed_out = || GrokBotAuthError::PkceTimedOut {
        secs: options.timeout.as_secs(),
    };
    let mut backoff = options.initial_backoff;
    let mut failures = 0u32;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(timed_out());
        }
        let request = spec(
            "GET",
            url.clone(),
            None,
            options.proxy.clone(),
            options.force_direct_proxy,
        );
        let wait = match send(request, left.min(REQUEST_TIMEOUT)).await {
            Ok(resp) => match resp.status {
                200..=299 => return delivered(&resp.body),
                // Not signed in yet.
                404 => {
                    failures = 0;
                    backoff
                }
                429 => {
                    failures = 0;
                    resp.retry_after_ms
                        .map_or(backoff, |ms| Duration::from_millis(ms).max(backoff))
                }
                403 => return Err(GrokBotAuthError::PolicyRefused { status: 403 }),
                408 | 500..=599 if failures + 1 < MAX_POLL_FAILURES => {
                    failures += 1;
                    backoff
                }
                status => return Err(upstream(POLL, &resp, status)),
            },
            // The URL would show the verifier.
            Err(PlatformApiError::InvalidUrl { .. }) => {
                return Err(GrokBotAuthError::InvalidEndpoint);
            }
            Err(source) => {
                let transient =
                    source.is_retryable() || matches!(source, PlatformApiError::Timeout { .. });
                failures += 1;
                if !transient || failures >= MAX_POLL_FAILURES {
                    return Err(GrokBotAuthError::Transport {
                        endpoint: POLL,
                        source: Arc::new(source),
                    });
                }
                backoff
            }
        };
        if deadline.saturating_duration_since(Instant::now()) <= wait {
            return Err(timed_out());
        }
        tokio::time::sleep(jitter(wait)).await;
        backoff = (backoff.saturating_mul(6) / 5).min(options.max_backoff);
    }
}

fn delivered(body: &str) -> Result<StoredGrokBotCredentials, GrokBotAuthError> {
    let malformed = |reason| GrokBotAuthError::OAuthMalformed {
        endpoint: POLL,
        reason,
    };
    let raw: Delivered = serde_json::from_str(body).map_err(|_| malformed("not JSON"))?;
    let access_token = raw
        .access_token
        .as_deref()
        .and_then(|token| bearer_token(token).ok())
        .ok_or_else(|| malformed("no access token"))?;
    let refresh_token = present(raw.refresh_token).ok_or_else(|| malformed("no refresh token"))?;
    Ok(StoredGrokBotCredentials {
        access_token,
        refresh_token: Some(refresh_token),
        team_id: raw.team_id.filter(|team| *team > 0),
        // A machine of its own, as a new Grok Bot.app installation has.
        machine_id: Uuid::new_v4().hyphenated().to_string(),
    })
}

/// Tokens a refresh grant issued. Cursor may keep the refresh token, or rotate it.
#[derive(Clone)]
pub(crate) struct Renewed {
    pub(crate) access_token: String,
    pub(crate) refresh_token: Option<String>,
}

/// Why a refresh grant failed.
pub(crate) enum RefreshFailure {
    /// Cursor refused this refresh token for good: sending it again cannot help.
    Refused(GrokBotAuthError),
    /// Worth trying again later.
    Transient(GrokBotAuthError),
}

#[derive(Deserialize)]
struct Granted {
    #[serde(default, alias = "accessToken")]
    access_token: Option<String>,
    #[serde(default, alias = "refreshToken")]
    refresh_token: Option<String>,
    #[serde(default, rename = "shouldLogout", alias = "should_logout")]
    should_logout: Option<bool>,
}

/// `POST <api_url>/oauth/token` with the refresh grant.
pub(crate) async fn refresh(
    api_url: &str,
    refresh_token: &str,
    proxy: Option<ProxyUrl>,
    force_direct_proxy: bool,
) -> Result<Renewed, RefreshFailure> {
    let body = serde_json::json!({
        "grant_type": "refresh_token",
        "refresh_token": refresh_token,
    });
    let request = spec(
        "POST",
        format!("{}{TOKEN}", base(api_url)),
        Some(Bytes::from(body.to_string())),
        proxy,
        force_direct_proxy,
    );
    let resp = send(request, REQUEST_TIMEOUT).await.map_err(|source| {
        RefreshFailure::Transient(GrokBotAuthError::Transport {
            endpoint: TOKEN,
            source: Arc::new(source),
        })
    })?;
    match resp.status {
        200..=299 => {}
        status @ (400 | 401) => {
            return Err(RefreshFailure::Refused(GrokBotAuthError::SessionRevoked {
                status,
            }));
        }
        // A proxy or a challenge page answers 403 too: tried again after a backoff.
        403 => {
            return Err(RefreshFailure::Transient(GrokBotAuthError::PolicyRefused {
                status: 403,
            }));
        }
        status => return Err(RefreshFailure::Transient(upstream(TOKEN, &resp, status))),
    }
    let malformed = |reason| {
        RefreshFailure::Transient(GrokBotAuthError::OAuthMalformed {
            endpoint: TOKEN,
            reason,
        })
    };
    let raw: Granted = serde_json::from_str(&resp.body).map_err(|_| malformed("not JSON"))?;
    if raw.should_logout == Some(true) {
        return Err(RefreshFailure::Refused(GrokBotAuthError::SessionRevoked {
            status: resp.status,
        }));
    }
    let access_token = raw
        .access_token
        .as_deref()
        .and_then(|token| bearer_token(token).ok())
        .ok_or_else(|| malformed("no access token"))?;
    Ok(Renewed {
        access_token,
        refresh_token: present(raw.refresh_token),
    })
}

fn present(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn base(api_url: &str) -> &str {
    api_url.trim().trim_end_matches('/')
}

fn upstream(endpoint: &'static str, resp: &HttpJsonResponse, status: u16) -> GrokBotAuthError {
    GrokBotAuthError::UpstreamHttp {
        endpoint,
        status,
        retry_after_ms: resp.retry_after_ms,
    }
}

fn spec(
    method: &'static str,
    url: String,
    body: Option<Bytes>,
    proxy: Option<ProxyUrl>,
    force_direct_proxy: bool,
) -> HttpRequestSpec {
    let mut headers = vec![
        ("accept".to_owned(), "application/json".to_owned()),
        (
            "x-cursor-client-app".to_owned(),
            "grok-bot-desktop".to_owned(),
        ),
        ("x-cursor-client-type".to_owned(), "sand".to_owned()),
    ];
    if body.is_some() {
        headers.push(("content-type".to_owned(), "application/json".to_owned()));
    }
    HttpRequestSpec {
        method,
        url,
        headers,
        body,
        proxy,
        force_direct_proxy,
        connect_timeout: REQUEST_TIMEOUT,
        total_timeout: REQUEST_TIMEOUT,
    }
}

async fn send(
    mut request: HttpRequestSpec,
    timeout: Duration,
) -> Result<HttpJsonResponse, PlatformApiError> {
    request.connect_timeout = timeout;
    request.total_timeout = timeout;
    DefaultHttpTransport.send_buffered(request).await
}

/// `wait` shortened by up to a quarter at random, so retries do not fall in step.
pub(crate) fn jitter(wait: Duration) -> Duration {
    let random = Uuid::new_v4().as_bytes().first().copied().unwrap_or(0);
    wait.saturating_sub((wait / 4).saturating_mul(u32::from(random)) / 255)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use serde_json::json;

    use super::*;
    use crate::testkit::{Answer, serve};

    #[tokio::test]
    async fn a_browser_sign_in_polls_until_delivered_and_stops_when_dropped() {
        let login = prepare_pkce_login();
        assert_eq!(URL_SAFE_NO_PAD.decode(&login.verifier).unwrap().len(), 32);
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(login.verifier.as_bytes()));
        assert_eq!(
            login.login_url,
            format!(
                "https://cursor.com/loginDeepControl?challenge={challenge}&uuid={}&mode=login&redirectTarget=sand&supportsSelectedTeamLogin=true",
                login.uuid
            )
        );

        let polls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&polls);
        let server = serve(move |_| match counter.fetch_add(1, Ordering::SeqCst) {
            0 => Answer::new(404, "{}"),
            1 => Answer::new(429, "{}"),
            _ => Answer::new(
                200,
                json!({ "accessToken": "at-1", "refreshToken": "rt-1", "selectedTeamId": 5 })
                    .to_string(),
            ),
        })
        .await;
        let quick = PkcePollOptions {
            initial_backoff: Duration::ZERO,
            max_backoff: Duration::ZERO,
            ..PkcePollOptions::default()
        };
        let creds = poll_pkce_login(&server.url, &login, &quick).await.unwrap();
        assert_eq!(creds.access_token, "at-1");
        assert_eq!(creds.refresh_token.as_deref(), Some("rt-1"));
        assert_eq!(creds.team_id, Some(5));
        let requests = server.requests();
        assert_eq!(requests.len(), 3, "pending, rate-limited, delivered");
        assert_eq!(
            requests[0].target,
            format!("/auth/poll?uuid={}&verifier={}", login.uuid, login.verifier)
        );

        // Dropping the poll ends the sign-in.
        let pending = serve(|_| Answer::new(404, "{}")).await;
        tokio::select! {
            _ = poll_pkce_login(&pending.url, &login, &quick) => panic!("nobody signed in"),
            () = pending.arrived() => {}
        }
    }
}
