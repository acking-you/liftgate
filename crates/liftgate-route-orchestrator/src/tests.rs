use std::sync::Arc;

use liftgate_route_graph::{
    CompiledGraph, ErrorClass, FailoverVia, InstanceDirectory, NodeId, RouteGraph, SessionRoute,
    StaticDirectory, TraceStep,
};
use liftgate_types::provider::ProviderId;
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
            Failure::new(ErrorClass::QuotaExhausted),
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

    // A refusal of only the served model, under default cooldown settings, cools that model
    // until its own reset; the instance's other model still goes there.
    let health = Health::new();
    let g = graph(json!({
        "id": "one", "root": { "id": "c", "kind": "chain", "stages": [
            { "id": "a", "kind": "instance", "instance": "agy" },
            { "id": "z", "kind": "instance", "instance": "anthropic",
              "when": { "errors": ["quota_exhausted"] },
              "models": { "map": { "*": "claude-sonnet-4-6" } } }
        ]}
    }));
    let plan_for = |model| {
        let mut plan = Plan::new(
            Arc::clone(&g),
            request(model, SessionRoute::default(), 1),
            &dir(),
        );
        let first = plan.first(&health, &dir()).unwrap();
        (plan, first)
    };
    let (mut plan, first) = plan_for("gemini-4-carbon-high");
    assert_eq!(first.instance, pid("agy"));
    let model_only = Failure {
        class: ErrorClass::QuotaExhausted,
        retry_after_ms: Some(120_000),
        model_only: true,
    };
    let next = plan
        .failed(model_only, 1, NOW + 1, &health, &dir())
        .unwrap();
    assert_eq!(next.instance, pid("anthropic"));
    let cooled = health.list(NOW + 1);
    assert_eq!(cooled.len(), 1);
    assert_eq!(cooled[0].model.as_deref(), Some("gemini-4-carbon-high"));
    assert_eq!(cooled[0].until_ms, NOW + 1 + 120_000);
    assert_eq!(plan_for("gemini-4-hydrogen-low").1.instance, pid("agy"));
    assert_eq!(
        plan_for("gemini-4-carbon-high").1.instance,
        pid("anthropic")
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
        plan.failed(
            Failure::new(ErrorClass::Timeout),
            1,
            NOW + 1,
            &health,
            &dir()
        )
        .is_some()
    );
    assert!(
        plan.failed(
            Failure::new(ErrorClass::Timeout),
            1,
            NOW + 2,
            &health,
            &dir()
        )
        .is_none()
    );
    assert_eq!(plan.attempts(), 2);
}
