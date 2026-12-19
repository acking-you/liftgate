//! Authenticated loopback origin for one running Codex App profile. The
//! App Server caches a provider on each open thread, so a TOML rewrite alone
//! would leave those threads using the old gateway.
#[cfg(unix)]
pub mod app_server;
mod transport;
pub use transport::{SshTarget, connect};

use std::{
    convert::Infallible,
    io,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::Duration,
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use http_body_util::{Either, Empty};
use hyper::{
    Method, Request, Response, StatusCode,
    body::{Bytes, Incoming},
    header::{self, HeaderMap, HeaderValue},
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use liftgate_remotes::Profile;
use liftgate_state_file::{StateFileError, read_json_bounded, write_json_private};
use liftgate_types::provider::ProviderId;
use serde::{Deserialize, Serialize};
use tokio::{net::TcpListener, task::JoinSet, time::timeout};
use tokio_util::task::AbortOnDropHandle;

const MAX_CONNECTIONS: usize = 64;

/// Stored only in the launcher's private, short-lived state file. Never add a
/// Debug implementation that can print the App or upstream bearer.
#[derive(Serialize, Deserialize)]
pub struct Route {
    pub session_id: String,
    pub port: u16,
    pub app_token: String,
    pub upstream: Profile,
    pub ssh: Option<SshTarget>,
    pub launch: String,
    pub provider: Option<String>,
    /// An explicit selection for image requests only. A pinned turn always keeps its owner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_provider: Option<String>,
    pub model: String,
    /// Rebuild the same default Effort after --restart-app, even though
    /// the official model slug intentionally lacks the effort suffix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_bin: Option<PathBuf>,
    pub tool_mode: String,
    pub no_bypass: bool,
    #[serde(default)]
    pub approve_for_me: bool,
}

impl Route {
    pub fn load(journal: &Path) -> Result<Option<Self>, StateFileError> {
        read_json_bounded(&journal.with_extension("route"), 64 * 1024)
    }

    pub fn save(&self, journal: &Path) -> Result<(), StateFileError> {
        write_json_private(&journal.with_extension("route"), self)
    }

    #[must_use]
    pub fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    #[must_use]
    pub fn destination(&self) -> String {
        match &self.ssh {
            Some(ssh) => format!("ssh://{}", ssh.host),
            None => self.upstream.endpoint.base_url().to_owned(),
        }
    }
}

pub fn app_token() -> io::Result<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| io::Error::other("could not generate App key"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

type Reply = Response<Either<Incoming, Empty<Bytes>>>;
type Driver = OnceLock<AbortOnDropHandle<()>>;

enum Owner {
    Desktop(PathBuf, String),
    Task(Box<Route>, ProviderId),
}

/// A dedicated local origin for a single worker. It has a fresh key and
/// never follows a desktop switch. Drop after the last tool round.
pub struct Pinned {
    pub port: u16,
    pub token: String,
    _task: AbortOnDropHandle<io::Result<()>>,
}

impl Route {
    pub async fn pin(mut self, provider: &str) -> io::Result<Pinned> {
        let instance = ProviderId::try_new(provider)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid model owner"))?;
        if instance.as_str() != provider {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "noncanonical model owner",
            ));
        }
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
        self.port = listener.local_addr()?.port();
        self.app_token = app_token()?;
        Ok(Pinned {
            port: self.port,
            token: self.app_token.clone(),
            _task: AbortOnDropHandle::new(tokio::spawn(serve_inner(
                listener,
                Owner::Task(Box::new(self), instance),
            ))),
        })
    }
}

/// One request per connection. A switch replaces the desktop route atomically.
/// An in-flight request keeps its original upstream and is never replayed.
pub async fn serve(listener: TcpListener, journal: PathBuf, session_id: String) -> io::Result<()> {
    serve_inner(listener, Owner::Desktop(journal, session_id)).await
}

async fn serve_inner(listener: TcpListener, owner: Owner) -> io::Result<()> {
    let owner = Arc::new(owner);
    let mut clients = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept(), if clients.len() < MAX_CONNECTIONS => {
                let (stream, _) = accepted?;
                let owner = Arc::clone(&owner);
                clients.spawn(async move {
                    let driver = Driver::new();
                    let service = service_fn(|request| async {
                        let reply = forward(request, &owner, &driver).await
                            .unwrap_or_else(|status| {
                                let mut res = Response::new(Either::Right(Empty::new()));
                                *res.status_mut() = status;
                                res
                            });
                        Ok::<_, Infallible>(reply)
                    });
                    // Dropping the client connection aborts its HTTP driver
                    // and releases the tunnel, including during an SSE stream.
                    let _ = hyper::server::conn::http1::Builder::new()
                        .keep_alive(false)
                        .timer(TokioTimer::new())
                        .header_read_timeout(Duration::from_secs(10))
                        .serve_connection(TokioIo::new(stream), service).await;
                });
            }
            _ = clients.join_next(), if !clients.is_empty() => {}
        }
    }
}

fn strip_hop_headers(headers: &mut HeaderMap) {
    let names: Vec<_> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|s| header::HeaderName::from_bytes(s.trim().as_bytes()).ok())
        .collect();
    for name in names {
        headers.remove(name);
    }
    for name in [
        "connection",
        "keep-alive",
        "proxy-authenticate",
        "proxy-authorization",
        "proxy-connection",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
        "cookie",
        "set-cookie",
        "authorization",
        "x-api-key",
        "forwarded",
        "x-forwarded-for",
        "x-forwarded-host",
        "x-forwarded-proto",
        "x-liftgate-provider",
        "x-liftgate-optimization",
        "x-liftgate-launch",
    ] {
        headers.remove(name);
    }
}

fn prepare(
    request: &mut Request<Incoming>,
    route: &Route,
    selected: Option<&ProviderId>,
) -> Result<(), StatusCode> {
    let token = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.as_bytes().strip_prefix(b"Bearer "))
        .ok_or(StatusCode::UNAUTHORIZED)?;
    if route.app_token.is_empty()
        || !constant_time_eq::constant_time_eq(token, route.app_token.as_bytes())
    {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let path = request.uri().path();
    let prefix = match (request.method(), path) {
        (&Method::GET, "/v1/responses") if request.headers().contains_key(header::UPGRADE) => {
            return Err(StatusCode::UPGRADE_REQUIRED);
        }
        (&Method::GET, "/api/sessions/self" | "/healthz") => String::new(),
        (&Method::GET, "/v1/models" | "/v1/codex-models" | "/v1/images/models")
        | (&Method::POST, "/v1/responses" | "/v1/responses/compact" | "/v1/images/generations") => {
            let mut prefix = format!("/l/{}", route.launch);
            let provider = if path.starts_with("/v1/images/") && selected.is_none() {
                route.image_provider.as_ref().or(route.provider.as_ref())
            } else {
                route.provider.as_ref()
            };
            if let Some(spec) = provider {
                prefix.push_str("/p/");
                prefix.push_str(spec);
            }
            if (request.method() == Method::POST || path == "/v1/images/models")
                && let Some(instance) = selected
            {
                // An older gateway must fail closed instead of silently
                // ignoring a new header and invoking a different provider.
                prefix.push_str("/delegate/");
                prefix.push_str(instance.as_str());
            }
            prefix
        }
        _ => return Err(StatusCode::NOT_FOUND),
    };
    let tail = request
        .uri()
        .path_and_query()
        .ok_or(StatusCode::BAD_REQUEST)?;
    *request.uri_mut() = format!("{prefix}{tail}")
        .parse()
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    let headers = request.headers_mut();
    strip_hop_headers(headers);
    let value = |s: &str| HeaderValue::from_str(s).map_err(|_| StatusCode::BAD_GATEWAY);
    headers.insert(header::HOST, value(route.upstream.endpoint.host_header())?);
    headers.insert(header::CONNECTION, HeaderValue::from_static("close"));
    headers.insert("x-liftgate-launch", value(&route.launch)?);
    if let Some(key) = &route.upstream.credential {
        let mut auth = value(&format!("Bearer {key}"))?;
        auth.set_sensitive(true);
        headers.insert(header::AUTHORIZATION, auth);
    }
    Ok(())
}

async fn forward(
    mut request: Request<Incoming>,
    owner: &Owner,
    driver: &Driver,
) -> Result<Reply, StatusCode> {
    let loaded;
    let (route, selected) = match owner {
        Owner::Desktop(journal, session_id) => {
            loaded = Route::load(journal)
                .ok()
                .flatten()
                .filter(|r| &r.session_id == session_id)
                .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
            (&loaded, None)
        }
        Owner::Task(route, provider) => (route.as_ref(), Some(provider)),
    };
    prepare(&mut request, route, selected)?;
    let (stream, tunnel) = timeout(
        Duration::from_secs(12),
        connect(&route.upstream.endpoint, route.ssh.as_ref()),
    )
    .await
    .map_err(|_| StatusCode::GATEWAY_TIMEOUT)?
    .map_err(|_| StatusCode::BAD_GATEWAY)?;
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY)?;
    driver
        .set(AbortOnDropHandle::new(tokio::spawn(async move {
            let _tunnel = tunnel;
            let _ = conn.await;
        })))
        .map_err(|_| StatusCode::BAD_GATEWAY)?;
    let mut response = timeout(Duration::from_secs(600), sender.send_request(request))
        .await
        .map_err(|_| StatusCode::GATEWAY_TIMEOUT)?
        .map_err(|_| StatusCode::BAD_GATEWAY)?;
    if response.status().is_redirection() || response.status() == StatusCode::SWITCHING_PROTOCOLS {
        return Err(StatusCode::BAD_GATEWAY);
    }
    strip_hop_headers(response.headers_mut());
    Ok(response.map(Either::Left))
}

#[cfg(test)]
mod tests;
