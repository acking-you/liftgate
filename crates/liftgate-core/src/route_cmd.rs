//! Headless engine behind `lg route`, `lg session`, `lg trace` and `lg cooldown`.
//!
//! With a gateway running (local or remote) every read and edit goes through its routing API,
//! so what is shown and changed is what the gateway routes with. Without one, graphs, bindings
//! and drafts are read and edited in the local routing store (`~/.liftgate/routing/`); sessions,
//! traces and cooldowns exist only in a running gateway. Rule edits are staged in a changeset
//! and take effect when it is committed.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::Path;

use liftgate_route_graph::{
    CooldownSpec, ErrorClass, ModelRule, Node, NodeId, Op, RouteGraph, RouteTrace, Select, Stick,
    ValidationReport, When,
};
use liftgate_routing::{
    Apply, Author, AuthorKind, ChangesetSummary, ChangesetView, CommitOptions, CommitOutcome,
    CommitRecord, Cooldown, DraftDiff, GraphCatalog, ManageError, Overview, RevisionDiff,
    RoutingSettings, SaveAs, SavedFragment, Scope, SessionId, SessionView,
};
use liftgate_server::provider_runtime::{GatewayDirectory, ProviderRuntimeRegistry};
use liftgate_server::telemetry::unix_timestamp_ms;
use liftgate_types::config::ModelId;
use liftgate_types::provider::ProviderId;
use liftgate_types::route::RouteId;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::cli::{
    ChangesetIdArg, CooldownClearArgs, CooldownCommand, FragmentCommand, RouteAddArgs,
    RouteCommand, RouteCommitArgs, RouteEditArgs, RouteNewArgs, RouteShowArgs, SessionCommand,
    SessionListArgs, SessionSaveArgs, SessionTuneArgs, StageArgs, TraceArgs,
};
use crate::client::{GatewayClient, percent_encode_query_component};
use crate::error::{CliError, RouteMemberSpecError};
use crate::provider_cmd::{
    GatewayLink, ProviderUsageHints, RegistrySource, gateway_link, load_local_registry,
    parse_provider_id, usage_hints,
};
use crate::state::StatePaths;

/// The environment variable a launcher sets to the `<harness>/<launch>` scope of the harness it
/// starts.
pub const LAUNCH_ID_ENV: &str = "LIFTGATE_LAUNCH_ID";

/// The whole routing picture.
#[derive(Clone, Debug, Serialize)]
pub struct RoutingOverviewReport {
    pub source: RegistrySource,
    #[serde(flatten)]
    pub overview: Overview,
}

/// One graph.
#[derive(Clone, Debug, Serialize)]
pub struct RouteGraphReport {
    pub source: RegistrySource,
    pub graph: RouteGraph,
    /// The saved revision shown instead of the live graph.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shown_revision: Option<u64>,
    pub default: bool,
    /// Harnesses bound to it.
    pub harnesses: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub catalog: Option<GraphCatalog>,
    pub usage: ProviderUsageHints,
}

/// A staged (and usually committed) routing edit.
#[derive(Clone, Debug, Serialize)]
pub struct StageReport {
    pub source: RegistrySource,
    pub headline: String,
    pub changeset: String,
    /// The commit; `None` when the edit was only staged (`--draft`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<CommitOutcome>,
    /// What the open changeset changes (`--draft`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diff: Option<DraftDiff>,
    pub report: ValidationReport,
    /// The edit is a session's (memory only).
    pub session: Option<SessionId>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ChangesetListReport {
    pub source: RegistrySource,
    pub changesets: Vec<ChangesetSummary>,
}

#[derive(Clone, Debug, Serialize)]
pub struct DiffReport {
    pub source: RegistrySource,
    pub changeset: ChangesetSummary,
    pub diff: DraftDiff,
    pub report: ValidationReport,
}

#[derive(Clone, Debug, Serialize)]
pub struct HistoryReport {
    pub source: RegistrySource,
    pub commits: Vec<CommitRecord>,
}

#[derive(Clone, Debug, Serialize)]
pub struct RevisionsReport {
    pub source: RegistrySource,
    pub route: RouteId,
    pub revisions: Vec<u64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct CommitReport {
    pub source: RegistrySource,
    pub changeset: String,
    pub commit: CommitOutcome,
}

#[derive(Clone, Debug)]
pub enum RouteCommandOutcome {
    Overview(Box<RoutingOverviewReport>),
    Graph(Box<RouteGraphReport>),
    Staged(Box<StageReport>),
    Unchanged(String),
    Changesets(ChangesetListReport),
    Diff(Box<DiffReport>),
    Committed(Box<CommitReport>),
    Discarded(String),
    History(HistoryReport),
    Revisions(RevisionsReport),
    Compare(Box<CompareReport>),
    Fragments(FragmentListReport),
    Fragment(Box<SavedFragment>),
    Settings(RoutingSettings),
    Done(String),
}

#[derive(Clone, Debug, Serialize)]
pub struct CompareReport {
    pub source: RegistrySource,
    pub diff: RevisionDiff,
}

#[derive(Clone, Debug, Serialize)]
pub struct FragmentListReport {
    pub source: RegistrySource,
    pub fragments: Vec<SavedFragment>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SessionListReport {
    pub sessions: Vec<SessionView>,
}

#[derive(Clone, Debug, Serialize)]
pub struct TraceListReport {
    pub traces: Vec<RouteTrace>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SessionEndReport {
    pub session: SessionId,
    pub ended: bool,
}

#[derive(Clone, Debug)]
pub enum SessionCommandOutcome {
    List(SessionListReport),
    Show(Box<SessionView>),
    Staged(Box<StageReport>),
    Saved(Box<CommitReport>),
    Unchanged(String),
    Traces(TraceListReport),
    Ended(SessionEndReport),
}

#[derive(Clone, Debug)]
pub enum TraceCommandOutcome {
    List(TraceListReport),
    One(Box<RouteTrace>),
}

#[derive(Clone, Debug, Serialize)]
pub struct CooldownListReport {
    pub cooldowns: Vec<Cooldown>,
}

#[derive(Clone, Debug, Serialize)]
pub struct CooldownClearedReport {
    pub instance: ProviderId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelId>,
    pub cleared: bool,
}

#[derive(Clone, Debug)]
pub enum CooldownCommandOutcome {
    List(CooldownListReport),
    Cleared(CooldownClearedReport),
}

/// Where routing is read and changed.
enum RoutingLink {
    Gateway { client: GatewayClient, remote: bool },
    Local(Box<ProviderRuntimeRegistry>),
}

fn change_error(source: ManageError) -> CliError {
    CliError::RoutingChange {
        source: Box::new(source),
    }
}

fn cli_author() -> Author {
    Author {
        kind: AuthorKind::Cli,
        session: None,
    }
}

fn seg(raw: &str) -> String {
    percent_encode_query_component(raw)
}

/// What a saved fragment holds: nodes of a graph in effect, or a fragment given whole.
enum FragmentSource {
    Nodes {
        route: RouteId,
        nodes: Vec<liftgate_route_graph::NodeId>,
    },
    Given(liftgate_route_graph::Fragment),
}

impl RoutingLink {
    async fn connect(state_paths: &StatePaths) -> Result<Self, CliError> {
        Ok(match gateway_link(state_paths).await? {
            GatewayLink::Local(client) => Self::Gateway {
                client,
                remote: false,
            },
            GatewayLink::Remote(client) => Self::Gateway {
                client,
                remote: true,
            },
            GatewayLink::Offline => Self::Local(Box::new(load_local_registry(state_paths)?)),
        })
    }

    const fn source(&self) -> RegistrySource {
        match self {
            Self::Gateway { remote: false, .. } => RegistrySource::Gateway,
            Self::Gateway { remote: true, .. } => RegistrySource::RemoteGateway,
            Self::Local(_) => RegistrySource::LocalFile,
        }
    }

    fn base_url(&self) -> String {
        match self {
            Self::Gateway { client, .. } => client.base_url().to_owned(),
            Self::Local(_) => "http://127.0.0.1:8787".to_owned(),
        }
    }

    fn gateway(&self, what: &'static str) -> Result<&GatewayClient, CliError> {
        match self {
            Self::Gateway { client, .. } => Ok(client),
            Self::Local(_) => Err(CliError::RoutingNeedsGateway { what }),
        }
    }

    /// Runs `f` on the local routing store, with the instances as `providers.json` has them.
    fn local<T>(
        registry: &ProviderRuntimeRegistry,
        f: impl FnOnce(&liftgate_routing::Routing, &GatewayDirectory<'_>) -> Result<T, ManageError>,
    ) -> Result<T, CliError> {
        let dir = GatewayDirectory::new(registry, None, None);
        registry.routing().instances_changed(&dir);
        f(registry.routing(), &dir).map_err(change_error)
    }

    async fn call<T: DeserializeOwned>(
        client: &GatewayClient,
        method: &str,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> Result<T, CliError> {
        client.routing(method, path, body.as_ref()).await
    }

    async fn overview(&self) -> Result<Overview, CliError> {
        match self {
            Self::Gateway { client, .. } => Self::call(client, "GET", "/api/routing", None).await,
            Self::Local(reg) => Ok(reg.routing().overview(unix_timestamp_ms())),
        }
    }

    async fn graph(&self, id: &RouteId) -> Result<RouteGraph, CliError> {
        let found = match self {
            Self::Gateway { client, .. } => {
                client
                    .routing_find(&format!("/api/routes/{}", seg(id.as_str())))
                    .await?
            }
            Self::Local(reg) => reg.routing().graph(id),
        };
        found.ok_or_else(|| CliError::UnknownRoute {
            id: id.as_str().to_owned(),
        })
    }

    async fn catalog(&self, id: &RouteId) -> Result<Option<GraphCatalog>, CliError> {
        match self {
            Self::Gateway { client, .. } => {
                client
                    .routing_find(&format!("/api/routes/{}/catalog", seg(id.as_str())))
                    .await
            }
            Self::Local(reg) => {
                let dir = GatewayDirectory::new(reg, None, None);
                Ok(reg.routing().catalog(id, &dir))
            }
        }
    }

    async fn revisions(&self, id: &RouteId) -> Result<Vec<u64>, CliError> {
        #[derive(Deserialize)]
        struct Revisions {
            revisions: Vec<u64>,
        }
        match self {
            Self::Gateway { client, .. } => {
                let path = format!("/api/routes/{}/revisions", seg(id.as_str()));
                Self::call::<Revisions>(client, "GET", &path, None)
                    .await
                    .map(|r| r.revisions)
            }
            Self::Local(reg) => reg
                .routing()
                .revisions(id)
                .map_err(|e| change_error(ManageError::from(e))),
        }
    }

    async fn revision_graph(&self, id: &RouteId, revision: u64) -> Result<RouteGraph, CliError> {
        let found = match self {
            Self::Gateway { client, .. } => {
                client
                    .routing_find(&format!(
                        "/api/routes/{}/revisions/{revision}",
                        seg(id.as_str())
                    ))
                    .await?
            }
            Self::Local(reg) => reg
                .routing()
                .revision_graph(id, revision)
                .map_err(|e| change_error(ManageError::from(e)))?,
        };
        found.ok_or_else(|| CliError::UnknownRouteRevision {
            id: id.as_str().to_owned(),
            revision,
        })
    }

    async fn changesets(&self) -> Result<Vec<ChangesetSummary>, CliError> {
        match self {
            Self::Gateway { client, .. } => {
                Self::call(client, "GET", "/api/changesets", None).await
            }
            Self::Local(reg) => Ok(reg.routing().changesets()),
        }
    }

    async fn changeset(&self, id: &str) -> Result<ChangesetView, CliError> {
        match self {
            Self::Gateway { client, .. } => {
                let path = format!("/api/changesets/{}", seg(id));
                Self::call(client, "GET", &path, None).await
            }
            Self::Local(reg) => reg.routing().changeset(id).map_err(change_error),
        }
    }

    async fn open(&self, scope: Scope) -> Result<ChangesetView, CliError> {
        match self {
            Self::Gateway { client, .. } => {
                Self::call(
                    client,
                    "POST",
                    "/api/changesets",
                    Some(json!({ "scope": scope })),
                )
                .await
            }
            Self::Local(reg) => reg
                .routing()
                .open_changeset(scope, cli_author(), unix_timestamp_ms())
                .map_err(change_error),
        }
    }

    async fn apply(&self, id: &str, ops: &[Op]) -> Result<ChangesetView, CliError> {
        match self {
            Self::Gateway { client, .. } => {
                let path = format!("/api/changesets/{}/ops", seg(id));
                Self::call(client, "POST", &path, Some(json!({ "ops": ops }))).await
            }
            Self::Local(reg) => Self::local(reg, |routing, dir| {
                routing.apply(id, ops, unix_timestamp_ms(), dir)
            }),
        }
    }

    async fn diff(&self, id: &str) -> Result<DraftDiff, CliError> {
        match self {
            Self::Gateway { client, .. } => {
                let path = format!("/api/changesets/{}/diff", seg(id));
                Self::call(client, "GET", &path, None).await
            }
            Self::Local(reg) => reg.routing().diff(id).map_err(change_error),
        }
    }

    async fn commit(&self, id: &str, opts: &CommitOptions) -> Result<CommitOutcome, CliError> {
        match self {
            Self::Gateway { client, .. } => {
                let path = format!("/api/changesets/{}/commit", seg(id));
                let body = serde_json::to_value(opts).unwrap_or_default();
                Self::call(client, "POST", &path, Some(body)).await
            }
            Self::Local(reg) => Self::local(reg, |routing, dir| {
                routing.commit(id, opts, cli_author(), unix_timestamp_ms(), dir)
            }),
        }
    }

    async fn discard(&self, id: &str) -> Result<(), CliError> {
        match self {
            Self::Gateway { client, .. } => {
                let path = format!("/api/changesets/{}", seg(id));
                Self::call::<serde_json::Value>(client, "DELETE", &path, None)
                    .await
                    .map(drop)
            }
            Self::Local(reg) => reg.routing().discard(id).map_err(change_error),
        }
    }

    async fn history(&self) -> Result<Vec<CommitRecord>, CliError> {
        match self {
            Self::Gateway { client, .. } => {
                Self::call(client, "GET", "/api/routing/history", None).await
            }
            Self::Local(reg) => Ok(reg.routing().history()),
        }
    }

    async fn revision_diff(
        &self,
        id: &RouteId,
        from: u64,
        to: Option<u64>,
    ) -> Result<RevisionDiff, CliError> {
        match self {
            Self::Gateway { client, .. } => {
                let mut path = format!("/api/routes/{}/diff?from={from}", seg(id.as_str()));
                if let Some(to) = to {
                    path.push_str(&format!("&to={to}"));
                }
                Self::call(client, "GET", &path, None).await
            }
            Self::Local(reg) => reg
                .routing()
                .revision_diff(id, from, to)
                .map_err(change_error),
        }
    }

    async fn fragments(&self) -> Result<Vec<SavedFragment>, CliError> {
        match self {
            Self::Gateway { client, .. } => Self::call(client, "GET", "/api/fragments", None).await,
            Self::Local(reg) => Ok(reg.routing().fragments()),
        }
    }

    async fn fragment(&self, name: &str) -> Result<SavedFragment, CliError> {
        let found = match self {
            Self::Gateway { client, .. } => {
                client
                    .routing_find(&format!("/api/fragments/{}", seg(name)))
                    .await?
            }
            Self::Local(reg) => reg.routing().fragment(name),
        };
        found.ok_or_else(|| change_error(ManageError::UnknownFragment(name.to_owned())))
    }

    async fn save_fragment(
        &self,
        name: &str,
        description: String,
        source: FragmentSource,
    ) -> Result<SavedFragment, CliError> {
        match self {
            Self::Gateway { client, .. } => {
                let body = match &source {
                    FragmentSource::Nodes { route, nodes } => json!({
                        "description": description,
                        "from": { "route": route, "nodes": nodes },
                    }),
                    FragmentSource::Given(fragment) => json!({
                        "description": description,
                        "fragment": fragment,
                    }),
                };
                let path = format!("/api/fragments/{}", seg(name));
                Self::call(client, "PUT", &path, Some(body)).await
            }
            Self::Local(reg) => {
                let routing = reg.routing();
                let fragment = match source {
                    FragmentSource::Nodes { route, nodes } => routing
                        .fragment_from(&route, &nodes)
                        .map_err(change_error)?,
                    FragmentSource::Given(fragment) => fragment,
                };
                routing
                    .save_fragment(
                        SavedFragment {
                            name: name.to_owned(),
                            description,
                            fragment,
                            saved_ms: 0,
                            author: cli_author(),
                            extra: std::collections::BTreeMap::new(),
                        },
                        unix_timestamp_ms(),
                    )
                    .map_err(change_error)
            }
        }
    }

    async fn delete_fragment(&self, name: &str) -> Result<bool, CliError> {
        #[derive(Deserialize)]
        struct Deleted {
            deleted: bool,
        }
        match self {
            Self::Gateway { client, .. } => {
                let path = format!("/api/fragments/{}", seg(name));
                Self::call::<Deleted>(client, "DELETE", &path, None)
                    .await
                    .map(|d| d.deleted)
            }
            Self::Local(reg) => reg
                .routing()
                .delete_fragment(name, unix_timestamp_ms())
                .map_err(change_error),
        }
    }

    async fn settings(&self) -> Result<RoutingSettings, CliError> {
        match self {
            Self::Gateway { client, .. } => {
                Self::call(client, "GET", "/api/routing/settings", None).await
            }
            Self::Local(reg) => Ok(reg.routing().settings()),
        }
    }

    async fn set_settings(&self, settings: RoutingSettings) -> Result<RoutingSettings, CliError> {
        match self {
            Self::Gateway { client, .. } => {
                let body = serde_json::to_value(&settings).unwrap_or_default();
                Self::call(client, "PUT", "/api/routing/settings", Some(body)).await
            }
            Self::Local(reg) => reg
                .routing()
                .set_settings(settings, &cli_author(), unix_timestamp_ms())
                .map_err(change_error),
        }
    }

    /// The id of `raw` (`ses_...`, or `self`: the session of this launch).
    async fn session_id(&self, raw: &str) -> Result<SessionId, CliError> {
        let client = self.gateway("a session")?;
        if raw.trim() != "self" {
            return SessionId::parse(raw.trim()).ok_or_else(|| CliError::InvalidSessionId {
                raw: raw.to_owned(),
            });
        }
        #[derive(Deserialize)]
        struct OwnSessions {
            launch: String,
            #[serde(default)]
            session: Option<SessionView>,
        }
        let launch = std::env::var(LAUNCH_ID_ENV)
            .ok()
            .filter(|v| !v.trim().is_empty())
            .ok_or(CliError::NoLaunchScope)?;
        let own: OwnSessions = client
            .routing_as("GET", "/api/sessions/self", None, Some(launch.trim()))
            .await?;
        own.session
            .map(|s| s.id)
            .ok_or(CliError::NoSessionForLaunch { launch: own.launch })
    }
}

/// Parses a route id, bare (`coding`) or as a spec (`route:coding`).
pub fn parse_route_id(raw: &str) -> Result<RouteId, CliError> {
    let trimmed = raw.trim();
    RouteId::try_new(RouteId::strip_prefix(trimmed).unwrap_or(trimmed)).map_err(|source| {
        CliError::InvalidRouteId {
            raw: raw.to_owned(),
            source,
        }
    })
}

/// A member spec, `<instance>[:<model>][=<weight>]`, as a leaf. With a model the leaf serves
/// every request with it.
pub fn parse_member_spec(raw: &str) -> Result<(ProviderId, Option<ModelId>, u32), CliError> {
    let invalid = |source: RouteMemberSpecError| CliError::InvalidRouteMember {
        raw: raw.to_owned(),
        source,
    };
    let (target, weight) = match raw.trim().split_once('=') {
        Some((target, weight)) => {
            let weight = weight
                .trim()
                .parse::<u32>()
                .ok()
                .filter(|w| *w > 0)
                .ok_or_else(|| invalid(RouteMemberSpecError::Weight))?;
            (target.trim(), weight)
        }
        None => (raw.trim(), 1),
    };
    let (instance, model) = match target.split_once(':') {
        Some((instance, model)) => {
            let model = ModelId::try_new(model.trim())
                .map_err(|e| invalid(RouteMemberSpecError::Model(e)))?;
            (instance.trim(), Some(model))
        }
        None => (target, None),
    };
    let instance =
        ProviderId::try_new(instance).map_err(|e| invalid(RouteMemberSpecError::Provider(e)))?;
    Ok((instance, model, weight))
}

fn parse_select(raw: &str) -> Result<Select, CliError> {
    match serde_json::from_value::<Select>(json!(raw.trim().to_ascii_lowercase().replace('-', "_")))
    {
        Ok(Select::Unknown) | Err(_) => Err(CliError::UnknownSelect {
            raw: raw.to_owned(),
        }),
        Ok(select) => Ok(select),
    }
}

fn parse_stick(raw: &str) -> Result<Stick, CliError> {
    match serde_json::from_value::<Stick>(json!(raw.trim().to_ascii_lowercase())) {
        Ok(Stick::Unknown) | Err(_) => Err(CliError::UnknownStick {
            raw: raw.to_owned(),
        }),
        Ok(stick) => Ok(stick),
    }
}

fn parse_error_classes(raw: &[String]) -> Result<Vec<ErrorClass>, CliError> {
    if raw.is_empty() {
        return Ok(vec![ErrorClass::QuotaExhausted]);
    }
    raw.iter()
        .map(|r| {
            ErrorClass::from_slug(r.trim())
                .filter(|c| *c != ErrorClass::Unknown)
                .ok_or_else(|| CliError::UnknownErrorClass { raw: r.clone() })
        })
        .collect()
}

fn parse_cooldown(raw: &str) -> Result<CooldownSpec, CliError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "auto" => Ok(CooldownSpec::Auto),
        "none" | "off" | "0" => Ok(CooldownSpec::Off),
        secs => {
            secs.parse::<u64>()
                .map(CooldownSpec::Secs)
                .map_err(|_| CliError::InvalidCooldown {
                    raw: raw.to_owned(),
                })
        }
    }
}

/// `raw` as a node id, else `fallback` (a short id that is always valid).
fn valid_id(raw: &str, fallback: &str) -> NodeId {
    NodeId::try_new(raw)
        .or_else(|_| NodeId::try_new(fallback))
        .unwrap_or_else(|_| NodeId::root())
}

/// A node id from `prefix` and an instance id, unique among `taken`.
fn member_id(prefix: &str, name: &str, taken: &mut Vec<NodeId>) -> NodeId {
    let base = format!("{prefix}.{name}");
    let mut n = 1_u32;
    loop {
        let raw = if n == 1 {
            base.clone()
        } else {
            format!("{base}-{n}")
        };
        let id = valid_id(&raw, &format!("{prefix}{}", taken.len() + 1));
        if !taken.contains(&id) {
            taken.push(id.clone());
            return id;
        }
        n = n.saturating_add(1);
    }
}

/// A `--member` / `--fallback`: an instance (`<instance>[:<model>][=<weight>]`) or another
/// graph in its place (`route:<id>[=<weight>]`).
enum MemberSpec {
    Instance((ProviderId, Option<ModelId>, u32)),
    Graph(RouteId, u32),
}

fn parse_member(raw: &str) -> Result<MemberSpec, CliError> {
    let Some(rest) = raw.trim().strip_prefix("route:") else {
        return parse_member_spec(raw).map(MemberSpec::Instance);
    };
    let (id, weight) = match rest.split_once('=') {
        Some((id, weight)) => {
            let weight = weight
                .trim()
                .parse::<u32>()
                .ok()
                .filter(|w| *w > 0)
                .ok_or_else(|| CliError::InvalidRouteMember {
                    raw: raw.to_owned(),
                    source: RouteMemberSpecError::Weight,
                })?;
            (id, weight)
        }
        None => (rest, 1),
    };
    Ok(MemberSpec::Graph(parse_route_id(id)?, weight))
}

fn member_node(prefix: &str, spec: MemberSpec, taken: &mut Vec<NodeId>) -> Node {
    let (instance, model, weight) = match spec {
        MemberSpec::Instance(spec) => spec,
        MemberSpec::Graph(route, weight) => {
            let id = member_id(prefix, &format!("route-{}", route.as_str()), taken);
            let mut node = Node::reference(id, route);
            if weight != 1 {
                node.weight = Some(weight);
            }
            return node;
        }
    };
    let mut node = Node::instance(member_id(prefix, instance.as_str(), taken), instance);
    if weight != 1 {
        node.weight = Some(weight);
    }
    if let Some(model) = model {
        node.models = ModelRule {
            map: BTreeMap::from([("*".to_owned(), model.as_str().to_owned())]),
            ..ModelRule::default()
        };
    }
    node
}

/// `lg route add`: the members pooled (failing over among themselves on `when`), then the
/// fallbacks pooled as a second stage taking the same failures.
fn shortcut_graph(id: &RouteId, args: &RouteAddArgs) -> Result<RouteGraph, CliError> {
    let members = args
        .members
        .iter()
        .map(|raw| parse_member(raw))
        .collect::<Result<Vec<_>, _>>()?;
    let fallbacks = args
        .fallbacks
        .iter()
        .map(|raw| parse_member(raw))
        .collect::<Result<Vec<_>, _>>()?;
    let when = When {
        cooldown: parse_cooldown(&args.cooldown)?,
        ..When::on(parse_error_classes(&args.fallback_on)?)
    };
    let mut taken = Vec::new();
    let mut primary = Node::pool(
        valid_id("primary", "primary"),
        members
            .into_iter()
            .map(|m| member_node("primary", m, &mut taken))
            .collect(),
    );
    primary.select = Some(parse_select(&args.select)?);
    primary.stick = Some(parse_stick(&args.stick)?);
    primary.failover = Some(when.clone());
    let mut graph = RouteGraph::empty(
        id.clone(),
        args.name.clone().unwrap_or_else(|| id.as_str().to_owned()),
    );
    graph.root = if fallbacks.is_empty() {
        primary.id = NodeId::root();
        primary
    } else {
        let mut fallback = Node::pool(
            valid_id("fallback", "fallback"),
            fallbacks
                .into_iter()
                .map(|m| member_node("fallback", m, &mut taken))
                .collect(),
        );
        fallback.select = Some(Select::Priority);
        fallback.failover = Some(when.clone());
        fallback.when = Some(when);
        Node::chain(NodeId::root(), vec![primary, fallback])
    };
    Ok(graph)
}

/// Reads a graph document from `path` (`-`: standard input).
fn read_graph_document(path: &Path) -> Result<RouteGraph, CliError> {
    let text = if path == Path::new("-") {
        let mut buf = String::new();
        std::io::stdin()
            .take(4 * 1024 * 1024)
            .read_to_string(&mut buf)
            .map_err(|source| CliError::EditDocument {
                path: path.to_owned(),
                source,
            })?;
        buf
    } else {
        std::fs::read_to_string(path).map_err(|source| CliError::EditDocument {
            path: path.to_owned(),
            source,
        })?
    };
    serde_json::from_str(&text).map_err(|source| CliError::GraphDocument {
        path: path.to_owned(),
        source,
    })
}

/// The editor to run: `$VISUAL`, `$EDITOR`, else the platform's.
fn editor_command() -> Vec<String> {
    let configured = ["VISUAL", "EDITOR"]
        .iter()
        .filter_map(|var| std::env::var(var).ok())
        .find(|v| !v.trim().is_empty());
    match configured {
        Some(cmd) => cmd.split_whitespace().map(str::to_owned).collect(),
        None if cfg!(windows) => vec!["notepad".to_owned()],
        None => vec!["vi".to_owned()],
    }
}

fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()
}

/// Opens `graph` as JSON in the person's editor. The edited graph, or `None` unchanged. A
/// document that does not parse is kept (its path is in the error) so the edits are not lost.
fn edit_graph(
    state_paths: &StatePaths,
    label: &str,
    graph: &RouteGraph,
) -> Result<Option<RouteGraph>, CliError> {
    let dir = state_paths.root().join("tmp");
    let prepare = |source| CliError::EditDocument {
        path: dir.clone(),
        source,
    };
    std::fs::create_dir_all(&dir).map_err(prepare)?;
    let safe: String = label
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let path = dir.join(format!(
        "route-{safe}-{}-{}.json",
        std::process::id(),
        unix_timestamp_ms()
    ));
    let original = serde_json::to_string_pretty(graph).unwrap_or_default() + "\n";
    write_private(&path, &original).map_err(|source| CliError::EditDocument {
        path: path.clone(),
        source,
    })?;
    let command = editor_command();
    let editor = command.join(" ");
    let Some((program, args)) = command.split_first() else {
        return Err(CliError::EditorExited { editor, status: -1 });
    };
    let status = std::process::Command::new(program)
        .args(args)
        .arg(&path)
        .status()
        .map_err(|source| CliError::EditorFailed {
            editor: editor.clone(),
            source,
        });
    let status = match status {
        Ok(status) => status,
        Err(err) => {
            let _ = std::fs::remove_file(&path);
            return Err(err);
        }
    };
    if !status.success() {
        let _ = std::fs::remove_file(&path);
        return Err(CliError::EditorExited {
            editor,
            status: status.code().unwrap_or(-1),
        });
    }
    let edited = std::fs::read_to_string(&path).map_err(|source| CliError::EditDocument {
        path: path.clone(),
        source,
    })?;
    if edited.trim() == original.trim() {
        let _ = std::fs::remove_file(&path);
        return Ok(None);
    }
    let parsed: RouteGraph =
        serde_json::from_str(&edited).map_err(|source| CliError::GraphDocument {
            path: path.clone(),
            source,
        })?;
    let _ = std::fs::remove_file(&path);
    Ok(Some(parsed))
}

const fn apply_of(now: bool) -> Apply {
    if now {
        Apply::NextRequest
    } else {
        Apply::NextUserTurn
    }
}

/// The changeset an edit is staged in: `--changeset`'s, else the newest open one of the same
/// scope the CLI opened, else a new one (`true`: opened now).
async fn draft_for(
    link: &RoutingLink,
    scope: &Scope,
    args: &StageArgs,
) -> Result<(String, bool), CliError> {
    if let Some(id) = &args.changeset {
        return Ok((id.clone(), false));
    }
    if !args.commit {
        let reuse = link
            .changesets()
            .await?
            .into_iter()
            .filter(|c| &c.scope == scope && c.author.kind == AuthorKind::Cli)
            .max_by_key(|c| c.updated_ms);
        if let Some(open) = reuse {
            return Ok((open.id, false));
        }
    }
    Ok((link.open(scope.clone()).await?.summary.id, true))
}

/// Stages `ops` in a draft (`draft_for`); with `--commit`, in a changeset of their own that is
/// committed at once. A changeset opened here that the edits fail on is dropped again.
async fn stage(
    link: &RoutingLink,
    scope: Scope,
    ops: Vec<Op>,
    args: &StageArgs,
    headline: String,
) -> Result<StageReport, CliError> {
    let session = match &scope {
        Scope::Session(id) => Some(id.clone()),
        Scope::Config => None,
    };
    let (changeset, opened) = draft_for(link, &scope, args).await?;
    let run = async {
        let view = link.apply(&changeset, &ops).await?;
        if !args.commit {
            let diff = link.diff(&changeset).await?;
            return Ok((view.report, None, Some(diff)));
        }
        let opts = CommitOptions {
            message: args.message.clone(),
            apply: apply_of(args.now),
            rebase: false,
            expect_version: None,
        };
        let commit = link.commit(&changeset, &opts).await?;
        Ok::<_, CliError>((view.report, Some(commit), None))
    };
    match run.await {
        Ok((report, commit, diff)) => Ok(StageReport {
            source: link.source(),
            headline,
            changeset,
            commit,
            diff,
            report,
            session,
        }),
        Err(err) => {
            if opened {
                let _ = link.discard(&changeset).await;
            }
            Err(err)
        }
    }
}

/// The newest open changeset, when `id` names none.
async fn changeset_or_newest(link: &RoutingLink, id: Option<String>) -> Result<String, CliError> {
    if let Some(id) = id {
        return Ok(id);
    }
    link.changesets()
        .await?
        .into_iter()
        .max_by_key(|c| c.updated_ms)
        .map(|c| c.id)
        .ok_or(CliError::NoOpenChangeset)
}

pub async fn execute_route_command(
    state_paths: &StatePaths,
    action: Option<RouteCommand>,
) -> Result<RouteCommandOutcome, CliError> {
    let link = RoutingLink::connect(state_paths).await?;
    match action {
        None | Some(RouteCommand::List) => Ok(RouteCommandOutcome::Overview(Box::new(
            RoutingOverviewReport {
                source: link.source(),
                overview: link.overview().await?,
            },
        ))),
        Some(RouteCommand::Show(args)) => show_route(&link, args).await,
        Some(RouteCommand::New(args)) => new_route(&link, args).await,
        Some(RouteCommand::Add(args)) => add_route(&link, *args).await,
        Some(RouteCommand::Edit(args)) => edit_route(state_paths, &link, args).await,
        Some(RouteCommand::Remove(args)) => {
            let id = parse_route_id(&args.id)?;
            let headline = format!("Deleted route `{}`", id.to_prefixed());
            stage_config(&link, vec![Op::DeleteRoute { id }], &args.stage, headline).await
        }
        Some(RouteCommand::Default(args)) => {
            let id = parse_route_id(&args.id)?;
            let headline = format!("`{}` is the default graph", id.to_prefixed());
            stage_config(
                &link,
                vec![Op::SetDefault { route: id }],
                &args.stage,
                headline,
            )
            .await
        }
        Some(RouteCommand::Bind(args)) => {
            let harness = liftgate_route_graph::normalize_harness(&args.harness).to_owned();
            let route = match args.id.trim() {
                "default" | "none" | "" => None,
                raw => Some(parse_route_id(raw)?),
            };
            let headline = match &route {
                Some(id) => format!("`{harness}` routes with `{}`", id.to_prefixed()),
                None => format!("`{harness}` follows the default graph"),
            };
            stage_config(
                &link,
                vec![Op::BindHarness { harness, route }],
                &args.stage,
                headline,
            )
            .await
        }
        Some(RouteCommand::Changesets) => {
            Ok(RouteCommandOutcome::Changesets(ChangesetListReport {
                source: link.source(),
                changesets: link.changesets().await?,
            }))
        }
        Some(RouteCommand::Diff(ChangesetIdArg { id })) => {
            let id = changeset_or_newest(&link, id).await?;
            let view = link.changeset(&id).await?;
            Ok(RouteCommandOutcome::Diff(Box::new(DiffReport {
                source: link.source(),
                diff: link.diff(&id).await?,
                changeset: view.summary,
                report: view.report,
            })))
        }
        Some(RouteCommand::Commit(args)) => commit_changeset(&link, args).await,
        Some(RouteCommand::Discard(ChangesetIdArg { id })) => {
            let id = changeset_or_newest(&link, id).await?;
            link.discard(&id).await?;
            Ok(RouteCommandOutcome::Discarded(id))
        }
        Some(RouteCommand::History) => Ok(RouteCommandOutcome::History(HistoryReport {
            source: link.source(),
            commits: link.history().await?,
        })),
        Some(RouteCommand::Revisions(arg)) => {
            let route = parse_route_id(&arg.id)?;
            Ok(RouteCommandOutcome::Revisions(RevisionsReport {
                source: link.source(),
                revisions: link.revisions(&route).await?,
                route,
            }))
        }
        Some(RouteCommand::Compare(args)) => {
            let id = parse_route_id(&args.id)?;
            let diff = link.revision_diff(&id, args.from, args.to).await?;
            Ok(RouteCommandOutcome::Compare(Box::new(CompareReport {
                source: link.source(),
                diff,
            })))
        }
        Some(RouteCommand::Fragment(args)) => fragment_command(&link, args.action).await,
        Some(RouteCommand::Settings(args)) => {
            let settings = match args.agent_commits.as_deref().map(str::trim) {
                None => link.settings().await?,
                Some(raw) => {
                    let agent_commits = match raw {
                        "direct" => liftgate_routing::AgentCommits::Direct,
                        "review" => liftgate_routing::AgentCommits::Review,
                        other => {
                            return Err(CliError::UnknownAgentCommits {
                                raw: other.to_owned(),
                            });
                        }
                    };
                    let mut settings = link.settings().await?;
                    settings.agent_commits = agent_commits;
                    link.set_settings(settings).await?
                }
            };
            Ok(RouteCommandOutcome::Settings(settings))
        }
        Some(RouteCommand::Rollback(args)) => {
            let id = parse_route_id(&args.id)?;
            let document = link.revision_graph(&id, args.revision).await?;
            let headline = format!(
                "Restored revision {} of `{}`",
                args.revision,
                id.to_prefixed()
            );
            stage_config(
                &link,
                vec![Op::Replace {
                    route: Some(id),
                    document,
                }],
                &args.stage,
                headline,
            )
            .await
        }
    }
}

async fn fragment_command(
    link: &RoutingLink,
    action: Option<FragmentCommand>,
) -> Result<RouteCommandOutcome, CliError> {
    match action {
        None | Some(FragmentCommand::List) => {
            Ok(RouteCommandOutcome::Fragments(FragmentListReport {
                source: link.source(),
                fragments: link.fragments().await?,
            }))
        }
        Some(FragmentCommand::Show(args)) => Ok(RouteCommandOutcome::Fragment(Box::new(
            link.fragment(&args.name).await?,
        ))),
        Some(FragmentCommand::Save(args)) => {
            let source = match (&args.from, &args.file) {
                (Some(route), _) => FragmentSource::Nodes {
                    route: parse_route_id(route)?,
                    nodes: args
                        .node
                        .iter()
                        .map(|raw| {
                            liftgate_route_graph::NodeId::try_new(raw).map_err(|_| {
                                change_error(ManageError::UnknownNode(
                                    liftgate_route_graph::NodeId::default(),
                                ))
                            })
                        })
                        .collect::<Result<_, _>>()?,
                },
                (None, Some(path)) => FragmentSource::Given(read_fragment_file(path)?),
                (None, None) => {
                    return Err(change_error(ManageError::Fragment(
                        liftgate_routing::FragmentError::Empty,
                    )));
                }
            };
            let saved = link
                .save_fragment(&args.name, args.description.unwrap_or_default(), source)
                .await?;
            Ok(RouteCommandOutcome::Done(format!(
                "Saved fragment `{}` ({} node(s))",
                saved.name,
                saved.fragment.nodes.len()
            )))
        }
        Some(FragmentCommand::Remove(args)) => {
            if link.delete_fragment(&args.name).await? {
                Ok(RouteCommandOutcome::Done(format!(
                    "Deleted fragment `{}`",
                    args.name
                )))
            } else {
                Ok(RouteCommandOutcome::Unchanged(format!(
                    "No fragment is saved as `{}`",
                    args.name
                )))
            }
        }
        Some(FragmentCommand::Paste(args)) => {
            let route = parse_route_id(&args.route)?;
            let at = args
                .at
                .as_deref()
                .map(|raw| {
                    liftgate_route_graph::NodeId::try_new(raw).map_err(|_| {
                        change_error(ManageError::UnknownNode(
                            liftgate_route_graph::NodeId::default(),
                        ))
                    })
                })
                .transpose()?;
            let axis = match args.axis.trim() {
                "vertical" | "below" | "stage" => liftgate_route_graph::Axis::Vertical,
                "inside" | "into" => liftgate_route_graph::Axis::Inside,
                _ => liftgate_route_graph::Axis::Horizontal,
            };
            let headline = format!(
                "Pasted fragment `{}` into `{}`",
                args.name,
                route.to_prefixed()
            );
            let op = Op::Paste {
                route: Some(route),
                fragment: liftgate_route_graph::Fragment::default(),
                library: Some(args.name.clone()),
                at,
                axis,
            };
            stage_config(link, vec![op], &args.stage, headline).await
        }
    }
}

/// A fragment file: a fragment as `route fragment show` prints it (its `fragment` field), a
/// bare fragment, or a list of nodes.
fn read_fragment_file(path: &std::path::Path) -> Result<liftgate_route_graph::Fragment, CliError> {
    let text = std::fs::read_to_string(path).map_err(|source| CliError::StateIo {
        path: path.to_path_buf(),
        source,
    })?;
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|source| CliError::StateJson {
            path: path.to_path_buf(),
            source,
        })?;
    let value = match value {
        serde_json::Value::Object(mut map) if map.contains_key("fragment") => {
            map.remove("fragment").unwrap_or_default()
        }
        serde_json::Value::Array(nodes) => json!({ "nodes": nodes }),
        other => other,
    };
    serde_json::from_value(value).map_err(|source| CliError::StateJson {
        path: path.to_path_buf(),
        source,
    })
}

async fn stage_config(
    link: &RoutingLink,
    ops: Vec<Op>,
    args: &StageArgs,
    headline: String,
) -> Result<RouteCommandOutcome, CliError> {
    stage(link, Scope::Config, ops, args, headline)
        .await
        .map(|r| RouteCommandOutcome::Staged(Box::new(r)))
}

async fn show_route(
    link: &RoutingLink,
    args: RouteShowArgs,
) -> Result<RouteCommandOutcome, CliError> {
    let overview = link.overview().await?;
    let id = match &args.id {
        Some(raw) => parse_route_id(raw)?,
        None => overview.default.clone(),
    };
    let graph = match args.revision {
        Some(revision) => link.revision_graph(&id, revision).await?,
        None => link.graph(&id).await?,
    };
    let summary = overview.graphs.iter().find(|g| g.id == id);
    Ok(RouteCommandOutcome::Graph(Box::new(RouteGraphReport {
        source: link.source(),
        shown_revision: args.revision,
        default: overview.default == id,
        harnesses: summary.map(|g| g.harnesses.clone()).unwrap_or_default(),
        catalog: link.catalog(&id).await?,
        usage: usage_hints(&link.base_url(), id.to_prefixed()),
        graph,
    })))
}

async fn new_route(
    link: &RoutingLink,
    args: RouteNewArgs,
) -> Result<RouteCommandOutcome, CliError> {
    let id = parse_route_id(&args.id)?;
    let from = args.from.as_deref().map(parse_route_id).transpose()?;
    let mut ops = vec![Op::CreateRoute {
        id: id.clone(),
        name: args.name.clone(),
        from,
        root: None,
    }];
    if let Some(path) = &args.file {
        let mut document = read_graph_document(path)?;
        document.id = id.clone();
        if let Some(name) = &args.name {
            document.name.clone_from(name);
        }
        ops.push(Op::Replace {
            route: Some(id.clone()),
            document,
        });
    }
    let headline = format!("Created route `{}`", id.to_prefixed());
    stage_config(link, ops, &args.stage, headline).await
}

async fn add_route(
    link: &RoutingLink,
    args: RouteAddArgs,
) -> Result<RouteCommandOutcome, CliError> {
    let id = parse_route_id(&args.id)?;
    let graph = shortcut_graph(&id, &args)?;
    let exists = link.overview().await?.graphs.iter().any(|g| g.id == id);
    let mut ops = Vec::with_capacity(2);
    if !exists {
        ops.push(Op::CreateRoute {
            id: id.clone(),
            name: Some(graph.name.clone()),
            from: None,
            root: None,
        });
    }
    ops.push(Op::Replace {
        route: Some(id.clone()),
        document: graph,
    });
    let verb = if exists { "Updated" } else { "Created" };
    let headline = format!("{verb} route `{}`", id.to_prefixed());
    stage_config(link, ops, &args.stage, headline).await
}

async fn edit_route(
    state_paths: &StatePaths,
    link: &RoutingLink,
    args: RouteEditArgs,
) -> Result<RouteCommandOutcome, CliError> {
    let id = parse_route_id(&args.id)?;
    let current = match &args.stage.changeset {
        Some(cs) => link
            .changeset(cs)
            .await?
            .config
            .and_then(|c| c.graphs.get(&id).cloned())
            .ok_or_else(|| CliError::UnknownRoute {
                id: id.as_str().to_owned(),
            })?,
        None => link.graph(&id).await?,
    };
    let edited = match &args.file {
        Some(path) => read_graph_document(path)?,
        None => match edit_graph(state_paths, id.as_str(), &current)? {
            Some(graph) => graph,
            None => {
                return Ok(RouteCommandOutcome::Unchanged(format!(
                    "`{}` is unchanged",
                    id.to_prefixed()
                )));
            }
        },
    };
    let headline = format!("Edited route `{}`", id.to_prefixed());
    stage_config(
        link,
        vec![Op::Replace {
            route: Some(id),
            document: edited,
        }],
        &args.stage,
        headline,
    )
    .await
}

async fn commit_changeset(
    link: &RoutingLink,
    args: RouteCommitArgs,
) -> Result<RouteCommandOutcome, CliError> {
    let id = changeset_or_newest(link, args.id).await?;
    let opts = CommitOptions {
        message: args.message,
        apply: apply_of(args.now),
        rebase: args.rebase,
        expect_version: None,
    };
    let commit = link.commit(&id, &opts).await?;
    Ok(RouteCommandOutcome::Committed(Box::new(CommitReport {
        source: link.source(),
        changeset: id,
        commit,
    })))
}

pub async fn execute_session_command(
    state_paths: &StatePaths,
    action: Option<SessionCommand>,
) -> Result<SessionCommandOutcome, CliError> {
    let link = RoutingLink::connect(state_paths).await?;
    let client = link.gateway("a session")?;
    match action {
        None => list_sessions(client, SessionListArgs::default()).await,
        Some(SessionCommand::List(args)) => list_sessions(client, args).await,
        Some(SessionCommand::Show(arg)) => {
            let id = link.session_id(&arg.id).await?;
            let view: Option<SessionView> = client
                .routing_find(&format!("/api/sessions/{}", seg(id.as_str())))
                .await?;
            view.map(|v| SessionCommandOutcome::Show(Box::new(v)))
                .ok_or_else(|| CliError::UnknownSession { id: id.to_string() })
        }
        Some(SessionCommand::Rebind(args)) => {
            let id = link.session_id(&args.id).await?;
            let instance = match args.instance.trim() {
                "auto" | "none" | "" => None,
                raw => Some(parse_provider_id(raw)?),
            };
            let headline = match &instance {
                Some(instance) => format!("`{id}` moves to `{instance}`"),
                None => format!("`{id}` lets its graph choose again"),
            };
            stage_session(
                &link,
                id,
                vec![Op::Rebind { instance }],
                &args.stage,
                headline,
            )
            .await
        }
        Some(SessionCommand::Use(args)) => {
            let id = link.session_id(&args.id).await?;
            let route = match args.route.trim() {
                "default" | "none" | "" => None,
                raw => Some(parse_route_id(raw)?),
            };
            let headline = match &route {
                Some(route) => format!("`{id}` routes with `{}`", route.to_prefixed()),
                None => format!("`{id}` follows its harness binding again"),
            };
            stage_session(
                &link,
                id,
                vec![Op::UseRoute { route }],
                &args.stage,
                headline,
            )
            .await
        }
        Some(SessionCommand::Tune(args)) => tune_session(state_paths, &link, args).await,
        Some(SessionCommand::Reset(args)) => {
            let id = link.session_id(&args.id).await?;
            let headline = format!("`{id}` drops its tuned graph");
            stage_session(&link, id, vec![Op::ResetOverlay], &args.stage, headline).await
        }
        Some(SessionCommand::Rebase(args)) => {
            let id = link.session_id(&args.id).await?;
            let headline = format!("`{id}`'s tuned graph is made again on the current graph");
            stage_session(&link, id, vec![Op::RebaseOverlay], &args.stage, headline).await
        }
        Some(SessionCommand::Save(args)) => save_session(&link, args).await,
        Some(SessionCommand::Traces(args)) => {
            let id = link.session_id(&args.id).await?;
            let path = format!(
                "/api/sessions/{}/traces?limit={}",
                seg(id.as_str()),
                args.limit
            );
            let traces = client.routing("GET", &path, None).await?;
            Ok(SessionCommandOutcome::Traces(TraceListReport { traces }))
        }
        Some(SessionCommand::End(arg)) => {
            #[derive(Deserialize)]
            struct Ended {
                ended: bool,
            }
            let id = link.session_id(&arg.id).await?;
            let path = format!("/api/sessions/{}/end", seg(id.as_str()));
            let ended: Ended = client.routing("POST", &path, Some(&json!({}))).await?;
            Ok(SessionCommandOutcome::Ended(SessionEndReport {
                session: id,
                ended: ended.ended,
            }))
        }
    }
}

async fn list_sessions(
    client: &GatewayClient,
    args: SessionListArgs,
) -> Result<SessionCommandOutcome, CliError> {
    let mut query = Vec::new();
    for (key, value) in [
        ("harness", args.harness),
        ("route", args.route),
        ("instance", args.instance),
        ("limit", args.limit.map(|l| l.to_string())),
        ("active", args.active.then(|| "true".to_owned())),
    ] {
        if let Some(value) = value {
            query.push(format!("{key}={}", seg(&value)));
        }
    }
    let path = if query.is_empty() {
        "/api/sessions".to_owned()
    } else {
        format!("/api/sessions?{}", query.join("&"))
    };
    let sessions = client.routing("GET", &path, None).await?;
    Ok(SessionCommandOutcome::List(SessionListReport { sessions }))
}

async fn stage_session(
    link: &RoutingLink,
    id: SessionId,
    ops: Vec<Op>,
    args: &StageArgs,
    headline: String,
) -> Result<SessionCommandOutcome, CliError> {
    stage(link, Scope::Session(id), ops, args, headline)
        .await
        .map(|r| SessionCommandOutcome::Staged(Box::new(r)))
}

async fn tune_session(
    state_paths: &StatePaths,
    link: &RoutingLink,
    args: SessionTuneArgs,
) -> Result<SessionCommandOutcome, CliError> {
    let id = link.session_id(&args.id).await?;
    let view = match &args.stage.changeset {
        Some(cs) => link.changeset(cs).await?,
        None => link.open(Scope::Session(id.clone())).await?,
    };
    let current = view
        .session
        .map(|s| s.graph)
        .ok_or_else(|| CliError::UnknownSession { id: id.to_string() })?;
    let edited = match &args.file {
        Some(path) => Some(read_graph_document(path)?),
        None => edit_graph(state_paths, id.as_str(), &current)?,
    };
    let Some(document) = edited else {
        if args.stage.changeset.is_none() && view.summary.ops == 0 {
            let _ = link.discard(&view.summary.id).await;
        }
        return Ok(SessionCommandOutcome::Unchanged(format!(
            "the graph of `{id}` is unchanged"
        )));
    };
    let stage_args = StageArgs {
        changeset: Some(view.summary.id.clone()),
        ..args.stage.clone()
    };
    let headline = format!("Tuned the graph of `{id}`");
    stage_session(
        link,
        id,
        vec![Op::Replace {
            route: None,
            document,
        }],
        &stage_args,
        headline,
    )
    .await
}

async fn save_session(
    link: &RoutingLink,
    args: SessionSaveArgs,
) -> Result<SessionCommandOutcome, CliError> {
    let id = link.session_id(&args.id).await?;
    let route = parse_route_id(&args.route)?;
    let view = link.open(Scope::Session(id)).await?;
    let save = SaveAs {
        id: route,
        name: args.name,
        switch_session: !args.keep,
        bind_harness: args
            .bind
            .map(|h| liftgate_route_graph::normalize_harness(&h).to_owned()),
        message: args.message,
    };
    let changeset = view.summary.id;
    let commit = match link {
        RoutingLink::Gateway { client, .. } => {
            let path = format!("/api/changesets/{}/save-as", seg(&changeset));
            let body = serde_json::to_value(&save).unwrap_or_default();
            client.routing("POST", &path, Some(&body)).await
        }
        RoutingLink::Local(_) => Err(CliError::RoutingNeedsGateway { what: "a session" }),
    };
    let commit = match commit {
        Ok(commit) => commit,
        Err(err) => {
            if view.summary.ops == 0 {
                let _ = link.discard(&changeset).await;
            }
            return Err(err);
        }
    };
    Ok(SessionCommandOutcome::Saved(Box::new(CommitReport {
        source: link.source(),
        changeset,
        commit,
    })))
}

fn trace_query(args: &TraceArgs) -> String {
    let mut query = vec![format!("limit={}", args.limit)];
    for (key, value) in [
        ("session", &args.session),
        ("route", &args.route),
        ("instance", &args.instance),
        ("status", &args.status),
    ] {
        if let Some(value) = value {
            query.push(format!("{key}={}", seg(value)));
        }
    }
    query.join("&")
}

pub async fn execute_trace_command(
    state_paths: &StatePaths,
    args: &TraceArgs,
) -> Result<TraceCommandOutcome, CliError> {
    let link = RoutingLink::connect(state_paths).await?;
    let client = link.gateway("a route trace")?;
    if let Some(id) = &args.id {
        let trace: Option<RouteTrace> = client
            .routing_find(&format!("/api/traces/{}", seg(id)))
            .await?;
        return trace
            .map(|t| TraceCommandOutcome::One(Box::new(t)))
            .ok_or_else(|| CliError::UnknownTrace { id: id.clone() });
    }
    let traces = client
        .routing("GET", &format!("/api/traces?{}", trace_query(args)), None)
        .await?;
    Ok(TraceCommandOutcome::List(TraceListReport { traces }))
}

/// Calls `on_trace` with every trace the gateway keeps from now on that matches `args`, until
/// it returns `false` or `cancel` turns true.
pub async fn follow_traces(
    state_paths: &StatePaths,
    args: &TraceArgs,
    cancel: tokio::sync::watch::Receiver<bool>,
    mut on_trace: impl FnMut(RouteTrace) -> bool,
) -> Result<(), CliError> {
    let link = RoutingLink::connect(state_paths).await?;
    let client = link.gateway("a route trace")?;
    let instance = args.instance.clone();
    client
        .follow_events::<RouteTrace>("/api/traces/stream", "trace", cancel, |trace| {
            let session = args
                .session
                .as_ref()
                .is_none_or(|s| trace.session.as_deref() == Some(s.as_str()));
            let route = args
                .route
                .as_ref()
                .is_none_or(|r| trace.graph.id.as_str() == r.as_str());
            let instance = instance
                .as_ref()
                .is_none_or(|i| trace.attempted().any(|a| a.as_str() == i.as_str()));
            let status = args.status.as_ref().is_none_or(|s| {
                serde_json::to_value(trace.result.status)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .as_deref()
                    == Some(s.as_str())
            });
            if session && route && instance && status {
                on_trace(trace)
            } else {
                true
            }
        })
        .await
}

pub async fn execute_cooldown_command(
    state_paths: &StatePaths,
    action: Option<CooldownCommand>,
) -> Result<CooldownCommandOutcome, CliError> {
    let link = RoutingLink::connect(state_paths).await?;
    let client = link.gateway("a cooldown")?;
    match action {
        None | Some(CooldownCommand::List) => {
            let overview: Overview = client.routing("GET", "/api/routing", None).await?;
            Ok(CooldownCommandOutcome::List(CooldownListReport {
                cooldowns: overview.cooldowns,
            }))
        }
        Some(CooldownCommand::Clear(CooldownClearArgs { instance, model })) => {
            #[derive(Deserialize)]
            struct Cleared {
                cleared: bool,
            }
            let instance = parse_provider_id(&instance)?;
            let model = match model.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
                Some(raw) => {
                    Some(
                        ModelId::try_new(raw).map_err(|source| CliError::InvalidModelId {
                            raw: raw.to_owned(),
                            source,
                        })?,
                    )
                }
                None => None,
            };
            let mut path = format!("/api/instances/{}/cooldowns", seg(instance.as_str()));
            if let Some(model) = &model {
                path.push_str(&format!("?model={}", seg(model.as_str())));
            }
            let cleared: Cleared = client.routing("DELETE", &path, None).await?;
            Ok(CooldownCommandOutcome::Cleared(CooldownClearedReport {
                instance,
                model,
                cleared: cleared.cleared,
            }))
        }
    }
}

#[cfg(test)]
mod tests;
