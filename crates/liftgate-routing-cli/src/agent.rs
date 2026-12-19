//! `lg guide` and `lg mcp`: the agent guide, printed from the operation registry, and the
//! stdio bridge to the gateway's MCP endpoint.

use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};

use liftgate_core::cli::{GuideArgs, McpArgs};
use liftgate_core::client::LAUNCH_ID_ENV;
use liftgate_core::client::{GatewayClient, RequestLimits};
use liftgate_core::error::CliError;
use liftgate_core::provider_cmd::{DEFAULT_GATEWAY_BASE_URL, GatewayLink, gateway_link};
use liftgate_core::state::StatePaths;
use liftgate_mcp_gateway::{DecodeError, IMAGE_TOOL, Outcome, bridge_error};
use std::path::Path;
use std::time::Duration;

use crate::error::RoutingError;
use crate::gateway;

/// The longest MCP message read from standard input.
const MAX_MCP_LINE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_IMAGE_MCP_LINE_BYTES: u64 = 17 * 1024 * 1024;

/// What `lg guide` prints.
#[derive(Clone, Debug)]
pub enum GuideOutcome {
    /// The index: topics and operations.
    Index(serde_json::Value),
    /// A topic's Markdown.
    Topic(&'static str),
    /// The OpenAPI document.
    OpenApi(serde_json::Value),
    UnknownTopic(String),
}

pub async fn execute_guide_command(state_paths: &StatePaths, args: &GuideArgs) -> GuideOutcome {
    let client = gateway_link(state_paths).await;
    let (base_url, keyed) = match &client {
        Ok(GatewayLink::Local(c) | GatewayLink::Remote(c)) => (c.base_url(), c.has_credential()),
        _ => (DEFAULT_GATEWAY_BASE_URL, false),
    };
    let version = env!("CARGO_PKG_VERSION");
    if args.openapi {
        return GuideOutcome::OpenApi(liftgate_api_catalog::openapi_with_auth(
            version, base_url, keyed,
        ));
    }
    match &args.topic {
        Some(topic) => liftgate_api_catalog::topic(topic.trim()).map_or_else(
            || GuideOutcome::UnknownTopic(topic.clone()),
            |t| GuideOutcome::Topic(t.markdown),
        ),
        None => GuideOutcome::Index(liftgate_api_catalog::guide_index(version, base_url, keyed)),
    }
}

/// Every guide topic: id and summary.
#[must_use]
pub fn guide_topics() -> Vec<(&'static str, &'static str)> {
    liftgate_api_catalog::topics()
        .iter()
        .map(|t| (t.id, t.summary))
        .collect()
}

fn read_grant(path: &std::path::Path) -> Option<String> {
    use std::{fs, io::Read as _};
    if !fs::symlink_metadata(path).ok()?.is_file() {
        return None;
    }
    let file = fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > 64 {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if meta.permissions().mode() & 0o077 != 0 {
            return None;
        }
    }
    let mut value = String::new();
    file.take(65).read_to_string(&mut value).ok()?;
    let key = value.trim_ascii();
    liftgate_host_terminal::Proof::new(key.as_bytes(), None).ok()?;
    Some(key.to_owned())
}

/// The desktop and its pinned sessions share one MCP configuration, but
/// each App Server supplies its own short-lived origin and bearer. Never
/// fall back to a saved remote, local daemon or another profile's token.
fn codex_app_bridge() -> Option<GatewayClient> {
    let origin = std::env::var("LIFTGATE_URL").ok()?;
    let port = origin
        .strip_prefix("http://127.0.0.1:")?
        .parse::<std::num::NonZeroU16>()
        .ok()?;
    let token = std::env::var("LIFTGATE_API_KEY").ok()?;
    let client = GatewayClient::new(([127, 0, 0, 1], port.get()).into(), Some(token));
    client.has_credential().then_some(client)
}

/// Bridges MCP on stdio to the gateway's `/mcp` until standard input closes. Only MCP messages
/// go to standard output.
pub async fn run_mcp_bridge(state_paths: &StatePaths, args: &McpArgs) -> Result<(), CliError> {
    let client = if args.codex_app_bridge {
        codex_app_bridge().ok_or(RoutingError::NeedsGateway {
            what: "Codex App image generation",
        })?
    } else if let Some(gateway) = &args.gateway {
        liftgate_core::daemon::launch_gateway_client(state_paths, gateway)?
    } else {
        match gateway_link(state_paths).await? {
            GatewayLink::Local(c) | GatewayLink::Remote(c) => c,
            GatewayLink::Offline => {
                return Err(RoutingError::NeedsGateway {
                    what: "Liftgate's MCP server",
                }
                .into());
            }
        }
    };
    let grant = match &args.terminal_key_file {
        Some(path) if client.permits_operator_key() => {
            Some(read_grant(path).ok_or(RoutingError::TerminalGrant)?)
        }
        Some(_) => return Err(RoutingError::TerminalGrant.into()),
        None => None,
    };
    let launch = args
        .launch
        .clone()
        .or_else(|| std::env::var(LAUNCH_ID_ENV).ok())
        .map(|l| l.trim().to_owned())
        .filter(|l| grant.is_none() && !l.is_empty());
    let image_route = args
        .image_route
        .as_deref()
        .map(|raw| {
            liftgate_types::provider::ProviderRouteSpec::parse(raw).ok_or(RoutingError::ImageRoute)
        })
        .transpose()?;
    let images = ImageBridge {
        client: &client,
        paths: state_paths,
        presentation: match launch.as_deref().and_then(|id| id.split_once('/')) {
            Some(("claude-desktop", _)) => {
                "For Cowork, copy this file or its attached image unchanged into the current session's outputs directory under a new filename with permitted file tools. Call present_files on that copy. Do not add a Markdown image or file URL."
            }
            Some(("workbuddy", _)) => {
                "Call present_files directly on the original path to show it in chat. No shell commands, file inspection or Markdown links are needed."
            }
            _ => "Show the image using Markdown image syntax with this absolute path.",
        },
        prefix: match &image_route {
            Some(route) => format!("/p/{}", route.to_route_segment()),
            None => String::new(),
        },
        headers: launch
            .as_deref()
            .map(|id| ("x-liftgate-launch", id))
            .into_iter()
            .collect(),
    };
    let mut input = BufReader::new(tokio::io::stdin());
    let mut output = tokio::io::stdout();
    let mut line = Vec::with_capacity(4096);
    loop {
        line.clear();
        let read = (&mut input)
            .take(MAX_IMAGE_MCP_LINE_BYTES + 1)
            .read_until(b'\n', &mut line)
            .await
            .map_err(RoutingError::McpStdio)?;
        if read == 0 {
            return Ok(());
        }
        // Never turn the tail of one oversized line into a separate authorized call.
        let message = line.trim_ascii();
        let image = args.images_only || is_image_call(message);
        let limit = if image {
            MAX_IMAGE_MCP_LINE_BYTES
        } else {
            MAX_MCP_LINE_BYTES
        };
        if line.len() as u64 > limit {
            return Err(RoutingError::McpLineTooLong {
                mib: limit / (1024 * 1024),
            }
            .into());
        }
        if message.is_empty() {
            continue;
        }
        let dispatch = if image {
            Dispatch::LocalImage
        } else {
            gateway_dispatch(message)
        };
        let answer = match dispatch {
            Dispatch::LocalImage => images.reply(message).await,
            Dispatch::InvalidJson => serde_json::to_vec(&liftgate_mcp_gateway::parse_error()).ok(),
            Dispatch::TooMany => bridge_error(
                message,
                "MCP batch exceeds the stdio message limit. No calls ran.",
            ),
            Dispatch::LocalReference => bridge_error(
                message,
                "Use inline references in batches or send a saved path in a single image call. No calls ran.",
            ),
            Dispatch::Gateway { has_images } => match gateway::post_mcp(
                &client,
                message,
                launch.as_deref(),
                grant.as_deref(),
                image_route.as_ref(),
                has_images,
            )
            .await
            {
                Ok((200, body)) if !body.trim_ascii().is_empty() => Some(body),
                Ok((200 | 202, _)) => None,
                Ok((status, _)) => bridge_error(
                    message,
                    &format!("the Liftgate gateway answered HTTP {status}"),
                ),
                Err(_) if has_images => bridge_error(
                    message,
                    "Image batch interrupted. Check completed calls before retrying.",
                ),
                Err(_) => bridge_error(message, "the Liftgate gateway is unreachable"),
            },
        };
        if let Some(mut answer) = answer {
            answer.retain(|b| *b != b'\n' && *b != b'\r');
            answer.push(b'\n');
            output
                .write_all(&answer)
                .await
                .map_err(RoutingError::McpStdio)?;
            output.flush().await.map_err(RoutingError::McpStdio)?;
        }
    }
}

// Regular management bridges also save image results on the harness machine.
// Avoid allocating other tools' arguments just to identify the call.
fn is_image_call(input: &[u8]) -> bool {
    use std::borrow::Cow;

    // An escaped JSON string needs owned storage, even for an ASCII name.
    #[derive(serde::Deserialize)]
    struct Frame<'a> {
        #[serde(borrow)]
        method: Cow<'a, str>,
        #[serde(borrow)]
        params: Params<'a>,
    }
    #[derive(serde::Deserialize)]
    struct Params<'a> {
        #[serde(borrow)]
        name: Cow<'a, str>,
    }
    serde_json::from_slice::<Frame<'_>>(input)
        .is_ok_and(|frame| frame.method == "tools/call" && frame.params.name == IMAGE_TOOL)
}

enum Dispatch {
    LocalImage,
    Gateway { has_images: bool },
    InvalidJson,
    TooMany,
    LocalReference,
}

// Keep mixed batches intact so the server can validate their size before
// executing anything. Never forward a local reference path in the raw packet.
fn gateway_dispatch(input: &[u8]) -> Dispatch {
    if !input.starts_with(b"[") {
        return Dispatch::Gateway { has_images: false };
    }
    let batch = match liftgate_mcp_gateway::bridge_batch(input) {
        Ok(batch) => batch,
        Err(DecodeError::InvalidJson(_)) => return Dispatch::InvalidJson,
        Err(DecodeError::TooManyMessages) => return Dispatch::TooMany,
    };
    let mut has_images = false;
    for entry in batch {
        if !is_image_call(entry.get().as_bytes()) {
            continue;
        }
        has_images = true;
        let Ok(call) = serde_json::from_str::<serde_json::Value>(entry.get()) else {
            return Dispatch::InvalidJson;
        };
        if let Some(refs) = call.pointer("/params/arguments/reference_images")
            && !refs.is_null()
            && !refs.as_array().is_some_and(|items| {
                items
                    .iter()
                    .all(|v| v.as_str().is_some_and(liftgate_image_files::is_inline))
            })
        {
            return Dispatch::LocalReference;
        }
    }
    Dispatch::Gateway { has_images }
}

struct ImageBridge<'a> {
    client: &'a GatewayClient,
    paths: &'a StatePaths,
    presentation: &'static str,
    prefix: String,
    headers: Vec<(&'static str, &'a str)>,
}

impl ImageBridge<'_> {
    async fn reply(&self, input: &[u8]) -> Option<Vec<u8>> {
        let Ok(message) = serde_json::from_slice::<serde_json::Value>(input) else {
            return serde_json::to_vec(&liftgate_mcp_gateway::parse_error()).ok();
        };
        let available = message.get("method").and_then(|v| v.as_str()) != Some("tools/list")
            || self.available().await;
        let value = match liftgate_mcp_gateway::handle_images(
            &message,
            env!("CARGO_PKG_VERSION"),
            available,
        ) {
            Outcome::Accepted => return None,
            Outcome::Reply(value) => value,
            Outcome::Call(call) => {
                let path = format!("{}{}", self.prefix, call.path_and_query);
                let dir = self.paths.root().join("images");
                let refs = dir.clone();
                let encoded = tokio::task::spawn_blocking(move || {
                    let mut call = call;
                    let body = image_body(&refs, call.body.take()?)?;
                    Some((call, body))
                })
                .await
                .ok()
                .flatten();
                let Some((call, body)) = encoded else {
                    return bridge_error(
                        input,
                        "Use inline image data or a previously saved Liftgate image path within the reference size limit.",
                    );
                };
                let answer = self
                    .client
                    .request(
                        "POST",
                        &path,
                        &self.headers,
                        Some(&body),
                        RequestLimits::IMAGES,
                    )
                    .await;
                match answer {
                    Ok((200, body)) => {
                        let presentation = self.presentation;
                        return tokio::task::spawn_blocking(move || {
                            let result = call.finish_image(&body, |data, format| {
                                let path = liftgate_image_files::save(&dir, data, format).ok()?;
                                Some(format!(
                                    "Original saved locally at {}. {presentation} For later edits, use the original path in reference_images.",
                                    path.display()
                                ))
                            });
                            serde_json::to_vec(&result).ok()
                        })
                        .await
                        .ok()
                        .flatten();
                    }
                    Ok((status, body)) => call.finish(status, &body),
                    Err(_) => {
                        return bridge_error(
                            input,
                            "Image request interrupted. Check the result before retrying.",
                        );
                    }
                }
            }
        };
        serde_json::to_vec(&value).ok()
    }

    async fn available(&self) -> bool {
        use liftgate_core::error::GatewayTransportError;
        use tokio::time::{Instant, sleep};

        #[derive(serde::Deserialize)]
        struct Models {
            data: Vec<serde::de::IgnoredAny>,
        }
        let path = format!("{}/v1/images/models", self.prefix);
        // A client can cache its first empty tools/list for the whole session.
        // Allow a starting listener to bind. Never retry a generation or an
        // authoritative catalog response, including an empty one.
        let deadline = Instant::now() + Duration::from_secs(5);
        // Stagger the separate stdio processes that a launcher can start together.
        let jitter = u64::from(std::process::id() % 51);
        let mut delays = [100, 300, 700]
            .into_iter()
            .map(|ms| Duration::from_millis(ms + jitter));
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match self
                .client
                .request("GET", &path, &self.headers, None, remaining)
                .await
            {
                Ok((200, body)) => {
                    return serde_json::from_slice::<Models>(&body)
                        .is_ok_and(|models| !models.data.is_empty());
                }
                Err(CliError::GatewayUnreachable {
                    source: GatewayTransportError::Io(err),
                    ..
                }) if err.kind() == std::io::ErrorKind::ConnectionRefused => {
                    let Some(delay) = delays.next() else {
                        return false;
                    };
                    if Instant::now() + delay >= deadline {
                        return false;
                    }
                    sleep(delay).await;
                }
                _ => return false,
            }
        }
    }
}

fn image_body(dir: &Path, mut body: serde_json::Value) -> Option<Vec<u8>> {
    if let Some(value) = body.get_mut("reference_images") {
        let images = value.as_array_mut()?;
        if images.len() > 14 {
            return None;
        }
        let mut budget = 16 * 1024 * 1024_usize;
        for image in images {
            let input = image.as_str()?;
            // Only recognizable inline raster data may cross the network as-is.
            // In particular, an absolute path can consist of base64 digits alone.
            if !liftgate_image_files::is_inline(input) {
                *image = serde_json::Value::String(
                    liftgate_image_files::reference(dir, Path::new(input), budget * 3 / 4).ok()?,
                );
            }
            budget = budget.checked_sub(image.as_str()?.len())?;
        }
    }
    serde_json::to_vec(&body).ok()
}
