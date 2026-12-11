//! What `pi --mode rpc` needs beyond JSON-RPC: the flags a gateway session runs it with, and the
//! classes of the failures it reports only as text.

use std::path::Path;

use crate::stdio_rpc::{StatefulRpcError, UpstreamFailure};

/// The flags every gateway session runs `pi --mode rpc` with: no session file, and none of Pi's
/// own tools, extensions, MCP servers, skills, prompt templates, context files, themes or
/// project-local files, so the caller's tools (through the bridge) are the only ones.
pub const PI_RPC_ARGS: [&str; 11] = [
    "--mode",
    "rpc",
    "--no-session",
    "--no-builtin-tools",
    "--no-extensions",
    "--no-mcp",
    "--no-skills",
    "--no-prompt-templates",
    "--no-context-files",
    "--no-themes",
    "--no-approve",
];

/// [`PI_RPC_ARGS`] and the bridge extension (`-e <bridge>`), which explicit paths load even with
/// `--no-extensions`.
#[must_use]
pub fn pi_rpc_args(bridge: &Path) -> Vec<String> {
    let mut args: Vec<String> = PI_RPC_ARGS.iter().map(|&a| a.to_owned()).collect();
    args.push("-e".to_owned());
    args.push(bridge.display().to_string());
    args
}

/// The JSON-RPC "internal error" code, for a failure Pi does not explain further.
const PI_UNCLASSIFIED: i64 = -32603;

/// An error in the exchange with Pi itself (not the upstream's).
#[must_use]
pub fn pi_protocol_error(message: &str) -> StatefulRpcError {
    StatefulRpcError::Rpc {
        code: PI_UNCLASSIFIED,
        message: message.to_owned(),
    }
}

/// The typed error of a failure Pi reports only as text: a command's `error`, or an assistant
/// message's `errorMessage`. Pi passes each provider's own wording on, so the classes follow the
/// wording Pi's own retry and overflow rules recognize; anything else stays unclassified.
#[must_use]
pub fn classify_pi_error(text: &str) -> StatefulRpcError {
    let message = text.trim().to_owned();
    let lower = message.to_ascii_lowercase();
    let has = |needle: &str| lower.contains(needle);
    let status = |code: &str| has_status(&lower, code);

    // Pi reads these as throttling, never as an overflow.
    if has("rate limit")
        || has("rate_limit")
        || has("too many requests")
        || has("resource_exhausted")
        || status("429")
    {
        return StatefulRpcError::RateLimited { code: 429, message };
    }
    let kind = if has("insufficient_quota")
        || has("quota exceeded")
        || has("exceeded your current quota")
        || has("usage limit")
        || has("credit balance is too low")
        || has("monthly allowance")
    {
        UpstreamFailure::QuotaExhausted
    } else if has("prompt is too long")
        || has("prompt too long")
        || has("context window")
        || has("context length")
        || has("context_length_exceeded")
        || has("maximum context length")
        || has("input token count")
        || has("input is too long")
        || has("too many tokens")
        || has("token limit exceeded")
        || has("request_too_large")
    {
        UpstreamFailure::ContextOverflow
    } else if status("401")
        || status("403")
        || has("unauthorized")
        || has("invalid api key")
        || has("invalid_api_key")
        || has("incorrect api key")
        || has("no api key")
        || has("authentication")
        || has("invalid_grant")
        || has("token has expired")
        || has("run /login")
        || has("pi auth login")
    {
        UpstreamFailure::AuthRequired
    } else if has("overloaded")
        || has("service unavailable")
        || has("internal server error")
        || has("bad gateway")
        || has("gateway timeout")
        || ["500", "502", "503", "504", "529"]
            .iter()
            .any(|code| status(code))
    {
        UpstreamFailure::Unavailable
    } else if has("fetch failed")
        || has("econnreset")
        || has("econnrefused")
        || has("etimedout")
        || has("socket hang up")
        || has("network error")
    {
        UpstreamFailure::Connection
    } else if has("invalid_request_error") || status("400") {
        UpstreamFailure::InvalidRequest
    } else {
        return StatefulRpcError::Rpc {
            code: PI_UNCLASSIFIED,
            message,
        };
    };
    StatefulRpcError::Upstream {
        kind,
        message,
        refusal: None,
    }
}

/// Whether `lower` names HTTP status `code` as a number of its own (`429`, `(429)`,
/// `status 429:`), never inside a longer number or id.
fn has_status(lower: &str, code: &str) -> bool {
    lower.match_indices(code).any(|(at, _)| {
        let before = lower.get(..at).and_then(|s| s.chars().next_back());
        let after = lower
            .get(at.saturating_add(code.len())..)
            .and_then(|s| s.chars().next());
        !before.is_some_and(|c| c.is_ascii_alphanumeric())
            && !after.is_some_and(|c| c.is_ascii_alphanumeric())
    })
}
