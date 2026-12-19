//! Why a routing command failed, and what the CLI suggests doing about it.

use std::path::PathBuf;

use liftgate_core::error::{CliError, CommandError, CommandFailure};
use liftgate_routing::ManageError;
use liftgate_types::error::ValidationError;
use liftgate_types::provider::ProviderIdError;
use liftgate_types::route::RouteIdError;
use thiserror::Error;

/// Why a `lg route add` member is not `<instance>[:<model>][=<weight>]`.
#[derive(Debug, Error)]
pub enum RouteMemberSpecError {
    #[error("invalid instance id")]
    Provider(#[source] ProviderIdError),
    #[error("invalid model id")]
    Model(#[source] ValidationError),
    #[error("the weight is not a whole number from 1 up")]
    Weight,
}

/// A refusal from the gateway's routing API: its status and error envelope.
#[derive(Debug)]
pub struct RoutingRefusal {
    pub status: u16,
    pub code: String,
    pub message: String,
    /// The envelope's other fields (`report`, `conflict`, `index`, ...).
    pub detail: serde_json::Map<String, serde_json::Value>,
}

/// Why `lg route`, `lg session`, `lg trace`, `lg cooldown` or `lg mcp` failed. It reaches the CLI
/// as [`CliError::Command`], which [`RoutingError::of`] reads it back from.
#[derive(Debug, Error)]
pub enum RoutingError {
    #[error("invalid route id `{raw}`")]
    InvalidRouteId {
        raw: String,
        #[source]
        source: RouteIdError,
    },

    #[error("invalid route member `{raw}`")]
    InvalidRouteMember {
        raw: String,
        #[source]
        source: RouteMemberSpecError,
    },

    #[error("unknown pool selection `{raw}`")]
    UnknownSelect { raw: String },

    #[error("unknown stick mode `{raw}`")]
    UnknownStick { raw: String },

    #[error("unknown error class `{raw}`")]
    UnknownErrorClass { raw: String },

    #[error("invalid cooldown `{raw}`")]
    InvalidCooldown { raw: String },

    #[error("`--agent-commits` is `direct` or `review`, not `{raw}`")]
    UnknownAgentCommits { raw: String },

    #[error("route `{id}` not found")]
    UnknownRoute { id: String },

    #[error("revision {revision} of route `{id}` not found")]
    UnknownRouteRevision { id: String, revision: u64 },

    #[error("invalid session id `{raw}`")]
    InvalidSessionId { raw: String },

    #[error("session `{id}` not found")]
    UnknownSession { id: String },

    #[error("`self` names the session of this launch, but `LIFTGATE_LAUNCH_ID` is not set")]
    NoLaunchScope,

    #[error("no session of launch `{launch}` has made a request yet")]
    NoSessionForLaunch { launch: String },

    #[error("trace `{id}` not found")]
    UnknownTrace { id: String },

    #[error("there is no open changeset")]
    NoOpenChangeset,

    #[error("{what} lives in the running gateway's memory")]
    NeedsGateway { what: &'static str },

    #[error("the routing change was refused")]
    Change {
        #[source]
        source: Box<ManageError>,
    },

    #[error("the gateway refused the routing call ({}): {}", .0.code, .0.message)]
    Refused(Box<RoutingRefusal>),

    #[error("failed to read or write MCP messages on standard input/output")]
    McpStdio(#[source] std::io::Error),

    #[error("MCP input exceeds {mib} MiB. The bridge stopped before forwarding this line.")]
    McpLineTooLong { mib: u64 },

    #[error(
        "terminal tools require a private key file from lg terminal grant and a loopback or paired HTTPS gateway"
    )]
    TerminalGrant,

    #[error("Use an instance id or route:<id> for --image-route")]
    ImageRoute,

    #[error("failed to start the editor `{editor}`")]
    EditorFailed {
        editor: String,
        #[source]
        source: std::io::Error,
    },

    #[error("the editor `{editor}` exited with status {status}")]
    EditorExited { editor: String, status: i32 },

    #[error("failed to prepare the document to edit at `{}`", path.display())]
    EditDocument {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("`{}` is not a valid route graph document", path.display())]
    GraphDocument {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },

    #[error("invalid model id `{raw}`")]
    InvalidModelId {
        raw: String,
        #[source]
        source: ValidationError,
    },
}

impl RoutingError {
    /// The routing error `err` carries, if it carries one.
    #[must_use]
    pub fn of(err: &CliError) -> Option<&Self> {
        match err {
            CliError::Command(failure) => failure.downcast_ref(),
            _ => None,
        }
    }
}

impl From<RoutingError> for CliError {
    fn from(err: RoutingError) -> Self {
        Self::Command(CommandError::new(err))
    }
}

impl CommandFailure for RoutingError {
    fn recovery_hint(&self, bin: &str) -> Option<String> {
        match self {
            Self::InvalidRouteId { .. } => Some(format!(
                "Run `{bin} route` to list routes; route ids are lowercase letters, digits, `-` and `_` (optional `route:` prefix)."
            )),
            Self::InvalidRouteMember { .. } => Some(format!(
                "Write a member as `<instance>[:<model>][=<weight>]`, e.g. `openai:gpt-5.4=30`; `{bin} provider` lists instance ids."
            )),
            Self::UnknownSelect { .. } => Some(
                "Use `weighted` (the default), `priority`, `least_busy` or `quota`.".to_owned(),
            ),
            Self::UnknownStick { .. } => {
                Some("Use `session` (the default) or `request`.".to_owned())
            }
            Self::UnknownErrorClass { .. } => Some(
                "Use `quota_exhausted`, `rate_limited`, `auth_failed`, `model_unavailable`, `context_overflow`, `upstream_unavailable`, `timeout`, `connection`, `protocol`, `invalid_request`, `slow_start` or `any`."
                    .to_owned(),
            ),
            Self::InvalidCooldown { .. } => {
                Some("Use `auto` (by error), `none`, or a number of seconds.".to_owned())
            }
            Self::UnknownAgentCommits { .. } => Some(format!(
                "`{bin} route settings --agent-commits review` makes an agent's commit wait for you."
            )),
            Self::UnknownRoute { .. } | Self::UnknownRouteRevision { .. } => Some(format!(
                "Run `{bin} route` to list route graphs, or `{bin} route revisions <id>` for a graph's revisions."
            )),
            Self::InvalidSessionId { .. }
            | Self::UnknownSession { .. }
            | Self::NoSessionForLaunch { .. } => Some(format!(
                "Run `{bin} session` to list sessions; ids look like `ses_0123456789ab`."
            )),
            Self::NoLaunchScope => Some(format!(
                "Run it from a harness a launcher started (`{bin} cx`, `{bin} cc`, ...), or name the session: `{bin} session` lists them."
            )),
            Self::UnknownTrace { .. } => Some(format!("Run `{bin} trace` to list recent traces.")),
            Self::NoOpenChangeset => Some(format!(
                "Stage an edit with `--draft` first, e.g. `{bin} route bind codex coding --draft`."
            )),
            Self::NeedsGateway { .. } => Some(format!(
                "Start the gateway first with `{bin} start`, or select a remote gateway with `{bin} remote`."
            )),
            Self::Change { source } => change_hint(source, bin),
            Self::Refused(refusal) => match refusal.code.as_str() {
                "conflict" | "rebase_failed" => Some(format!(
                    "The configuration changed since the changeset was opened: `{bin} route diff` shows both sides; `{bin} route commit --rebase` replays the edits on top."
                )),
                "invalid_draft" => Some(format!(
                    "Fix the problems listed, then commit again; `{bin} route discard` drops the changeset."
                )),
                _ => None,
            },
            Self::EditorFailed { .. } | Self::EditorExited { .. } => Some(
                "Set `VISUAL` or `EDITOR` to your editor (one that waits, e.g. `code --wait`), or pass the document with `--file`."
                    .to_owned(),
            ),
            Self::EditDocument { .. } => Some(
                "Check permissions and free space of the Liftgate state directory (`~/.liftgate`)."
                    .to_owned(),
            ),
            Self::GraphDocument { path, .. } => Some(format!(
                "Your edits are kept at `{}`: fix the JSON and pass it back with `--file`.",
                path.display()
            )),
            Self::ImageRoute | Self::McpStdio(_) | Self::McpLineTooLong { .. } | Self::TerminalGrant | Self::InvalidModelId { .. } => None,
        }
    }
}

/// What to do about a refused routing change.
fn change_hint(source: &ManageError, bin: &str) -> Option<String> {
    match source {
        ManageError::Conflict(_) | ManageError::Rebase { .. } => Some(format!(
            "The configuration changed since the changeset was opened: `{bin} route diff` shows both sides; `{bin} route commit --rebase` replays the edits on top."
        )),
        ManageError::Invalid(_) => Some(format!(
            "Fix the problems listed, then commit again; `{bin} route discard` drops the changeset."
        )),
        ManageError::UnknownChangeset(_) => Some(format!(
            "Run `{bin} route changesets` to list open changesets."
        )),
        ManageError::UnknownRoute(_) => Some(format!("Run `{bin} route` to list route graphs.")),
        ManageError::Store(_) | ManageError::StoreUnavailable(_) => Some(
            "Check permissions and free space of the Liftgate state directory (`~/.liftgate/routing`)."
                .to_owned(),
        ),
        _ => None,
    }
}
