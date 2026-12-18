use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::{
    Json,
    body::{Body, to_bytes},
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use constant_time_eq::constant_time_eq_32;
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use tokio_stream::StreamExt as _;
use uuid::Uuid;

use super::{
    Access, AccessError, VerifiedAccess, WebAccess,
    devices::{Change, TRUST_SECONDS},
};

const COOKIE: &str = "__Host-lg_session";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Login {
    key: String,
    #[serde(default)]
    trust: bool,
    #[serde(default)]
    name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Revoke {
    id: Uuid,
}

fn single<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let first = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(first)
}

fn token(headers: &HeaderMap) -> Option<&str> {
    let mut values = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|v| v.trim().split_once('='))
        .filter_map(|(name, value)| (name == COOKIE).then_some(value));
    let value = values.next()?;
    (value.len() == 43 && values.next().is_none()).then_some(value)
}

fn cli_bearer(headers: &HeaderMap) -> Option<&str> {
    let bearer = single(headers, "authorization")
        .and_then(|h| h.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, value)| value);
    bearer
        .into_iter()
        .chain(single(headers, "x-api-key"))
        .find(|key| crate::is_device_token(key))
}

fn display_name(name: &str) -> String {
    name.trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(64)
        .collect()
}

// The gateway strips two launch identifiers before routing. A paired CLI
// may scope inference, but cannot turn a nested path into an admin request.
fn launch_request(path: &str) -> bool {
    let Some(tail) = path
        .strip_prefix("/l/")
        .and_then(|s| s.splitn(3, '/').nth(2))
    else {
        return false;
    };
    matches!(
        tail.split('/').next(),
        Some(
            "v1" | "p"
                | "messages"
                | "chat"
                | "responses"
                | "models"
                | "user"
                | "claude-desktop"
                | "healthz"
        )
    ) || tail == "api/event_logging/batch"
}

fn public_asset(req: &Request) -> bool {
    let path = req.uri().path();
    matches!(req.method(), &Method::GET | &Method::HEAD)
        && (matches!(path, "/" | "/index.html" | "/favicon.ico")
            || path.strip_prefix("/assets/").is_some_and(|name| {
                !name.is_empty()
                    && !name.starts_with('.')
                    && name
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
            }))
}

fn session_cookie(value: &str, trusted: bool) -> Result<HeaderValue, StatusCode> {
    let mut cookie = format!("{COOKIE}={value}; Path=/; Secure; HttpOnly; SameSite=Strict");
    if value.is_empty() {
        cookie.push_str("; Max-Age=0");
    } else if trusted {
        use std::fmt::Write as _;
        let _ = write!(cookie, "; Max-Age={TRUST_SECONDS}");
    }
    let mut value =
        HeaderValue::from_str(&cookie).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    value.set_sensitive(true);
    Ok(value)
}

async fn json<T: serde::de::DeserializeOwned>(request: Request) -> Result<T, StatusCode> {
    if !single(request.headers(), "content-type")
        .and_then(|s| s.split(';').next())
        .is_some_and(|s| s.trim().eq_ignore_ascii_case("application/json"))
    {
        return Err(StatusCode::UNSUPPORTED_MEDIA_TYPE);
    }
    let bytes = tokio::time::timeout(Duration::from_secs(10), to_bytes(request.into_body(), 2048))
        .await
        .map_err(|_| StatusCode::REQUEST_TIMEOUT)?
        .map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?;
    serde_json::from_slice(&bytes).map_err(|_| StatusCode::BAD_REQUEST)
}

impl Access {
    fn verify(&self, input: &str) -> Result<(), StatusCode> {
        let mut attempts = self
            .attempts
            .lock()
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        if attempts.0.elapsed() >= Duration::from_secs(60) {
            *attempts = (Instant::now(), 0);
        }
        if attempts.1 >= 12 {
            return Err(StatusCode::TOO_MANY_REQUESTS);
        }
        if !constant_time_eq_32(&Sha256::digest(input).into(), &self.key_hash) {
            attempts.1 += 1;
            return Err(StatusCode::UNAUTHORIZED);
        }
        Ok(())
    }

    fn same_origin(&self, req: &Request, cli: bool) -> bool {
        let headers = req.headers();
        if single(headers, "host") != self.origin.strip_prefix("https://")
            || single(headers, "x-forwarded-proto") != Some("https")
        {
            return false;
        }
        if cli {
            return !headers.contains_key(header::ORIGIN)
                && !headers.contains_key("sec-fetch-site")
                && !headers.contains_key(header::COOKIE);
        }
        if headers.contains_key("sec-fetch-site")
            && !matches!(
                single(headers, "sec-fetch-site"),
                Some("same-origin" | "none")
            )
        {
            return false;
        }
        if headers.contains_key(header::ORIGIN)
            || !matches!(req.method(), &Method::GET | &Method::HEAD)
        {
            return single(headers, "origin") == Some(self.origin.as_str());
        }
        true
    }

    async fn account(
        &self,
        req: Request,
        digest: Option<[u8; 32]>,
    ) -> Result<Response, StatusCode> {
        let change = match (req.method(), req.uri().path()) {
            (&Method::GET, "/api/web/session") => {
                return Ok(Json(self.devices.status(digest.as_ref())).into_response());
            }
            (&Method::POST, "/api/web/login") => {
                let login: Login = json(req).await?;
                self.verify(&login.key)?;
                let name = display_name(&login.name);
                Change::Login {
                    name,
                    trust: login.trust,
                }
            }
            (&Method::POST, "/api/web/logout") => Change::Logout,
            _ if !digest.as_ref().is_some_and(|d| self.devices.active(d)) => {
                return Err(StatusCode::UNAUTHORIZED);
            }
            (&Method::POST, "/api/web/trust") => Change::Trust,
            (&Method::POST, "/api/web/revoke") => Change::Revoke(json::<Revoke>(req).await?.id),
            _ => return Err(StatusCode::NOT_FOUND),
        };
        let updated = self
            .devices
            .change(digest, change)
            .await
            .map_err(|err| match err {
                AccessError::Unauthorized => StatusCode::UNAUTHORIZED,
                _ => StatusCode::SERVICE_UNAVAILABLE,
            })?;
        let cookie = match (&updated.status.current, updated.token) {
            (None, _) => Some(session_cookie("", false)?),
            (Some(current), Some(token)) => Some(session_cookie(&token, current.trusted)?),
            _ => None,
        };
        let mut response = Json(updated.status).into_response();
        if let Some(cookie) = cookie {
            response.headers_mut().insert(header::SET_COOKIE, cookie);
        }
        Ok(response)
    }

    async fn dispatch(&self, mut req: Request, next: Next) -> Result<Response, StatusCode> {
        let pairing = req.method() == Method::POST && req.uri().path() == "/api/web/pair";
        let bearer = cli_bearer(req.headers());
        let cli = pairing || bearer.is_some();
        if !self.same_origin(&req, cli)
            || req.uri().query().is_some_and(|q| {
                url::form_urlencoded::parse(q.as_bytes())
                    .any(|(key, _)| key == "api_key" || key == "key")
            })
        {
            return Err(StatusCode::FORBIDDEN);
        }
        if pairing {
            let registration: crate::Pairing = json(req).await?;
            self.verify(&registration.key)?;
            self.devices
                .change(
                    None,
                    Change::Pair {
                        name: display_name(&registration.name),
                        fingerprint: registration.fingerprint,
                    },
                )
                .await
                .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
            return Ok(StatusCode::NO_CONTENT.into_response());
        }
        let digest = match bearer {
            Some(value) => Some(self.devices.cli_digest(&Sha256::digest(value).into())),
            None => token(req.headers()).map(|value| self.devices.digest(value)),
        };
        if req.uri().path().starts_with("/api/web/") {
            if cli {
                if req.method() != Method::POST || req.uri().path() != "/api/web/unpair" {
                    return Err(StatusCode::FORBIDDEN);
                }
                self.devices
                    .change(digest, Change::Logout)
                    .await
                    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
                return Ok(StatusCode::NO_CONTENT.into_response());
            }
            return self.account(req, digest).await;
        }
        for name in [
            "cookie",
            "authorization",
            "x-api-key",
            "x-forwarded-proto",
            "x-forwarded-host",
            "forwarded",
        ] {
            req.headers_mut().remove(name);
        }
        if public_asset(&req) {
            return Ok(next.run(req).await);
        }
        let digest = digest
            .filter(|d| self.devices.active(d))
            .ok_or(StatusCode::UNAUTHORIZED)?;
        let path = req.uri().path();
        if ["/api/admin/", "/api/assistant"]
            .iter()
            .any(|p| path.starts_with(p))
            || (path.starts_with("/mcp") && !cli)
            || (path.starts_with("/l/") && (!cli || !launch_request(path)))
            || (cli && path.starts_with("/api/telemetry/providers/login"))
        {
            return Err(StatusCode::FORBIDDEN);
        }
        // Origin was verified against the external HTTPS authority above. The
        // internal router speaks HTTP and enforces local-only capabilities
        // separately. Never pass a client-selected credential to that router.
        req.headers_mut().remove(header::ORIGIN);
        req.headers_mut().remove("sec-fetch-site");
        if let Some(key) = self.api_key.clone() {
            req.headers_mut().insert("x-api-key", key);
        }
        req.extensions_mut().insert(VerifiedAccess {
            browser: !cli,
            digest,
            devices: Arc::clone(&self.devices),
        });
        let mut response = next.run(req).await;
        response.headers_mut().remove(header::SET_COOKIE);
        if single(response.headers(), "content-type")
            .is_some_and(|s| s.starts_with("text/event-stream"))
        {
            let devices = Arc::clone(&self.devices);
            response = response.map(move |body| {
                Body::from_stream(
                    body.into_data_stream()
                        .take_while(move |_| devices.active(&digest)),
                )
            });
        }
        Ok(response)
    }
}

pub(crate) async fn serve(
    State(WebAccess(access)): State<WebAccess>,
    req: Request,
    next: Next,
) -> Response {
    let mut response = access
        .dispatch(req, next)
        .await
        .unwrap_or_else(IntoResponse::into_response);
    let headers = response.headers_mut();
    headers.remove(header::ACCESS_CONTROL_ALLOW_ORIGIN);
    headers.remove(header::ACCESS_CONTROL_ALLOW_CREDENTIALS);
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(
        "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'"
    ));
    response
}
