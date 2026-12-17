use super::*;
use axum::{
    body::{Body, to_bytes},
    extract::Request,
    http::{StatusCode, header},
    response::Response,
    routing::get,
};
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

const HOST: &str = "192.0.2.7";
const ORIGIN: &str = "https://192.0.2.7";

struct Fixture(std::path::PathBuf);

impl Fixture {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("liftgate-browser-{}", Uuid::new_v4())))
    }

    fn router(&self) -> Router {
        let api = Router::new()
            .route(
                "/api/private",
                get(|req: Request| async move {
                    assert!(
                        req.extensions()
                            .get::<VerifiedAccess>()
                            .is_some_and(VerifiedAccess::is_browser)
                    );
                    assert_eq!(req.headers()["x-api-key"], "fixture");
                    assert!(!req.headers().contains_key(header::COOKIE));
                    StatusCode::NO_CONTENT
                }),
            )
            .route(
                "/l/codex/launch/v1/models",
                get(|req: Request| async move {
                    assert!(
                        req.extensions()
                            .get::<VerifiedAccess>()
                            .is_some_and(|access| !access.is_browser())
                    );
                    assert_eq!(req.headers()["x-api-key"], "fixture");
                    assert!(!req.headers().contains_key(header::AUTHORIZATION));
                    StatusCode::NO_CONTENT
                }),
            );
        WebAccess::open(&self.0, ORIGIN, Some("fixture"))
            .unwrap()
            .protect(api)
    }

    fn login(&self, trust: bool) -> Request {
        let key = key::load_or_create(&self.0.join(DIRECTORY)).unwrap();
        request(
            "/api/web/login",
            "",
            Some(json!({"key":key, "trust":trust, "name":"test"})),
        )
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn request(path: &str, cookie: &str, body: Option<Value>) -> Request {
    Request::builder()
        .uri(path)
        .method(if body.is_some() { "POST" } else { "GET" })
        .header("host", HOST)
        .header("x-forwarded-proto", "https")
        .header("origin", ORIGIN)
        .header("content-type", "application/json")
        .header("cookie", cookie)
        .body(body.map_or_else(Body::empty, |v| Body::from(v.to_string())))
        .unwrap()
}

async fn send(app: &Router, request: Request) -> Response {
    app.clone().oneshot(request).await.unwrap()
}

fn cookie(response: &Response) -> String {
    response.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned()
}

async fn status(response: Response) -> Value {
    serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap()
}

#[tokio::test]
async fn remote_requires_tls_same_origin_and_a_machine_key_before_any_gateway_route() {
    let local = "127.0.0.1:8787".parse().unwrap();
    let public = "0.0.0.0:8787".parse().unwrap();
    assert!(configure(public, &mut None, &mut None, false).is_err());
    assert!(configure(local, &mut Some(public), &mut Some(ORIGIN.to_owned()), true).is_err());
    for value in [
        "http://example.com",
        "https://x@example.com",
        "https://example.com/path",
    ] {
        assert!(configure(local, &mut None, &mut Some(value.into()), false).is_err());
    }
    let host = Fixture::new();
    let app = host.router();
    let denied = StatusCode::FORBIDDEN;
    for (name, value) in [
        ("host", "other.test"),
        ("origin", "http://192.0.2.7"),
        ("sec-fetch-site", "cross-site"),
        ("x-forwarded-proto", "http"),
    ] {
        let mut req = host.login(false);
        req.headers_mut()
            .insert(name, HeaderValue::from_static(value));
        assert_eq!(send(&app, req).await.status(), denied);
    }
    let mut missing = host.login(false);
    missing.headers_mut().remove(header::ORIGIN);
    assert_eq!(send(&app, missing).await.status(), denied);
    let mut wrong = request("/api/private", "", None);
    wrong
        .headers_mut()
        .insert("x-api-key", HeaderValue::from_static("fixture"));
    assert_eq!(send(&app, wrong).await.status(), StatusCode::UNAUTHORIZED);
    for path in [
        "/api/telemetry/events",
        "/l/agent/session/v1/models",
        "/v1/messages",
    ] {
        assert_eq!(
            send(&app, request(path, "", None)).await.status(),
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        send(&app, request("/v1/models?api_key=fixture", "", None))
            .await
            .status(),
        denied
    );
    let session = send(&app, request("/api/web/session", "", None)).await;
    assert_eq!(
        status(session).await,
        json!({"mode":"remote","cli_pairing":true,"current":null,"devices":[]})
    );
    for attempt in 0..13 {
        let res = send(
            &app,
            request("/api/web/login", "", Some(json!({"key":"wrong"}))),
        )
        .await;
        assert_eq!(
            res.status(),
            if attempt == 12 {
                StatusCode::TOO_MANY_REQUESTS
            } else {
                StatusCode::UNAUTHORIZED
            }
        );
        assert!(!res.headers().contains_key(header::SET_COOKIE));
    }
}

#[tokio::test]
async fn trust_rotates_session_only_hashed_trusted_tokens_survive_and_revocation_is_durable() {
    let host = Fixture::new();
    let app = host.router();
    assert!(rotate_key(&host.0).is_err());
    let login = send(&app, host.login(false)).await;
    let temporary = cookie(&login);
    assert!(
        !login.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .contains("Max-Age")
    );
    let trusted = send(&app, request("/api/web/trust", &temporary, Some(json!({})))).await;
    let persistent = cookie(&trusted);
    assert_ne!(persistent, temporary);
    let set = trusted.headers()[header::SET_COOKIE].to_str().unwrap();
    for part in [
        "__Host-",
        "SameSite=Strict",
        "Secure",
        "HttpOnly",
        "Path=/",
        "Max-Age=2592000",
    ] {
        assert!(set.contains(part));
    }
    let trusted_id = status(trusted).await["current"]["id"].clone();
    let other = cookie(&send(&app, host.login(false)).await);
    let saved = std::fs::read_to_string(host.0.join(DIRECTORY).join(DEVICES)).unwrap();
    assert!(!saved.contains(persistent.split_once('=').unwrap().1));
    assert_eq!(serde_json::from_str::<Vec<Value>>(&saved).unwrap().len(), 1);
    drop(app);

    let app = host.router();
    for stale in [&temporary, &other] {
        assert_eq!(
            send(&app, request("/api/private", stale, None))
                .await
                .status(),
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        send(&app, request("/api/private", &persistent, None))
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let second = cookie(&send(&app, host.login(true)).await);
    let revoke = send(
        &app,
        request("/api/web/revoke", &second, Some(json!({"id":trusted_id}))),
    )
    .await;
    assert_eq!(revoke.status(), StatusCode::OK);
    drop(app);
    let app = host.router();
    assert_eq!(
        send(&app, request("/api/private", &persistent, None))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let bye = send(&app, request("/api/web/logout", &second, Some(json!({})))).await;
    assert!(
        bye.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .contains("Max-Age=0")
    );
    assert_eq!(
        send(&app, request("/api/private", &second, None))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let old_login = host.login(false);
    drop(app);
    rotate_key(&host.0).unwrap();
    assert_eq!(
        send(&host.router(), old_login).await.status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn paired_harness_credentials_are_separate_from_browser_sessions_and_revocable() {
    let host = Fixture::new();
    let app = host.router();
    let login = send(&app, host.login(true)).await;
    let browser = cookie(&login);
    let key = key::load_or_create(&host.0.join(DIRECTORY)).unwrap();
    let (pairing, token) = Pairing::new(key, "CLI".to_owned()).unwrap();
    let make_pair = || request("/api/web/pair", "", Some(json!(pairing)));
    let cli = |mut req: Request| {
        req.headers_mut().remove(header::ORIGIN);
        req.headers_mut().remove(header::COOKIE);
        req
    };
    assert_eq!(
        send(&app, make_pair()).await.status(),
        StatusCode::FORBIDDEN
    );
    let paired = send(&app, cli(make_pair())).await;
    assert_eq!(paired.status(), StatusCode::NO_CONTENT);
    assert!(!paired.headers().contains_key(header::SET_COOKIE));
    let stored = std::fs::read_to_string(host.0.join(DIRECTORY).join(DEVICES)).unwrap();
    assert!(!stored.contains(&token));
    let as_cli = |path, body| {
        let mut req = cli(request(path, "", body));
        req.headers_mut().insert(
            header::AUTHORIZATION,
            format!("Bearer {token}").parse().unwrap(),
        );
        req
    };
    let endpoint = "/l/codex/launch/v1/models";
    assert_eq!(
        send(&app, as_cli(endpoint, None)).await.status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        send(&app, request(endpoint, &browser, None)).await.status(),
        StatusCode::FORBIDDEN
    );
    for path in [
        "/api/web/session",
        "/api/telemetry/providers/login",
        "/l/codex/launch/api/admin/shutdown",
    ] {
        assert_eq!(
            send(&app, as_cli(path, None)).await.status(),
            StatusCode::FORBIDDEN
        );
    }
    drop(app);
    let app = host.router();
    let mut req = cli(request(endpoint, "", None));
    req.headers_mut()
        .insert("x-api-key", token.parse().unwrap());
    assert_eq!(send(&app, req).await.status(), StatusCode::NO_CONTENT);
    let session = || request("/api/web/session", &browser, None);
    let list = status(send(&app, session()).await).await;
    let id = list["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["cli"] == true)
        .unwrap()["id"]
        .clone();
    let remove = request("/api/web/revoke", &browser, Some(json!({"id": id})));
    assert_eq!(send(&app, remove).await.status(), StatusCode::OK);
    assert_eq!(
        send(&app, as_cli(endpoint, None)).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(&app, cli(make_pair())).await.status(),
        StatusCode::NO_CONTENT
    );
    let logout = as_cli("/api/web/unpair", Some(json!({})));
    assert_eq!(send(&app, logout).await.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        send(&app, as_cli(endpoint, None)).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        status(send(&app, session()).await).await["devices"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}
