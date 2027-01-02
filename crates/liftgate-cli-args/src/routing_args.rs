//! The grammar of the routing commands: `lg route`, `lg session`, `lg trace`, `lg cooldown`,
//! `lg guide` and `lg mcp`.

use super::*;

#[derive(Clone, Debug, Default, Args)]
#[command(
    after_help = "Route graphs arrange instances: a pool offers several side by side, a chain falls back from one stage to the next. Edits are staged in a changeset (a draft) and take effect when it is committed, by default at each session's next user turn; --commit does both at once.\n\nExamples:\n  lg route\n  lg route show default\n  lg route add coding --member agy=70 --member codex-app-server=30 --fallback anthropic\n  lg route bind codex coding\n  lg route diff\n  lg route commit -m \"codex sessions try agy first\"\n  lg route default coding --commit\n  lg cx -P route:coding"
)]
pub struct RouteArgs {
    #[command(subcommand)]
    pub action: Option<RouteCommand>,

    /// Emit structured JSON output.
    #[arg(long, global = true)]
    pub json: bool,
}

/// How a routing edit is staged and committed. An edit goes into a draft (the open changeset)
/// and changes nothing until `lg route commit`; `--commit` does both at once.
#[derive(Clone, Debug, Default, Args)]
pub struct StageArgs {
    /// Commit the edit at once instead of staging it in the open changeset.
    #[arg(long)]
    pub commit: bool,

    /// Stage the edit in this open changeset.
    #[arg(long = "changeset", value_name = "ID")]
    pub changeset: Option<String>,

    /// Commit message (with `--commit`).
    #[arg(long, requires = "commit")]
    pub message: Option<String>,

    /// Running sessions take the change at their next request instead of their next user turn
    /// (with `--commit`).
    #[arg(long, requires = "commit")]
    pub now: bool,
}

#[derive(Clone, Debug, Subcommand)]
pub enum RouteCommand {
    /// List route graphs, the default graph, harness bindings and open changesets.
    #[command(visible_alias = "ls")]
    List,

    /// Show one graph as a tree, with the models it serves and the harnesses bound to it.
    #[command(visible_alias = "info")]
    Show(RouteShowArgs),

    /// Create a graph: an empty pool, a copy of `--from`, or a JSON document (`--file`).
    #[command(visible_alias = "create")]
    New(RouteNewArgs),

    /// Shortcut: a graph that pools the `--member`s and falls back to the pooled `--fallback`s.
    #[command(visible_alias = "set")]
    Add(Box<RouteAddArgs>),

    /// Edit a graph's JSON document in `$EDITOR`; it is validated before it is staged.
    Edit(RouteEditArgs),

    /// Delete a graph (no harness may still be bound to it).
    #[command(visible_aliases = ["rm", "delete"])]
    Remove(RouteIdStageArgs),

    /// Make a graph the default for every harness without a binding of its own.
    Default(RouteIdStageArgs),

    /// Bind a harness to a graph; `default` makes it follow the default graph again.
    Bind(RouteBindArgs),

    /// List open changesets.
    Changesets,

    /// Show what an open changeset changes (the newest when no id is given).
    Diff(ChangesetIdArg),

    /// Commit an open changeset (the newest when no id is given).
    Commit(RouteCommitArgs),

    /// Drop an open changeset without applying it.
    Discard(ChangesetIdArg),

    /// Recent routing commits.
    #[command(visible_alias = "log")]
    History,

    /// A graph's saved revisions.
    Revisions(RouteIdArg),

    /// Make an earlier revision of a graph current again (as a new commit).
    Rollback(RouteRollbackArgs),

    /// Show how a graph changed between two saved revisions.
    Compare(RouteCompareArgs),

    /// The fragment library: saved pieces of graphs to paste by name.
    #[command(visible_alias = "fragments")]
    Fragment(FragmentArgs),

    /// How routing changes are made: whether an agent's commit waits for a person.
    Settings(RouteSettingsArgs),
}

#[derive(Clone, Debug, Args)]
pub struct RouteCompareArgs {
    /// Route id (e.g. `coding` or `route:coding`).
    pub id: String,

    /// The earlier revision.
    pub from: u64,

    /// The later revision (the one in effect when omitted).
    pub to: Option<u64>,
}

#[derive(Clone, Debug, Args)]
pub struct FragmentArgs {
    #[command(subcommand)]
    pub action: Option<FragmentCommand>,
}

#[derive(Clone, Debug, Subcommand)]
pub enum FragmentCommand {
    /// List saved fragments.
    #[command(visible_alias = "ls")]
    List,

    /// Print a saved fragment's nodes as JSON.
    Show(FragmentNameArg),

    /// Save nodes of a graph (`--from coding --node n2`) or a JSON file as a fragment.
    Save(FragmentSaveArgs),

    /// Delete a saved fragment (graphs it was pasted into keep their copies).
    #[command(visible_aliases = ["rm", "delete"])]
    Remove(FragmentNameArg),

    /// Paste a saved fragment into a graph (staged in a draft like any edit).
    Paste(FragmentPasteArgs),
}

#[derive(Clone, Debug, Args)]
pub struct FragmentNameArg {
    /// Fragment name.
    pub name: String,
}

#[derive(Clone, Debug, Args)]
pub struct FragmentSaveArgs {
    /// Fragment name: a letter or digit, then letters, digits, `_`, `-` or `.`.
    pub name: String,

    /// Graph to copy nodes from.
    #[arg(long, requires = "node", conflicts_with = "file")]
    pub from: Option<String>,

    /// A node of `--from` to copy, with everything below it (repeat for several).
    #[arg(long = "node", value_name = "NODE")]
    pub node: Vec<String>,

    /// A fragment JSON file, as `route fragment show` prints it.
    #[arg(long)]
    pub file: Option<PathBuf>,

    /// What the fragment is for.
    #[arg(long)]
    pub description: Option<String>,
}

#[derive(Clone, Debug, Args)]
pub struct FragmentPasteArgs {
    /// Fragment name.
    pub name: String,

    /// Graph to paste into.
    pub route: String,

    /// Node to paste beside, below or into (the first stage when omitted).
    #[arg(long)]
    pub at: Option<String>,

    /// `horizontal` (beside `--at`, the default), `vertical` (a new stage below it) or `inside`.
    #[arg(long, default_value = "horizontal")]
    pub axis: String,

    #[command(flatten)]
    pub stage: StageArgs,
}

#[derive(Clone, Debug, Args)]
pub struct RouteSettingsArgs {
    /// `review`: an agent's commit waits until a person commits it; `direct`: it takes effect
    /// like anyone's. Shows the settings when omitted.
    #[arg(long, value_name = "direct|review")]
    pub agent_commits: Option<String>,
}

#[derive(Clone, Debug, Args)]
pub struct RouteIdArg {
    /// Route id (e.g. `coding` or `route:coding`).
    pub id: String,
}

#[derive(Clone, Debug, Args)]
pub struct RouteIdStageArgs {
    /// Route id (e.g. `coding` or `route:coding`).
    pub id: String,

    #[command(flatten)]
    pub stage: StageArgs,
}

#[derive(Clone, Debug, Args)]
pub struct RouteShowArgs {
    /// Route id (e.g. `coding` or `route:coding`); the default graph when omitted.
    pub id: Option<String>,

    /// Show this saved revision instead of the live graph.
    #[arg(long)]
    pub revision: Option<u64>,
}

#[derive(Clone, Debug, Args)]
pub struct RouteNewArgs {
    /// Route id (e.g. `coding` or `route:coding`).
    pub id: String,

    /// Display name.
    #[arg(long)]
    pub name: Option<String>,

    /// Start from a copy of this graph.
    #[arg(long, conflicts_with = "file")]
    pub from: Option<String>,

    /// Start from this JSON graph document (`-` reads standard input).
    #[arg(long)]
    pub file: Option<PathBuf>,

    #[command(flatten)]
    pub stage: StageArgs,
}

#[derive(Clone, Debug, Args)]
pub struct RouteAddArgs {
    /// Route id (e.g. `coding` or `route:coding`).
    pub id: String,

    /// First-stage instance: `<instance>[:<model>][=<weight>]` (repeatable, default weight 1).
    /// With `:<model>` every request goes there with that model, whatever model it asks for.
    /// An instance can come again with another model, here and as a fallback.
    #[arg(short = 'm', long = "member", required = true)]
    pub members: Vec<String>,

    /// Fallback instance, `<instance>[:<model>][=<weight>]` (repeatable): a second stage.
    #[arg(short = 'f', long = "fallback")]
    pub fallbacks: Vec<String>,

    /// How the first stage picks an instance: `weighted`, `priority`, `least_busy` or `quota`.
    #[arg(long, default_value = "weighted")]
    pub select: String,

    /// Errors that move a request to the fallback stage (comma separated): `quota_exhausted`
    /// (the default), `rate_limited`, `auth_failed`, `model_unavailable`, `upstream_unavailable`,
    /// `timeout`, `connection`, `any`, ...
    #[arg(long = "fallback-on", value_delimiter = ',')]
    pub fallback_on: Vec<String>,

    /// How long a failed instance is passed over: `auto` (by error), `none` or seconds.
    #[arg(long, default_value = "auto")]
    pub cooldown: String,

    /// `session` keeps each session on the instance it started on (the default); `request`
    /// picks again for every request.
    #[arg(long, default_value = "session")]
    pub stick: String,

    /// At most this many of the first stage's accounts have their CLI running at once. Another
    /// account starts when its turn comes, and one that ran out of quota goes offline first.
    #[arg(long = "max-online", value_parser = clap::value_parser!(u8).range(1..))]
    pub max_online: Option<u8>,

    /// Display name.
    #[arg(long)]
    pub name: Option<String>,

    #[command(flatten)]
    pub stage: StageArgs,
}

#[derive(Clone, Debug, Args)]
pub struct RouteEditArgs {
    /// Route id (e.g. `coding` or `route:coding`).
    pub id: String,

    /// Use this JSON graph document (`-` reads standard input) instead of opening an editor.
    #[arg(long)]
    pub file: Option<PathBuf>,

    #[command(flatten)]
    pub stage: StageArgs,
}

#[derive(Clone, Debug, Args)]
pub struct RouteBindArgs {
    /// Harness: `codex`, `claude-code`, `claude-desktop`, `opencode`, `omp`, `pi`, `dsh`, `workbuddy` or `other`.
    pub harness: String,

    /// Route id, or `default` to follow the default graph.
    pub id: String,

    #[command(flatten)]
    pub stage: StageArgs,
}

#[derive(Clone, Debug, Default, Args)]
pub struct ChangesetIdArg {
    /// Changeset id; the newest open one when omitted.
    pub id: Option<String>,
}

#[derive(Clone, Debug, Default, Args)]
pub struct RouteCommitArgs {
    /// Changeset id; the newest open one when omitted.
    pub id: Option<String>,

    /// Commit message.
    #[arg(short = 'm', long)]
    pub message: Option<String>,

    /// Running sessions take the change at their next request instead of their next user turn.
    #[arg(long)]
    pub now: bool,

    /// When the configuration changed since the changeset was opened, replay its edits on top.
    #[arg(long)]
    pub rebase: bool,
}

#[derive(Clone, Debug, Args)]
pub struct RouteRollbackArgs {
    /// Route id (e.g. `coding` or `route:coding`).
    pub id: String,

    /// The revision to restore.
    pub revision: u64,

    #[command(flatten)]
    pub stage: StageArgs,
}

#[derive(Clone, Debug, Default, Args)]
#[command(
    after_help = "Sessions live in the running gateway. A session's own changes (rebind, use, tune) are staged in its changeset until committed (--commit, or lg route commit), and kept in memory for the session's lifetime unless saved as a graph.\n\nExamples:\n  lg session\n  lg session show self\n  lg session rebind ses_1a2b3c4d5e6f anthropic --commit\n  lg session tune ses_1a2b3c4d5e6f\n  lg session save ses_1a2b3c4d5e6f coding-tuned --bind codex"
)]
pub struct SessionArgs {
    #[command(subcommand)]
    pub action: Option<SessionCommand>,

    /// Emit structured JSON output.
    #[arg(long, global = true)]
    pub json: bool,
}

#[derive(Clone, Debug, Subcommand)]
pub enum SessionCommand {
    /// List sessions, the most recently active first.
    #[command(visible_alias = "ls")]
    List(SessionListArgs),

    /// Show a session's graph, bindings and pending changes (`self`: this launch's session).
    #[command(visible_alias = "info")]
    Show(SessionIdArg),

    /// Move a session to another instance from its next user turn (`auto` lets the graph choose).
    Rebind(SessionRebindArgs),

    /// Run a session on another graph (`default` lets the harness binding choose again).
    Use(SessionUseArgs),

    /// Tune a session's own copy of its graph in `$EDITOR` (kept in memory with the session).
    Tune(SessionTuneArgs),

    /// Drop a session's tuned graph.
    Reset(SessionStageArgs),

    /// Make a session's tuned graph again on the current version of the graph it was copied
    /// from, replaying the edits that made it.
    Rebase(SessionStageArgs),

    /// Save a session's tuned graph as a route graph of its own.
    Save(SessionSaveArgs),

    /// A session's latest route traces.
    Traces(SessionTracesArgs),

    /// End a session: its next request starts a new one.
    End(SessionIdArg),
}

#[derive(Clone, Debug, Default, Args)]
pub struct SessionListArgs {
    /// Only sessions of this harness.
    #[arg(long)]
    pub harness: Option<String>,

    /// Only sessions on this graph.
    #[arg(long)]
    pub route: Option<String>,

    /// Only sessions bound to this instance.
    #[arg(long)]
    pub instance: Option<String>,

    /// Only sessions active in the last minute.
    #[arg(long)]
    pub active: bool,

    /// At most this many sessions.
    #[arg(long)]
    pub limit: Option<usize>,
}

#[derive(Clone, Debug, Args)]
pub struct SessionIdArg {
    /// Session id (`ses_...`), or `self` for the session of this launch (`$LIFTGATE_LAUNCH_ID`).
    pub id: String,
}

#[derive(Clone, Debug, Args)]
pub struct SessionRebindArgs {
    /// Session id (`ses_...`) or `self`.
    pub id: String,

    /// Instance id, or `auto` to let the graph choose again.
    pub instance: String,

    #[command(flatten)]
    pub stage: StageArgs,
}

#[derive(Clone, Debug, Args)]
pub struct SessionUseArgs {
    /// Session id (`ses_...`) or `self`.
    pub id: String,

    /// Route id, or `default` to let the harness binding choose again.
    pub route: String,

    #[command(flatten)]
    pub stage: StageArgs,
}

#[derive(Clone, Debug, Args)]
pub struct SessionTuneArgs {
    /// Session id (`ses_...`) or `self`.
    pub id: String,

    /// Use this JSON graph document (`-` reads standard input) instead of opening an editor.
    #[arg(long)]
    pub file: Option<PathBuf>,

    #[command(flatten)]
    pub stage: StageArgs,
}

#[derive(Clone, Debug, Args)]
pub struct SessionStageArgs {
    /// Session id (`ses_...`) or `self`.
    pub id: String,

    #[command(flatten)]
    pub stage: StageArgs,
}

#[derive(Clone, Debug, Args)]
pub struct SessionSaveArgs {
    /// Session id (`ses_...`) or `self`.
    pub id: String,

    /// Id of the new route graph.
    pub route: String,

    /// Display name.
    #[arg(long)]
    pub name: Option<String>,

    /// Also bind this harness to the new graph.
    #[arg(long)]
    pub bind: Option<String>,

    /// Keep the session on its tuned copy instead of moving it to the saved graph.
    #[arg(long)]
    pub keep: bool,

    /// Commit message.
    #[arg(short = 'm', long)]
    pub message: Option<String>,
}

#[derive(Clone, Debug, Args)]
pub struct SessionTracesArgs {
    /// Session id (`ses_...`) or `self`.
    pub id: String,

    /// At most this many traces.
    #[arg(long, default_value_t = 20)]
    pub limit: usize,
}

#[derive(Clone, Debug, Default, Args)]
#[command(
    after_help = "Examples:\n  lg trace\n  lg trace --status failed --limit 50\n  lg trace --follow\n  lg trace trc_0123456789ab"
)]
pub struct TraceArgs {
    /// Show this trace in full.
    pub id: Option<String>,

    /// Only traces of this session.
    #[arg(long)]
    pub session: Option<String>,

    /// Only traces on this graph.
    #[arg(long)]
    pub route: Option<String>,

    /// Only traces that tried this instance.
    #[arg(long)]
    pub instance: Option<String>,

    /// Only traces with this outcome: `ok`, `failed`, `rejected` or `running`.
    #[arg(long)]
    pub status: Option<String>,

    /// At most this many traces.
    #[arg(long, default_value_t = 20)]
    pub limit: usize,

    /// Keep printing traces as requests are routed.
    #[arg(short = 'f', long)]
    pub follow: bool,

    /// Emit structured JSON output.
    #[arg(long)]
    pub json: bool,
}

#[derive(Clone, Debug, Default, Args)]
pub struct CooldownArgs {
    #[command(subcommand)]
    pub action: Option<CooldownCommand>,

    /// Emit structured JSON output.
    #[arg(long, global = true)]
    pub json: bool,
}

#[derive(Clone, Debug, Subcommand)]
pub enum CooldownCommand {
    /// List instances passed over after an error, and until when.
    #[command(visible_alias = "ls")]
    List,

    /// End an instance's cooldowns (all of them, or one model's).
    #[command(visible_aliases = ["unblock", "reset"])]
    Clear(CooldownClearArgs),
}

#[derive(Clone, Debug, Args)]
pub struct CooldownClearArgs {
    /// Instance id.
    pub instance: String,

    /// Only this model's cooldown.
    #[arg(long)]
    pub model: Option<String>,
}

#[derive(Clone, Debug, Default, Args)]
pub struct GuideArgs {
    /// Topic to print; the index when omitted.
    pub topic: Option<String>,

    /// Print the OpenAPI document instead.
    #[arg(long, conflicts_with = "topic")]
    pub openapi: bool,
}

#[derive(Clone, Debug, Default, Args)]
pub struct McpArgs {
    /// Serve the image tool only, with no routing, host tools or resources.
    #[arg(long, conflicts_with = "terminal_key_file")]
    pub images_only: bool,
    /// Pin image requests to an instance or route graph.
    #[arg(long)]
    pub image_route: Option<String>,
    /// The exact gateway chosen when the parent launched. No secrets in argv.
    #[arg(long, hide = true)]
    pub gateway: Option<String>,
    /// Use only the authenticated loopback bridge of the current Codex App server.
    #[arg(long, hide = true, requires = "images_only", conflicts_with_all = ["gateway", "image_route", "launch"])]
    pub codex_app_bridge: bool,
    /// Explicitly allow terminal tools for this bridge using a private operator key file.
    /// Requires loopback or a paired HTTPS gateway. Disables inherited launch scope.
    #[arg(long, conflicts_with = "launch")]
    pub terminal_key_file: Option<std::path::PathBuf>,
    /// Scope the tools to this launch (defaults to `$LIFTGATE_LAUNCH_ID`).
    #[arg(long)]
    pub launch: Option<String>,
}
