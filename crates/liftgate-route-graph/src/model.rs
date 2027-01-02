//! The graph document, as `routing/graphs/<id>.json` stores it and the API exchanges it.
//!
//! Enum values this version does not know load as `Unknown` and unknown keys are kept in
//! `extra`, so a file a newer version wrote survives being edited here.

use std::collections::BTreeMap;

use liftgate_types::provider::{OptimizationPolicy, ProviderId};
use liftgate_types::route::RouteId;
use serde::de::{self, Deserializer, Visitor};
use serde::ser::Serializer;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error_class::ErrorClass;
use crate::ids::NodeId;
use crate::trace::RouteSource;

/// Most nodes one graph holds.
pub const MAX_NODES: usize = 64;
/// Most container levels on one path from the root.
pub const MAX_DEPTH: usize = 4;
/// Most stages one chain holds.
pub const MAX_STAGES: usize = 8;
/// Most graphs the routing configuration holds.
pub const MAX_GRAPHS: usize = 64;
/// Instances one request tries at most, unless its chain says otherwise.
pub const DEFAULT_MAX_ATTEMPTS: u8 = 8;
/// How long one request may spend moving between instances, unless its chain says otherwise.
pub const DEFAULT_MAX_FAILOVER_MS: u64 = 60_000;
/// Most graphs nested in one another through `route` nodes.
pub const MAX_REFERENCE_DEPTH: usize = 4;
/// Most nodes a graph holds with the graphs it refers to expanded in place.
pub const MAX_EXPANDED_NODES: usize = 512;
/// Bounds of a transition's `slow_start_ms`.
pub const MIN_SLOW_START_MS: u64 = 1_000;
pub const MAX_SLOW_START_MS: u64 = 600_000;
/// Most model groups one graph holds.
pub const MAX_MODEL_GROUPS: usize = 64;
/// Most members one model group holds.
pub const MAX_GROUP_MEMBERS: usize = 32;

/// The harnesses a graph can be bound to, with their names; `other` is every client the
/// gateway cannot name.
pub const HARNESSES: [(&str, &str); 9] = [
    ("codex", "Codex"),
    ("claude-code", "Claude Code"),
    ("claude-desktop", "Claude Desktop"),
    ("opencode", "OpenCode"),
    ("omp", "Oh My Pi"),
    ("pi", "Pi"),
    ("dsh", "DeepSeek Harness"),
    ("workbuddy", "WorkBuddy"),
    ("other", "Other clients"),
];

/// A harness id as bindings store it: the detector's `generic` and anything unknown are `other`.
#[must_use]
pub fn normalize_harness(raw: &str) -> &'static str {
    let raw = raw.trim();
    HARNESSES
        .iter()
        .find(|(id, _)| id.eq_ignore_ascii_case(raw))
        .map_or("other", |(id, _)| id)
}

#[must_use]
pub fn is_known_harness(raw: &str) -> bool {
    HARNESSES.iter().any(|(id, _)| *id == raw)
}

/// One routing graph.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RouteGraph {
    pub id: RouteId,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// Bumped by every commit that changes the graph.
    #[serde(default)]
    pub revision: u64,
    /// Takes requests for models no member serves; the default graph falls back to the active
    /// provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred: Option<ProviderId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_unknown_model: Option<UnknownModel>,
    #[serde(default, skip_serializing_if = "CatalogOptions::is_default")]
    pub catalog: CatalogOptions,
    /// Models made of several instances' models, by the name requests use.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_groups: BTreeMap<String, ModelGroup>,
    pub root: Node,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl RouteGraph {
    /// The built-in default graph: one pool of every instance, weighted and sticky per session,
    /// with no fallback stage.
    #[must_use]
    pub fn builtin_default() -> Self {
        let mut graph = Self::empty(RouteId::default_route(), "Default".to_owned());
        graph.root.auto_members = Some(AutoMembers::default());
        graph
    }

    /// An empty graph `id`: a pool with no member yet.
    #[must_use]
    pub fn empty(id: RouteId, name: String) -> Self {
        let mut root = Node::blank(NodeKind::Pool);
        root.id = NodeId::root();
        Self {
            id,
            name,
            revision: 0,
            preferred: None,
            on_unknown_model: None,
            catalog: CatalogOptions::default(),
            model_groups: BTreeMap::new(),
            root,
            extra: BTreeMap::new(),
        }
    }

    #[must_use]
    pub fn unknown_model(&self) -> UnknownModel {
        self.on_unknown_model.unwrap_or_default()
    }
}

/// Catalog options of a graph.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CatalogOptions {
    /// How harness model menus list the models: [`ModelListing`]. Without it, `qualified`
    /// decides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listing: Option<ModelListing>,
    /// The listing of earlier versions: `true` lists every model once and once per instance
    /// ([`ModelListing::All`]).
    #[serde(default)]
    pub qualified: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl CatalogOptions {
    #[must_use]
    pub fn is_default(&self) -> bool {
        !self.qualified && self.listing.is_none() && self.extra.is_empty()
    }

    /// How harness model menus list the models.
    #[must_use]
    pub fn listing(&self) -> ModelListing {
        match self.listing {
            Some(ModelListing::Unknown) | None if self.qualified => ModelListing::All,
            Some(ModelListing::Unknown) | None => ModelListing::Split,
            Some(listing) => listing,
        }
    }
}

/// How harness model menus list a graph's models. A model group is always listed by its name.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelListing {
    /// A model one instance serves under its own id; a model several serve once per instance,
    /// as `model@instance`.
    #[default]
    Split,
    /// Every model once, shared out among the instances that serve it by weight.
    Merged,
    /// Every model once, and once per instance as `model@instance`.
    All,
    /// A listing a newer version wrote: lists as `split`.
    #[serde(other)]
    Unknown,
}

impl ModelListing {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Split => "split",
            Self::Merged => "merged",
            Self::All => "all",
            Self::Unknown => "unknown",
        }
    }
}

/// Several instances' models offered as one model. A request for the group's name goes to one
/// of its members, by weight among those the graph's pools can reach; a session keeps the member
/// it started on, as pools keep theirs. The group takes the name over: an instance that serves a
/// model of that name but is not a member takes no request for it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelGroup {
    /// What harness model menus call it; the group's name without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default)]
    pub members: Vec<GroupMember>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// One instance's model in a [`ModelGroup`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GroupMember {
    pub instance: ProviderId,
    /// The model the instance serves the group with; the group's name without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Share of the group's new sessions (default 1; 0 takes none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight: Option<u32>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl GroupMember {
    /// The model this member serves for group `name`.
    #[must_use]
    pub fn model_for<'a>(&'a self, name: &'a str) -> &'a str {
        self.model
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .unwrap_or(name)
    }

    #[must_use]
    pub fn weight_or_default(&self) -> u32 {
        self.weight.unwrap_or(1)
    }
}

/// The kinds of node.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    /// A leaf: one instance.
    Instance,
    /// Members side by side.
    Pool,
    /// Stages one below the other.
    Chain,
    /// Another graph, in place: requests reaching this node are routed by that graph's root,
    /// as it is at the time. Its weight and condition are this node's; the other graph's
    /// preferred instance and catalog options do not apply here.
    Route,
    /// A kind a newer version wrote; never routed to.
    #[serde(other)]
    Unknown,
}

impl NodeKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Instance => "instance",
            Self::Pool => "pool",
            Self::Chain => "chain",
            Self::Route => "route",
            Self::Unknown => "unknown",
        }
    }
}

/// One node. Which fields apply depends on `kind`; those relative to the parent (`weight` and
/// `model_weights` in a pool, `when` in a chain) travel with the node when it is copied.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Node {
    #[serde(default, skip_serializing_if = "NodeId::is_unset")]
    pub id: NodeId,
    pub kind: NodeKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Share of new sessions among the members of the parent pool (default 1; 0 takes none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight: Option<u32>,
    /// `weight` for one model.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_weights: BTreeMap<String, u32>,
    /// What moves a request into this stage of the parent chain (every stage but the first).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<When>,
    /// Optimization policy for requests routed through this node, below one the request names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub optimization: Option<OptimizationPolicy>,

    // Instance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<ProviderId>,
    #[serde(default, skip_serializing_if = "ModelRule::is_empty")]
    pub models: ModelRule,

    // Route.
    /// The graph this node stands for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<RouteId>,

    // Pool.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<Node>,
    /// Adds every instance as a member, kept current as instances come and go.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_members: Option<AutoMembers>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub select: Option<Select>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stick: Option<Stick>,
    /// Moves a failed request to another member of this pool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failover: Option<When>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when_all_cooling: Option<AllCooling>,
    /// How many of the instances below may have their local CLI running at once; no limit
    /// without one. It counts instances, not processes. HTTP APIs run none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_online: Option<u8>,

    // Chain.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stages: Vec<Node>,
    #[serde(default, rename = "return", skip_serializing_if = "Option::is_none")]
    pub return_policy: Option<ReturnPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_attempts: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_failover_ms: Option<u64>,

    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Node {
    /// A node of `kind` with nothing set and no id yet.
    #[must_use]
    pub fn blank(kind: NodeKind) -> Self {
        Self {
            id: NodeId::default(),
            kind,
            label: None,
            weight: None,
            model_weights: BTreeMap::new(),
            when: None,
            optimization: None,
            instance: None,
            models: ModelRule::default(),
            route: None,
            members: Vec::new(),
            auto_members: None,
            select: None,
            stick: None,
            failover: None,
            when_all_cooling: None,
            max_online: None,
            stages: Vec::new(),
            return_policy: None,
            max_attempts: None,
            max_failover_ms: None,
            extra: BTreeMap::new(),
        }
    }

    /// A leaf for `instance`.
    #[must_use]
    pub fn instance(id: NodeId, instance: ProviderId) -> Self {
        let mut node = Self::blank(NodeKind::Instance);
        node.id = id;
        node.instance = Some(instance);
        node
    }

    /// A node that stands for graph `route`.
    #[must_use]
    pub fn reference(id: NodeId, route: RouteId) -> Self {
        let mut node = Self::blank(NodeKind::Route);
        node.id = id;
        node.route = Some(route);
        node
    }

    /// A pool of `members`.
    #[must_use]
    pub fn pool(id: NodeId, members: Vec<Self>) -> Self {
        let mut node = Self::blank(NodeKind::Pool);
        node.id = id;
        node.members = members;
        node
    }

    /// A chain of `stages`.
    #[must_use]
    pub fn chain(id: NodeId, stages: Vec<Self>) -> Self {
        let mut node = Self::blank(NodeKind::Chain);
        node.id = id;
        node.stages = stages;
        node
    }

    /// The weight in the parent pool.
    #[must_use]
    pub fn weight_for(&self, model: Option<&str>) -> u32 {
        pool_weight(self.weight, &self.model_weights, model)
    }

    #[must_use]
    pub fn select_or_default(&self) -> Select {
        self.select.unwrap_or_default()
    }

    #[must_use]
    pub fn stick_or_default(&self) -> Stick {
        self.stick.unwrap_or_default()
    }
}

/// A member's weight in its pool for `model`: its weight for that model, else its weight, else 1.
pub(crate) fn pool_weight(
    weight: Option<u32>,
    model_weights: &BTreeMap<String, u32>,
    model: Option<&str>,
) -> u32 {
    model
        .and_then(|m| model_weights.get(m).copied())
        .or(weight)
        .unwrap_or(1)
}

/// Which of an instance's models a leaf offers, and what it serves a request with.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelRule {
    /// Only these models (also the models it declares when its catalog is not known).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub only: Vec<String>,
    /// Never these models.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub except: Vec<String>,
    /// Requested model → the model served; `"*"` maps any model the leaf does not serve itself.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub map: BTreeMap<String, String>,
}

impl ModelRule {
    /// Every request goes out with `model`, whatever model it asks for: the leaf offers nothing
    /// else, and every other name maps to it.
    #[must_use]
    pub fn fixed(model: &str) -> Self {
        Self {
            only: vec![model.to_owned()],
            map: BTreeMap::from([("*".to_owned(), model.to_owned())]),
            ..Self::default()
        }
    }

    /// The model every request goes out with, when the rule is a [`Self::fixed`] one.
    #[must_use]
    pub fn fixed_model(&self) -> Option<&str> {
        let model = self.map.get("*").filter(|_| self.map.len() == 1)?;
        (self.except.is_empty() && matches!(self.only.as_slice(), [only] if only == model))
            .then_some(model)
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.only.is_empty() && self.except.is_empty() && self.map.is_empty()
    }
}

/// Adds every instance to a pool.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AutoMembers {
    #[serde(default)]
    pub source: AutoSource,
    /// Instances left out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<ProviderId>,
    /// Weights other than 1.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub weights: BTreeMap<ProviderId, u32>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoSource {
    #[default]
    AllInstances,
    #[serde(other)]
    Unknown,
}

/// How a pool picks among the members that can take a request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Select {
    /// At random, by weight.
    #[default]
    Weighted,
    /// The first, in member order.
    Priority,
    /// The one running the fewest requests.
    LeastBusy,
    /// The one with the most plan quota left.
    Quota,
    /// A policy a newer version wrote: picks as `priority`.
    #[serde(other)]
    Unknown,
}

impl Select {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Weighted => "weighted",
            Self::Priority => "priority",
            Self::LeastBusy => "least_busy",
            Self::Quota => "quota",
            Self::Unknown => "unknown",
        }
    }
}

/// Whether a session keeps the member a pool picked for it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stick {
    /// Picked once per session.
    #[default]
    Session,
    /// Picked again for every request.
    Request,
    #[serde(other)]
    Unknown,
}

/// What a pool does when every member that could take a request is cooling down.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AllCooling {
    /// Uses the member whose cooldown ends first.
    #[default]
    Soonest,
    /// Takes nothing, leaving the request to the next stage or failing it.
    Fail,
    #[serde(other)]
    Unknown,
}

/// Whether a session that fell to a lower stage goes back up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReturnPolicy {
    /// Stays where it moved: its context and cache stay put.
    #[default]
    Stay,
    /// Goes back at its next user turn once the stage above has a member out of cooldown.
    WhenRecovered,
    #[serde(other)]
    Unknown,
}

/// What a graph does with a model none of its instances serves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnknownModel {
    /// Hands it to the preferred instance (or any member), which decides.
    #[default]
    Preferred,
    /// Answers `404 model_not_found`.
    Reject,
    #[serde(other)]
    Unknown,
}

/// The condition of a transition: what moves a failed request into a stage (or to another
/// member of a pool), and how long the instance that failed is passed over.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct When {
    #[serde(default)]
    pub errors: Vec<ErrorClass>,
    /// Attempts above this transition that produce no first byte this soon fail as
    /// `slow_start`, which the transition then accepts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slow_start_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "CooldownSpec::is_auto")]
    pub cooldown: CooldownSpec,
    #[serde(default, skip_serializing_if = "CooldownScope::is_instance")]
    pub cooldown_scope: CooldownScope,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl When {
    /// A transition on `errors` with automatic cooldowns.
    #[must_use]
    pub fn on(errors: Vec<ErrorClass>) -> Self {
        Self {
            errors,
            ..Self::default()
        }
    }

    /// Whether a failure of `class` takes this transition.
    #[must_use]
    pub fn accepts(&self, class: ErrorClass) -> bool {
        if class == ErrorClass::Unknown || class == ErrorClass::Any {
            return false;
        }
        if class == ErrorClass::SlowStart && self.slow_start_ms.is_some() {
            return true;
        }
        self.errors.contains(&ErrorClass::Any) || self.errors.contains(&class)
    }
}

/// How long a transition passes the failed instance over: `"auto"` (by class), a number of
/// seconds, or `"none"`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CooldownSpec {
    #[default]
    Auto,
    Secs(u64),
    Off,
}

impl CooldownSpec {
    #[must_use]
    pub const fn is_auto(&self) -> bool {
        matches!(self, Self::Auto)
    }
}

impl Serialize for CooldownSpec {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Auto => serializer.serialize_str("auto"),
            Self::Off => serializer.serialize_str("none"),
            Self::Secs(secs) => serializer.serialize_u64(*secs),
        }
    }
}

impl<'de> Deserialize<'de> for CooldownSpec {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SpecVisitor;

        impl Visitor<'_> for SpecVisitor {
            type Value = CooldownSpec;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("\"auto\", \"none\" or a number of seconds")
            }

            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(CooldownSpec::Secs(v))
            }

            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                u64::try_from(v)
                    .map(CooldownSpec::Secs)
                    .map_err(|_| E::custom("cooldown seconds must not be negative"))
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(match v.trim().to_ascii_lowercase().as_str() {
                    "none" | "off" => CooldownSpec::Off,
                    // "auto", and a word a newer version wrote.
                    _ => CooldownSpec::Auto,
                })
            }
        }

        deserializer.deserialize_any(SpecVisitor)
    }
}

/// What a cooldown covers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CooldownScope {
    /// Every model of the instance.
    #[default]
    Instance,
    /// Only the model that failed.
    InstanceModel,
    #[serde(other)]
    Unknown,
}

impl CooldownScope {
    #[must_use]
    pub const fn is_instance(&self) -> bool {
        matches!(self, Self::Instance)
    }
}

/// Which graph a request without an explicit target uses: the global default, or the one its
/// harness is bound to.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Bindings {
    #[serde(default = "RouteId::default_route")]
    pub default: RouteId,
    /// Harness id (`codex`, `claude-code`, …, `other`) → graph.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub harness: BTreeMap<String, RouteId>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for Bindings {
    fn default() -> Self {
        Self {
            default: RouteId::default_route(),
            harness: BTreeMap::new(),
            extra: BTreeMap::new(),
        }
    }
}

/// Every routing rule: the graphs and which requests use which.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RoutingConfig {
    #[serde(default)]
    pub graphs: BTreeMap<RouteId, RouteGraph>,
    #[serde(default)]
    pub bindings: Bindings,
}

impl RoutingConfig {
    /// Literal selections only. A pool expanded from the available instances
    /// must not itself cause the gateway to start their CLIs.
    #[must_use]
    pub fn names_instance(&self, id: &ProviderId) -> bool {
        fn contains(node: &Node, id: &ProviderId) -> bool {
            (node.kind == NodeKind::Instance && node.instance.as_ref() == Some(id))
                || node.children().iter().any(|child| contains(child, id))
        }
        self.graphs.values().any(|graph| {
            graph.preferred.as_ref() == Some(id)
                || contains(&graph.root, id)
                || graph
                    .model_groups
                    .values()
                    .any(|group| group.members.iter().any(|member| &member.instance == id))
        })
    }

    /// The built-in default graph and nothing else.
    #[must_use]
    pub fn builtin() -> Self {
        let mut config = Self::default();
        config.ensure_default();
        config
    }

    /// Adds the built-in default graph when the graph the bindings name as default is missing.
    pub fn ensure_default(&mut self) {
        if !self.graphs.contains_key(&self.bindings.default) {
            if self.bindings.default != RouteId::default_route() {
                self.bindings.default = RouteId::default_route();
            }
            self.graphs
                .entry(RouteId::default_route())
                .or_insert_with(RouteGraph::builtin_default);
        }
    }

    /// The graph a request without an explicit target or session graph uses, and why: the
    /// graph its harness is bound to ([`RouteSource::Harness`]), else the global default
    /// ([`RouteSource::Default`]).
    #[must_use]
    pub fn graph_for_harness(&self, harness: Option<&str>) -> Option<(&RouteGraph, RouteSource)> {
        let bound = harness
            .map(normalize_harness)
            .and_then(|h| self.bindings.harness.get(h))
            .and_then(|id| self.graphs.get(id));
        match bound {
            Some(graph) => Some((graph, RouteSource::Harness)),
            None => self
                .graphs
                .get(&self.bindings.default)
                .map(|g| (g, RouteSource::Default)),
        }
    }

    /// Graphs other than `id` with a node that refers to `id`.
    #[must_use]
    pub fn graphs_referring_to(&self, id: &RouteId) -> Vec<RouteId> {
        self.graphs
            .values()
            .filter(|g| &g.id != id && g.references().contains(id))
            .map(|g| g.id.clone())
            .collect()
    }

    /// Harnesses bound to `id`.
    #[must_use]
    pub fn harnesses_of(&self, id: &RouteId) -> Vec<String> {
        self.bindings
            .harness
            .iter()
            .filter(|(_, bound)| *bound == id)
            .map(|(h, _)| h.clone())
            .collect()
    }
}
