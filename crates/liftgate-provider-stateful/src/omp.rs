//! What `omp --mode rpc` needs beyond Pi's records (see [`crate::pi`]): the flags a gateway
//! session runs it with, and the classes of the failures it reports.

use serde_json::Value;

use crate::pi::classify_pi_error;
use crate::stdio_rpc::{StatefulRpcError, UpstreamFailure};

/// The flags every gateway session runs `omp --mode rpc` with: no session file, and none of Oh
/// My Pi's own tools (`--tools ""`), LSP, PTY, extensions, skills, rules, context files, title
/// generation or prewalk, so the caller's tools (`set_host_tools`) are the only ones.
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

/// The JSON-RPC "internal error" code, for a failure Oh My Pi does not explain further.
const OMP_UNCLASSIFIED: i64 = -32603;

/// An error in the exchange with `omp` itself (not the upstream's).
#[must_use]
pub fn omp_protocol_error(message: &str) -> StatefulRpcError {
    StatefulRpcError::Rpc {
        code: OMP_UNCLASSIFIED,
        message: message.to_owned(),
    }
}

/// The typed error of a failure Oh My Pi reports as text, with the HTTP status when it gives
/// one. It passes each provider's wording on as Pi does, so Pi's classes apply first (a plan
/// used up arrives as a 429 too), and the status classes what they leave.
#[must_use]
pub fn classify_omp_error(text: &str, http_status: Option<u64>) -> StatefulRpcError {
    let classified = classify_pi_error(text);
    let StatefulRpcError::Rpc { message, .. } = classified else {
        return classified;
    };
    let kind = match http_status {
        Some(401 | 403) => UpstreamFailure::AuthRequired,
        Some(402) => UpstreamFailure::QuotaExhausted,
        Some(413) => UpstreamFailure::ContextOverflow,
        Some(400 | 422) => UpstreamFailure::InvalidRequest,
        Some(429) => return StatefulRpcError::RateLimited { code: 429, message },
        Some(500 | 502 | 503 | 504 | 529) => UpstreamFailure::Unavailable,
        _ => return omp_protocol_error(&message),
    };
    StatefulRpcError::Upstream {
        kind,
        message,
        refusal: None,
    }
}

/// The typed error of a failed prompt (`prompt_result.error`: `{ message, httpStatus?, code? }`).
/// `cost_cap` is the session's own spending cap, which stays reached until it is raised.
#[must_use]
pub fn classify_omp_prompt_error(error: Option<&Value>) -> StatefulRpcError {
    let field = |key| error.and_then(|err| err.get(key));
    let message = field("message")
        .and_then(Value::as_str)
        .unwrap_or("the provider failed the turn");
    if field("code").and_then(Value::as_str) == Some("cost_cap") {
        return StatefulRpcError::Upstream {
            kind: UpstreamFailure::QuotaExhausted,
            message: message.to_owned(),
            refusal: None,
        };
    }
    classify_omp_error(message, field("httpStatus").and_then(Value::as_u64))
}
