//! OAuth refresh grant client (`POST <api_url>/oauth/token`) with typed `dpop:v1:` hardware-enclave
//! detection.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use liftgate_http_transport::transport::{HttpRequestSpec, HttpSseTransport};
use liftgate_types::config::ProxyUrl;
use serde::{Deserialize, Serialize};

use crate::desktop::{ParsedRefreshToken, parse_refresh_token};
use crate::error::GrokBotAuthError;
use crate::pkce::{CURSOR_CLIENT_APP_HEADER, CURSOR_CLIENT_TYPE_HEADER, join_endpoint_url};
use crate::vault::jwt_claims;

/// Request timeouts and proxy settings for [`refresh_access_token`].
#[derive(Clone, Debug)]
pub struct RefreshOptions {
    pub proxy: Option<ProxyUrl>,
    pub force_direct_proxy: bool,
    pub connect_timeout: Duration,
    pub total_timeout: Duration,
}

impl Default for RefreshOptions {
    fn default() -> Self {
        Self {
            proxy: None,
            force_direct_proxy: false,
            connect_timeout: Duration::from_secs(15),
            total_timeout: Duration::from_secs(20),
        }
    }
}

/// Newly issued tokens returned by `POST /oauth/token`.
#[derive(Clone, PartialEq, Eq)]
pub struct RefreshedTokens {
    pub access_token: String,
    pub refresh_token: String,
    pub email: Option<String>,
    pub expires_at_ms: Option<u64>,
}

impl fmt::Debug for RefreshedTokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RefreshedTokens")
            .field("access_token", &"[REDACTED]")
            .field("refresh_token", &"[REDACTED]")
            .field("email", &self.email)
            .field("expires_at_ms", &self.expires_at_ms)
            .finish()
    }
}

#[derive(Serialize)]
struct RefreshGrantBody<'a> {
    grant_type: &'static str,
    refresh_token: &'a str,
}

#[derive(Deserialize)]
struct RefreshTokenResponse {
    #[serde(alias = "accessToken", default)]
    access_token: Option<String>,
    #[serde(alias = "refreshToken", default)]
    refresh_token: Option<String>,
    #[serde(rename = "shouldLogout", alias = "should_logout", default)]
    should_logout: Option<bool>,
}

/// Exchanges `raw_refresh_token` for a fresh access token via `POST <api_url>/oauth/token`.
///
/// Returns [`GrokBotAuthError::HardwareDpopBound`] immediately when `raw_refresh_token` is a
/// `dpop:v1:` token bound to an OS hardware enclave key (`"hardware-p256"`).
pub async fn refresh_access_token<T: HttpSseTransport>(
    transport: &T,
    api_url: &str,
    raw_refresh_token: &str,
    options: &RefreshOptions,
) -> Result<RefreshedTokens, GrokBotAuthError> {
    let plain_refresh_token = match parse_refresh_token(raw_refresh_token)? {
        ParsedRefreshToken::Plain(token) => token,
        ParsedRefreshToken::HardwareP256 { .. } => {
            return Err(GrokBotAuthError::HardwareDpopBound);
        }
        ParsedRefreshToken::OtherDpop { kind, .. } => {
            return Err(GrokBotAuthError::UnsupportedDpopKey { kind });
        }
    };

    let endpoint_url: String = join_endpoint_url(api_url, "/oauth/token")?.into();
    let payload = serde_json::to_vec(&RefreshGrantBody {
        grant_type: "refresh_token",
        refresh_token: &plain_refresh_token,
    })
    .map_err(|_| GrokBotAuthError::OAuthMalformedResponse {
        endpoint: "/oauth/token",
        reason: "failed serializing refresh_token request JSON",
    })?;

    let req = HttpRequestSpec {
        method: "POST",
        url: endpoint_url,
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
        body: Some(Bytes::from(payload)),
        proxy: options.proxy.clone(),
        force_direct_proxy: options.force_direct_proxy,
        connect_timeout: options.connect_timeout,
        total_timeout: options.total_timeout,
    };

    let resp =
        transport
            .send_buffered(req)
            .await
            .map_err(|source| GrokBotAuthError::Transport {
                endpoint: "/oauth/token",
                source: Arc::new(source),
            })?;

    if resp.status == 403 {
        return Err(GrokBotAuthError::PolicyRefused { status: 403 });
    }
    if resp.status == 400 || resp.status == 401 {
        return Err(GrokBotAuthError::SessionRevoked {
            status: resp.status,
        });
    }
    if !(200..300).contains(&resp.status) {
        return Err(GrokBotAuthError::UpstreamHttp {
            endpoint: "/oauth/token",
            status: resp.status,
            retry_after_ms: resp.retry_after_ms,
        });
    }

    let parsed: RefreshTokenResponse =
        serde_json::from_str(&resp.body).map_err(|_| GrokBotAuthError::OAuthMalformedResponse {
            endpoint: "/oauth/token",
            reason: "invalid JSON in HTTP 200 response",
        })?;

    if parsed.should_logout == Some(true) {
        return Err(GrokBotAuthError::SessionRevoked {
            status: resp.status,
        });
    }

    let access_token = parsed
        .access_token
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .ok_or(GrokBotAuthError::OAuthMalformedResponse {
            endpoint: "/oauth/token",
            reason: "missing access_token in HTTP 200 response",
        })?;

    let refresh_token = parsed
        .refresh_token
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or(plain_refresh_token);

    let claims = jwt_claims(&access_token);
    Ok(RefreshedTokens {
        access_token,
        refresh_token,
        email: claims.as_ref().and_then(|c| c.email.clone()),
        expires_at_ms: claims.and_then(|c| c.expires_at_ms),
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use liftgate_http_transport::error::PlatformApiError;
    use liftgate_http_transport::transport::{HttpHeadResponse, HttpJsonResponse, HttpSseStream};

    use super::*;

    struct SingleResponseTransport {
        response: Mutex<Option<Result<HttpJsonResponse, PlatformApiError>>>,
        captured: Mutex<Vec<HttpRequestSpec>>,
    }

    impl SingleResponseTransport {
        fn new(response: Result<HttpJsonResponse, PlatformApiError>) -> Self {
            Self {
                response: Mutex::new(Some(response)),
                captured: Mutex::new(Vec::new()),
            }
        }
    }

    impl HttpSseTransport for SingleResponseTransport {
        async fn open_sse(&self, _req: HttpRequestSpec) -> Result<HttpSseStream, PlatformApiError> {
            Err(PlatformApiError::Protocol {
                message: "unused".to_owned(),
            })
        }

        async fn send_buffered(
            &self,
            req: HttpRequestSpec,
        ) -> Result<HttpJsonResponse, PlatformApiError> {
            self.captured.lock().expect("lock").push(req);
            self.response
                .lock()
                .expect("lock")
                .take()
                .expect("single response")
        }

        async fn send_head(
            &self,
            _req: HttpRequestSpec,
        ) -> Result<HttpHeadResponse, PlatformApiError> {
            Err(PlatformApiError::Protocol {
                message: "unused".to_owned(),
            })
        }
    }

    #[tokio::test]
    async fn hardware_dpop_refresh_token_returns_typed_error_without_network_call() {
        let transport = SingleResponseTransport::new(Ok(HttpJsonResponse {
            status: 200,
            retry_after_ms: None,
            body: "{}".to_owned(),
        }));
        let hw_token = format!(
            "dpop:v1:{}",
            URL_SAFE_NO_PAD.encode(
                br#"{"refreshToken":"rt_1","dpopKey":{"kind":"hardware-p256","provider":"se","keyId":"k"}}"#
            )
        );
        let err = refresh_access_token(
            &transport,
            "https://api2.cursor.sh",
            &hw_token,
            &RefreshOptions::default(),
        )
        .await
        .expect_err("hw dpop");
        assert!(matches!(err, GrokBotAuthError::HardwareDpopBound));
        assert!(transport.captured.lock().expect("lock").is_empty());
    }

    #[tokio::test]
    async fn refresh_access_token_exchanges_plain_token_and_handles_should_logout() {
        let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"HS256"}"#);
        let payload =
            URL_SAFE_NO_PAD.encode(br#"{"sub":"u2","email":"renew@example.com","exp":2000000000}"#);
        let jwt = format!("{header}.{payload}.sig");

        let transport = SingleResponseTransport::new(Ok(HttpJsonResponse {
            status: 200,
            retry_after_ms: None,
            body: serde_json::json!({
                "access_token": jwt,
                "refresh_token": "rt_rotated_2",
            })
            .to_string(),
        }));

        let refreshed = refresh_access_token(
            &transport,
            "https://api2.cursor.sh",
            "rt_initial_1",
            &RefreshOptions::default(),
        )
        .await
        .expect("refresh ok");
        assert_eq!(refreshed.access_token, jwt);
        assert_eq!(refreshed.refresh_token, "rt_rotated_2");
        assert_eq!(refreshed.email.as_deref(), Some("renew@example.com"));
        assert_eq!(refreshed.expires_at_ms, Some(2_000_000_000_000));

        {
            let reqs = transport.captured.lock().expect("lock");
            assert_eq!(reqs.len(), 1);
            assert_eq!(reqs[0].method, "POST");
            assert_eq!(reqs[0].url, "https://api2.cursor.sh/oauth/token");
            let sent_json: serde_json::Value =
                serde_json::from_slice(reqs[0].body.as_deref().expect("body")).expect("json");
            assert_eq!(
                sent_json,
                serde_json::json!({
                    "grant_type": "refresh_token",
                    "refresh_token": "rt_initial_1",
                })
            );
        }

        let logout_transport = SingleResponseTransport::new(Ok(HttpJsonResponse {
            status: 200,
            retry_after_ms: None,
            body: r#"{"shouldLogout":true,"error":"session_revoked"}"#.to_owned(),
        }));
        let err = refresh_access_token(
            &logout_transport,
            "https://api2.cursor.sh",
            "rt_initial_1",
            &RefreshOptions::default(),
        )
        .await
        .expect_err("should logout");
        assert!(matches!(
            err,
            GrokBotAuthError::SessionRevoked { status: 200 }
        ));
    }
}
