//! What `omp --mode rpc` needs beyond JSONL framing: the flags a gateway session runs it with, and
//! typed classification of upstream failures it reports on commands, assistant messages, or
//! `prompt_result.error`.

use std::path::Path;

use serde_json::Value;

use crate::stdio_rpc::{StatefulRpcError, UpstreamFailure};

/// The flags every gateway session runs `omp --mode rpc` with: no session persistence, no built-in
/// tools, LSP, PTY, extensions, skills, rules, context files, background title generation, or
/// startup prewalk, so only the caller's tools (via `set_host_tools`) and system prompt apply.
pub const OMP_RPC_ARGS: [&str; 13] = [
    "--mode",
    "rpc",
    "--no-session",
    "--tools",
    "",
    "--no-lsp",
    "--no-pty",
    "--no-extensions",
    "--no-skills",
    "--no-rules",
    "--no-context-files",
    "--no-title",
    "--no-prewalk",
];

/// [`OMP_RPC_ARGS`] plus `-e <bridge>`, which loads even under `--no-extensions`.
#[must_use]
pub fn omp_rpc_args(bridge: &Path) -> Vec<String> {
    let mut args: Vec<String> = OMP_RPC_ARGS.iter().map(|&a| a.to_owned()).collect();
    args.push("-e".to_owned());
    args.push(bridge.display().to_string());
    args
}

const OMP_UNCLASSIFIED: i64 = -32603;

/// An error in the exchange with `omp` itself (not the upstream model provider).
#[must_use]
pub fn omp_protocol_error(message: &str) -> StatefulRpcError {
    StatefulRpcError::Rpc {
        code: OMP_UNCLASSIFIED,
        message: message.to_owned(),
    }
}

/// Classifies a failure `omp` reports as text (optionally paired with `httpStatus` from
/// `prompt_result.error`).
#[must_use]
pub fn classify_omp_error(text: &str, http_status: Option<u64>) -> StatefulRpcError {
    let trimmed = text.trim();
    let message = if trimmed.is_empty() {
        "omp refused the command"
    } else {
        trimmed
    };
    let lower = message.to_ascii_lowercase();

    if lower.contains("auth broker request failed")
        || lower.contains("no credentials found")
        || lower.contains("not logged in")
    {
        return StatefulRpcError::Upstream {
            kind: UpstreamFailure::AuthRequired,
            message: message.to_owned(),
            refusal: None,
        };
    }

    let classified = crate::pi::classify_pi_error(message);
    if !matches!(classified, StatefulRpcError::Rpc { .. }) {
        return classified;
    }

    if let Some(status) = http_status {
        let kind = match status {
            401 | 403 => Some(UpstreamFailure::AuthRequired),
            402 => Some(UpstreamFailure::QuotaExhausted),
            413 => Some(UpstreamFailure::ContextOverflow),
            400 | 422 => Some(UpstreamFailure::InvalidRequest),
            429 => {
                return StatefulRpcError::RateLimited {
                    code: 429,
                    message: message.to_owned(),
                };
            }
            500 | 502 | 503 | 504 | 529 => Some(UpstreamFailure::Unavailable),
            _ => None,
        };
        if let Some(kind) = kind {
            return StatefulRpcError::Upstream {
                kind,
                message: message.to_owned(),
                refusal: None,
            };
        }
    }

    classified
}

/// Classifies `prompt_result.error` (`{ message, httpStatus, code }`).
#[must_use]
pub fn classify_omp_prompt_error(error: Option<&Value>) -> StatefulRpcError {
    let Some(err) = error else {
        return classify_omp_error("the provider failed the turn", None);
    };
    let message = err
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("the provider failed the turn");
    let http_status = err.get("httpStatus").and_then(Value::as_u64);
    if err.get("code").and_then(Value::as_str) == Some("cost_cap") {
        return StatefulRpcError::Upstream {
            kind: UpstreamFailure::QuotaExhausted,
            message: message.to_owned(),
            refusal: None,
        };
    }
    classify_omp_error(message, http_status)
}
