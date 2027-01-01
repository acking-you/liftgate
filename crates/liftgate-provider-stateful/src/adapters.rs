//! Stateful JSON-RPC stdio dialect adapters for codex app-server and grok acp.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub use liftgate_provider_activity::HostedWebActivity;
use liftgate_provider_activity::{Activity, Report};
use liftgate_types::{
    acp::{ACP_PROTOCOL_VERSION, AcpUsage, McpServerConfig},
    canonical::ReasoningEffort,
};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot, watch};

use crate::sessions::SessionKind;
use crate::stdio_rpc::{StatefulRpcError, StdioRpcPeer, StdioSpawnConfig};

const PARALLEL_TOOL_CALL_SETTLE_MS: u64 = 15;

/// Closed set of non-agy stateful stdio session dialects handled by liftgate-provider-stateful.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatefulDialect {
    /// OpenAI codex app-server JSON-RPC 2.0 over stdio.
    CodexAppServer,
    /// An interactive Claude Code session. Only the in-memory adapter speaks JSONL.
    ClaudeCode,
    /// Standard ACP JSON-RPC 2.0 over stdio (grok acp and ACP-compliant CLI agents).
    GrokAcp,
    /// The official CodeBuddy Code CLI over ACP (`codebuddy --acp`): standard ACP without
    /// Grok's `_meta` session profile, with CodeBuddy's quota refusals and per-request credits.
    CodeBuddyAcp,
    /// Pi coding agent (`pi --mode rpc`) JSONL session over stdio.
    PiRpc,
    /// Oh My Pi coding agent (`omp --mode rpc`) JSONL session over stdio with native host tools.
    OmpRpc,
}

impl StatefulDialect {
    /// Whether the dialect speaks ACP (`session/new`, `session/prompt`, loopback MCP tools).
    #[must_use]
    pub const fn is_acp(self) -> bool {
        match self {
            Self::GrokAcp | Self::CodeBuddyAcp => true,
            Self::ClaudeCode | Self::CodexAppServer | Self::PiRpc | Self::OmpRpc => false,
        }
    }

    #[must_use]
    pub const fn uses_loopback_mcp(self) -> bool {
        self.is_acp() || matches!(self, Self::ClaudeCode)
    }

    /// How the sessions of one process are told apart, for a CLI that runs several at once.
    /// CodeBuddy 2.191 stops answering a session when another opens, and gives that session its
    /// own tools back. Pi and Oh My Pi have one session at a time.
    pub(crate) const fn session_kind(self) -> Option<SessionKind> {
        match self {
            Self::CodexAppServer => Some(SessionKind::CodexThread),
            Self::GrokAcp => Some(SessionKind::Acp),
            Self::ClaudeCode | Self::CodeBuddyAcp | Self::PiRpc | Self::OmpRpc => None,
        }
    }

    /// Whether a running session can be given other tools. The rest read theirs once, when the
    /// session opens.
    #[must_use]
    pub const fn takes_new_tools(self) -> bool {
        match self {
            Self::PiRpc | Self::OmpRpc => true,
            Self::CodexAppServer | Self::ClaudeCode | Self::GrokAcp | Self::CodeBuddyAcp => false,
        }
    }
}

/// Client tool declaration bridged into a stateful stdio session (`dynamicTools` or ACP tool catalog).
#[derive(Clone, Debug, Hash)]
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
    /// Where Codex finds its model, if not at OpenAI.
    pub base_url: Option<String>,
}

/// Streaming event emitted by a stateful stdio session turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StatefulStreamEvent {
    /// The authenticated CLI hook matched the full prompt and attachments.
    ClaudeSubmitted,
    ClaudeText(String, liftgate_claude_tui::BodySource),
    /// A public summary committed with the exact, already delivered final answer.
    ClaudeFinalSummary(String),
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
    HostedWeb(HostedWebActivity, Report),
    /// Lifecycle information only. Never forward to the caller as a client tool.
    ProviderTool(Activity),
    /// Tokens spent since the last report; consumers sum these per HTTP turn. `context` is the
    /// usage of the latest model call alone, which shows how full the context window is. `None`
    /// for work beside the conversation, such as summing it up.
    Usage {
        spent: AcpUsage,
        context: Option<AcpUsage>,
    },
    /// A snapshot of one model call's usage under the call's id (CodeBuddy's message id). A
    /// call may report more than once; its latest snapshot stands, and distinct calls add up.
    CallUsage {
        call_id: String,
        usage: AcpUsage,
    },
    /// Credits (in thousandths) one model call spent, as CodeBuddy reports them on
    /// `usage_update`, keyed by the call's message id (else its request id). A key may
    /// report more than once; its latest value stands, and distinct keys add up.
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

impl StatefulStreamEvent {
    /// The usage of one model call of the conversation.
    pub(crate) const fn model_call(usage: AcpUsage) -> Self {
        Self::Usage {
            spent: usage,
            context: Some(usage),
        }
    }
}

/// Token usage of one HTTP turn, which can span several model calls. [`Self::total`] is what they
/// spent together, for accounting. [`Self::context`] is the latest call alone, for the client:
/// each call sends the conversation again, so a client that decides from a sum when to compact
/// does it too early.
///
/// Unkeyed [`StatefulStreamEvent::Usage`] adds up, a [`StatefulStreamEvent::CallUsage`] snapshot
/// replaces the earlier one for its call, and [`StatefulStreamEvent::PromptUsageTotals`] stands in
/// only when neither arrived.
#[derive(Clone, Debug, Default)]
pub struct TurnUsage {
    summed: AcpUsage,
    by_call: HashMap<String, AcpUsage>,
    newest_call_id: Option<String>,
    latest: Option<AcpUsage>,
    saw_call_usage: bool,
}

impl TurnUsage {
    /// Folds one event in. Returns `false` for an event that carries no token usage.
    pub fn record(&mut self, event: &StatefulStreamEvent) -> bool {
        match event {
            StatefulStreamEvent::Usage { spent, context } => {
                self.summed = self.summed.saturating_add(*spent);
                self.record_call(*context);
            }
            StatefulStreamEvent::CallUsage { call_id, usage } => {
                if self.by_call.insert(call_id.clone(), *usage).is_none() {
                    self.newest_call_id = Some(call_id.clone());
                }
                // An earlier call may report again after a newer one.
                let newest = self.newest_call_id.as_ref() == Some(call_id);
                self.record_call(newest.then_some(*usage));
            }
            StatefulStreamEvent::PromptUsageTotals(usage) => {
                // Earlier HTTP turns already accounted for a prompt with per-call usage.
                if !self.saw_call_usage {
                    self.summed = *usage;
                }
            }
            _ => return false,
        }
        true
    }

    fn record_call(&mut self, call: Option<AcpUsage>) {
        self.saw_call_usage = true;
        // A report without a prompt says nothing about the window.
        if let Some(call) = call.filter(|call| call.total_prompt_tokens() > 0) {
            self.latest = Some(call);
        }
    }

    /// The turn's usage: summed deltas plus the latest snapshot of each call.
    #[must_use]
    pub fn total(&self) -> AcpUsage {
        self.by_call
            .values()
            .fold(self.summed, |sum, usage| sum.saturating_add(*usage))
    }

    /// The usage of the latest model call, or the total when the provider reports nothing finer.
    #[must_use]
    pub fn context(&self) -> AcpUsage {
        self.latest.unwrap_or_else(|| self.total())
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
            Self::ClaudeCode => Vec::new(),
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
                "stdio".to_owned(),
            ],
            Self::CodeBuddyAcp => crate::codebuddy::codebuddy_default_args(),
            // The bridge (`-e`) is added by the gateway, which writes it under its state root.
            Self::PiRpc => crate::pi::PI_RPC_ARGS
                .iter()
                .map(|&a| a.to_owned())
                .collect(),
            Self::OmpRpc => crate::omp::OMP_RPC_ARGS
                .iter()
                .map(|&a| a.to_owned())
                .collect(),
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
            Self::ClaudeCode => Vec::new(),
            Self::CodeBuddyAcp => Self::CodeBuddyAcp.default_args(),
            Self::PiRpc => Self::PiRpc.default_args(),
            Self::OmpRpc => Self::OmpRpc.default_args(),
        }
    }
}

mod dynamic_tools;
pub use dynamic_tools::*;

mod session;
pub use session::*;

mod events;
use events::*;

mod pi;
pub use pi::PiSync;

mod omp;
