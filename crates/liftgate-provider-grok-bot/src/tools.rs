//! The harness's tools on Grok Bot's wire, and the bot's own web activity.

use base64::Engine as _;
use liftgate_chat_tools::ToolBridge;
use liftgate_grok_bot_proto::{
    desktop_mcp::ToolInfo, messages::AgentLiveActivity, transcript::ToolCallEntry,
};
use liftgate_provider_stateful::adapters::HostedWebActivity;
use serde_json::Value;

/// The tools the bot's `lg` desktop MCP server lists.
pub(crate) fn desktop_tools(tools: &ToolBridge) -> Vec<ToolInfo> {
    tools
        .listed()
        .iter()
        .map(|tool| ToolInfo {
            name: tool.name.clone(),
            description: tool.description.clone(),
            input_schema_json: tool.input_schema_json.clone(),
        })
        .collect()
}

const ANTHROPIC_TOOL_ID_PREFIX: &str = "toolu_lg_gb_v1_";

/// The id an Anthropic client sees for a Grok Bot tool call: a fixed prefix and the original id
/// in URL-safe Base64, so any id becomes a valid, reversible `toolu_` id.
#[must_use]
pub fn anthropic_grok_bot_tool_id(original: &str) -> String {
    format!(
        "{ANTHROPIC_TOOL_ID_PREFIX}{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(original)
    )
}

const WEB_FETCH_TOOLS: [&str; 6] = [
    "web_fetch",
    "webfetch",
    "fetch_url",
    "open_page",
    "browse",
    "browse_page",
];
const WEB_SEARCH_TOOLS: [&str; 6] = [
    "web_search",
    "websearch",
    "x_search",
    "xsearch",
    "search_web",
    "internet_search",
];

fn is_url(s: &str) -> bool {
    s.starts_with("https://") || s.starts_with("http://")
}

/// The bot's web search or fetch, from its live activity.
pub(crate) fn hosted_web_from_activity(act: &AgentLiveActivity) -> Option<HostedWebActivity> {
    let kind = act.kind.trim().to_ascii_lowercase();
    let tool = act.tool.trim().to_ascii_lowercase();
    let (target, detail) = (act.target.trim(), act.detail.trim());
    let id = |fallback: String| {
        let call_id = act.call_id.trim();
        if call_id.is_empty() {
            fallback
        } else {
            call_id.to_owned()
        }
    };
    let is_fetch = WEB_FETCH_TOOLS.contains(&tool.as_str())
        || matches!(kind.as_str(), "fetch" | "web_fetch" | "browse")
        || ((kind == "web" || tool.contains("web")) && is_url(target));
    if is_fetch {
        let url = if is_url(target) || !is_url(detail) {
            target
        } else {
            detail
        };
        if url.is_empty() {
            return None;
        }
        return Some(HostedWebActivity::Fetch {
            id: id(format!("web_fetch:{url}")),
            url: url.to_owned(),
            pattern: (!detail.is_empty() && detail != url).then(|| detail.to_owned()),
        });
    }
    let is_search = WEB_SEARCH_TOOLS.contains(&tool.as_str())
        || matches!(kind.as_str(), "search" | "web_search" | "x_search");
    is_search.then(|| {
        let query = [target, detail].into_iter().find(|s| !s.is_empty());
        HostedWebActivity::Search {
            id: id(format!("web_search:{}", query.unwrap_or("live"))),
            query: query.map(str::to_owned),
        }
    })
}

/// The bot's web search or fetch, from a transcript `tool-call` row.
pub(crate) fn hosted_web_from_row(call: &ToolCallEntry, seq: u64) -> Option<HostedWebActivity> {
    let name = call.name.trim().to_ascii_lowercase();
    let arg = |key: &str| {
        call.args
            .as_ref()
            .and_then(|args| args.get(key))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let id = call
        .tool_call_id
        .as_deref()
        .filter(|id| !id.trim().is_empty())
        .or_else(|| (!call.id.trim().is_empty()).then_some(call.id.as_str()))
        .map_or_else(|| format!("web-row-{seq}"), str::to_owned);
    if WEB_SEARCH_TOOLS.contains(&name.as_str()) {
        return Some(HostedWebActivity::Search {
            id,
            query: arg("query").or_else(|| arg("q")),
        });
    }
    if WEB_FETCH_TOOLS.contains(&name.as_str()) {
        return Some(HostedWebActivity::Fetch {
            id,
            url: arg("url").or_else(|| arg("href"))?,
            pattern: arg("pattern").or_else(|| arg("prompt")),
        });
    }
    None
}
