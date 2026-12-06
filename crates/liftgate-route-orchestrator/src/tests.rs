use std::collections::BTreeMap;
use std::sync::Arc;

use liftgate_route_graph::{
    CompiledGraph, ErrorClass, FailoverVia, InstanceDirectory, Node, NodeId, PoolDecision,
    ReturnPolicy, RouteGraph, Select, SessionRoute, StaticDirectory, Stick, TraceStep,
};
use liftgate_types::provider::ProviderId;
use liftgate_types::route::RouteId;
use serde_json::json;

use super::*;

const NOW: u64 = 1_800_000_000_000;

fn pid(s: &str) -> ProviderId {
    ProviderId::try_new(s).unwrap()
}

fn nid(s: &str) -> NodeId {
    NodeId::try_new(s).unwrap()
}

fn dir() -> StaticDirectory {
    StaticDirectory::default()
        .with(
            pid("agy"),
            &["gemini-4-carbon-high", "gemini-4-hydrogen-low"],
        )
        .with(pid("agy-2"), &["gemini-4-carbon-high"])
        .with(pid("openai"), &["gpt-5.4", "gpt-5-mini"])
        .with(pid("anthropic"), &["claude-sonnet-4-6"])
}

fn graph(value: serde_json::Value) -> Arc<CompiledGraph> {
    let graph: RouteGraph = serde_json::from_value(value).unwrap();
    Arc::new(CompiledGraph::compile(
        &graph,
        &dir().instances(),
        Some(pid("agy")),
    ))
}

/// The default graph: every instance in one weighted, sticky pool.
fn default_graph() -> Arc<CompiledGraph> {
    Arc::new(CompiledGraph::compile(
        &RouteGraph::builtin_default(),
        &dir().instances(),
        Some(pid("agy")),
    ))
}

/// chain[ pool(agy, agy-2) , quota → pool(anthropic, any model → sonnet) ]
fn coding() -> Arc<CompiledGraph> {
    graph(json!({
        "id": "coding",
        "root": { "id": "c", "kind": "chain", "stages": [
            { "id": "p1", "kind": "pool", "members": [
                { "id": "a", "kind": "instance", "instance": "agy" },
                { "id": "b", "kind": "instance", "instance": "agy-2" }
            ]},
            { "id": "p2", "kind": "pool", "when": { "errors": ["quota_exhausted"] }, "members": [
                { "id": "z", "kind": "instance", "instance": "anthropic",
                  "models": { "map": { "*": "claude-sonnet-4-6" } } }
            ]}
        ]}
    }))
}

fn request(model: &str, session: SessionRoute, seed: u64) -> PlanRequest<'_> {
    PlanRequest {
        model: Some(model),
        session,
        new_user_turn: true,
        seed,
        now_ms: NOW,
        trace_id: Some("tr_test".to_owned()),
    }
}

fn pool_decisions(plan: &Plan) -> Vec<PoolDecision> {
    plan.steps()
        .iter()
        .filter_map(|s| match s {
            TraceStep::Pool { decision, .. } => Some(*decision),
            _ => None,
        })
        .collect()
}

#[test]
fn models_pick_the_instances_that_serve_them() {
    let health = Health::new();
    let g = default_graph();
    let mut plan = Plan::new(
        Arc::clone(&g),
        request("gpt-5.4", SessionRoute::default(), 1),
        &dir(),
    );
    let pick = plan.first(&health, &dir()).unwrap();
    assert_eq!(pick.instance, pid("openai"));
    assert_eq!(pick.model, None, "the requested model passes through");
    assert!(
        !pick.can_fail_over,
        "the default graph never moves a request"
    );

    for seed in 0..20 {
        let mut plan = Plan::new(
            Arc::clone(&g),
            request("gemini-4-carbon-high", SessionRoute::default(), seed),
            &dir(),
        );
        let pick = plan.first(&health, &dir()).unwrap();
        assert!(pick.instance == pid("agy") || pick.instance == pid("agy-2"));
    }

    // Served nowhere: the preferred instance decides.
    let mut plan = Plan::new(
        Arc::clone(&g),
        request("llama-9", SessionRoute::default(), 1),
        &dir(),
    );
    assert!(plan.unknown_model());
    assert_eq!(plan.first(&health, &dir()).unwrap().instance, pid("agy"));
    assert_eq!(pool_decisions(&plan), [PoolDecision::Preferred]);

    // A graph that rejects unknown models says so.
    let strict = graph(json!({
        "id": "strict", "on_unknown_model": "reject",
        "root": { "id": "r", "kind": "pool", "members": [
            { "id": "o", "kind": "instance", "instance": "openai" }
        ]}
    }));
    let mut plan = Plan::new(
        strict,
        request("llama-9", SessionRoute::default(), 1),
        &dir(),
    );
    assert_eq!(
        plan.first(&health, &dir()),
        Err(NoRoute::ModelNotServed {
            model: "llama-9".to_owned()
        })
    );

    // model@instance picks the instance and sends the plain model.
    let mut plan = Plan::new(
        Arc::clone(&g),
        request("gemini-4-carbon-high@agy-2", SessionRoute::default(), 1),
        &dir(),
    );
    let pick = plan.first(&health, &dir()).unwrap();
    assert_eq!(pick.instance, pid("agy-2"));
    assert_eq!(pick.model.as_deref(), Some("gemini-4-carbon-high"));
}

#[test]
fn a_session_keeps_its_member_and_a_pin_moves_it() {
    let health = Health::new();
    let g = default_graph();
    let mut plan = Plan::new(
        Arc::clone(&g),
        request("gemini-4-carbon-high", SessionRoute::default(), 7),
        &dir(),
    );
    let first = plan.first(&health, &dir()).unwrap();
    assert!(!first.sticky);
    plan.succeeded(120, 150);
    let session = plan.session().clone();
    assert_eq!(session.bindings.len(), 1);

    // Later requests keep it, even while it cools down.
    health.cool_down(
        Cooldown {
            instance: first.instance.clone(),
            model: None,
            error: ErrorClass::RateLimited,
            until_ms: NOW + 60_000,
            trace: None,
        },
        NOW,
    );
    for seed in 0..10 {
        let mut again = Plan::new(
            Arc::clone(&g),
            request("gemini-4-carbon-high", session.clone(), seed),
            &dir(),
        );
        let pick = again.first(&health, &dir()).unwrap();
        assert_eq!(pick.instance, first.instance);
        assert!(pick.sticky);
        assert_eq!(pool_decisions(&again), [PoolDecision::Sticky]);
    }

    // A pin wins over the binding.
    let other = if first.instance == pid("agy") {
        "agy-2"
    } else {
        "agy"
    };
    let (pins, _) = g.route_to_instance(&pid(other)).unwrap();
    let pinned = SessionRoute { pins, ..session };
    let mut plan = Plan::new(
        Arc::clone(&g),
        request("gemini-4-carbon-high", pinned, 3),
        &dir(),
    );
    assert_eq!(plan.first(&health, &dir()).unwrap().instance, pid(other));
    assert_eq!(pool_decisions(&plan), [PoolDecision::Pinned]);
}

#[test]
fn a_chain_moves_a_failed_request_down_and_keeps_the_session_there() {
    let health = Health::new();
    let g = coding();
    let mut plan = Plan::new(
        Arc::clone(&g),
        request("gemini-4-carbon-high", SessionRoute::default(), 2),
        &dir(),
    );
    let first = plan.first(&health, &dir()).unwrap();
    assert!(first.can_fail_over);
    let next = plan
        .failed(
            ErrorClass::QuotaExhausted,
            None,
            40,
            NOW + 40,
            &health,
            &dir(),
        )
        .unwrap();
    assert_eq!(next.instance, pid("anthropic"));
    assert_eq!(next.model.as_deref(), Some("claude-sonnet-4-6"));
    assert!(!next.can_fail_over, "the last stage has nothing below it");
    let cooled = health.list(NOW + 40);
    assert_eq!(cooled.len(), 1);
    assert_eq!(cooled[0].instance, first.instance);
    assert_eq!(cooled[0].until_ms, NOW + 40 + 300_000);
    assert_eq!(cooled[0].trace.as_deref(), Some("tr_test"));
    assert!(plan.steps().iter().any(|s| matches!(
        s,
        TraceStep::Failover {
            via: FailoverVia::Chain,
            error: ErrorClass::QuotaExhausted,
            ..
        }
    )));
    plan.succeeded(300, 340);
    let session = plan.session().clone();
    assert_eq!(session.stages.get(&nid("c")), Some(&1));

    // The next request starts where the session moved to.
    let mut later = Plan::new(
        Arc::clone(&g),
        request("gemini-4-carbon-high", session, 5),
        &dir(),
    );
    assert_eq!(
        later.first(&health, &dir()).unwrap().instance,
        pid("anthropic")
    );
}

#[test]
fn failures_the_route_does_not_list_are_returned_but_still_cool_the_instance() {
    let health = Health::new();
    let mut plan = Plan::new(
        coding(),
        request("gemini-4-carbon-high", SessionRoute::default(), 2),
        &dir(),
    );
    let first = plan.first(&health, &dir()).unwrap();
    assert_eq!(
        plan.failed(
            ErrorClass::RateLimited,
            Some(5_000),
            10,
            NOW + 10,
            &health,
            &dir()
        ),
        None
    );
    let cooled = health.list(NOW + 10);
    assert_eq!(cooled.len(), 1);
    assert_eq!(cooled[0].instance, first.instance);
    assert_eq!(
        cooled[0].until_ms,
        NOW + 10 + 5_000,
        "Retry-After sets the length"
    );

    let mut plan = Plan::new(
        coding(),
        request("gemini-4-carbon-high", SessionRoute::default(), 2),
        &dir(),
    );
    plan.first(&health, &dir()).unwrap();
    assert_eq!(
        plan.failed(ErrorClass::Protocol, None, 10, NOW + 10, &health, &dir()),
        None
    );
    assert_eq!(
        health.list(NOW + 10).len(),
        1,
        "a protocol error cools nothing"
    );
}

#[test]
fn a_pool_with_failover_tries_its_other_members_first() {
    let health = Health::new();
    let g = graph(json!({
        "id": "accounts",
        "root": { "id": "p", "kind": "pool", "select": "priority",
          "failover": { "errors": ["quota_exhausted", "rate_limited"] },
          "members": [
            { "id": "a", "kind": "instance", "instance": "agy" },
            { "id": "b", "kind": "instance", "instance": "agy-2" }
        ]}
    }));
    let mut plan = Plan::new(
        g,
        request("gemini-4-carbon-high", SessionRoute::default(), 1),
        &dir(),
    );
    let first = plan.first(&health, &dir()).unwrap();
    assert_eq!(first.instance, pid("agy"));
    assert!(first.can_fail_over);
    let next = plan
        .failed(ErrorClass::RateLimited, None, 5, NOW + 5, &health, &dir())
        .unwrap();
    assert_eq!(next.instance, pid("agy-2"));
    assert!(pool_decisions(&plan).contains(&PoolDecision::Failover));
    assert_eq!(
        plan.failed(ErrorClass::RateLimited, None, 5, NOW + 9, &health, &dir()),
        None
    );
    plan.succeeded(1, 1);
}

#[test]
fn a_pool_copied_below_itself_catches_one_more_failure() {
    let health = Health::new();
    let pool = json!({ "kind": "pool", "select": "priority", "members": [
        { "kind": "instance", "instance": "agy" },
        { "kind": "instance", "instance": "agy-2" }
    ]});
    let mut p1 = pool.clone();
    p1["id"] = json!("p1");
    p1["members"][0]["id"] = json!("a1");
    p1["members"][1]["id"] = json!("b1");
    let mut p2 = pool;
    p2["id"] = json!("p2");
    p2["members"][0]["id"] = json!("a2");
    p2["members"][1]["id"] = json!("b2");
    p2["when"] = json!({ "errors": ["quota_exhausted"] });
    let g =
        graph(json!({ "id": "twice", "root": { "id": "c", "kind": "chain", "stages": [p1, p2] } }));
    let mut plan = Plan::new(
        g,
        request("gemini-4-carbon-high", SessionRoute::default(), 1),
        &dir(),
    );
    assert_eq!(plan.first(&health, &dir()).unwrap().instance, pid("agy"));
    let next = plan
        .failed(
            ErrorClass::QuotaExhausted,
            None,
            1,
            NOW + 1,
            &health,
            &dir(),
        )
        .unwrap();
    assert_eq!(
        next.instance,
        pid("agy-2"),
        "the tried instance is left out"
    );
}

#[test]
fn new_sessions_avoid_cooling_instances_and_skip_cooling_stages() {
    let health = Health::new();
    let cool = |instance: &str, error| Cooldown {
        instance: pid(instance),
        model: None,
        error,
        until_ms: NOW + 60_000,
        trace: None,
    };
    health.cool_down(cool("agy", ErrorClass::QuotaExhausted), NOW);
    for seed in 0..20 {
        let mut plan = Plan::new(
            default_graph(),
            request("gemini-4-carbon-high", SessionRoute::default(), seed),
            &dir(),
        );
        assert_eq!(plan.first(&health, &dir()).unwrap().instance, pid("agy-2"));
    }
    // Every candidate cooling: the one back first.
    let mut later = cool("agy-2", ErrorClass::RateLimited);
    later.until_ms = NOW + 120_000;
    health.cool_down(later, NOW);
    let mut plan = Plan::new(
        default_graph(),
        request("gemini-4-carbon-high", SessionRoute::default(), 1),
        &dir(),
    );
    assert_eq!(plan.first(&health, &dir()).unwrap().instance, pid("agy"));
    assert_eq!(pool_decisions(&plan), [PoolDecision::Soonest]);

    // A chain whose first stage is all quota-exhausted starts new requests below it.
    let mut plan = Plan::new(
        coding(),
        request("gemini-4-carbon-high", SessionRoute::default(), 1),
        &dir(),
    );
    assert_eq!(
        plan.first(&health, &dir()).unwrap().instance,
        pid("anthropic")
    );
    assert!(
        plan.steps()
            .iter()
            .any(|s| matches!(s, TraceStep::Stage { stage: 1, skipped, .. } if skipped == &[0]))
    );
}

#[test]
fn a_cooling_stage_hands_new_requests_to_the_stage_its_failure_would_reach() {
    // agy is out of quota; the stage below it takes only rate limits, the one after quota.
    let chain = graph(json!({
        "id": "three",
        "root": { "id": "c", "kind": "chain", "stages": [
            { "id": "p1", "kind": "pool", "members": [
                { "id": "a", "kind": "instance", "instance": "agy" }
            ]},
            { "id": "p2", "kind": "pool", "when": { "errors": ["rate_limited"] }, "members": [
                { "id": "o", "kind": "instance", "instance": "openai",
                  "models": { "map": { "*": "gpt-5.4" } } }
            ]},
            { "id": "p3", "kind": "pool", "when": { "errors": ["quota_exhausted"] }, "members": [
                { "id": "z", "kind": "instance", "instance": "anthropic",
                  "models": { "map": { "*": "claude-sonnet-4-6" } } }
            ]}
        ]}
    }));
    let health = Health::new();
    health.cool_down(
        Cooldown {
            instance: pid("agy"),
            model: None,
            error: ErrorClass::QuotaExhausted,
            until_ms: NOW + 60_000,
            trace: None,
        },
        NOW,
    );
    let mut plan = Plan::new(
        chain,
        request("gemini-4-carbon-high", SessionRoute::default(), 1),
        &dir(),
    );
    assert_eq!(
        plan.first(&health, &dir()).unwrap().instance,
        pid("anthropic")
    );
    assert!(
        plan.steps()
            .iter()
            .any(|s| matches!(s, TraceStep::Stage { stage: 2, skipped, .. } if skipped == &[0, 1]))
    );
}

#[test]
fn a_chain_nested_under_a_pool_keeps_its_attempt_budget() {
    let nested = graph(json!({
        "id": "nested",
        "root": { "id": "p", "kind": "pool", "members": [
            { "id": "c", "kind": "chain", "max_attempts": 1, "stages": [
                { "id": "s1", "kind": "pool", "failover": { "errors": ["quota_exhausted"] }, "members": [
                    { "id": "a", "kind": "instance", "instance": "agy" },
                    { "id": "b", "kind": "instance", "instance": "agy-2" }
                ]},
                { "id": "s2", "kind": "pool",
                  "when": { "errors": ["quota_exhausted"], "slow_start_ms": 5000 }, "members": [
                    { "id": "z", "kind": "instance", "instance": "anthropic",
                      "models": { "map": { "*": "claude-sonnet-4-6" } } }
                ]}
            ]}
        ]}
    }));
    let health = Health::new();
    let mut plan = Plan::new(
        nested,
        request("gemini-4-carbon-high", SessionRoute::default(), 1),
        &dir(),
    );
    let first = plan.first(&health, &dir()).unwrap();
    // One attempt is the chain's whole budget: nothing inside it takes a failure over, so the
    // attempt is not cut off for a slow start either.
    assert!(!first.can_fail_over);
    assert_eq!(first.slow_start_ms, None);
    assert!(
        plan.failed(
            ErrorClass::QuotaExhausted,
            None,
            10,
            NOW + 10,
            &health,
            &dir()
        )
        .is_none()
    );
}

#[test]
fn a_nested_chain_without_a_budget_of_its_own_moves_within_the_request_budget() {
    let long = graph(json!({
        "id": "long",
        "root": { "id": "c", "kind": "chain", "max_failover_ms": 180000, "stages": [
            { "id": "n", "kind": "chain", "stages": [
                { "id": "s1", "kind": "pool", "members": [
                    { "id": "a", "kind": "instance", "instance": "agy" }
                ]},
                { "id": "s2", "kind": "pool", "when": { "errors": ["quota_exhausted"] }, "members": [
                    { "id": "b", "kind": "instance", "instance": "agy-2" }
                ]}
            ]}
        ]}
    }));
    let health = Health::new();
    let mut plan = Plan::new(
        long,
        request("gemini-4-carbon-high", SessionRoute::default(), 1),
        &dir(),
    );
    assert_eq!(plan.first(&health, &dir()).unwrap().instance, pid("agy"));
    // 70 s in: past the default 60 s, within the root's 180 s.
    let next = plan.failed(
        ErrorClass::QuotaExhausted,
        None,
        70_000,
        NOW + 70_000,
        &health,
        &dir(),
    );
    assert_eq!(next.map(|p| p.instance), Some(pid("agy-2")));
}

#[test]
fn a_pool_above_a_spent_chain_moves_past_it_and_a_one_member_pool_can_move() {
    let health = Health::new();
    let spent = graph(json!({
        "id": "spent",
        "root": { "id": "p", "kind": "pool", "select": "priority",
                  "failover": { "errors": ["quota_exhausted"] }, "members": [
            { "id": "c", "kind": "chain", "max_attempts": 1, "stages": [
                { "id": "s1", "kind": "instance", "instance": "agy" },
                { "id": "s2", "kind": "instance", "instance": "anthropic",
                  "when": { "errors": ["quota_exhausted"] },
                  "models": { "map": { "*": "claude-sonnet-4-6" } } }
            ]},
            { "id": "b", "kind": "instance", "instance": "agy-2" }
        ]}
    }));
    let mut plan = Plan::new(
        spent,
        request("gemini-4-carbon-high", SessionRoute::default(), 1),
        &dir(),
    );
    assert_eq!(plan.first(&health, &dir()).unwrap().instance, pid("agy"));
    let next = plan.failed(
        ErrorClass::QuotaExhausted,
        None,
        10,
        NOW + 10,
        &health,
        &dir(),
    );
    assert_eq!(
        next.map(|p| p.instance),
        Some(pid("agy-2")),
        "not back into c"
    );

    // A failover pool whose one member holds two instances can still move.
    let single = graph(json!({
        "id": "single",
        "root": { "id": "p", "kind": "pool", "failover": { "errors": ["quota_exhausted"] }, "members": [
            { "id": "q", "kind": "pool", "members": [
                { "id": "a", "kind": "instance", "instance": "agy" },
                { "id": "b", "kind": "instance", "instance": "agy-2" }
            ]}
        ]}
    }));
    let mut plan = Plan::new(
        single,
        request("gemini-4-carbon-high", SessionRoute::default(), 1),
        &dir(),
    );
    let first = plan.first(&Health::new(), &dir()).unwrap();
    assert!(first.can_fail_over);
    let next = plan
        .failed(
            ErrorClass::QuotaExhausted,
            None,
            10,
            NOW + 10,
            &Health::new(),
            &dir(),
        )
        .unwrap();
    assert_ne!(next.instance, first.instance);
}

#[test]
fn a_slow_start_cut_stays_when_a_stage_outside_a_spent_chain_takes_it() {
    let health = Health::new();
    let outer = graph(json!({
        "id": "outer",
        "root": { "id": "r", "kind": "chain", "stages": [
            { "id": "n", "kind": "chain", "max_failover_ms": 20000, "stages": [
                { "id": "p", "kind": "pool", "select": "priority",
                  "failover": { "errors": [], "slow_start_ms": 10000 }, "members": [
                    { "id": "a", "kind": "instance", "instance": "agy" },
                    { "id": "b", "kind": "instance", "instance": "agy-2" }
                ]}
            ]},
            { "id": "s", "kind": "instance", "instance": "anthropic",
              "when": { "errors": ["any"] },
              "models": { "map": { "*": "claude-sonnet-4-6" } } }
        ]}
    }));
    let mut plan = Plan::new(
        outer,
        request("gemini-4-carbon-high", SessionRoute::default(), 1),
        &dir(),
    );
    assert_eq!(
        plan.first(&health, &dir()).unwrap().slow_start_ms,
        Some(10_000)
    );
    let second = plan
        .failed(
            ErrorClass::SlowStart,
            None,
            10_000,
            NOW + 10_000,
            &health,
            &dir(),
        )
        .unwrap();
    assert_eq!(second.instance, pid("agy-2"));
    // Cut again at 20 s, n's budget is spent, but r's next stage still takes it.
    assert_eq!(second.slow_start_ms, Some(10_000));
    let third = plan.failed(
        ErrorClass::SlowStart,
        None,
        10_000,
        NOW + 20_000,
        &health,
        &dir(),
    );
    assert_eq!(third.map(|p| p.instance), Some(pid("anthropic")));
}

#[test]
fn a_recovering_chain_takes_a_session_back_at_its_next_user_turn() {
    let health = Health::new();
    let raw: RouteGraph = serde_json::from_value(json!({
        "id": "back",
        "root": { "id": "c", "kind": "chain", "return": "when_recovered", "stages": [
            { "id": "a", "kind": "instance", "instance": "agy" },
            { "id": "z", "kind": "instance", "instance": "anthropic",
              "when": { "errors": ["quota_exhausted"] }, "models": { "map": { "*": "claude-sonnet-4-6" } } }
        ]}
    }))
    .unwrap();
    assert_eq!(raw.root.return_policy, Some(ReturnPolicy::WhenRecovered));
    let g = Arc::new(CompiledGraph::compile(&raw, &dir().instances(), None));
    let session = SessionRoute {
        stages: BTreeMap::from([(nid("c"), 1)]),
        ..SessionRoute::default()
    };
    let mut mid_turn = Plan::new(
        Arc::clone(&g),
        PlanRequest {
            new_user_turn: false,
            ..request("gemini-4-carbon-high", session.clone(), 1)
        },
        &dir(),
    );
    assert_eq!(
        mid_turn.first(&health, &dir()).unwrap().instance,
        pid("anthropic")
    );
    let mut next_turn = Plan::new(g, request("gemini-4-carbon-high", session, 1), &dir());
    assert_eq!(
        next_turn.first(&health, &dir()).unwrap().instance,
        pid("agy")
    );
}

#[test]
fn attempts_stop_at_the_chain_budget() {
    let health = Health::new();
    let g = graph(json!({
        "id": "short", "root": { "id": "c", "kind": "chain", "max_attempts": 2, "stages": [
            { "id": "a", "kind": "instance", "instance": "agy" },
            { "id": "b", "kind": "instance", "instance": "agy-2", "when": { "errors": ["any"] } },
            { "id": "z", "kind": "instance", "instance": "anthropic", "when": { "errors": ["any"] } }
        ]}
    }));
    let mut plan = Plan::new(
        g,
        request("gemini-4-carbon-high", SessionRoute::default(), 1),
        &dir(),
    );
    plan.first(&health, &dir()).unwrap();
    assert!(
        plan.failed(ErrorClass::Timeout, None, 1, NOW + 1, &health, &dir())
            .is_some()
    );
    assert!(
        plan.failed(ErrorClass::Timeout, None, 1, NOW + 2, &health, &dir())
            .is_none()
    );
    assert_eq!(plan.attempts(), 2);
}

struct Busy {
    inner: StaticDirectory,
    busy: BTreeMap<ProviderId, u32>,
    quota: BTreeMap<ProviderId, f64>,
}

impl InstanceDirectory for Busy {
    fn instances(&self) -> Vec<ProviderId> {
        self.inner.instances()
    }
    fn ready(&self, id: &ProviderId) -> bool {
        self.inner.ready(id)
    }
    fn models(&self, id: &ProviderId) -> Arc<[String]> {
        self.inner.models(id)
    }
    fn in_flight(&self, id: &ProviderId) -> u32 {
        self.busy.get(id).copied().unwrap_or(0)
    }
    fn quota_remaining(&self, id: &ProviderId) -> Option<f64> {
        self.quota.get(id).copied()
    }
}

#[test]
fn least_busy_and_quota_policies_read_the_directory() {
    let health = Health::new();
    let busy = Busy {
        inner: dir(),
        busy: BTreeMap::from([(pid("agy"), 4), (pid("agy-2"), 1)]),
        quota: BTreeMap::from([(pid("agy"), 0.9), (pid("agy-2"), 0.2)]),
    };
    for (select, expected) in [(Select::LeastBusy, "agy-2"), (Select::Quota, "agy")] {
        let mut root = Node::pool(
            nid("p"),
            vec![
                Node::instance(nid("a"), pid("agy")),
                Node::instance(nid("b"), pid("agy-2")),
            ],
        );
        root.select = Some(select);
        root.stick = Some(Stick::Request);
        let mut raw = RouteGraph::empty(RouteId::try_new("x").unwrap(), String::new());
        raw.root = root;
        let g = Arc::new(CompiledGraph::compile(&raw, &busy.instances(), None));
        let mut plan = Plan::new(
            g,
            request("gemini-4-carbon-high", SessionRoute::default(), 1),
            &busy,
        );
        assert_eq!(
            plan.first(&health, &busy).unwrap().instance,
            pid(expected),
            "{select:?}"
        );
        plan.succeeded(1, 1);
        assert!(
            plan.session().bindings.is_empty(),
            "per-request pools bind nothing"
        );
    }
}
