//! XML fallback for client tool calls. Providers own the transport and the actual dispatch.
#![forbid(unsafe_code)]

use std::collections::HashSet;

use liftgate_tool_parser::{
    FrameError, MAX_XML_BYTES, MAX_XML_CALLS, normalize_framed_apply_patch,
};
pub use liftgate_tool_parser::{IncrementalToolParser, ParsedStreamItem, ParsedToolCall};
use serde_json::{Map, Value};

mod prompt;
pub use prompt::{append_invocation_rules, correction_prompt};
mod telemetry;
pub use telemetry::{FallbackReason, XmlCounters, XmlEvent};

/// What the receiver has already published determines which recovery is safe.
#[derive(Clone, Copy, Debug)]
pub enum Delivery {
    Streaming {
        clean_eof: bool,
        delivered: bool,
        exposed: bool,
    },
    ValidatedBatch {
        settled: bool,
        corrected: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recovery {
    KeepDelivered,
    RequestCorrection,
    Abort,
}

/// No payload or model-provided name goes into correction prompts or diagnostics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XmlIssue {
    Truncated,
    Malformed,
    Unavailable,
    Oversized,
    InvalidArguments,
    InvalidScript,
    InvalidPatch,
}

impl From<FrameError> for XmlIssue {
    fn from(error: FrameError) -> Self {
        match error {
            FrameError::Truncated => Self::Truncated,
            FrameError::Malformed => Self::Malformed,
            FrameError::Oversized => Self::Oversized,
        }
    }
}

impl XmlIssue {
    #[must_use]
    pub const fn recovery(self, delivery: Delivery) -> Recovery {
        match delivery {
            // Only clean EOF can discard a tail. An already started SSE item
            // must have a terminal event, even after earlier completed calls.
            Delivery::Streaming {
                clean_eof: true,
                delivered: true,
                exposed: false,
            } if matches!(self, Self::Truncated) => Recovery::KeepDelivered,
            // A provisional transcript may still be rewritten. Never prompt
            // for a correction after a sibling has reached the client.
            Delivery::ValidatedBatch {
                settled: true,
                corrected: false,
            } => Recovery::RequestCorrection,
            Delivery::Streaming { .. } | Delivery::ValidatedBatch { .. } => Recovery::Abort,
        }
    }

    #[must_use]
    pub const fn reason(self) -> &'static str {
        match self {
            Self::Truncated => "an unterminated tool block",
            Self::Malformed => "a malformed tool block",
            Self::Unavailable => "a call to an unavailable tool",
            Self::Oversized => "an oversized tool batch",
            Self::InvalidArguments => "invalid tool arguments",
            Self::InvalidScript => "an exec call without a unique script",
            Self::InvalidPatch => "an incomplete or invalid V4A patch",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolKind {
    Function,
    Custom,
    Unavailable,
}

/// Keep the original JSON spelling for streaming clients and the decoded
/// object for batch dispatch or schema coercion. Literal input has no object.
pub struct CheckedCall {
    pub name: String,
    pub arguments: String,
    pub object: Option<Map<String, Value>>,
}

/// One model reply. Repeated calls in a later round with new tool results
/// are independent and must not be deduplicated against earlier rounds.
#[derive(Default)]
pub struct XmlCalls {
    seen: HashSet<(String, bool, String)>,
    bytes: usize,
    duplicates: usize,
}

impl XmlCalls {
    #[must_use]
    pub fn saw_name(&self, name: &str) -> bool {
        self.seen.iter().any(|(previous, ..)| previous == name)
    }

    #[must_use]
    pub fn report(&self, parser: &IncrementalToolParser) -> XmlEvent {
        XmlEvent::Parsed {
            calls: self.seen.len(),
            duplicates: self.duplicates,
            recovered: parser.recovered_envelopes(),
        }
    }

    /// Returns None for a replay within this reply. Count duplicates against
    /// the budget too, so chunk boundaries cannot bypass the parser's limit.
    pub fn accept(
        &mut self,
        mut call: ParsedToolCall,
        kind: ToolKind,
    ) -> Result<Option<CheckedCall>, XmlIssue> {
        self.bytes = self
            .bytes
            .saturating_add(call.name.len())
            .saturating_add(call.arguments.len());
        if self.seen.len() + self.duplicates >= MAX_XML_CALLS || self.bytes > MAX_XML_BYTES {
            return Err(XmlIssue::Oversized);
        }
        if kind == ToolKind::Unavailable {
            return Err(XmlIssue::Unavailable);
        }
        if matches!(call.name.as_str(), "exec" | "apply_patch") {
            if kind == ToolKind::Custom {
                call.arguments = literal(&call.name, call.arguments, call.is_raw_input)?;
                call.is_raw_input = true;
            } else if call.is_raw_input {
                // A function named exec or apply_patch owns its object schema.
                return Err(XmlIssue::InvalidArguments);
            }
        }
        let (key, object) = if call.is_raw_input {
            (call.arguments.clone(), None)
        } else {
            let mut args = serde_json::from_str::<Map<String, Value>>(&call.arguments)
                .map_err(|_| XmlIssue::InvalidArguments)?;
            // The workspace preserves insertion order. A replay can reorder
            // fields at any depth without changing the invocation.
            args.sort_keys();
            args.values_mut().for_each(Value::sort_all_objects);
            let key = serde_json::to_string(&args).map_err(|_| XmlIssue::InvalidArguments)?;
            (key, Some(args))
        };
        if !self
            .seen
            .insert((call.name.clone(), call.is_raw_input, key))
        {
            self.duplicates += 1;
            return Ok(None);
        }
        Ok(Some(CheckedCall {
            name: call.name,
            arguments: call.arguments,
            object,
        }))
    }
}

fn literal(name: &str, arguments: String, raw: bool) -> Result<String, XmlIssue> {
    let patch = name == "apply_patch";
    let body = if raw {
        arguments
    } else {
        let object = serde_json::from_str::<Map<String, Value>>(&arguments)
            .map_err(|_| XmlIssue::InvalidArguments)?;
        if object.len() != 1 {
            return Err(XmlIssue::InvalidArguments);
        }
        let Some((key, Value::String(text))) = object.into_iter().next() else {
            return Err(XmlIssue::InvalidArguments);
        };
        match (patch, key.as_str()) {
            (_, "input") | (true, "patch" | "diff" | "content") | (false, "code") => text,
            _ => return Err(XmlIssue::InvalidArguments),
        }
    };
    if patch {
        normalize_framed_apply_patch(&body).ok_or(XmlIssue::InvalidPatch)
    } else if body.trim().is_empty() {
        Err(XmlIssue::InvalidScript)
    } else {
        Ok(body)
    }
}

/// A provisional transcript never exposes a partial batch, even when the
/// first call is valid. Only the provider can preflight local tool results.
#[derive(Default)]
pub struct XmlBatch {
    checked: XmlCalls,
    pending: Vec<(String, Map<String, Value>)>,
    issue: Option<XmlIssue>,
}

impl XmlBatch {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty() && self.issue.is_none()
    }

    #[must_use]
    pub const fn issue(&self) -> Option<XmlIssue> {
        self.issue
    }

    pub fn reject(&mut self, issue: XmlIssue) {
        self.issue.get_or_insert(issue);
        self.pending.clear();
    }

    pub fn push(&mut self, call: ParsedToolCall, kind: ToolKind) {
        if self.issue.is_some() {
            return;
        }
        match self.checked.accept(call, kind) {
            Ok(Some(call)) => {
                let args = call.object.unwrap_or_else(|| {
                    Map::from_iter([("input".to_owned(), Value::String(call.arguments))])
                });
                self.pending.push((call.name, args));
            }
            Ok(None) => {}
            Err(issue) => self.reject(issue),
        }
    }

    #[must_use]
    pub fn report(&self, parser: &IncrementalToolParser) -> XmlEvent {
        self.checked.report(parser)
    }

    pub fn into_calls(self) -> impl Iterator<Item = (String, Map<String, Value>)> {
        self.pending.into_iter()
    }
}
