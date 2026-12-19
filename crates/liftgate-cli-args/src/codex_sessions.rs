//! Commands for a local pair of Codex desktop profiles.
use std::path::PathBuf;

use clap::{Args, Subcommand, ValueEnum};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum CodexSide {
    /// The original signed-in Codex App.
    Native,
    /// The default persistent `lg cxa` profile, regardless of its current gateway.
    Liftgate,
}

impl CodexSide {
    #[must_use]
    pub fn other(self) -> Self {
        match self {
            Self::Native => Self::Liftgate,
            Self::Liftgate => Self::Native,
        }
    }

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Liftgate => "liftgate",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum CodexSessionApprovals {
    /// Preapprove only sending messages and continuing chats in the linked pair.
    Direct,
    /// Also let the original App start independent tasks in the Liftgate profile.
    Delegate,
    /// Let Codex decide when the paired tools require review.
    Codex,
}

#[derive(Clone, Debug, Args)]
pub struct CodexSessionsArgs {
    /// Use this official Codex CLI instead of the desktop's bundled CLI.
    #[arg(long, global = true)]
    pub codex_bin: Option<PathBuf>,

    #[command(subcommand)]
    pub action: CodexSessionAction,
}

#[derive(Clone, Debug, Subcommand)]
pub enum CodexSessionAction {
    /// Show recent sessions from both profiles. Search matches titles.
    #[command(visible_alias = "ls")]
    List {
        #[arg(long)]
        side: Option<CodexSide>,
        /// List direct native subagents of this session, including their model and effort.
        #[arg(long)]
        parent: Option<Uuid>,
        #[arg(long)]
        search: Option<String>,
        #[arg(long, default_value_t = 20, value_parser = clap::value_parser!(u32).range(1..=100))]
        limit: u32,
        #[arg(long, requires = "side")]
        cursor: Option<String>,
        #[arg(long)]
        archived: bool,
    },
    /// Show selectable models, provider IDs and native effort levels in the running Liftgate App.
    Models {
        #[arg(long)]
        provider: Option<String>,
        #[arg(long)]
        search: Option<String>,
        /// Update the active App catalog in place without switching gateways or focusing a window.
        #[arg(long)]
        refresh: bool,
    },
    /// Start a persistent Liftgate conversation. Read one task from stdin.
    #[command(visible_alias = "delegate")]
    Start {
        /// A visible ID from lg cxs models, with or without its provider qualifier.
        #[arg(long, short)]
        model: String,
        /// Restrict selection to this exact Liftgate provider ID.
        #[arg(long, short)]
        provider: Option<String>,
        /// Select one of the advertised levels. Omit to use this model's default.
        #[arg(long, short)]
        effort: Option<String>,
        /// Use this workspace instead of the current directory.
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// Wait for a reply for up to this many seconds. The task continues in the background.
        #[arg(long, default_value_t = 0, value_parser = clap::value_parser!(u64).range(0..=600))]
        wait: u64,
    },
    /// Wait for a specific Liftgate message and return its final text reply.
    Wait {
        id: Uuid,
        message_id: Uuid,
        #[arg(long, default_value_t = 60, value_parser = clap::value_parser!(u64).range(0..=600))]
        timeout: u64,
    },
    /// Read the visible conversation. Tool output, instructions and reasoning are excluded.
    Read {
        id: Uuid,
        /// Direct parent of a native subagent. Optional after list --parent. Must match if supplied.
        #[arg(long)]
        parent: Option<Uuid>,
        #[arg(long, default_value_t = 10, value_parser = clap::value_parser!(u32).range(1..=50))]
        limit: u32,
        #[arg(long)]
        cursor: Option<String>,
    },
    /// Open a thread in the profile that owns it.
    Open { id: Uuid },
    /// Continue a conversation in the opposite profile with a local text-history fork.
    #[command(visible_alias = "handoff")]
    Continue {
        id: Uuid,
        /// Select only the most recent completed turns.
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=2000))]
        last: Option<u32>,
        /// Create a new fork even if this source already has a continuation.
        #[arg(long)]
        fresh: bool,
        /// Create the fork without bringing its window to the front.
        #[arg(long)]
        no_open: bool,
    },
    /// Read a message from stdin and enqueue it in the original thread.
    Send {
        id: Uuid,
        /// Leave a sleeping conversation queued until its next resume.
        #[arg(long)]
        queue_only: bool,
        /// Wait up to this many seconds for a correlated turn.
        #[arg(long, default_value_t = 0, value_parser = clap::value_parser!(u64).range(0..=600))]
        wait: u64,
    },
    /// Check a message using the recipient's thread ID and client message ID.
    Status { id: Uuid, message_id: Uuid },
    /// Pair both profiles. New links preapprove message sends and continuations.
    Link {
        /// A new link defaults to direct. A repeat link keeps the existing policy.
        #[arg(long)]
        approvals: Option<CodexSessionApprovals>,
    },
    /// Remove only the managed local session tool entry.
    Unlink,
    #[command(hide = true)]
    RunTask {
        #[arg(long)]
        native_home: PathBuf,
        #[arg(long)]
        native_sqlite_home: Option<PathBuf>,
    },
    #[command(hide = true)]
    Mcp {
        #[arg(long)]
        native_home: PathBuf,
        #[arg(long)]
        native_sqlite_home: Option<PathBuf>,
        #[arg(long)]
        client: CodexSide,
        /// Bind this process to the exact permission mode it was started with.
        #[arg(long)]
        direct: bool,
        #[arg(long, conflicts_with = "direct")]
        delegate: bool,
    },
}
