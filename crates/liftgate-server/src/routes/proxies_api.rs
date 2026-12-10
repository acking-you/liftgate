//! `/api/proxies`: multi-proxy management, default outbound proxy selection, SSRF-safe connectivity
//! probing, and per-provider-instance proxy assignments.
//!
//! All mutations run off the async worker threads (`proxies.json` / `providers.json` / `settings.json`),
//! enforce the dashboard same-origin guard, evict stale provider runtimes whose effective proxy
//! changed, and redact embedded proxy credentials before returning JSON.
#![expect(
    clippy::result_large_err,
    reason = "the handlers' error is the finished HTTP response, returned unchanged"
)]

use std::time::Instant;

use liftgate_provider_http::{DefaultHttpTransport, HttpRequestSpec, HttpSseTransport as _};
use liftgate_provider_registry::{
    InstanceProxyAssignment, ProviderRegistryError, ProxyUpsertInput, launch_revision,
};
use liftgate_types::{
    config::{ProxyId, ProxyUrl},
    provider::ProviderId,
};

use super::*;

pub(super) struct PreProxyRevisions {
    revisions: HashMap<String, String>,
    builtin_agy_rev: Option<String>,
}

pub(super) fn snapshot_provider_revisions(
    registry: &crate::provider_runtime::ProviderRuntimeRegistry,
) -> PreProxyRevisions {
    let revisions = registry
        .profiles_with_effective_proxy()
        .into_iter()
        .map(|(profile, proxy)| {
            let rev = launch_revision(&profile, proxy.as_ref());
            (profile.id.as_str().to_owned(), rev)
        })
        .collect();
    PreProxyRevisions {
        revisions,
        builtin_agy_rev: builtin_agy_revision(registry),
    }
}

/// Synchronizes `agy_proxy` in `settings.json` (and sibling `daemon.json`), evicts any `agy` or
/// stateful CLI sessions whose effective proxy changed, refreshes affected HTTP provider catalogs,
/// and notifies dashboard SSE subscribers.
pub(super) async fn reconcile_runtimes_after_proxy_mutation<B: AcpBackend>(
    state: &AppState<B>,
    prev: PreProxyRevisions,
) {
    let registry = state.telemetry.provider_registry();
    let default_proxy = registry.default_proxy();
    persist_settings_fields(
        state,
        vec![(
            "agy_proxy",
            json!(default_proxy.as_ref().map(ProxyUrl::as_str)),
        )],
    )
    .await;

    let profiles = registry.profiles_with_effective_proxy();
    evict_stale_provider_runtimes(state, &registry, &profiles);

    for (profile, proxy) in &profiles {
        let next_rev = launch_revision(profile, proxy.as_ref());
        if prev.revisions.get(profile.id.as_str()) != Some(&next_rev) {
            registry.evict_stateful_provider(profile.id.as_str());
            if profile.driver.default_endpoint().is_some() && profile.enabled {
                let refresh_reg = Arc::clone(&registry);
                let refresh_id = profile.id.clone();
                tokio::spawn(async move {
                    refresh_reg.refresh_http_catalogs(Some(&refresh_id)).await;
                });
            }
        }
    }

    if builtin_agy_revision(&registry) != prev.builtin_agy_rev {
        state
            .pool
            .evict_provider_sessions(ProviderId::AGY, &*state.backend);
    }

    state.telemetry.notify_change();
}

fn redact_ambient_proxy(raw: Option<String>) -> Option<String> {
    raw.map(|s| match ProxyUrl::try_new(&s) {
        Ok(parsed) => parsed.redacted_display().into_owned(),
        Err(_) => s,
    })
}

fn proxy_overview_json(registry: &crate::provider_runtime::ProviderRuntimeRegistry) -> Value {
    let mut body = serde_json::to_value(registry.proxy_overview()).unwrap_or_else(|_| json!({}));
    if let Some(obj) = body.as_object_mut() {
        obj.insert(
            "ambient_system_proxy".to_owned(),
            json!(redact_ambient_proxy(
                crate::platform::detect_system_proxy_url()
            )),
        );
    }
    body
}

fn invalid_proxy_url_response() -> Response {
    error_response(
        StatusCode::BAD_REQUEST,
        "invalid_request_error",
        "invalid_proxy",
        "expected an http(s) or socks5 URL, host:port, or port".to_owned(),
        None,
    )
}

/// `GET /api/proxies`
pub(super) async fn handle_get_proxies<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    guard(&state, &headers, false)?;
    let registry = state.telemetry.provider_registry();
    Ok(Json(proxy_overview_json(&registry)).into_response())
}

#[derive(Deserialize)]
struct UpsertProxyBody {
    id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    create: bool,
    #[serde(default)]
    set_default: Option<bool>,
}

/// `POST /api/proxies`
pub(super) async fn handle_upsert_proxy<B: AcpBackend>(
    State(state): State<AppState<B>>,
    http_req: Request,
) -> Result<Response, Response> {
    let (_, body): (_, UpsertProxyBody) = write_json(&state, http_req).await?;
    let id = ProxyId::try_new(body.id.trim()).map_err(|_| invalid_id_response("proxy"))?;
    let registry = state.telemetry.provider_registry();
    let prev = snapshot_provider_revisions(&registry);
    let input = ProxyUpsertInput {
        id: id.clone(),
        name: body.name,
        url: body.url,
        note: body.note,
    };
    let create_only = body.create;
    let set_default = body.set_default;
    let saved = write_off_workers(Arc::clone(&registry), move |r| {
        r.upsert_proxy_entry(input, create_only, set_default)
    })
    .await?;
    if !saved {
        return Err(error_response(
            StatusCode::CONFLICT,
            "invalid_request_error",
            "proxy_exists",
            format!("proxy ID `{id}` already exists"),
            None,
        ));
    }
    reconcile_runtimes_after_proxy_mutation(&state, prev).await;
    Ok(Json(proxy_overview_json(&registry)).into_response())
}

#[derive(Deserialize)]
struct SetDefaultProxyBody {
    /// A saved proxy's id, or `null` for no default proxy. A string is always an id, never a
    /// keyword, and the key is required, so that an empty body never clears the default.
    #[serde(deserialize_with = "Option::deserialize")]
    proxy_id: Option<String>,
}

/// `PUT /api/proxies/default`
pub(super) async fn handle_set_default_proxy<B: AcpBackend>(
    State(state): State<AppState<B>>,
    http_req: Request,
) -> Result<Response, Response> {
    let (_, body): (_, SetDefaultProxyBody) = write_json(&state, http_req).await?;
    let target = body
        .proxy_id
        .map(ProxyId::try_new)
        .transpose()
        .map_err(|_| invalid_id_response("proxy"))?;
    let registry = state.telemetry.provider_registry();
    let prev = snapshot_provider_revisions(&registry);
    write_off_workers(Arc::clone(&registry), move |r| {
        r.set_default_proxy_id(target.as_ref())
    })
    .await?;
    reconcile_runtimes_after_proxy_mutation(&state, prev).await;
    Ok(Json(proxy_overview_json(&registry)).into_response())
}

/// `DELETE /api/proxies/{proxy_id}`
pub(super) async fn handle_delete_proxy<B: AcpBackend>(
    State(state): State<AppState<B>>,
    Path(raw_id): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, Response> {
    guard(&state, &headers, true)?;
    let id = ProxyId::try_new(raw_id.trim()).map_err(|_| invalid_id_response("proxy"))?;
    let force =
        query_param(&uri, "force").is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let registry = state.telemetry.provider_registry();
    let prev = snapshot_provider_revisions(&registry);
    let writer = Arc::clone(&registry);
    let target = id.clone();
    let outcome = tokio::task::spawn_blocking(move || writer.remove_proxy_entry(&target, force))
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())?;
    let removed = match outcome {
        Ok(removed) => removed,
        Err(ProviderRegistryError::ProxyInUse {
            proxy_id,
            providers,
        }) => {
            return Err(error_response(
                StatusCode::CONFLICT,
                "invalid_request_error",
                "proxy_in_use",
                format!(
                    "proxy `{proxy_id}` is bound to provider instance(s): {}; pass `force=true` to reset them to follow default",
                    providers.join(", ")
                ),
                Some(("providers", json!(providers))),
            ));
        }
        Err(other) => return Err(registry_error_response(other)),
    };
    if !removed {
        return Err(GatewayError::NotFound {
            resource: format!("proxy:{id}"),
        }
        .into_openai_response());
    }
    reconcile_runtimes_after_proxy_mutation(&state, prev).await;
    Ok(Json(proxy_overview_json(&registry)).into_response())
}

#[derive(Deserialize)]
struct SetProviderProxyBody {
    mode: String,
    #[serde(default)]
    proxy_id: Option<String>,
    #[serde(default)]
    url: Option<String>,
}

/// `PUT /api/proxies/providers/{provider_id}`
pub(super) async fn handle_set_provider_proxy<B: AcpBackend>(
    State(state): State<AppState<B>>,
    Path(raw_provider_id): Path<String>,
    http_req: Request,
) -> Result<Response, Response> {
    let (_, body): (_, SetProviderProxyBody) = write_json(&state, http_req).await?;
    let provider_id =
        ProviderId::try_new(raw_provider_id.trim()).map_err(|_| invalid_provider_id_response())?;
    let assignment = match body.mode.trim().to_ascii_lowercase().as_str() {
        "default" | "inherit" => InstanceProxyAssignment::Default,
        "direct" | "off" | "none" => InstanceProxyAssignment::Direct,
        "named" => {
            let raw_pid = body
                .proxy_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    error_response(
                        StatusCode::BAD_REQUEST,
                        "invalid_request_error",
                        "missing_proxy_id",
                        "`proxy_id` is required when `mode` is `named`".to_owned(),
                        None,
                    )
                })?;
            let pid = ProxyId::try_new(raw_pid).map_err(|_| invalid_id_response("proxy"))?;
            InstanceProxyAssignment::Named(pid)
        }
        "custom" => {
            let raw_url = body
                .url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    error_response(
                        StatusCode::BAD_REQUEST,
                        "invalid_request_error",
                        "missing_proxy_url",
                        "`url` is required when `mode` is `custom`".to_owned(),
                        None,
                    )
                })?;
            let px = ProxyUrl::try_new(raw_url).map_err(|_| invalid_proxy_url_response())?;
            InstanceProxyAssignment::Custom(px)
        }
        _ => {
            return Err(error_response(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                "invalid_proxy_mode",
                "expected `mode` (`default` | `direct` | `named` | `custom`)".to_owned(),
                None,
            ));
        }
    };

    let registry = state.telemetry.provider_registry();
    let prev = snapshot_provider_revisions(&registry);
    let target = provider_id.clone();
    write_off_workers(Arc::clone(&registry), move |r| {
        r.set_provider_proxy(&target, assignment)
    })
    .await?;
    reconcile_runtimes_after_proxy_mutation(&state, prev).await;
    let effective_proxy = registry
        .profile(&provider_id)
        .and_then(|p| registry.effective_proxy_for(&p))
        .map(|p| p.redacted_display().into_owned());
    Ok(Json(json!({
        "ok": true,
        "provider_id": provider_id.as_str(),
        "effective_proxy": effective_proxy,
        "overview": proxy_overview_json(&registry),
    }))
    .into_response())
}

#[derive(Deserialize)]
struct TestProxyBody {
    #[serde(default)]
    proxy_id: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    target: Option<String>,
}

fn resolve_probe_target(raw: Option<&str>) -> Result<(&'static str, &'static str), Response> {
    match raw
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("gstatic")
        .to_ascii_lowercase()
        .as_str()
    {
        "gstatic" => Ok(("gstatic", "https://www.gstatic.com/generate_204")),
        "github" => Ok(("github", "https://github.com/robots.txt")),
        "openai" => Ok(("openai", "https://api.openai.com/v1/models")),
        "anthropic" => Ok(("anthropic", "https://api.anthropic.com/v1/models")),
        "gemini" => Ok(("gemini", "https://generativelanguage.googleapis.com/")),
        _ => Err(error_response(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "invalid_probe_target",
            "expected `target` (`gstatic` | `github` | `openai` | `anthropic` | `gemini`)"
                .to_owned(),
            None,
        )),
    }
}

fn sanitize_probe_error(mut msg: String, proxy: &ProxyUrl) -> String {
    let redacted = proxy.redacted_display();
    if proxy.has_credentials() {
        msg = msg.replace(proxy.as_str(), redacted.as_ref());
        if let Some((_, after_scheme)) = proxy.as_str().split_once("://")
            && let Some((userinfo, _)) = after_scheme.rsplit_once('@')
            && !userinfo.is_empty()
        {
            msg = msg.replace(userinfo, "***");
        }
    }
    msg
}

/// `POST /api/proxies/test`
pub(super) async fn handle_test_proxy<B: AcpBackend>(
    State(state): State<AppState<B>>,
    http_req: Request,
) -> Result<Response, Response> {
    let (_, body): (_, TestProxyBody) = write_json(&state, http_req).await?;
    let (target_slug, target_url) = resolve_probe_target(body.target.as_deref())?;
    let registry = state.telemetry.provider_registry();

    let proxy = match (
        body.proxy_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
        body.url.as_deref().map(str::trim).filter(|s| !s.is_empty()),
    ) {
        (Some(raw_pid), Some(raw_url)) => {
            let pid = ProxyId::try_new(raw_pid).map_err(|_| invalid_id_response("proxy"))?;
            let incoming = ProxyUrl::try_new(raw_url).map_err(|_| invalid_proxy_url_response())?;
            match registry.proxy_url_by_id(&pid) {
                Some(stored)
                    if stored.has_credentials()
                        && stored.redacted_display() == incoming.as_str() =>
                {
                    stored
                }
                _ => incoming,
            }
        }
        (Some(raw_pid), None) => {
            let pid = ProxyId::try_new(raw_pid).map_err(|_| invalid_id_response("proxy"))?;
            registry.proxy_url_by_id(&pid).ok_or_else(|| {
                GatewayError::NotFound {
                    resource: format!("proxy:{pid}"),
                }
                .into_openai_response()
            })?
        }
        (None, Some(raw_url)) => {
            ProxyUrl::try_new(raw_url).map_err(|_| invalid_proxy_url_response())?
        }
        (None, None) => registry.default_proxy().ok_or_else(|| {
            error_response(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                "missing_proxy",
                "provide `proxy_id` or `url`, or configure a default proxy first".to_owned(),
                None,
            )
        })?,
    };

    let started = Instant::now();
    let probe_res = DefaultHttpTransport
        .send_head(HttpRequestSpec {
            method: "HEAD",
            url: target_url.to_owned(),
            headers: vec![(
                "user-agent".to_owned(),
                "liftgate-proxy-probe/1.0".to_owned(),
            )],
            body: None,
            proxy: Some(proxy.clone()),
            force_direct_proxy: false,
            connect_timeout: Duration::from_secs(5),
            total_timeout: Duration::from_secs(8),
        })
        .await;
    let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let redacted_proxy = proxy.redacted_display().into_owned();

    match probe_res {
        Ok(head) => {
            let ok = head.status != 407 && head.status < 500;
            let error = if head.status == 407 {
                Some("proxy authentication required (HTTP 407)".to_owned())
            } else if head.status >= 500 {
                Some(format!("upstream or proxy answered HTTP {}", head.status))
            } else {
                None
            };
            Ok(Json(json!({
                "ok": ok,
                "target": target_slug,
                "target_url": target_url,
                "proxy": redacted_proxy,
                "http_status": head.status,
                "latency_ms": latency_ms,
                "error": error,
            }))
            .into_response())
        }
        Err(err) => {
            let clean_err = sanitize_probe_error(err.to_string(), &proxy);
            Ok(Json(json!({
                "ok": false,
                "target": target_slug,
                "target_url": target_url,
                "proxy": redacted_proxy,
                "http_status": Value::Null,
                "latency_ms": latency_ms,
                "error": clean_err,
            }))
            .into_response())
        }
    }
}
