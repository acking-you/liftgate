//! The gateway's routing API and MCP endpoint as `lg` calls them: commits name the CLI as their
//! author (inside a launched harness, its agent), a refusal is read from the API's error
//! envelope, and an event stream is followed until told to stop.

use std::time::Duration;

use liftgate_core::client::{DEFAULT_TIMEOUT, GatewayClient, LAUNCH_ID_ENV};
use liftgate_core::error::CliError;
use liftgate_server::provider_runtime::{
    HEADER_LAUNCH, HEADER_OPTIMIZATION_MODE, HEADER_PROVIDER_ID,
};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use tokio::sync::watch;

use crate::error::{RoutingError, RoutingRefusal};

/// An MCP tool can run a provider probe.
const MCP_TIMEOUT: Duration = Duration::from_secs(120);

/// The refusal a routing API answer carries: its error envelope, when it names a code.
fn refusal(status: u16, body: &[u8]) -> Option<RoutingRefusal> {
    #[derive(Deserialize)]
    struct Envelope {
        error: Refusal,
    }
    #[derive(Deserialize)]
    struct Refusal {
        #[serde(default)]
        code: String,
        #[serde(default)]
        message: String,
        #[serde(flatten)]
        detail: serde_json::Map<String, serde_json::Value>,
    }
    let Envelope { error } = serde_json::from_slice(body).ok()?;
    (!error.code.is_empty()).then(|| RoutingRefusal {
        status,
        code: error.code,
        message: error.message,
        detail: error
            .detail
            .into_iter()
            .filter(|(k, _)| k != "type")
            .collect(),
    })
}

/// A routing API answer as `T` (an empty answer reads as `null`), or its refusal.
fn answer<T: DeserializeOwned>(url: String, status: u16, bytes: &[u8]) -> Result<T, CliError> {
    if !(200..300).contains(&status) {
        return Err(match refusal(status, bytes) {
            Some(refusal) => RoutingError::Refused(Box::new(refusal)).into(),
            None => CliError::gateway_http_status(url, status),
        });
    }
    let bytes: &[u8] = if bytes.iter().all(u8::is_ascii_whitespace) {
        b"null"
    } else {
        bytes
    };
    serde_json::from_slice(bytes).map_err(|source| CliError::GatewayBadJson { url, source })
}

/// Calls the routing API as `lg` (commits name the CLI as their author). `launch` is the
/// `<harness>/<launch>` scope of the caller, for `/api/sessions/self`.
async fn send(
    client: &GatewayClient,
    method: &str,
    path: &str,
    body: Option<&serde_json::Value>,
    launch: Option<&str>,
) -> Result<(u16, Vec<u8>), CliError> {
    let payload =
        body.map(serde_json::to_vec)
            .transpose()
            .map_err(|source| CliError::GatewayBadJson {
                url: format!("{}{path}", client.base_url()),
                source,
            })?;
    // Run inside a launched harness, `lg` acts for its agent: a commit then waits for
    // review when the routing settings ask for it.
    let own_launch = std::env::var(LAUNCH_ID_ENV)
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty());
    let author = if own_launch.is_some() { "agent" } else { "cli" };
    let launch = launch.map(str::to_owned).or(own_launch);
    let mut headers = vec![("X-Liftgate-Client", author)];
    if let Some(launch) = &launch {
        headers.push((HEADER_LAUNCH, launch.as_str()));
    }
    client
        .request(method, path, &headers, payload.as_deref(), DEFAULT_TIMEOUT)
        .await
}

/// A routing API call whose answer is `T` (an empty answer reads as `null`).
pub async fn call<T: DeserializeOwned>(
    client: &GatewayClient,
    method: &str,
    path: &str,
    body: Option<&serde_json::Value>,
) -> Result<T, CliError> {
    call_as(client, method, path, body, None).await
}

/// [`call`] for the caller's launch scope.
pub async fn call_as<T: DeserializeOwned>(
    client: &GatewayClient,
    method: &str,
    path: &str,
    body: Option<&serde_json::Value>,
    launch: Option<&str>,
) -> Result<T, CliError> {
    let (status, bytes) = send(client, method, path, body, launch).await?;
    answer(format!("{}{path}", client.base_url()), status, &bytes)
}

/// A routing API read that answers `None` for `404`.
pub async fn find<T: DeserializeOwned>(
    client: &GatewayClient,
    path: &str,
) -> Result<Option<T>, CliError> {
    let (status, bytes) = send(client, "GET", path, None, None).await?;
    if status == 404 && refusal(status, &bytes).is_some() {
        return Ok(None);
    }
    answer(format!("{}{path}", client.base_url()), status, &bytes).map(Some)
}

/// Posts one MCP message to the gateway's `/mcp`, as the launch `launch`; the status and
/// answer.
pub async fn post_mcp(
    client: &GatewayClient,
    message: &[u8],
    launch: Option<&str>,
    grant: Option<&str>,
    image_route: Option<&liftgate_types::provider::ProviderRouteSpec>,
    has_images: bool,
) -> Result<(u16, Vec<u8>), CliError> {
    let mut headers = vec![
        ("Accept", "application/json, text/event-stream"),
        ("X-Liftgate-Client", "agent"),
    ];
    if let Some(launch) = launch {
        headers.push((HEADER_LAUNCH, launch));
    }
    if let Some(key) = grant {
        headers.push((liftgate_host_terminal::HEADER, key));
    }
    // The full server handles tools/list and whole JSON-RPC batches. Keep the
    // same image selection as single calls handled by the stdio client.
    let target = image_route
        .and_then(|r| r.target.as_ref())
        .map(|t| t.to_selector());
    if let Some(provider) = &target {
        headers.push((HEADER_PROVIDER_ID, provider));
    }
    if let Some(policy) = image_route.and_then(|r| r.optimization.as_ref()) {
        headers.push((HEADER_OPTIMIZATION_MODE, policy.mode().as_str()));
    }
    let limits = if has_images {
        liftgate_core::client::RequestLimits::IMAGES
    } else {
        MCP_TIMEOUT.into()
    };
    client
        .request("POST", "/mcp", &headers, Some(message), limits)
        .await
}

/// Follows a server-sent event stream, calling `on_event` with each `event` frame's data until
/// it returns `false`, `cancel` turns true or the stream ends.
pub async fn follow_events<T: DeserializeOwned>(
    client: &GatewayClient,
    path: &str,
    event: &str,
    mut cancel: watch::Receiver<bool>,
    mut on_event: impl FnMut(T) -> bool,
) -> Result<(), CliError> {
    let mut stream = client
        .open_events(path, &[("X-Liftgate-Client", "cli")])
        .await?;
    loop {
        if *cancel.borrow() {
            return Ok(());
        }
        tokio::select! {
            biased;
            _ = cancel.wait_for(|&stopped| stopped) => return Ok(()),
            frames = stream.next_frames() => {
                let Some(frames) = frames? else {
                    return Ok(());
                };
                for frame in &frames {
                    if let Some(value) = frame.parse::<T>(event)
                        && !on_event(value)
                    {
                        return Ok(());
                    }
                }
            }
        }
    }
}
