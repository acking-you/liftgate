//! Stateful JSON-RPC stdio dialect adapters for codex app-server and grok acp.

use std::collections::HashSet;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::Duration;

use liftgate_types::{
    acp::{ACP_PROTOCOL_VERSION, AcpUsage, McpServerConfig},
    canonical::ReasoningEffort,
};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot, watch};

use crate::stdio_rpc::{StatefulRpcError, StdioRpcPeer, StdioSpawnConfig};

const PARALLEL_TOOL_CALL_SETTLE_MS: u64 = 15;

/// Closed set of non-agy stateful stdio session dialects handled by liftgate-provider-stateful.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatefulDialect {
    /// OpenAI codex app-server JSON-RPC 2.0 over stdio.
    CodexAppServer,
    /// Standard ACP JSON-RPC 2.0 over stdio (grok acp and ACP-compliant CLI agents).
    GrokAcp,
    /// The official CodeBuddy Code CLI over ACP (`codebuddy --acp`): standard ACP without
    /// Grok's `_meta` session profile, with CodeBuddy's quota refusals and per-request credits.
    CodeBuddyAcp,
    /// Pi coding agent (`pi --mode rpc`) JSONL session over stdio.
    PiRpc,
}

impl StatefulDialect {
    /// Whether the dialect speaks ACP (`session/new`, `session/prompt`, loopback MCP tools).
    #[must_use]
    pub const fn is_acp(self) -> bool {
        match self {
            Self::GrokAcp | Self::CodeBuddyAcp => true,
            Self::CodexAppServer | Self::PiRpc => false,
        }
    }
}

/// Client tool declaration bridged into a stateful stdio session (`dynamicTools` or ACP tool catalog).
#[derive(Clone, Debug)]
pub struct StatefulClientToolSpec {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    pub is_custom_freeform: bool,
}

/// Disposition chosen by the gateway when a stateful peer invokes a bridged tool in-band.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DynamicToolDisposition {
    /// Reply immediately on the open JSON-RPC request (`0-RTT` search / preflight / web_fetch) and keep the turn running.
    LocalReply { text: String, is_error: bool },
    /// Emit [`StatefulStreamEvent::ToolCall`] to the downstream client and conclude this HTTP turn with `stop_reason = "tool_use"`.
    SuspendToClient,
}

/// Base64-encoded image attachment forwarded into a stateful stdio session turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatefulInputImage {
    pub media_type: String,
    pub data: String,
}

/// Normalized turn request passed into a stateful stdio dialect adapter.
#[derive(Clone, Debug)]
pub struct StatefulTurnInput {
    pub dialect: StatefulDialect,
    pub model: String,
    pub effort: Option<ReasoningEffort>,
    pub system_instructions: Option<String>,
    pub prompt_text: String,
    pub images: Vec<StatefulInputImage>,
    pub cwd: PathBuf,
    pub mcp_servers: Vec<McpServerConfig>,
    pub dynamic_tools: Vec<StatefulClientToolSpec>,
}

/// Streaming event emitted by a stateful stdio session turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StatefulStreamEvent {
    ReasoningDelta(String),
    TextDelta(String),
    ToolCall {
        id: String,
        name: String,
        arguments_json: String,
        is_custom: bool,
    },
    /// Web activity the provider ran with its own built-in tools (Codex `webSearch` items,
    /// Grok `WebSearch` / `WebFetch`), surfaced for telemetry and client web events.
    HostedWeb(HostedWebActivity),
    /// Usage of one model call (or one turn delta); consumers sum these per HTTP turn.
    Usage(AcpUsage),
    /// Credits (in thousandths) one request spent, as CodeBuddy reports them on
    /// `usage_update`. A request may report more than once; its latest value stands.
    Credits {
        request_id: Option<String>,
        credits_milli: u64,
    },
    /// Whole-prompt totals reported when an ACP prompt finishes. Only meaningful when no
    /// per-call [`Self::Usage`] arrived, since a suspended prompt spans several HTTP turns.
    PromptUsageTotals(AcpUsage),
    Completed {
        stop_reason: String,
    },
}

/// One provider-hosted web action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostedWebActivity {
    Search {
        id: String,
        query: Option<String>,
    },
    Fetch {
        id: String,
        url: String,
        pattern: Option<String>,
    },
}

impl HostedWebActivity {
    /// Provider call id (a call may be reported more than once; consumers de-duplicate on it).
    #[must_use]
    pub fn id(&self) -> &str {
        match self {
            Self::Search { id, .. } | Self::Fetch { id, .. } => id,
        }
    }
}

/// Parses a Codex `item/completed` `webSearch` item (`action`: `search` / `open_page` /
/// `find_in_page`).
pub fn openai_hosted_web_activity(item: &Value) -> Option<HostedWebActivity> {
    let ty = item.get("type").and_then(Value::as_str)?;
    if !matches!(ty, "webSearch" | "web_search" | "web_search_call") {
        return None;
    }
    let id = item
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_owned();
    let action = item.get("action");
    let field = |k: &str| {
        action
            .and_then(|a| a.get(k))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
    };
    match action.and_then(|a| a.get("type")).and_then(Value::as_str) {
        Some("openPage" | "open_page" | "findInPage" | "find_in_page") => {
            Some(HostedWebActivity::Fetch {
                id,
                url: field("url")?,
                pattern: field("pattern"),
            })
        }
        _ => Some(HostedWebActivity::Search {
            id,
            query: item
                .get("query")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|q| !q.is_empty())
                .map(str::to_owned)
                .or_else(|| field("query"))
                .or_else(|| {
                    action
                        .and_then(|a| a.get("queries"))
                        .and_then(Value::as_array)
                        .and_then(|arr| {
                            arr.iter().find_map(|v| {
                                v.as_str()
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                    .map(str::to_owned)
                            })
                        })
                }),
        }),
    }
}

/// Parses a Grok ACP `tool_call` for its built-in web tools (`kind: search` with
/// `rawInput.variant` `WebSearch`/`XSearch` or a `Web search:` title; `kind: fetch`).
fn grok_hosted_web_activity(upd: &Value) -> Option<HostedWebActivity> {
    let id = upd
        .get("toolCallId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_owned();
    let title = upd.get("title").and_then(Value::as_str).unwrap_or_default();
    let raw = |k: &str| {
        upd.get("rawInput")
            .and_then(|r| r.get(k))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
    };
    match upd.get("kind").and_then(Value::as_str) {
        Some("search")
            if matches!(raw("variant").as_deref(), Some("WebSearch" | "XSearch"))
                || title.starts_with("Web search:")
                || title.starts_with("X search:") =>
        {
            let query = raw("query").or_else(|| {
                title
                    .split_once(':')
                    .map(|(_, q)| q.trim().to_owned())
                    .filter(|q| !q.is_empty())
            });
            // Wait for `tool_call_update` when an initial `tool_call` notification has not
            // populated the query yet, so de-duplication does not lock in an empty query.
            let is_initial_call =
                upd.get("sessionUpdate").and_then(Value::as_str) == Some("tool_call");
            let is_completed = upd.get("status").and_then(Value::as_str) == Some("completed");
            if query.is_none() && is_initial_call && !is_completed {
                return None;
            }
            Some(HostedWebActivity::Search { id, query })
        }
        _ if raw("variant").as_deref() == Some("WebFetch")
            || upd.get("kind").and_then(Value::as_str) == Some("fetch") =>
        {
            Some(HostedWebActivity::Fetch {
                id,
                url: raw("url").or_else(|| {
                    title
                        .strip_prefix("Fetch:")
                        .map(str::trim)
                        .filter(|u| !u.is_empty())
                        .map(str::to_owned)
                })?,
                pattern: raw("prompt"),
            })
        }
        _ => None,
    }
}

/// The `codex` features `args` turn off, in order: `--disable <feature>` and
/// `-c features.<feature>=false`.
#[must_use]
pub fn codex_disabled_features(args: &[String]) -> Vec<&str> {
    let mut disabled = Vec::new();
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        let feature = match arg {
            "--disable" => args.next(),
            "-c" => args.next().and_then(|kv| {
                kv.strip_prefix("features.")
                    .and_then(|kv| kv.strip_suffix("=false"))
            }),
            _ => None,
        };
        disabled.extend(feature);
    }
    disabled
}

impl StatefulDialect {
    #[must_use]
    pub fn default_args(self) -> Vec<String> {
        match self {
            Self::CodexAppServer => vec![
                // Headless app-server has no browser host; these default-on features made models
                // reach for an "unavailable browser host" instead of the caller's or built-in web
                // tools. `-c features.*` only warns on keys an older Codex does not know, unlike
                // `--disable`, which rejects them.
                "-c".to_owned(),
                "features.in_app_browser=false".to_owned(),
                "-c".to_owned(),
                "features.browser_use_external=false".to_owned(),
                "-c".to_owned(),
                "features.browser_use_full_cdp_access=false".to_owned(),
                "-c".to_owned(),
                "features.browser_annotation_api=false".to_owned(),
                "-c".to_owned(),
                "features.computer_use=false".to_owned(),
                "app-server".to_owned(),
                "--disable".to_owned(),
                "shell_tool".to_owned(),
                "--disable".to_owned(),
                "unified_exec".to_owned(),
                "--disable".to_owned(),
                "view_image".to_owned(),
                "--disable".to_owned(),
                "apps".to_owned(),
                "--disable".to_owned(),
                "browser_use".to_owned(),
                "--disable".to_owned(),
                "image_generation".to_owned(),
                "--disable".to_owned(),
                "multi_agent".to_owned(),
            ],
            Self::GrokAcp => vec![
                "agent".to_owned(),
                "--no-leader".to_owned(),
                "--always-approve".to_owned(),
                "stdio".to_owned(),
            ],
            Self::CodeBuddyAcp => crate::codebuddy::codebuddy_default_args(),
            Self::PiRpc => pi_rpc_isolation_args(None),
        }
    }

    /// Builds tailored CLI arguments calibrated to the target executable (`codex`, `grok`,
    /// `codebuddy`, or a custom ACP binary).
    #[must_use]
    pub fn default_args_for_program(
        self,
        program: &Path,
        _enable_native_web_search: bool,
    ) -> Vec<String> {
        let stem = program
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        match self {
            Self::CodexAppServer => {
                if stem.starts_with("codex") || stem.is_empty() {
                    Self::CodexAppServer.default_args()
                } else {
                    vec!["app-server".to_owned()]
                }
            }
            Self::GrokAcp => {
                if stem.starts_with("grok") || stem.is_empty() {
                    Self::GrokAcp.default_args()
                } else {
                    vec!["acp".to_owned()]
                }
            }
            // Whatever the binary is called: `--tools ""` and `--strict-mcp-config` keep the CLI's
            // own tools and the user's MCP servers out of every session.
            Self::CodeBuddyAcp => Self::CodeBuddyAcp.default_args(),
            Self::PiRpc => pi_rpc_isolation_args(ensure_pi_rpc_bridge_script().as_deref()),
        }
    }
}

/// CLI flags turning off Pi's built-in host tools, extensions, MCP servers, skills, templates,
/// and workspace discovery so `pi --mode rpc` acts strictly as an inference + bridged-tool session.
pub const PI_RPC_SUPPRESSED_FLAGS: [&str; 10] = [
    "--no-session",
    "--no-builtin-tools",
    "--no-extensions",
    "--no-mcp",
    "--no-skills",
    "--no-prompt-templates",
    "--no-context-files",
    "--no-themes",
    "--no-approve",
    "--offline",
];

#[must_use]
pub fn pi_rpc_isolation_args(bridge_script: Option<&Path>) -> Vec<String> {
    let mut args = Vec::with_capacity(14);
    args.push("--mode".to_owned());
    args.push("rpc".to_owned());
    // Note: keep network enabled for model catalog / OAuth token refresh at turn time; omit --offline.
    for flag in [
        "--no-session",
        "--no-builtin-tools",
        "--no-extensions",
        "--no-mcp",
        "--no-skills",
        "--no-prompt-templates",
        "--no-context-files",
        "--no-themes",
        "--no-approve",
    ] {
        args.push(flag.to_owned());
    }
    if let Some(script) = bridge_script {
        args.push("-e".to_owned());
        args.push(script.display().to_string());
    }
    args
}

/// Materializes Liftgate's embedded ESM tool-bridge extension inside an owner-only directory so
/// `pi --mode rpc -e <path>` can load it safely on multi-user hosts.
#[must_use]
pub fn ensure_pi_rpc_bridge_script() -> Option<PathBuf> {
    #[cfg(unix)]
    let dir = {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        // SAFETY: `geteuid()` is a pure async-signal-safe POSIX query with no preconditions.
        let uid = unsafe { libc::geteuid() };
        let d = std::env::temp_dir().join(format!("liftgate-pi-rpc-{uid}"));
        std::fs::create_dir_all(&d).ok()?;
        let meta = std::fs::symlink_metadata(&d).ok()?;
        if !meta.is_dir() || meta.file_type().is_symlink() || meta.uid() != uid {
            return None;
        }
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700)).ok()?;
        d
    };
    #[cfg(not(unix))]
    let dir = {
        let d = std::env::temp_dir().join("liftgate-pi-rpc");
        std::fs::create_dir_all(&d).ok()?;
        d
    };

    let path = dir.join(format!(
        "bridge-{}.mjs",
        env!("CARGO_PKG_VERSION").replace('.', "_")
    ));
    let expected = liftgate_pi_catalog::LIFTGATE_PI_RPC_BRIDGE_MJS.as_bytes();
    let up_to_date = std::fs::symlink_metadata(&path)
        .ok()
        .is_some_and(|m| m.is_file() && !m.file_type().is_symlink())
        && std::fs::read(&path)
            .ok()
            .is_some_and(|existing| existing == expected);
    if !up_to_date {
        let tmp = dir.join(format!("bridge-{}.tmp", std::process::id()));
        std::fs::write(&tmp, expected).ok()?;
        let _ = std::fs::rename(&tmp, &path);
    }
    Some(path)
}

mod dynamic_tools;
pub use dynamic_tools::*;

mod session;
pub use session::*;

mod events;
use events::*;
