//! `/api/proxies`: the saved outbound proxies, which one is the default, the proxy each
//! instance uses, and a reachability test through a proxy.
//!
//! Writes run off the async workers, keep the dashboard same-origin guard and restart the
//! runtimes whose proxy changed. Responses mask passwords and never echo an address back.
#![expect(
    clippy::result_large_err,
    reason = "the handlers' error is the finished HTTP response, returned unchanged"
)]

use std::time::Instant;

use liftgate_provider_http::{
    DefaultHttpTransport, HttpRequestSpec, HttpSseTransport as _, PlatformApiError,
};
use liftgate_provider_registry::{ProviderRegistryError, launch_revision};
use liftgate_types::config::{ProxyId, ProxyUrl};
use liftgate_types::provider::{ProviderId, ProxyChoice};

use super::*;

/// What `POST /api/proxies/test` requests through the proxy: an endpoint made for
/// connectivity checks.
const PROBE_URL: &str = "https://www.gstatic.com/generate_204";

/// Each instance's launch revision before a proxy change.
struct Revisions {
    instances: HashMap<String, String>,
    builtin_agy: Option<String>,
}

fn revisions(registry: &crate::provider_runtime::ProviderRuntimeRegistry) -> Revisions {
    Revisions {
        instances: registry
            .profiles_with_effective_proxy()
            .into_iter()
            .map(|(profile, proxy)| {
                let revision = launch_revision(&profile, proxy.as_ref());
                (profile.id.as_str().to_owned(), revision)
            })
            .collect(),
        builtin_agy: builtin_agy_revision(registry),
    }
}

/// Saves a proxy change with `write`, then brings the running gateway in line with it: the
/// saved default goes to `settings.json` for earlier versions, runtimes whose proxy changed
/// restart at their next request, and HTTP model catalogs are fetched again through the new
/// proxy. Both run in one task of their own, so a client that goes away mid-change cannot leave
/// it saved but not applied.
pub(super) async fn change_proxies<B: AcpBackend, T: Send + 'static>(
    state: &AppState<B>,
    write: impl FnOnce(
        &crate::provider_runtime::ProviderRuntimeRegistry,
    ) -> Result<T, ProviderRegistryError>
    + Send
    + 'static,
) -> Result<T, Response> {
    let state = state.clone();
    tokio::spawn(async move {
        let registry = state.telemetry.provider_registry();
        let before = revisions(&registry);
        let out = write_off_workers(registry, write).await?;
        restart_changed_runtimes(&state, before).await;
        Ok(out)
    })
    .await
    .unwrap_or_else(|_| Err(StatusCode::INTERNAL_SERVER_ERROR.into_response()))
}

async fn restart_changed_runtimes<B: AcpBackend>(state: &AppState<B>, before: Revisions) {
    let registry = state.telemetry.provider_registry();
    let proxies = Arc::clone(&registry);
    let _ = change_settings_off_worker(state, move || {
        let saved_default = proxies.saved_default_proxy();
        let address = saved_default.as_ref().map(ProxyUrl::as_str);
        ((), vec![("agy_proxy", json!(address))])
    })
    .await;
    let profiles = registry.profiles_with_effective_proxy();
    evict_stale_provider_runtimes(state, &registry, &profiles);
    for (profile, proxy) in &profiles {
        let revision = launch_revision(profile, proxy.as_ref());
        if before.instances.get(profile.id.as_str()) == Some(&revision) {
            continue;
        }
        registry.evict_stateful_provider(profile.id.as_str());
        if profile.driver.default_endpoint().is_some() && registry.may_probe_in_background(profile)
        {
            let (registry, id) = (Arc::clone(&registry), profile.id.clone());
            tokio::spawn(async move { registry.refresh_http_catalogs(Some(&id)).await });
        }
    }
    if builtin_agy_revision(&registry) != before.builtin_agy {
        state.evict_agy_sessions(ProviderId::AGY, &state.backend);
    }
    state.telemetry.notify_change();
}

fn bad_request(code: &str, message: &str) -> Response {
    error_response(
        StatusCode::BAD_REQUEST,
        "invalid_request_error",
        code,
        message.to_owned(),
        None,
    )
}

fn parse_proxy_id(raw: &str) -> Result<ProxyId, Response> {
    ProxyId::try_new(raw).map_err(|_| invalid_id_response("proxy"))
}

/// The address may hold a password, so a refusal never repeats it.
fn parse_proxy_url(raw: &str) -> Result<ProxyUrl, Response> {
    ProxyUrl::try_new(raw).map_err(|_| {
        bad_request(
            "invalid_proxy",
            "expected an http(s) or socks5 URL, host:port, or a port",
        )
    })
}

/// The proxy the gateway's host uses (environment or OS settings).
async fn system_proxy() -> Option<ProxyUrl> {
    tokio::task::spawn_blocking(crate::platform::detect_system_proxy_url)
        .await
        .ok()
        .flatten()
        .and_then(|raw| ProxyUrl::try_new(raw).ok())
}

/// The saved proxies, plus the host's system proxy (masked) to offer saving it.
async fn overview<B: AcpBackend>(state: &AppState<B>) -> Response {
    let mut body = json!(state.telemetry.provider_registry().proxy_overview());
    let system = system_proxy()
        .await
        .map(|url| url.redacted_display().into_owned());
    if let Some(obj) = body.as_object_mut() {
        obj.insert("system_proxy".to_owned(), json!(system));
    }
    Json(body).into_response()
}

/// `GET /api/proxies`
pub(super) async fn handle_get_proxies<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    // Proxy hosts and user names are private: only the dashboard's own pages read them.
    guard(&state, &headers, true)?;
    Ok(overview(&state).await)
}

#[derive(Deserialize)]
struct NewProxy {
    /// Made from `name` when absent.
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: String,
    url: String,
}

/// `POST /api/proxies`
pub(super) async fn handle_create_proxy<B: AcpBackend>(
    State(state): State<AppState<B>>,
    req: Request,
) -> Result<Response, Response> {
    let (_, body): (_, NewProxy) = write_json(&state, req).await?;
    let id = body.id.as_deref().map(parse_proxy_id).transpose()?;
    let mut url = parse_proxy_url(&body.url)?;
    // The overview shows the system proxy masked: saving that mask saves the proxy itself.
    if url.has_credentials()
        && url.redacted_display() == url.as_str()
        && let Some(system) = system_proxy().await
        && system.redacted_display() == url.as_str()
    {
        url = system;
    }
    change_proxies(&state, move |r| r.create_proxy(id, &body.name, url)).await?;
    Ok(overview(&state).await)
}

#[derive(Deserialize)]
struct ProxyEdit {
    #[serde(default)]
    name: Option<String>,
    /// The masked address sent back unchanged keeps the stored credentials.
    #[serde(default)]
    url: Option<String>,
}

/// `PUT /api/proxies/{proxy_id}`
pub(super) async fn handle_update_proxy<B: AcpBackend>(
    State(state): State<AppState<B>>,
    Path(raw_id): Path<String>,
    req: Request,
) -> Result<Response, Response> {
    let (_, body): (_, ProxyEdit) = write_json(&state, req).await?;
    let id = parse_proxy_id(&raw_id)?;
    let url = body.url.as_deref().map(parse_proxy_url).transpose()?;
    change_proxies(&state, move |r| {
        r.update_proxy(&id, body.name.as_deref(), url)
    })
    .await?;
    Ok(overview(&state).await)
}

/// `DELETE /api/proxies/{proxy_id}`: refused while instances use it, unless `force=true` moves
/// them to the default proxy.
pub(super) async fn handle_delete_proxy<B: AcpBackend>(
    State(state): State<AppState<B>>,
    Path(raw_id): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, Response> {
    guard(&state, &headers, true)?;
    let id = parse_proxy_id(&raw_id)?;
    let force =
        query_param(&uri, "force").is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    change_proxies(&state, move |r| r.remove_proxy(&id, force)).await?;
    Ok(overview(&state).await)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DefaultProxy {
    /// A saved proxy's ID; `null` leaves no default. Required, so that a misspelled body never
    /// clears the default.
    #[serde(deserialize_with = "Option::deserialize")]
    proxy_id: Option<String>,
}

/// `PUT /api/proxies/default`
pub(super) async fn handle_set_default_proxy<B: AcpBackend>(
    State(state): State<AppState<B>>,
    req: Request,
) -> Result<Response, Response> {
    let (_, body): (_, DefaultProxy) = write_json(&state, req).await?;
    let id = body.proxy_id.as_deref().map(parse_proxy_id).transpose()?;
    change_proxies(&state, move |r| r.set_default_proxy_id(id.as_ref())).await?;
    Ok(overview(&state).await)
}

#[derive(Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
enum InstanceProxy {
    Default,
    Direct,
    Saved {
        proxy_id: String,
    },
    /// The instance's masked address sent back unchanged keeps its credentials.
    Url {
        url: String,
    },
}

/// `PUT /api/proxies/providers/{provider_id}`
pub(super) async fn handle_set_provider_proxy<B: AcpBackend>(
    State(state): State<AppState<B>>,
    Path(raw_id): Path<String>,
    req: Request,
) -> Result<Response, Response> {
    let (_, body): (_, InstanceProxy) = write_json(&state, req).await?;
    let id = ProviderId::try_new(raw_id.trim()).map_err(|_| invalid_provider_id_response())?;
    let choice = match body {
        InstanceProxy::Default => ProxyChoice::Default,
        InstanceProxy::Direct => ProxyChoice::Direct,
        InstanceProxy::Saved { proxy_id } => ProxyChoice::Saved(parse_proxy_id(&proxy_id)?),
        InstanceProxy::Url { url } => ProxyChoice::Url(parse_proxy_url(&url)?),
    };
    change_proxies(&state, move |r| r.set_provider_proxy(&id, choice)).await?;
    Ok(overview(&state).await)
}

#[derive(Deserialize)]
struct ProxyTest {
    /// A saved proxy, or the one being edited when `url` is its masked address.
    #[serde(default)]
    proxy_id: Option<String>,
    #[serde(default)]
    url: Option<String>,
}

/// `POST /api/proxies/test`: whether a request through the proxy reaches the internet. Failures
/// come back as `timeout`, `unreachable` or `upstream_error`, never as the transport's text.
pub(super) async fn handle_test_proxy<B: AcpBackend>(
    State(state): State<AppState<B>>,
    req: Request,
) -> Result<Response, Response> {
    let (_, body): (_, ProxyTest) = write_json(&state, req).await?;
    let registry = state.telemetry.provider_registry();
    let saved = match body.proxy_id.as_deref() {
        None => None,
        Some(raw) => {
            let id = parse_proxy_id(raw)?;
            Some(registry.proxy_url(&id).ok_or_else(|| {
                GatewayError::NotFound {
                    resource: format!("proxy:{id}"),
                }
                .into_openai_response()
            })?)
        }
    };
    let typed = body
        .url
        .as_deref()
        .map(str::trim)
        .filter(|raw| !raw.is_empty())
        .map(parse_proxy_url)
        .transpose()?;
    let proxy = match (saved, typed) {
        // A masked password is tested only against the address it belongs to.
        (Some(stored), Some(edited)) => stored.edited_to(edited).map_err(|_| {
            bad_request(
                "proxy_password_masked",
                "type the password again for a new address",
            )
        })?,
        (Some(proxy), None) | (None, Some(proxy)) => proxy,
        (None, None) => return Err(bad_request("missing_proxy", "send `proxy_id` or `url`")),
    };
    let started = Instant::now();
    let head = DefaultHttpTransport
        .send_head(HttpRequestSpec {
            method: "HEAD",
            url: PROBE_URL.to_owned(),
            headers: Vec::new(),
            body: None,
            proxy: Some(proxy),
            force_direct_proxy: false,
            connect_timeout: Duration::from_secs(5),
            total_timeout: Duration::from_secs(8),
        })
        .await;
    let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let (status, error) = match head {
        Ok(head) if head.status < 500 => (Some(head.status), None),
        Ok(head) => (Some(head.status), Some("upstream_error")),
        Err(PlatformApiError::Timeout { .. }) => (None, Some("timeout")),
        Err(_) => (None, Some("unreachable")),
    };
    Ok(Json(json!({
        "ok": error.is_none(),
        "status": status,
        "latency_ms": latency_ms,
        "error": error,
    }))
    .into_response())
}
