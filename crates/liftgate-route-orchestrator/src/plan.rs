//! One request's way through a compiled graph.

use std::collections::BTreeMap;
use std::sync::Arc;

use liftgate_quota_groups::QuotaScope;
use liftgate_route_graph::{
    AllCooling, AttemptOutcome, CKind, CNode, CandidateStatus, CompiledGraph, CompiledGroup,
    CooldownScope, CooldownSpec, DEFAULT_MAX_ATTEMPTS, DEFAULT_MAX_FAILOVER_MS, ErrorClass,
    FailoverVia, InstanceDirectory, NodeId, PoolDecision, Presence, ReturnPolicy, Select,
    SessionRoute, Stick, TraceCandidate, TraceStep, UnknownModel, When, leaf_serves,
    split_qualified_model,
};
use liftgate_types::provider::{OptimizationPolicy, ProviderId};
use thiserror::Error;

use crate::health::{Cooldown, Health, cooldown_until};

/// What a plan starts from.
#[derive(Clone, Debug)]
pub struct PlanRequest<'a> {
    /// The model the request asks for (`model@instance` picks the instance).
    pub model: Option<&'a str>,
    /// The session's place in this graph.
    pub session: SessionRoute,
    /// The request starts a user turn (not a tool result): a lower stage may hand back.
    pub new_user_turn: bool,
    /// Seeds the weighted draws.
    pub seed: u64,
    pub now_ms: u64,
    /// The trace cooldowns this request causes point at.
    pub trace_id: Option<String>,
}

/// Why an attempt failed, as routing weighs it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failure {
    pub class: ErrorClass,
    /// How long the upstream asked to be left alone (`Retry-After`), or, for a used-up quota,
    /// until it resets.
    pub retry_after_ms: Option<u64>,
    /// The upstream refused only the served model: the cooldown spares the instance's other
    /// models, whatever scope the graph sets.
    pub model_only: bool,
}

impl Failure {
    /// A failure of the whole instance, with no `Retry-After`.
    #[must_use]
    pub const fn new(class: ErrorClass) -> Self {
        Self {
            class,
            retry_after_ms: None,
            model_only: false,
        }
    }
}

/// Where an attempt goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pick {
    pub instance: ProviderId,
    /// The leaf.
    pub node: NodeId,
    /// The model to send instead of the requested one: a mapping, or the base of
    /// `model@instance`.
    pub model: Option<String>,
    /// The nearest node's optimization policy.
    pub optimization: Option<OptimizationPolicy>,
    /// Fail the attempt as `slow_start` when no first byte arrives this soon.
    pub slow_start_ms: Option<u64>,
    /// A failure of this attempt could move the request on: hold its first event back.
    pub can_fail_over: bool,
    /// Every pool on the way kept the session's member, or a pin.
    pub sticky: bool,
    /// The limit of the nearest pool that sets one, when the attempt runs on a local CLI.
    pub online: Option<OnlineLimit>,
}

/// At most `max` of `members` (a pool's local CLIs) may run at once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OnlineLimit {
    pub max: u8,
    pub members: Vec<OnlineMember>,
}

/// A local CLI that an [`OnlineLimit`] counts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OnlineMember {
    pub instance: ProviderId,
    /// Its quota for this request is used up, or it is signed out: once idle, it goes offline
    /// first. It can still be busy with another model.
    pub spent: bool,
}

/// An attempt that failed, and what this request therefore does not try again. It holds
/// whatever cooldown the graph sets, or none.
#[derive(Clone, Debug)]
struct Tried {
    /// The instance, and the others on its account when the failure is the account's.
    instances: Vec<ProviderId>,
    /// The model it was sent.
    model: Option<String>,
    refused: Refused,
}

/// How far a failure reaches beyond the model it was sent.
#[derive(Clone, Debug)]
enum Refused {
    Model,
    /// Every model that draws on the used-up quota.
    Group(QuotaScope),
    Instance,
}

impl Tried {
    fn rules_out(&self, instance: &ProviderId, model: Option<&str>) -> bool {
        self.instances.contains(instance)
            && (self.model.as_deref() == model
                || match &self.refused {
                    Refused::Model => false,
                    Refused::Group(group) => model.is_some_and(|model| group.takes(model)),
                    Refused::Instance => true,
                })
    }
}

/// Why a request has nowhere to go.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum NoRoute {
    #[error("no instance of the route serves model `{model}`")]
    ModelNotServed { model: String },
    #[error("no instance of the route can take the request now")]
    NoEligibleInstance,
}

/// Whether a subtree can take the request now, and if only after a cooldown, which.
#[derive(Clone, Copy, Debug)]
struct Probe {
    cooling: Option<(u64, ErrorClass)>,
}

#[derive(Clone, Debug)]
struct Current {
    /// Root to leaf.
    path: Vec<usize>,
    instance: ProviderId,
    served: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Normal,
    Failover,
}

/// One request's routing state.
#[derive(Debug)]
pub struct Plan {
    graph: Arc<CompiledGraph>,
    /// As requested.
    requested: Option<String>,
    /// Without an `@instance` qualifier.
    model: Option<String>,
    /// The model group the model names: only its members take the request, by its weights.
    group: Option<CompiledGroup>,
    only: Option<ProviderId>,
    unknown_model: bool,
    session: SessionRoute,
    bindings: BTreeMap<NodeId, NodeId>,
    stages: BTreeMap<NodeId, u8>,
    tried: Vec<Tried>,
    /// Chains whose own budget is spent: nothing in them is picked again.
    spent: Vec<usize>,
    /// A pool above has as many accounts online as it may, all busy: below it, only what runs
    /// already takes the request.
    online_only: bool,
    attempts: u8,
    max_attempts: u8,
    max_failover_ms: u64,
    started_ms: u64,
    now_ms: u64,
    new_user_turn: bool,
    rng: u64,
    current: Option<Current>,
    steps: Vec<TraceStep>,
    trace_id: Option<String>,
    all_sticky: bool,
    pools_seen: bool,
}

impl Plan {
    #[must_use]
    pub fn new(
        graph: Arc<CompiledGraph>,
        req: PlanRequest<'_>,
        dir: &impl InstanceDirectory,
    ) -> Self {
        let requested = req
            .model
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(str::to_owned);
        let (model, only) = match requested.as_deref() {
            Some(raw) => match split_qualified_model(raw, graph.instances()) {
                Some((base, instance)) => (Some(base.to_owned()), Some(instance)),
                None => (Some(raw.to_owned()), None),
            },
            None => (None, None),
        };
        // `group@instance` picks the member on that instance; `model@instance` for an instance
        // the group does not take in is that instance's own model.
        let group = model
            .as_deref()
            .and_then(|m| graph.group(m))
            .filter(|g| only.as_ref().is_none_or(|i| g.member(i).is_some()))
            .cloned();
        let (max_attempts, max_failover_ms) = match graph.node(CompiledGraph::ROOT).map(|n| &n.kind)
        {
            Some(CKind::Chain {
                max_attempts,
                max_failover_ms,
                ..
            }) => (
                max_attempts.unwrap_or(DEFAULT_MAX_ATTEMPTS),
                max_failover_ms.unwrap_or(DEFAULT_MAX_FAILOVER_MS),
            ),
            _ => (DEFAULT_MAX_ATTEMPTS, DEFAULT_MAX_FAILOVER_MS),
        };
        let mut plan = Self {
            graph,
            requested,
            model,
            group,
            only,
            unknown_model: false,
            session: req.session,
            bindings: BTreeMap::new(),
            stages: BTreeMap::new(),
            tried: Vec::new(),
            spent: Vec::new(),
            online_only: false,
            attempts: 0,
            max_attempts: max_attempts.max(1),
            max_failover_ms,
            started_ms: req.now_ms,
            now_ms: req.now_ms,
            new_user_turn: req.new_user_turn,
            rng: req.seed ^ 0x6a09_e667_f3bc_c908,
            current: None,
            steps: Vec::new(),
            trace_id: req.trace_id,
            all_sticky: true,
            pools_seen: false,
        };
        plan.unknown_model = plan.model.is_some() && !plan.served_anywhere(dir);
        plan
    }

    /// The compiled graph this plan routes with.
    #[must_use]
    pub const fn graph(&self) -> &Arc<CompiledGraph> {
        &self.graph
    }

    /// The session's place in the graph, with this request's choices once it succeeded.
    #[must_use]
    pub const fn session(&self) -> &SessionRoute {
        &self.session
    }

    /// No instance of the graph serves the requested model.
    #[must_use]
    pub const fn unknown_model(&self) -> bool {
        self.unknown_model
    }

    #[must_use]
    pub const fn attempts(&self) -> u8 {
        self.attempts
    }

    /// The decisions so far.
    #[must_use]
    pub fn steps(&self) -> &[TraceStep] {
        &self.steps
    }

    /// Records what the gateway did for the current attempt.
    pub fn note(&mut self, step: TraceStep) {
        self.steps.push(step);
    }

    pub fn take_steps(&mut self) -> Vec<TraceStep> {
        std::mem::take(&mut self.steps)
    }

    /// The first attempt's destination.
    pub fn first(
        &mut self,
        health: &Health,
        dir: &impl InstanceDirectory,
    ) -> Result<Pick, NoRoute> {
        if self.unknown_model {
            let rejected = self.graph.on_unknown_model == UnknownModel::Reject;
            self.steps.push(TraceStep::UnknownModel {
                model: self.model.clone().unwrap_or_default(),
                preferred: self.graph.preferred.clone(),
                rejected,
            });
            if rejected {
                return Err(NoRoute::ModelNotServed {
                    model: self.requested.clone().unwrap_or_default(),
                });
            }
        }
        self.all_sticky = true;
        self.pools_seen = false;
        let path = self
            .choose(CompiledGraph::ROOT, health, dir, Mode::Normal)
            .ok_or(NoRoute::NoEligibleInstance)?;
        self.set_current(path, health, dir)
            .ok_or(NoRoute::NoEligibleInstance)
    }

    /// The attempt failed before its first byte with `failure`: where the request goes next,
    /// or `None` when nothing takes it over.
    pub fn failed(
        &mut self,
        failure: Failure,
        elapsed_ms: u64,
        now_ms: u64,
        health: &Health,
        dir: &impl InstanceDirectory,
    ) -> Option<Pick> {
        self.now_ms = now_ms;
        let class = failure.class;
        let current = self.current.take()?;
        let leaf_id = current
            .path
            .last()
            .and_then(|&i| self.graph.node(i))
            .map(|n| n.id.clone())
            .unwrap_or_default();
        self.steps.push(TraceStep::Attempt {
            node: leaf_id,
            instance: current.instance.clone(),
            model: current.served.clone(),
            outcome: AttemptOutcome::Failed,
            error: Some(class),
            first_byte_ms: None,
            elapsed_ms,
        });
        let tried = self.tried_by(&current, failure, dir);
        self.tried.push(tried);
        self.attempts = self.attempts.saturating_add(1);
        for &idx in &current.path {
            if let Some(node) = self.graph.node(idx) {
                self.bindings.remove(&node.id);
            }
        }
        let within_budget = self.attempts < self.max_attempts
            && now_ms.saturating_sub(self.started_ms) < self.max_failover_ms;
        if within_budget && let Some(pick) = self.take_over(&current, failure, health, dir, now_ms)
        {
            return Some(pick);
        }
        if class.marks_instance()
            && let Some(until) = self.cool(None, failure, &current, health, dir)
        {
            self.steps.push(TraceStep::Cooldown {
                instance: current.instance.clone(),
                model: None,
                error: class,
                until_ms: until,
            });
        }
        None
    }

    /// The nearest pool or chain above the failed leaf that accepts the failure takes the
    /// request.
    fn take_over(
        &mut self,
        current: &Current,
        failure: Failure,
        health: &Health,
        dir: &impl InstanceDirectory,
        now_ms: u64,
    ) -> Option<Pick> {
        let class = failure.class;
        let graph = Arc::clone(&self.graph);
        let depth_of_leaf = current.path.len().checked_sub(1)?;
        // Nothing inside a chain whose own budget is spent moves the request (the request's
        // budget is checked before).
        let spent_from = self.spent_from(
            &current.path,
            self.attempts,
            now_ms.saturating_sub(self.started_ms),
        );
        // Nor is anything in that chain picked again, by a pool above it either.
        if let Some(&chain) = current.path.get(spent_from)
            && !self.spent.contains(&chain)
        {
            self.spent.push(chain);
        }
        for depth in (0..depth_of_leaf.min(spent_from)).rev() {
            let (Some(&idx), Some(&child)) = (current.path.get(depth), current.path.get(depth + 1))
            else {
                continue;
            };
            let Some(node) = graph.node(idx) else {
                continue;
            };
            let prefix = current.path.get(..depth)?;
            match &node.kind {
                CKind::Pool {
                    failover: Some(when),
                    ..
                } if when.accepts(class) => {
                    let until = self.cool(Some(when), failure, current, health, dir);
                    if let Some(sub) = self.choose(idx, health, dir, Mode::Failover) {
                        let to = sub
                            .get(1)
                            .and_then(|&m| graph.node(m))
                            .map(|n| n.id.clone())
                            .unwrap_or_default();
                        self.steps.push(TraceStep::Failover {
                            node: node.id.clone(),
                            via: FailoverVia::Pool,
                            error: class,
                            to,
                            cooldown_until_ms: until,
                        });
                        let path = prefix.iter().copied().chain(sub).collect();
                        return self.set_current(path, health, dir);
                    }
                }
                CKind::Chain { stages, .. } => {
                    let Some(slot) = stages.iter().position(|&s| s == child) else {
                        continue;
                    };
                    for (t, &stage) in stages.iter().enumerate().skip(slot.saturating_add(1)) {
                        let Some(stage_node) = graph.node(stage) else {
                            continue;
                        };
                        let accepts = stage_node.when.as_ref().is_some_and(|w| w.accepts(class));
                        // A stage whose quota is used up as well is passed: the next may have
                        // some.
                        let takes = accepts
                            && self.probe(stage, health, dir).is_some_and(|probe| {
                                probe
                                    .cooling
                                    .is_none_or(|(_, class)| !class.outlasts_session())
                            });
                        if !takes {
                            continue;
                        }
                        let until =
                            self.cool(stage_node.when.as_ref(), failure, current, health, dir);
                        self.steps.push(TraceStep::Failover {
                            node: node.id.clone(),
                            via: FailoverVia::Chain,
                            error: class,
                            to: stage_node.id.clone(),
                            cooldown_until_ms: until,
                        });
                        self.stages
                            .insert(node.id.clone(), u8::try_from(t).unwrap_or(u8::MAX));
                        let sub = self.choose(stage, health, dir, Mode::Failover)?;
                        let path = prefix.iter().copied().chain([idx]).chain(sub).collect();
                        return self.set_current(path, health, dir);
                    }
                }
                CKind::Pool { .. } | CKind::Instance { .. } | CKind::Inert => {}
            }
        }
        None
    }

    /// The attempt's first event arrived: the session keeps this request's choices.
    pub fn succeeded(&mut self, first_byte_ms: u64, elapsed_ms: u64) {
        let Some(current) = self.current.as_ref() else {
            return;
        };
        let leaf_id = current
            .path
            .last()
            .and_then(|&i| self.graph.node(i))
            .map(|n| n.id.clone())
            .unwrap_or_default();
        self.steps.push(TraceStep::Attempt {
            node: leaf_id,
            instance: current.instance.clone(),
            model: current.served.clone(),
            outcome: AttemptOutcome::Ok,
            error: None,
            first_byte_ms: Some(first_byte_ms),
            elapsed_ms,
        });
        self.session.bindings.append(&mut self.bindings);
        self.session.stages.append(&mut self.stages);
    }

    fn next_u64(&mut self) -> u64 {
        // SplitMix64.
        self.rng = self.rng.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.rng;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// Whether any leaf serves the requested model, ready or not.
    fn served_anywhere(&self, dir: &impl InstanceDirectory) -> bool {
        let Some(model) = self.model.as_deref() else {
            return true;
        };
        self.graph
            .leaves_under(CompiledGraph::ROOT)
            .into_iter()
            .filter_map(|i| self.graph.node(i))
            // An instance that cannot take requests (disabled, no credentials) takes no part:
            // a model only it serves goes to the preferred instance like an unknown one.
            .any(|leaf| match &leaf.kind {
                CKind::Instance { instance, models } => {
                    self.only.as_ref().is_none_or(|only| only == instance)
                        && dir.ready(instance)
                        && match &self.group {
                            Some(group) => group.member(instance).is_some(),
                            None => {
                                leaf_serves(models, dir.serves(instance, model), model).is_some()
                            }
                        }
                }
                CKind::Pool { .. } | CKind::Chain { .. } | CKind::Inert => false,
            })
    }

    /// A member's weight in its pool for this request: a leaf of a model group's request
    /// weighs what its instance's member does.
    fn weight_of(&self, member: &CNode) -> u32 {
        match &self.group {
            Some(group) => group.weight_of(member),
            None => member.weight_for(self.model.as_deref()),
        }
    }

    /// The model a leaf serves the request with: `Some(None)` passes the requested one through.
    fn served<'a>(
        &'a self,
        leaf: &'a CNode,
        dir: &impl InstanceDirectory,
    ) -> Option<Option<&'a str>> {
        let CKind::Instance { instance, models } = &leaf.kind else {
            return None;
        };
        if self.only.as_ref().is_some_and(|only| only != instance) {
            return None;
        }
        let Some(model) = self.model.as_deref() else {
            return Some(models.fixed_model());
        };
        let served = if let Some(group) = &self.group {
            // A group's request goes to its members only, each with its own model.
            group.member(instance)?.model.as_str()
        } else if self.unknown_model {
            models
                .map
                .get(model)
                .or_else(|| models.map.get("*"))
                .map_or(model, String::as_str)
        } else {
            leaf_serves(models, dir.serves(instance, model), model)?
        };
        Some((self.requested.as_deref() != Some(served)).then_some(served))
    }

    fn probe(&self, idx: usize, health: &Health, dir: &impl InstanceDirectory) -> Option<Probe> {
        if self.spent.contains(&idx) {
            return None;
        }
        let node = self.graph.node(idx)?;
        match &node.kind {
            CKind::Instance { instance, .. } => {
                let starts = dir.local_cli(instance) && dir.presence(instance) == Presence::Offline;
                if !dir.ready(instance) || (self.online_only && starts) {
                    return None;
                }
                let key = self.served(node, dir)?.or(self.model.as_deref());
                // An instance that failed this request takes it again only with another model,
                // and only when its failure says nothing about that one.
                if self.tried.iter().any(|t| t.rules_out(instance, key)) {
                    return None;
                }
                Some(Probe {
                    cooling: health.reason(instance, key, self.now_ms),
                })
            }
            CKind::Pool {
                members,
                all_cooling,
                ..
            } => merge_probes(
                members.iter().filter_map(|&m| self.probe(m, health, dir)),
                *all_cooling == AllCooling::Fail,
            ),
            CKind::Chain { stages, .. } => {
                let start = self.chain_start(&node.id, stages.len());
                merge_probes(
                    stages
                        .iter()
                        .skip(start)
                        .chain(stages.iter().take(start))
                        .filter_map(|&s| self.probe(s, health, dir)),
                    false,
                )
            }
            CKind::Inert => None,
        }
    }

    fn chain_start(&self, chain: &NodeId, len: usize) -> usize {
        let stage = self
            .stages
            .get(chain)
            .or_else(|| self.session.stages.get(chain))
            .copied()
            .map_or(0, usize::from);
        stage.min(len.saturating_sub(1))
    }

    /// Decides down from `idx` to a leaf; the path from `idx` to it.
    fn choose(
        &mut self,
        idx: usize,
        health: &Health,
        dir: &impl InstanceDirectory,
        mode: Mode,
    ) -> Option<Vec<usize>> {
        let graph = Arc::clone(&self.graph);
        let node = graph.node(idx)?;
        match &node.kind {
            CKind::Instance { .. } => self.probe(idx, health, dir).map(|_| vec![idx]),
            CKind::Pool {
                members,
                select,
                stick,
                failover,
                all_cooling,
                max_online,
            } => {
                let online_only = self.online_only;
                let chosen = self.choose_member(
                    node,
                    members,
                    *select,
                    *stick,
                    failover.as_ref(),
                    *all_cooling,
                    *max_online,
                    health,
                    dir,
                    mode,
                );
                let below = chosen.and_then(|m| self.choose(m, health, dir, Mode::Normal));
                self.online_only = online_only;
                let mut path = vec![idx];
                path.extend(below?);
                Some(path)
            }
            CKind::Chain { stages, ret, .. } => {
                let stage = self.choose_stage(node, stages, *ret, health, dir)?;
                let mut path = vec![idx];
                path.extend(self.choose(stage, health, dir, Mode::Normal)?);
                Some(path)
            }
            CKind::Inert => None,
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "a pool's decision reads its node, members and policies with the shared state"
    )]
    fn choose_member(
        &mut self,
        node: &CNode,
        members: &[usize],
        select: Select,
        stick: Stick,
        failover: Option<&When>,
        all_cooling: AllCooling,
        max_online: Option<u8>,
        health: &Health,
        dir: &impl InstanceDirectory,
        mode: Mode,
    ) -> Option<usize> {
        let graph = Arc::clone(&self.graph);
        let mut candidates = Vec::with_capacity(members.len());
        let mut probes = Vec::with_capacity(members.len());
        for &m in members {
            let member = graph.node(m)?;
            let weight = self.weight_of(member);
            let probe = self.probe(m, health, dir);
            let status = match (&probe, &member.kind) {
                (Some(p), _) if p.cooling.is_some() => CandidateStatus::Cooling,
                (Some(_), _) if select == Select::Weighted && weight == 0 => {
                    CandidateStatus::ZeroWeight
                }
                (Some(_), _) => CandidateStatus::Eligible,
                (None, CKind::Instance { instance, .. }) => {
                    if self.tried.iter().any(|t| t.instances.contains(instance)) {
                        CandidateStatus::Tried
                    } else if !dir.ready(instance) {
                        CandidateStatus::NotReady
                    } else {
                        CandidateStatus::NoModel
                    }
                }
                (None, _) => CandidateStatus::Unavailable,
            };
            candidates.push(TraceCandidate {
                node: member.id.clone(),
                instance: member.instance().cloned(),
                weight,
                status,
            });
            probes.push((m, probe));
        }
        let viable = |target: usize| probes.iter().any(|(m, p)| *m == target && p.is_some());
        let mut roll = None;
        let pinned = self
            .session
            .pins
            .get(&node.id)
            .and_then(|id| graph.index_of(id))
            .filter(|&m| mode == Mode::Normal && viable(m));
        let bound = self
            .session
            .bindings
            .get(&node.id)
            .and_then(|id| graph.index_of(id))
            .filter(|&m| mode == Mode::Normal && stick == Stick::Session && viable(m))
            // Where a failure like the one that holds the member back moves a request on, the
            // session does not go back first to fail there itself.
            .filter(|&bound| {
                let class = probes
                    .iter()
                    .find(|(m, _)| *m == bound)
                    .and_then(|(_, p)| p.as_ref()?.cooling)
                    .map(|(_, class)| class);
                let moves = class.is_some_and(|class| {
                    class.outlasts_session() && failover.is_some_and(|when| when.accepts(class))
                });
                !moves
                    || !candidates
                        .iter()
                        .any(|c| c.status == CandidateStatus::Eligible)
            });
        let preferred = self
            .graph
            .preferred
            .clone()
            .filter(|_| self.unknown_model && mode == Mode::Normal)
            .and_then(|preferred| {
                probes.iter().find_map(|(m, p)| {
                    p.as_ref()?;
                    graph
                        .leaves_under(*m)
                        .into_iter()
                        .any(|leaf| {
                            graph.node(leaf).and_then(CNode::instance) == Some(&preferred)
                                && self.probe(leaf, health, dir).is_some()
                        })
                        .then_some(*m)
                })
            });
        let (decision, chosen) = if let Some(m) = pinned {
            (PoolDecision::Pinned, m)
        } else if let Some(m) = bound {
            (PoolDecision::Sticky, m)
        } else if let Some(m) = preferred {
            (PoolDecision::Preferred, m)
        } else {
            let mut eligible: Vec<(usize, u32)> = probes
                .iter()
                .zip(&candidates)
                .filter(|(_, c)| c.status == CandidateStatus::Eligible)
                .map(|((m, _), c)| (*m, c.weight))
                .collect();
            if let Some(max) = max_online
                && self.online_full(members, max, health, dir)
            {
                // Another account would have to wait for one of those to finish. The same holds
                // for what is picked below the chosen member.
                let before = std::mem::replace(&mut self.online_only, true);
                let mut now = eligible.clone();
                now.retain(|&(m, _)| {
                    self.probe(m, health, dir)
                        .is_some_and(|probe| probe.cooling.is_none())
                });
                if now.is_empty() {
                    self.online_only = before;
                } else {
                    eligible = now;
                }
            }
            let draining: Vec<usize> = probes
                .iter()
                .zip(&candidates)
                .filter(|(_, c)| c.status == CandidateStatus::ZeroWeight)
                .map(|((m, _), _)| *m)
                .collect();
            if let Some((decision, m)) = self.by_policy(select, &eligible, dir, &graph, &mut roll) {
                (decision, m)
            } else if let Some(&m) = draining.first() {
                (PoolDecision::Priority, m)
            } else if all_cooling == AllCooling::Fail {
                return None;
            } else {
                let soonest = probes
                    .iter()
                    .filter_map(|(m, p)| p.and_then(|p| p.cooling).map(|c| (*m, c)))
                    // A request that just failed gains nothing from an account whose quota is
                    // used up as well: one of them was asked, the one that recovers first.
                    .filter(|(_, (_, class))| mode == Mode::Normal || !class.outlasts_session())
                    .map(|(m, (until, _))| (m, until))
                    .min_by_key(|(_, until)| *until)?;
                (PoolDecision::Soonest, soonest.0)
            }
        };
        let decision = if mode == Mode::Failover {
            PoolDecision::Failover
        } else {
            decision
        };
        self.pools_seen = true;
        if !matches!(decision, PoolDecision::Sticky | PoolDecision::Pinned) {
            self.all_sticky = false;
        }
        let chosen_node = graph.node(chosen)?;
        self.steps.push(TraceStep::Pool {
            node: node.id.clone(),
            decision,
            chosen: chosen_node.id.clone(),
            instance: chosen_node.instance().cloned(),
            roll,
            candidates,
        });
        if stick == Stick::Session {
            self.bindings
                .insert(node.id.clone(), chosen_node.id.clone());
        }
        Some(chosen)
    }

    /// Whether as many of `members`' local CLIs as `max` allows run, every one of them busy.
    fn online_full(
        &self,
        members: &[usize],
        max: u8,
        health: &Health,
        dir: &impl InstanceDirectory,
    ) -> bool {
        let mut online = self.online_members(members, health, dir);
        online.retain(|m| dir.presence(&m.instance) != Presence::Offline);
        online.len() >= usize::from(max)
            && online
                .iter()
                .all(|m| dir.presence(&m.instance) == Presence::Busy)
    }

    fn by_policy(
        &mut self,
        select: Select,
        eligible: &[(usize, u32)],
        dir: &impl InstanceDirectory,
        graph: &CompiledGraph,
        roll: &mut Option<u64>,
    ) -> Option<(PoolDecision, usize)> {
        let first = eligible.first().map(|(m, _)| *m)?;
        // The instances of the leaves at and below member `m`.
        let leaf_instances = |m: usize| {
            graph
                .leaves_under(m)
                .into_iter()
                .filter_map(|l| graph.node(l).and_then(CNode::instance))
        };
        match select {
            Select::Weighted => {
                let total: u64 = eligible
                    .iter()
                    .map(|(_, w)| u64::from(*w))
                    .fold(0, u64::saturating_add);
                if total == 0 {
                    return Some((PoolDecision::Priority, first));
                }
                let mut target = self.next_u64() % total;
                *roll = Some(target);
                for (m, w) in eligible {
                    let w = u64::from(*w);
                    if target < w {
                        return Some((PoolDecision::Weighted, *m));
                    }
                    target -= w;
                }
                Some((PoolDecision::Weighted, first))
            }
            Select::LeastBusy => eligible
                .iter()
                .min_by_key(|(m, w)| {
                    let busy = leaf_instances(*m)
                        .map(|i| dir.in_flight(i))
                        .min()
                        .unwrap_or(0);
                    (busy, std::cmp::Reverse(*w))
                })
                .map(|(m, _)| (PoolDecision::LeastBusy, *m)),
            Select::Quota => eligible
                .iter()
                .map(|&(m, _)| {
                    // Each instance by the quota of the model it would serve.
                    let left = graph
                        .leaves_under(m)
                        .into_iter()
                        .filter_map(|l| {
                            let leaf = graph.node(l)?;
                            let model = self.served(leaf, dir)?.or(self.model.as_deref());
                            dir.quota_remaining(leaf.instance()?, model)
                        })
                        .fold(-1.0_f64, f64::max);
                    (m, left)
                })
                .max_by(|(a, left_a), (b, left_b)| left_a.total_cmp(left_b).then(b.cmp(a)))
                .map(|(m, _)| (PoolDecision::Quota, m)),
            Select::Priority | Select::Unknown => Some((PoolDecision::Priority, first)),
        }
    }

    fn choose_stage(
        &mut self,
        node: &CNode,
        stages: &[usize],
        ret: ReturnPolicy,
        health: &Health,
        dir: &impl InstanceDirectory,
    ) -> Option<usize> {
        let graph = Arc::clone(&self.graph);
        let start = if ret == ReturnPolicy::WhenRecovered && self.new_user_turn {
            0
        } else {
            self.chain_start(&node.id, stages.len())
        };
        let order: Vec<usize> = (start..stages.len()).chain(0..start).collect();
        let mut skipped = Vec::new();
        let mut chosen = None;
        for (pos, &s) in order.iter().enumerate() {
            let Some(&stage) = stages.get(s) else {
                continue;
            };
            match self.probe(stage, health, dir) {
                None => skipped.push(u8::try_from(s).unwrap_or(u8::MAX)),
                Some(Probe { cooling: None }) => {
                    chosen = Some(s);
                    break;
                }
                Some(Probe {
                    cooling: Some((_, class)),
                }) => {
                    // The stage would fail with `class`: go straight to the later stage whose
                    // condition takes that failure over, as the failure itself would, passing
                    // the stages in between that do not.
                    let takes_it =
                        order
                            .iter()
                            .enumerate()
                            .skip(pos.saturating_add(1))
                            .find(|&(_, &t)| {
                                t > s
                                    && stages.get(t).is_some_and(|&later| {
                                        graph
                                            .node(later)
                                            .and_then(|n| n.when.as_ref())
                                            .is_some_and(|w| w.accepts(class))
                                            && self
                                                .probe(later, health, dir)
                                                .is_some_and(|p| p.cooling.is_none())
                                    })
                            });
                    chosen = Some(match takes_it {
                        Some((to, &t)) => {
                            skipped.extend(
                                order
                                    .get(pos..to)
                                    .unwrap_or_default()
                                    .iter()
                                    .map(|&x| u8::try_from(x).unwrap_or(u8::MAX)),
                            );
                            t
                        }
                        None => s,
                    });
                    break;
                }
            }
        }
        let chosen = chosen?;
        let stage_no = u8::try_from(chosen).unwrap_or(u8::MAX);
        self.steps.push(TraceStep::Stage {
            node: node.id.clone(),
            stage: stage_no,
            skipped,
        });
        self.stages.insert(node.id.clone(), stage_no);
        stages.get(chosen).copied()
    }

    /// The shallowest depth of `path` holding a chain whose own budget (set on it, not the
    /// request's defaults) is spent with `attempts` made and `elapsed_ms` gone: nothing there or
    /// below it moves the request again. `path.len()` when there is none.
    fn spent_from(&self, path: &[usize], attempts: u8, elapsed_ms: u64) -> usize {
        path.iter()
            .position(|&idx| {
                matches!(
                    self.graph.node(idx).map(|n| &n.kind),
                    Some(CKind::Chain { max_attempts, max_failover_ms, .. })
                        if max_attempts.is_some_and(|max| attempts >= max)
                            || max_failover_ms.is_some_and(|max| elapsed_ms >= max)
                )
            })
            .unwrap_or(path.len())
    }

    /// Whether a `slow_start` failure of the attempt at the end of `path`, with `attempts` made
    /// and `elapsed_ms` gone, would still move: a pool failover or a later chain stage takes the
    /// class, within the request's budget and outside any chain whose own budget is spent.
    fn takes_slow_start(&self, path: &[usize], attempts: u8, elapsed_ms: u64) -> bool {
        if attempts >= self.max_attempts || elapsed_ms >= self.max_failover_ms {
            return false;
        }
        let movable = self.spent_from(path, attempts, elapsed_ms);
        path.windows(2).enumerate().any(|(depth, pair)| {
            let &[parent, child] = pair else {
                return false;
            };
            depth < movable
                && match self.graph.node(parent).map(|n| &n.kind) {
                    Some(CKind::Pool {
                        failover: Some(when),
                        ..
                    }) => {
                        when.accepts(ErrorClass::SlowStart) && offers_another(&self.graph, parent)
                    }
                    Some(CKind::Chain { stages, .. }) => stages
                        .iter()
                        .skip_while(|&&s| s != child)
                        .skip(1)
                        .filter_map(|&s| self.graph.node(s).and_then(|n| n.when.as_ref()))
                        .any(|w| w.accepts(ErrorClass::SlowStart)),
                    _ => false,
                }
        })
    }

    fn set_current(
        &mut self,
        path: Vec<usize>,
        health: &Health,
        dir: &impl InstanceDirectory,
    ) -> Option<Pick> {
        let graph = Arc::clone(&self.graph);
        let &leaf = path.last()?;
        let leaf_node = graph.node(leaf)?;
        let instance = leaf_node.instance()?.clone();
        let served = self.served(leaf_node, dir).flatten().map(str::to_owned);
        let optimization = path
            .iter()
            .rev()
            .filter_map(|&i| graph.node(i))
            .find_map(|n| n.optimization.clone());
        let elapsed_ms = self.now_ms.saturating_sub(self.started_ms);
        let next = self.attempts.saturating_add(1);
        // Moves this attempt's failure could still make: none once the request's budget is
        // spent, and none inside a chain whose own budget is.
        let movable = if next < self.max_attempts && elapsed_ms < self.max_failover_ms {
            self.spent_from(&path, next, elapsed_ms)
        } else {
            0
        };
        let mut can_fail_over = false;
        let mut slow_start_ms = None;
        for (depth, pair) in path.windows(2).enumerate().rev() {
            if depth >= movable {
                continue;
            }
            let &[parent, child] = pair else {
                continue;
            };
            let Some(parent_node) = graph.node(parent) else {
                continue;
            };
            match &parent_node.kind {
                CKind::Pool {
                    failover: Some(when),
                    ..
                } if offers_another(&graph, parent) => {
                    can_fail_over = true;
                    slow_start_ms = slow_start_ms.or(when.slow_start_ms);
                }
                CKind::Chain { stages, .. } => {
                    let slot = stages
                        .iter()
                        .position(|&s| s == child)
                        .unwrap_or(usize::MAX);
                    let later: Vec<&When> = stages
                        .iter()
                        .skip(slot.saturating_add(1))
                        .filter_map(|&s| graph.node(s).and_then(|n| n.when.as_ref()))
                        .collect();
                    if !later.is_empty() {
                        can_fail_over = true;
                    }
                    slow_start_ms =
                        slow_start_ms.or_else(|| later.iter().find_map(|w| w.slow_start_ms));
                }
                CKind::Pool { .. } | CKind::Instance { .. } | CKind::Inert => {}
            }
        }
        // A slow start cut only helps when, by then, something still takes the failure.
        let slow_start_ms = slow_start_ms
            .filter(|&ms| self.takes_slow_start(&path, next, elapsed_ms.saturating_add(ms)));
        let pick = Pick {
            instance: instance.clone(),
            node: leaf_node.id.clone(),
            model: served.clone(),
            optimization,
            slow_start_ms,
            can_fail_over: can_fail_over || slow_start_ms.is_some(),
            sticky: self.all_sticky && self.pools_seen,
            online: self.online_limit(&path, &instance, health, dir),
        };
        self.current = Some(Current {
            path,
            instance,
            served,
        });
        Some(pick)
    }

    /// The limit of the pool nearest to the leaf of `path` that sets one.
    fn online_limit(
        &self,
        path: &[usize],
        instance: &ProviderId,
        health: &Health,
        dir: &impl InstanceDirectory,
    ) -> Option<OnlineLimit> {
        if !dir.local_cli(instance) {
            return None;
        }
        let (idx, max) =
            path.iter()
                .rev()
                .find_map(|&idx| match self.graph.node(idx).map(|n| &n.kind) {
                    Some(CKind::Pool { max_online, .. }) => max_online.map(|max| (idx, max)),
                    _ => None,
                })?;
        Some(OnlineLimit {
            max,
            members: self.online_members(&[idx], health, dir),
        })
    }

    /// The local CLIs at and below `nodes`.
    fn online_members(
        &self,
        nodes: &[usize],
        health: &Health,
        dir: &impl InstanceDirectory,
    ) -> Vec<OnlineMember> {
        let mut members: Vec<OnlineMember> = Vec::new();
        for leaf in nodes.iter().flat_map(|&n| self.graph.leaves_under(n)) {
            let Some(node) = self.graph.node(leaf) else {
                continue;
            };
            let Some(instance) = node.instance().filter(|i| dir.local_cli(i)) else {
                continue;
            };
            let model = self.served(node, dir).flatten().or(self.model.as_deref());
            let spent = health
                .reason(instance, model, self.now_ms)
                .is_some_and(|(_, class)| class.outlasts_session());
            // With another model it may still have something left.
            match members.iter_mut().find(|m| &m.instance == instance) {
                Some(member) => member.spent &= spent,
                None => members.push(OnlineMember {
                    instance: instance.clone(),
                    spent,
                }),
            }
        }
        members
    }

    /// What the failure of `current` rules out for the rest of this request.
    fn tried_by(&self, current: &Current, failure: Failure, dir: &impl InstanceDirectory) -> Tried {
        let model = current.served.clone().or_else(|| self.model.clone());
        let refused = match failure.class {
            _ if failure.model_only => Refused::Model,
            ErrorClass::QuotaExhausted => model
                .as_deref()
                .and_then(|model| dir.quota_group(&current.instance, model))
                .map_or(Refused::Instance, Refused::Group),
            ErrorClass::AuthFailed | ErrorClass::Connection => Refused::Instance,
            ErrorClass::RateLimited
            | ErrorClass::ModelUnavailable
            | ErrorClass::ContextOverflow
            | ErrorClass::UpstreamUnavailable
            | ErrorClass::Timeout
            | ErrorClass::Protocol
            | ErrorClass::InvalidRequest
            | ErrorClass::SlowStart
            | ErrorClass::Any
            | ErrorClass::Unknown => Refused::Model,
        };
        let mut instances = vec![current.instance.clone()];
        if failure.class.marks_instance() {
            instances.extend(dir.same_account(&current.instance));
        }
        Tried {
            instances,
            model,
            refused,
        }
    }

    /// Whether the graph lists `instance` with another model than `served` as well.
    fn listed_with_other(
        &self,
        instance: &ProviderId,
        served: Option<&str>,
        dir: &impl InstanceDirectory,
    ) -> bool {
        self.graph
            .leaves_under(CompiledGraph::ROOT)
            .into_iter()
            .filter_map(|leaf| self.graph.node(leaf))
            .filter(|node| node.instance() == Some(instance))
            .filter_map(|node| self.served(node, dir))
            .any(|model| model.or(self.model.as_deref()) != served)
    }

    /// Passes the failed instance over as `when` says (automatically without one), and with it
    /// the others on its account when the failure is the account's; when it ends.
    fn cool(
        &self,
        when: Option<&When>,
        failure: Failure,
        current: &Current,
        health: &Health,
        dir: &impl InstanceDirectory,
    ) -> Option<u64> {
        let Failure {
            class,
            retry_after_ms,
            model_only,
        } = failure;
        let spec = when.map_or(CooldownSpec::Auto, |w| w.cooldown);
        let scope = when.map_or(CooldownScope::Instance, |w| w.cooldown_scope);
        let served = current.served.as_deref().or(self.model.as_deref());
        // Where the graph lists the instance again with another model, that model is where such a
        // failure may go. A quota, a sign-in and a connection are the whole instance's.
        let others_may_work = matches!(
            class,
            ErrorClass::RateLimited | ErrorClass::Timeout | ErrorClass::UpstreamUnavailable
        ) && self.listed_with_other(&current.instance, served, dir);
        let model = (model_only
            || others_may_work
            || class == ErrorClass::ModelUnavailable
            || scope == CooldownScope::InstanceModel)
            .then(|| served.map(str::to_owned))
            .flatten();
        // A used-up quota group leaves the instance's other models their own quota.
        let quota_group = served
            .filter(|_| class == ErrorClass::QuotaExhausted && model.is_none())
            .and_then(|served| dir.quota_group(&current.instance, served));
        // What the refusal itself said wins over the last quota read, which speaks for the whole
        // account and not for one refused model.
        let quota_resets_at_ms = retry_after_ms
            .map(|ms| self.now_ms.saturating_add(ms))
            .or_else(|| {
                (!model_only)
                    .then(|| dir.quota_resets_at_ms(&current.instance, served, self.now_ms))
                    .flatten()
            });
        let until = cooldown_until(spec, class, self.now_ms, retry_after_ms, quota_resets_at_ms)?;
        let shared = if class.marks_instance() {
            dir.same_account(&current.instance)
        } else {
            Vec::new()
        };
        for instance in std::iter::once(current.instance.clone()).chain(shared) {
            health.cool_down(
                Cooldown {
                    instance,
                    model: model.clone(),
                    quota_group: quota_group.clone(),
                    error: class,
                    until_ms: until,
                    trace: self.trace_id.clone(),
                },
                self.now_ms,
            );
        }
        Some(until)
    }
}

/// What a pool or chain can do with its children's probes: take the request now when one of them
/// can (the rest are not probed), else after the soonest cooldown, unless a pool that fails when
/// all are cooling says otherwise; nothing when no child can take it at all.
fn merge_probes(probes: impl Iterator<Item = Probe>, fail_when_all_cooling: bool) -> Option<Probe> {
    let mut soonest: Option<(u64, ErrorClass)> = None;
    for probe in probes {
        let Some(cooling) = probe.cooling else {
            return Some(Probe { cooling: None });
        };
        // The first of equally soon cooldowns wins.
        if soonest.is_none_or(|(until, _)| cooling.0 < until) {
            soonest = Some(cooling);
        }
    }
    soonest
        .filter(|_| !fail_when_all_cooling)
        .map(|cooling| Probe {
            cooling: Some(cooling),
        })
}

/// Whether the subtree at `idx` holds more than one instance, so a failover there can move.
fn offers_another(graph: &CompiledGraph, idx: usize) -> bool {
    let mut stack = vec![idx];
    let mut seen_one = false;
    while let Some(i) = stack.pop() {
        let Some(node) = graph.node(i) else {
            continue;
        };
        if node.instance().is_some() {
            if seen_one {
                return true;
            }
            seen_one = true;
        }
        stack.extend_from_slice(node.children());
    }
    false
}
