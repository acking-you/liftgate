//! What a graph or the routing configuration must satisfy before a commit, and what is only
//! worth a warning.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use liftgate_types::provider::ProviderId;
use liftgate_types::route::RouteId;
use serde::{Deserialize, Serialize};

use crate::compile::CompiledGraph;
use crate::directory::InstanceDirectory;
use crate::error_class::ErrorClass;
use crate::ids::NodeId;
use crate::model::{
    AllCooling, MAX_DEPTH, MAX_EXPANDED_NODES, MAX_GRAPHS, MAX_GROUP_MEMBERS, MAX_MODEL_GROUPS,
    MAX_NODES, MAX_REFERENCE_DEPTH, MAX_SLOW_START_MS, MAX_STAGES, MIN_SLOW_START_MS, ModelListing,
    Node, NodeKind, ReturnPolicy, RouteGraph, RoutingConfig, Select, Stick, UnknownModel, When,
    is_known_harness,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueLevel {
    Error,
    Warning,
}

/// What is wrong, as a stable code editors translate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueCode {
    // Errors.
    MissingNodeId,
    DuplicateNodeId,
    UnknownNodeKind,
    InstanceWithoutId,
    UnknownInstance,
    MisplacedChildren,
    EmptyPool,
    EmptyChain,
    NoPositiveWeight,
    TooDeep,
    TooManyNodes,
    TooManyStages,
    MissingWhen,
    EmptyWhen,
    SlowStartOutOfRange,
    InvalidModelName,
    UnknownGraph,
    TooManyGraphs,
    UnknownHarness,
    GraphIdMismatch,
    ReferenceWithoutGraph,
    UnknownReference,
    ReferenceCycle,
    ReferencesTooDeep,
    ExpandedTooLarge,
    TooManyModelGroups,
    InvalidGroupName,
    EmptyGroup,
    TooManyGroupMembers,
    DuplicateGroupMember,
    // Warnings.
    InstanceNotReady,
    StatefulPerRequest,
    AnyIncludesInvalidRequest,
    WhenOnFirstStage,
    UnknownPreferred,
    UnknownValue,
    GroupMemberUnreachable,
    GroupModelNotServed,
    ServedModelNotListed,
    RepeatedMember,
    SharedAccount,
    OnlineLimitNeedsAccounts,
    #[serde(other)]
    Unknown,
}

impl IssueCode {
    /// English text; the dashboard translates by code.
    #[must_use]
    pub const fn describe(self) -> &'static str {
        match self {
            Self::MissingNodeId => "a node has no id",
            Self::DuplicateNodeId => "two nodes share an id",
            Self::UnknownNodeKind => "a node has a kind this version does not know",
            Self::InstanceWithoutId => "an instance node names no instance",
            Self::UnknownInstance => "an instance node names an instance that does not exist",
            Self::MisplacedChildren => "a node holds children its kind cannot have",
            Self::EmptyPool => "a pool has no member",
            Self::EmptyChain => "a chain has no stage",
            Self::NoPositiveWeight => "a weighted pool has no member with a weight above 0",
            Self::TooDeep => "the graph nests containers too deeply",
            Self::TooManyNodes => "the graph has too many nodes",
            Self::TooManyStages => "a chain has too many stages",
            Self::MissingWhen => "a stage below the first has no condition",
            Self::EmptyWhen => "a condition lists no error",
            Self::SlowStartOutOfRange => "slow_start_ms is out of range",
            Self::InvalidModelName => "a model name is empty or has control characters",
            Self::UnknownGraph => "a binding names a graph that does not exist",
            Self::TooManyGraphs => "there are too many graphs",
            Self::UnknownHarness => "a binding names an unknown harness",
            Self::GraphIdMismatch => "a graph is stored under another id",
            Self::ReferenceWithoutGraph => "a graph node names no graph",
            Self::UnknownReference => "a graph node names a graph that does not exist",
            Self::ReferenceCycle => "graphs refer to one another in a loop",
            Self::ReferencesTooDeep => "graphs refer to one another too deeply",
            Self::ExpandedTooLarge => "with the graphs it refers to, the graph has too many nodes",
            Self::TooManyModelGroups => "the graph has too many model groups",
            Self::InvalidGroupName => {
                "a model group's name is empty, has control characters or an `@`"
            }
            Self::EmptyGroup => "a model group has no member",
            Self::TooManyGroupMembers => "a model group has too many members",
            Self::DuplicateGroupMember => "a model group lists an instance twice",
            Self::InstanceNotReady => "an instance cannot take requests right now",
            Self::StatefulPerRequest => {
                "a per-request pool holds an instance that keeps upstream sessions"
            }
            Self::AnyIncludesInvalidRequest => {
                "\"any\" also moves requests the upstream rejected as invalid"
            }
            Self::WhenOnFirstStage => "the first stage's condition is ignored",
            Self::UnknownPreferred => "the preferred instance does not exist",
            Self::UnknownValue => "a setting has a value this version does not know",
            Self::GroupMemberUnreachable => {
                "a model group's instance is not in the graph, so it takes none of its requests"
            }
            Self::GroupModelNotServed => {
                "a model group's instance does not list the model it would serve"
            }
            Self::ServedModelNotListed => {
                "an instance does not list the model its requests are sent with"
            }
            Self::RepeatedMember => {
                "an instance comes again with the same models: a request it failed skips it there"
            }
            Self::SharedAccount => {
                "two members sign in to the same account, so they run out of quota together"
            }
            Self::OnlineLimitNeedsAccounts => {
                "max_online has no effect: the pool needs local CLIs of at least two accounts"
            }
            Self::Unknown => "unknown issue",
        }
    }
}

/// One finding, located by graph and node.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Issue {
    pub level: IssueLevel,
    pub code: IssueCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<RouteId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<NodeId>,
    /// The instance, model, harness or value concerned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl Issue {
    /// One line for a terminal.
    #[must_use]
    pub fn message(&self) -> String {
        let mut out = self.code.describe().to_owned();
        if let Some(route) = &self.route {
            out.push_str(&format!(" (route {route}"));
            if let Some(node) = &self.node {
                out.push_str(&format!(", node {node}"));
            }
            out.push(')');
        }
        if let Some(detail) = &self.detail {
            out.push_str(&format!(": {detail}"));
        }
        out
    }
}

/// Errors block a commit; warnings do not.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationReport {
    #[serde(default)]
    pub errors: Vec<Issue>,
    #[serde(default)]
    pub warnings: Vec<Issue>,
}

impl ValidationReport {
    #[must_use]
    pub fn is_ok(&self) -> bool {
        self.errors.is_empty()
    }

    fn add(
        &mut self,
        level: IssueLevel,
        code: IssueCode,
        route: Option<&RouteId>,
        node: Option<&NodeId>,
        detail: Option<String>,
    ) {
        let issue = Issue {
            level,
            code,
            route: route.cloned(),
            node: node.filter(|n| !n.is_unset()).cloned(),
            detail,
        };
        match level {
            IssueLevel::Error => self.errors.push(issue),
            IssueLevel::Warning => self.warnings.push(issue),
        }
    }

    fn merge(&mut self, other: Self) {
        self.errors.extend(other.errors);
        self.warnings.extend(other.warnings);
    }
}

fn valid_model_name(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 256 && !name.chars().any(char::is_control)
}

/// Checks one graph against the instances `dir` knows and the graphs its `route` nodes may
/// name (`graphs`; the graph itself counts as `graph`, the version being checked).
#[must_use]
pub fn validate_graph_in(
    graph: &RouteGraph,
    graphs: &BTreeMap<RouteId, RouteGraph>,
    dir: &impl InstanceDirectory,
) -> ValidationReport {
    let mut report = validate_graph(graph, dir);
    let route = Some(&graph.id);
    graph.root.visit(&mut |node, _| {
        if node.kind == NodeKind::Route
            && let Some(target) = &node.route
            && target != &graph.id
            && !graphs.contains_key(target)
        {
            report.add(
                IssueLevel::Error,
                IssueCode::UnknownReference,
                route,
                Some(&node.id),
                Some(target.as_str().to_owned()),
            );
        }
    });
    match reference_depth(graph, graphs) {
        Err(cycle) => report.add(
            IssueLevel::Error,
            IssueCode::ReferenceCycle,
            route,
            None,
            Some(
                cycle
                    .iter()
                    .map(RouteId::as_str)
                    .collect::<Vec<_>>()
                    .join(" → "),
            ),
        ),
        Ok(depth) if depth > MAX_REFERENCE_DEPTH => report.add(
            IssueLevel::Error,
            IssueCode::ReferencesTooDeep,
            route,
            None,
            Some(format!("{depth} > {MAX_REFERENCE_DEPTH}")),
        ),
        Ok(_) => {
            let compiled = CompiledGraph::compile_in(graph, graphs, &dir.automatic(), None);
            if compiled.nodes().len() >= MAX_EXPANDED_NODES {
                report.add(
                    IssueLevel::Error,
                    IssueCode::ExpandedTooLarge,
                    route,
                    None,
                    Some(format!("≥ {MAX_EXPANDED_NODES}")),
                );
            }
            for clash in compiled.duplicates() {
                report.add(
                    IssueLevel::Error,
                    IssueCode::DuplicateNodeId,
                    route,
                    None,
                    Some(clash.as_str().to_owned()),
                );
            }
            for (name, group) in &graph.model_groups {
                for member in &group.members {
                    if dir.exists(&member.instance)
                        && !compiled.instances().contains(&member.instance)
                    {
                        report.add(
                            IssueLevel::Warning,
                            IssueCode::GroupMemberUnreachable,
                            route,
                            None,
                            Some(format!("{name} → {}", member.instance)),
                        );
                    }
                }
            }
        }
    }
    report
}

/// How deep `graph`'s references nest (0 without any), or the first loop they make, as the
/// graphs along it.
fn reference_depth(
    graph: &RouteGraph,
    graphs: &BTreeMap<RouteId, RouteGraph>,
) -> Result<usize, Vec<RouteId>> {
    fn depth_of(
        id: &RouteId,
        refs: BTreeSet<RouteId>,
        graphs: &BTreeMap<RouteId, RouteGraph>,
        path: &mut Vec<RouteId>,
        memo: &mut BTreeMap<RouteId, usize>,
    ) -> Result<usize, Vec<RouteId>> {
        path.push(id.clone());
        let mut deepest = 0usize;
        for next in refs {
            if let Some(pos) = path.iter().position(|p| *p == next) {
                let mut cycle = path.get(pos..).map(<[RouteId]>::to_vec).unwrap_or_default();
                cycle.push(next);
                return Err(cycle);
            }
            let below = match memo.get(&next) {
                Some(depth) => *depth,
                None => match graphs.get(&next) {
                    Some(target) => {
                        let depth = depth_of(&next, target.references(), graphs, path, memo)?;
                        memo.insert(next.clone(), depth);
                        depth
                    }
                    None => 0,
                },
            };
            deepest = deepest.max(below.saturating_add(1));
        }
        path.pop();
        Ok(deepest)
    }
    depth_of(
        &graph.id,
        graph.references(),
        graphs,
        &mut Vec::new(),
        &mut BTreeMap::new(),
    )
}

/// Checks one graph against the instances `dir` knows; `route` nodes are checked only for
/// naming a graph (see [`validate_graph_in`]).
#[must_use]
pub fn validate_graph(graph: &RouteGraph, dir: &impl InstanceDirectory) -> ValidationReport {
    let mut report = ValidationReport::default();
    let route = Some(&graph.id);
    let mut seen = HashSet::new();
    let mut count = 0usize;
    graph.root.visit(&mut |node, _| {
        count = count.saturating_add(1);
        check_node(node, &graph.id, dir, &mut seen, &mut report);
    });
    if count > MAX_NODES {
        report.add(
            IssueLevel::Error,
            IssueCode::TooManyNodes,
            route,
            None,
            Some(format!("{count} > {MAX_NODES}")),
        );
    }
    let depth = graph.root.container_depth();
    if depth > MAX_DEPTH {
        report.add(
            IssueLevel::Error,
            IssueCode::TooDeep,
            route,
            None,
            Some(format!("{depth} > {MAX_DEPTH}")),
        );
    }
    check_repeated(graph, &mut report);
    if let Some(preferred) = &graph.preferred
        && !dir.exists(preferred)
    {
        report.add(
            IssueLevel::Warning,
            IssueCode::UnknownPreferred,
            route,
            None,
            Some(preferred.as_str().to_owned()),
        );
    }
    if graph.on_unknown_model == Some(UnknownModel::Unknown) {
        report.add(
            IssueLevel::Warning,
            IssueCode::UnknownValue,
            route,
            None,
            Some("on_unknown_model".to_owned()),
        );
    }
    if graph.catalog.listing == Some(ModelListing::Unknown) {
        report.add(
            IssueLevel::Warning,
            IssueCode::UnknownValue,
            route,
            None,
            Some("catalog.listing".to_owned()),
        );
    }
    check_groups(graph, dir, &mut report);
    report
}

/// Leaves that repeat an earlier one. The same instance is worth listing again only with other
/// models: a request it failed never goes back to it with the model that failed.
fn check_repeated(graph: &RouteGraph, report: &mut ValidationReport) {
    let mut leaves: Vec<&Node> = Vec::new();
    graph.root.visit(&mut |node, _| {
        if node.kind != NodeKind::Instance || node.instance.is_none() {
            return;
        }
        let same = |leaf: &&Node| leaf.instance == node.instance && leaf.models == node.models;
        if leaves.iter().any(same) {
            report.add(
                IssueLevel::Warning,
                IssueCode::RepeatedMember,
                Some(&graph.id),
                Some(&node.id),
                node.instance.as_ref().map(ToString::to_string),
            );
        } else {
            leaves.push(node);
        }
    });
}

/// The graph's model groups: names, members, their instances and models.
fn check_groups(graph: &RouteGraph, dir: &impl InstanceDirectory, report: &mut ValidationReport) {
    let route = Some(&graph.id);
    if graph.model_groups.len() > MAX_MODEL_GROUPS {
        report.add(
            IssueLevel::Error,
            IssueCode::TooManyModelGroups,
            route,
            None,
            Some(format!("{} > {MAX_MODEL_GROUPS}", graph.model_groups.len())),
        );
    }
    for (name, group) in &graph.model_groups {
        // `<group>@<instance>` picks the member on that instance, so the name holds no `@`.
        if !valid_model_name(name) || name.contains('@') || name.trim() != name {
            report.add(
                IssueLevel::Error,
                IssueCode::InvalidGroupName,
                route,
                None,
                Some(name.clone()),
            );
        }
        if group.members.is_empty() {
            report.add(
                IssueLevel::Error,
                IssueCode::EmptyGroup,
                route,
                None,
                Some(name.clone()),
            );
        }
        if group.members.len() > MAX_GROUP_MEMBERS {
            report.add(
                IssueLevel::Error,
                IssueCode::TooManyGroupMembers,
                route,
                None,
                Some(format!(
                    "{name}: {} > {MAX_GROUP_MEMBERS}",
                    group.members.len()
                )),
            );
        }
        if !group.members.is_empty() && group.members.iter().all(|m| m.weight_or_default() == 0) {
            report.add(
                IssueLevel::Error,
                IssueCode::NoPositiveWeight,
                route,
                None,
                Some(name.clone()),
            );
        }
        let mut seen = HashSet::new();
        for member in &group.members {
            let detail = || Some(format!("{name} → {}", member.instance));
            if !seen.insert(&member.instance) {
                report.add(
                    IssueLevel::Error,
                    IssueCode::DuplicateGroupMember,
                    route,
                    None,
                    detail(),
                );
            }
            let model = member.model_for(name);
            if member.model.is_some() && !valid_model_name(model) {
                report.add(
                    IssueLevel::Error,
                    IssueCode::InvalidModelName,
                    route,
                    None,
                    Some(model.to_owned()),
                );
            }
            if !dir.exists(&member.instance) {
                report.add(
                    IssueLevel::Error,
                    IssueCode::UnknownInstance,
                    route,
                    None,
                    detail(),
                );
            } else if !dir.ready(&member.instance) {
                report.add(
                    IssueLevel::Warning,
                    IssueCode::InstanceNotReady,
                    route,
                    None,
                    detail(),
                );
            } else if dir.serves(&member.instance, model) == Some(false) {
                report.add(
                    IssueLevel::Warning,
                    IssueCode::GroupModelNotServed,
                    route,
                    None,
                    Some(format!("{name} → {}: {model}", member.instance)),
                );
            }
        }
    }
}

fn check_node(
    node: &Node,
    route_id: &RouteId,
    dir: &impl InstanceDirectory,
    seen: &mut HashSet<NodeId>,
    report: &mut ValidationReport,
) {
    let route = Some(route_id);
    let id = Some(&node.id);
    if node.id.is_unset() {
        report.add(
            IssueLevel::Error,
            IssueCode::MissingNodeId,
            route,
            None,
            None,
        );
    } else if !seen.insert(node.id.clone()) {
        report.add(
            IssueLevel::Error,
            IssueCode::DuplicateNodeId,
            route,
            id,
            Some(node.id.as_str().to_owned()),
        );
    }
    let misplaced = match node.kind {
        NodeKind::Instance | NodeKind::Route => !node.members.is_empty() || !node.stages.is_empty(),
        NodeKind::Pool => !node.stages.is_empty(),
        NodeKind::Chain => !node.members.is_empty(),
        NodeKind::Unknown => false,
    };
    if misplaced {
        report.add(
            IssueLevel::Error,
            IssueCode::MisplacedChildren,
            route,
            id,
            None,
        );
    }
    for name in node
        .models
        .only
        .iter()
        .chain(&node.models.except)
        .chain(node.models.map.keys())
        .chain(node.models.map.values())
        .chain(node.model_weights.keys())
    {
        if !valid_model_name(name) {
            report.add(
                IssueLevel::Error,
                IssueCode::InvalidModelName,
                route,
                id,
                Some(name.clone()),
            );
        }
    }
    match node.kind {
        NodeKind::Unknown => {
            report.add(
                IssueLevel::Error,
                IssueCode::UnknownNodeKind,
                route,
                id,
                None,
            );
        }
        NodeKind::Instance => match &node.instance {
            None => report.add(
                IssueLevel::Error,
                IssueCode::InstanceWithoutId,
                route,
                id,
                None,
            ),
            Some(instance) if !dir.exists(instance) => report.add(
                IssueLevel::Error,
                IssueCode::UnknownInstance,
                route,
                id,
                Some(instance.as_str().to_owned()),
            ),
            Some(instance) if !dir.ready(instance) => report.add(
                IssueLevel::Warning,
                IssueCode::InstanceNotReady,
                route,
                id,
                Some(instance.as_str().to_owned()),
            ),
            Some(instance) => {
                if let Some(model) = node.models.map.get("*")
                    && dir.serves(instance, model) == Some(false)
                {
                    report.add(
                        IssueLevel::Warning,
                        IssueCode::ServedModelNotListed,
                        route,
                        id,
                        Some(format!("{instance}: {model}")),
                    );
                }
            }
        },
        NodeKind::Route => {
            if node.route.is_none() {
                report.add(
                    IssueLevel::Error,
                    IssueCode::ReferenceWithoutGraph,
                    route,
                    id,
                    None,
                );
            }
        }
        NodeKind::Pool => check_pool(node, route_id, dir, report),
        NodeKind::Chain => check_chain(node, route_id, report),
    }
}

fn check_pool(
    node: &Node,
    route_id: &RouteId,
    dir: &impl InstanceDirectory,
    report: &mut ValidationReport,
) {
    let route = Some(route_id);
    let id = Some(&node.id);
    if node.members.is_empty() && node.auto_members.is_none() {
        report.add(IssueLevel::Error, IssueCode::EmptyPool, route, id, None);
    }
    if node.select_or_default() == Select::Weighted
        && !node.members.is_empty()
        && node.auto_members.is_none()
        && node.members.iter().all(|m| m.weight == Some(0))
    {
        report.add(
            IssueLevel::Error,
            IssueCode::NoPositiveWeight,
            route,
            id,
            None,
        );
    }
    if let Some(auto) = &node.auto_members {
        for excluded in &auto.exclude {
            if !dir.exists(excluded) {
                report.add(
                    IssueLevel::Warning,
                    IssueCode::UnknownInstance,
                    route,
                    id,
                    Some(excluded.as_str().to_owned()),
                );
            }
        }
    }
    if node.stick_or_default() == Stick::Request {
        let stateful = node
            .instances()
            .into_iter()
            .chain(
                node.auto_members
                    .as_ref()
                    .map(|_| dir.instances())
                    .unwrap_or_default(),
            )
            .find(|i| dir.stateful(i));
        if let Some(instance) = stateful {
            report.add(
                IssueLevel::Warning,
                IssueCode::StatefulPerRequest,
                route,
                id,
                Some(instance.as_str().to_owned()),
            );
        }
    }
    if let Some(failover) = &node.failover {
        check_when(failover, route_id, &node.id, report);
    }
    check_accounts(node, route_id, dir, report);
    let unknown_value = matches!(node.select, Some(Select::Unknown))
        || matches!(node.stick, Some(Stick::Unknown))
        || matches!(node.when_all_cooling, Some(AllCooling::Unknown));
    if unknown_value {
        report.add(
            IssueLevel::Warning,
            IssueCode::UnknownValue,
            route,
            id,
            None,
        );
    }
    for member in &node.members {
        if member.when.is_some() {
            report.add(
                IssueLevel::Warning,
                IssueCode::WhenOnFirstStage,
                route,
                Some(&member.id),
                None,
            );
        }
    }
}

/// Moving on when a quota is used up, and limiting how many accounts are online, both need
/// members of different accounts.
fn check_accounts(
    node: &Node,
    route_id: &RouteId,
    dir: &impl InstanceDirectory,
    report: &mut ValidationReport,
) {
    let mut members = node.instances();
    if let Some(auto) = &node.auto_members {
        let automatic = dir.automatic();
        members.extend(automatic.into_iter().filter(|i| !auto.exclude.contains(i)));
    }
    // One instance for each account.
    let mut accounts: Vec<&ProviderId> = Vec::new();
    let mut shared = None;
    for instance in &members {
        let others = dir.same_account(instance);
        match accounts.iter().find(|other| others.contains(other)) {
            Some(other) => shared = shared.or_else(|| Some(format!("{other}, {instance}"))),
            None => accounts.push(instance),
        }
    }
    let moves_on = node
        .failover
        .as_ref()
        .is_some_and(|when| when.accepts(ErrorClass::QuotaExhausted));
    if moves_on && let Some(pair) = shared {
        report.add(
            IssueLevel::Warning,
            IssueCode::SharedAccount,
            Some(route_id),
            Some(&node.id),
            Some(pair),
        );
    }
    if node.max_online.is_some() && accounts.iter().filter(|i| dir.local_cli(i)).count() < 2 {
        report.add(
            IssueLevel::Warning,
            IssueCode::OnlineLimitNeedsAccounts,
            Some(route_id),
            Some(&node.id),
            None,
        );
    }
}

fn check_chain(node: &Node, route_id: &RouteId, report: &mut ValidationReport) {
    let route = Some(route_id);
    let id = Some(&node.id);
    if node.stages.is_empty() {
        report.add(IssueLevel::Error, IssueCode::EmptyChain, route, id, None);
    }
    if node.stages.len() > MAX_STAGES {
        report.add(
            IssueLevel::Error,
            IssueCode::TooManyStages,
            route,
            id,
            Some(format!("{} > {MAX_STAGES}", node.stages.len())),
        );
    }
    if matches!(node.return_policy, Some(ReturnPolicy::Unknown)) {
        report.add(
            IssueLevel::Warning,
            IssueCode::UnknownValue,
            route,
            id,
            None,
        );
    }
    for (i, stage) in node.stages.iter().enumerate() {
        match (&stage.when, i) {
            (Some(_), 0) => report.add(
                IssueLevel::Warning,
                IssueCode::WhenOnFirstStage,
                route,
                Some(&stage.id),
                None,
            ),
            (None, 1..) => report.add(
                IssueLevel::Error,
                IssueCode::MissingWhen,
                route,
                Some(&stage.id),
                None,
            ),
            (Some(when), 1..) => check_when(when, route_id, &stage.id, report),
            (None, 0) => {}
        }
    }
}

fn check_when(when: &When, route_id: &RouteId, node: &NodeId, report: &mut ValidationReport) {
    let route = Some(route_id);
    let concrete = when
        .errors
        .iter()
        .filter(|c| **c != ErrorClass::Unknown)
        .count();
    if concrete == 0 && when.slow_start_ms.is_none() {
        report.add(
            IssueLevel::Error,
            IssueCode::EmptyWhen,
            route,
            Some(node),
            None,
        );
    }
    if when.errors.contains(&ErrorClass::Unknown) {
        report.add(
            IssueLevel::Warning,
            IssueCode::UnknownValue,
            route,
            Some(node),
            None,
        );
    }
    if when.errors.contains(&ErrorClass::Any) {
        report.add(
            IssueLevel::Warning,
            IssueCode::AnyIncludesInvalidRequest,
            route,
            Some(node),
            None,
        );
    }
    if let Some(ms) = when.slow_start_ms
        && !(MIN_SLOW_START_MS..=MAX_SLOW_START_MS).contains(&ms)
    {
        report.add(
            IssueLevel::Error,
            IssueCode::SlowStartOutOfRange,
            route,
            Some(node),
            Some(ms.to_string()),
        );
    }
}

/// Checks every graph and the bindings.
#[must_use]
pub fn validate_config(config: &RoutingConfig, dir: &impl InstanceDirectory) -> ValidationReport {
    let mut report = ValidationReport::default();
    if config.graphs.len() > MAX_GRAPHS {
        report.add(
            IssueLevel::Error,
            IssueCode::TooManyGraphs,
            None,
            None,
            Some(format!("{} > {MAX_GRAPHS}", config.graphs.len())),
        );
    }
    for (key, graph) in &config.graphs {
        if key != &graph.id {
            report.add(
                IssueLevel::Error,
                IssueCode::GraphIdMismatch,
                Some(key),
                None,
                Some(graph.id.as_str().to_owned()),
            );
        }
        report.merge(validate_graph_in(graph, &config.graphs, dir));
    }
    if !config.graphs.contains_key(&config.bindings.default) {
        report.add(
            IssueLevel::Error,
            IssueCode::UnknownGraph,
            Some(&config.bindings.default),
            None,
            Some("default".to_owned()),
        );
    }
    for (harness, route) in &config.bindings.harness {
        if !is_known_harness(harness) {
            report.add(
                IssueLevel::Error,
                IssueCode::UnknownHarness,
                None,
                None,
                Some(harness.clone()),
            );
        }
        if !config.graphs.contains_key(route) {
            report.add(
                IssueLevel::Error,
                IssueCode::UnknownGraph,
                Some(route),
                None,
                Some(harness.clone()),
            );
        }
    }
    report
}
