//! `lg guide` and `lg mcp`: the agent guide, printed from the operation registry, and the
//! stdio bridge to the gateway's MCP endpoint.

use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};

use liftgate_core::cli::{GuideArgs, McpArgs};
use liftgate_core::client::LAUNCH_ID_ENV;
use liftgate_core::error::CliError;
use liftgate_core::provider_cmd::{DEFAULT_GATEWAY_BASE_URL, GatewayLink, gateway_link};
use liftgate_core::state::StatePaths;

use crate::error::RoutingError;
use crate::gateway;

/// The longest MCP message read from standard input.
const MAX_MCP_LINE_BYTES: u64 = 8 * 1024 * 1024;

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

/// A JSON-RPC error for a message the bridge could not deliver.
fn bridge_error(message: &[u8], text: &str) -> Option<Vec<u8>> {
    let parsed: serde_json::Value = serde_json::from_slice(message).ok()?;
    let id = parsed.get("id")?.clone();
    parsed.get("method")?;
    serde_json::to_vec(&serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": -32000, "message": text }
    }))
    .ok()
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

/// Bridges MCP on stdio to the gateway's `/mcp` until standard input closes. Only MCP messages
/// go to standard output.
pub async fn run_mcp_bridge(state_paths: &StatePaths, args: &McpArgs) -> Result<(), CliError> {
    let client = if let Some(gateway) = &args.gateway {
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
    let mut input = BufReader::new(tokio::io::stdin());
    let mut output = tokio::io::stdout();
    let mut line = Vec::with_capacity(4096);
    loop {
        line.clear();
        let read = (&mut input)
            .take(MAX_MCP_LINE_BYTES)
            .read_until(b'\n', &mut line)
            .await
            .map_err(RoutingError::McpStdio)?;
        if read == 0 {
            return Ok(());
        }
        let message = line.trim_ascii();
        if message.is_empty() {
            continue;
        }
        let answer =
            match gateway::post_mcp(&client, message, launch.as_deref(), grant.as_deref()).await {
                Ok((200, body)) if !body.trim_ascii().is_empty() => Some(body),
                Ok((200 | 202, _)) => None,
                Ok((status, _)) => bridge_error(
                    message,
                    &format!("the Liftgate gateway answered HTTP {status}"),
                ),
                Err(_) => bridge_error(message, "the Liftgate gateway is unreachable"),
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
