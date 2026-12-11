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

    // Before throttling, as Pi orders them: providers send most of these as a 429.
    let kind = if has("is not available on the google ai ultra plan") {
        // A model the plan does not include: the request is refused, not the instance.
        UpstreamFailure::InvalidRequest
    } else if is_plan_limit(&lower) {
        UpstreamFailure::QuotaExhausted
    } else if has("rate limit")
        || has("rate_limit")
        || has("too many requests")
        || has("resource_exhausted")
        || status("429")
    {
        // Pi reads these as throttling, never as an overflow.
        return StatefulRpcError::RateLimited { code: 429, message };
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
        // Oh My Pi's wording: its commands' errors are classed here too.
        || has("omp login")
        || has("no credentials found")
        || has("auth broker request failed")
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

/// A plan, budget or balance used up, which resets in hours rather than seconds: Pi's own list
/// (`NON_RETRYABLE_PROVIDER_LIMIT_ERROR_PATTERN` in pi-ai's `utils/retry.js`), with the wording
/// other providers use for the same.
fn is_plan_limit(lower: &str) -> bool {
    const PHRASES: [&str; 15] = [
        "gousagelimiterror",
        "freeusagelimiterror",
        "monthly usage limit reached",
        "available balance",
        "insufficient_quota",
        "out of budget",
        "quota exceeded",
        "exceeded your current quota",
        "billing",
        "credit balance is too low",
        "subscription_sharing_usage_limit_exceeded",
        "subscription_sharing_workplace_individual_usage_limit_exceeded",
        "monthly google ai ultra allowance reached",
        "allowance reached",
        "usage limit reached",
    ];
    PHRASES.iter().any(|p| lower.contains(p)) || reached_allowance(lower) || zhipu_plan_limit(lower)
}

/// Google's own allowance wording: `reached your monthly … allowance` (or `limit`), or
/// `reached today's … limit`.
fn reached_allowance(lower: &str) -> bool {
    ["reached your monthly ", "reached today's "]
        .iter()
        .any(|lead| {
            lower.match_indices(lead).any(|(at, _)| {
                lower
                    .get(at.saturating_add(lead.len())..)
                    .is_some_and(|rest| rest.contains("allowance") || rest.contains("limit"))
            })
        })
}

/// Zhipu / Z.ai error code 1308 (`"code": 1308` or `"code":"1308"`): the plan's limit, sent as a
/// 429.
fn zhipu_plan_limit(lower: &str) -> bool {
    lower.match_indices("\"code\"").any(|(at, key)| {
        let Some(rest) = lower.get(at.saturating_add(key.len())..) else {
            return false;
        };
        let Some(value) = rest.trim_start().strip_prefix(':') else {
            return false;
        };
        let value = value.trim_start();
        let value = value.strip_prefix('"').unwrap_or(value);
        value
            .strip_prefix("1308")
            .is_some_and(|after| !after.starts_with(|c: char| c.is_ascii_digit()))
    })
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
