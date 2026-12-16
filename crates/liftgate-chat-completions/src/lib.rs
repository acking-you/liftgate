//! Chat Completions at the edge of the gateway. A turn uses the existing
//! Responses request, result and event stream, independent of its provider.

use liftgate_types::openai::{OpenAiErrorBody, OpenAiErrorEnvelope};
use thiserror::Error;

mod request;
mod response;
mod stream;
mod tools;

pub use request::ChatRequest;
pub use response::completion;
pub use stream::{ChatStream, StreamError};
pub use tools::{ToolMismatch, ToolPolicy};

#[derive(Debug, Error)]
pub enum RequestError {
    #[error("Invalid Chat Completions request at line {}, column {}.", .0.line(), .0.column())]
    Json(#[from] serde_json::Error),
    #[error("{message}")]
    Invalid {
        param: &'static str,
        message: &'static str,
    },
}

fn invalid(param: &'static str, message: &'static str) -> RequestError {
    RequestError::Invalid { param, message }
}

impl From<RequestError> for OpenAiErrorEnvelope {
    fn from(error: RequestError) -> Self {
        let (param, code) = match error {
            RequestError::Invalid { param, .. } => (Some(param.to_owned()), "invalid_value"),
            RequestError::Json(_) => (None, "invalid_request"),
        };
        Self {
            error: OpenAiErrorBody {
                message: error.to_string(),
                error_type: "invalid_request_error",
                param,
                code,
            },
        }
    }
}

impl From<ToolMismatch> for OpenAiErrorEnvelope {
    fn from(error: ToolMismatch) -> Self {
        Self {
            error: OpenAiErrorBody {
                message: error.to_string(),
                error_type: "server_error",
                param: None,
                code: "tool_choice_mismatch",
            },
        }
    }
}
