//! Drives unmodified interactive Claude Code sessions. No API keys or SDK transport.
//! The terminal is for input and readiness only. Authenticated hooks identify
//! the turn and its public output in the CLI's own session.

mod display;
mod driver;
mod files;
mod guard;
mod hooks;
mod input;
pub use input::{MAX_IMAGE_BYTES, MAX_IMAGES, MAX_INPUT, normalized_bytes};
mod launch;
mod monitor;
pub use monitor::Monitor;
mod resume;
pub use resume::{Checkpoint, ResumeKey};
mod public_output;
mod usage;
pub use liftgate_recovery::BodySource;
pub use usage::{PromptUsage, Sample as UsageSample, Usage, UsageTap};

pub use driver::{Command, Event, Image, Launch, Prepared, Session};
pub use guard::run_hook_helper;
pub use hooks::{HookRegistry, Ingress, MAX_BODY, Observation, ToolObservations, Window};
pub use launch::{CatalogSupport, Installation, Login, Mode, Setup, SignIn};

use std::time::Duration;
use thiserror::Error;

const RESPONSE_TIMEOUT: Duration = Duration::from_secs(600);
// Reject stale client results before the bridge cancels the turn. Let the
// bridge cancel before the CLI can synthesize its own timeout result.
const MCP_TIMEOUT: Duration = Duration::from_secs(600);
const BRIDGE_TIMEOUT: Duration = MCP_TIMEOUT.saturating_sub(Duration::from_secs(10));
/// Upper bound on how long a suspended Claude Code session accepts tool results.
pub const CLIENT_TOOL_TTL: Duration = BRIDGE_TIMEOUT.saturating_sub(Duration::from_secs(5));

/// No terminal output, hook content, prompt text or credentials in diagnostics.
#[derive(Debug, Error)]
pub enum Error {
    #[error("Claude Code requires macOS or Linux and a dedicated instance directory")]
    Isolation,
    #[error("install the native Claude Code CLI v2.1.332 or later")]
    Version,
    #[error(
        "finish sign-in, folder trust and Code Mode setup in the provider's Claude Code terminal, then exit"
    )]
    Setup,
    #[error("Claude Code selected a different model")]
    Model,
    #[error(
        "Claude Code did not confirm the configured Code Mode. Check the instance setting and complete setup in the provider terminal"
    )]
    Mode,
    #[error("Claude Code sign-in changed. Start a new conversation on the current account")]
    SignInChanged,
    #[error("Claude Code requires subscription sign-in in this instance")]
    Auth,
    #[error("Claude Code reached a usage limit")]
    RateLimit,
    #[error("Claude Code exceeded the model context window")]
    Context,
    #[error("Claude Code rejected the request")]
    Invalid,
    #[error("Claude Code could not verify a completed session for resume")]
    Resume,
    #[error(
        "A tool may already have run for this Claude Code request. Check its result before sending a different follow-up"
    )]
    ToolInterrupted,
    #[error("Claude Code service error")]
    Service,
    #[error("Claude Code exited or its callback channel closed")]
    Closed,
    #[error("Claude Code received an unexpected tool, dialog or callback")]
    Unexpected,
    #[error("Claude Code output incomplete or inconsistent")]
    Incomplete,
    #[error("Claude Code did not confirm delivery of the exact input")]
    Delivery,
    #[error("Claude Code input preparation timed out before Enter. The prompt was not submitted")]
    PrepareTimeout,
    #[error("Claude Code input confirmation timed out after Enter. Delivery is unknown")]
    AckTimeout,
    #[error("Claude Code did not accept the pasted image. The prompt was not submitted")]
    Image,
    #[error("Claude Code input cannot be delivered safely")]
    Input,
    #[error("Claude Code turn interrupted")]
    Interrupted,
    #[error("timed out waiting for Claude Code")]
    Timeout,
    #[error(
        "Claude Code {field} exceeds the pre-submit limit ({actual} > {limit}). The prompt was not submitted"
    )]
    InputLimit {
        field: &'static str,
        actual: usize,
        limit: usize,
    },
    #[error("Claude Code reached the {field} limit ({limit})")]
    BufferLimit { field: &'static str, limit: usize },
    #[error("could not generate the local callback capability")]
    Random,
    #[error("Claude Code local I/O failed")]
    Io(#[from] std::io::Error),
    #[error("could not supervise Claude Code")]
    Group(#[from] liftgate_process_group::ProcessGroupError),
    #[error("Claude Code terminal I/O failed")]
    Terminal(#[from] liftgate_headless_pty::HeadlessPtyError),
    #[error("invalid Claude Code configuration")]
    Config(#[from] serde_json::Error),
}
