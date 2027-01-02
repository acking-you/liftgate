use std::sync::Arc;

use liftgate_route_graph::{
    CompiledGraph, ErrorClass, FailoverVia, InstanceDirectory, NodeId, Presence, RouteGraph,
    SessionRoute, StaticDirectory, TraceStep,
};
use liftgate_types::provider::ProviderId;
use liftgate_types::quota::QuotaSnapshot;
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

/// An Antigravity account: the share of its Gemini week left (used up until `resets_at_ms` at
/// 0), next to a Claude and GPT group with half of its week left.
fn agy_quota(gemini: f64, resets_at_ms: u64) -> QuotaSnapshot {
    let group = |label: &str, remaining: f64, resets: u64| {
        json!({ "id": label, "label": label, "meters": [
            { "id": "weekly", "remaining": remaining, "resets_at_unix_ms": resets,
              "status": if remaining > 0.0 { "active" } else { "exhausted" } }
        ]})
    };
    serde_json::from_value(json!({ "groups": [
        group("Gemini Models", gemini, resets_at_ms),
        group("Claude and GPT models", 0.5, NOW + 1),
    ]}))
    .unwrap()
}

#[test]
fn a_used_up_quota_group_holds_back_only_its_own_models() {
    const HOUR: u64 = 60 * 60 * 1_000;
    let models = [
        "gemini-4-carbon-high",
        "claude-opus-5-5-high",
        "gemini-4-neon-high",
    ];
    let dir = StaticDirectory::default()
        .with(pid("agy"), &models)
        .with(pid("agy-2"), &models)
        .with_quota(&pid("agy"), agy_quota(0.0, NOW + 73 * HOUR))
        .with_quota(&pid("agy-2"), agy_quota(0.4, NOW + 73 * HOUR));
    let pool = |select: &str| {
        graph(json!({
            "id": "lane", "root": { "id": "p", "kind": "pool", "select": select,
                "failover": { "errors": ["quota_exhausted"] }, "members": [
                    { "id": "a", "kind": "instance", "instance": "agy" },
                    { "id": "b", "kind": "instance", "instance": "agy-2" }
                ]}
        }))
    };
    let first = |graph: &Arc<CompiledGraph>, model, health: &Health| {
        let mut plan = Plan::new(
            Arc::clone(graph),
            request(model, SessionRoute::default(), 1),
            &dir,
        );
        let pick = plan.first(health, &dir).unwrap();
        (plan, pick.instance)
    };

    // Ranked by the requested model's group: equal for Claude, so the first member keeps it.
    let health = Health::new();
    let by_quota = pool("quota");
    assert_eq!(
        first(&by_quota, "gemini-4-carbon-high", &health).1,
        pid("agy-2")
    );
    assert_eq!(
        first(&by_quota, "claude-opus-5-5-high", &health).1,
        pid("agy")
    );

    // A reset days away cools for a day instead of the 300 s of an unknown one, and only the
    // group's models. What the refusal says of the reset wins over the last quota read.
    let by_priority = pool("priority");
    for (retry_after_ms, cooled_ms) in [(None, 24 * HOUR), (Some(5 * HOUR), 5 * HOUR)] {
        let health = Health::new();
        let (mut plan, instance) = first(&by_priority, "gemini-4-carbon-high", &health);
        assert_eq!(instance, pid("agy"));
        let used_up = Failure {
            retry_after_ms,
            ..Failure::new(ErrorClass::QuotaExhausted)
        };
        let next = plan.failed(used_up, 1, NOW, &health, &dir).unwrap();
        assert_eq!(next.instance, pid("agy-2"));
        let cooled = health.list(NOW);
        assert_eq!(cooled.len(), 1);
        assert_eq!(cooled[0].until_ms, NOW + cooled_ms);
        assert_eq!(
            first(&by_priority, "gemini-4-neon-high", &health).1,
            pid("agy-2")
        );
        assert_eq!(
            first(&by_priority, "claude-opus-5-5-high", &health).1,
            pid("agy")
        );
    }

    // An account blocked as a whole, or a group that does not say which models it holds, cools
    // every model. A reset days away that may be another group's does not count.
    let mut blocked = agy_quota(0.0, NOW + 73 * HOUR);
    blocked.blocked = true;
    let mut silent = agy_quota(0.0, NOW + 73 * HOUR);
    silent.groups[1].label = "Other".to_owned();
    for (quota, cooled_ms) in [(blocked, 24 * HOUR), (silent, 300_000)] {
        let dir = dir.clone().with_quota(&pid("agy"), quota);
        let health = Health::new();
        let mut plan = Plan::new(
            Arc::clone(&by_priority),
            request("gemini-4-carbon-high", SessionRoute::default(), 1),
            &dir,
        );
        plan.first(&health, &dir).unwrap();
        let used_up = Failure::new(ErrorClass::QuotaExhausted);
        plan.failed(used_up, 1, NOW, &health, &dir).unwrap();
        let cooled = health.list(NOW);
        assert_eq!(cooled[0].quota_group, None);
        assert_eq!(cooled[0].until_ms, NOW + cooled_ms);
    }
}

#[test]
fn an_instance_comes_again_with_another_model_and_a_fixed_model_wins_over_the_requested_one() {
    // pool(agy as asked, openai always gpt-5-mini) → agy always hydrogen → openai always gpt-5.4
    let fixed = |model: &str| json!({ "only": [model], "map": { "*": model } });
    let g = graph(json!({
        "id": "mixed", "root": { "id": "c", "kind": "chain", "stages": [
            { "id": "p", "kind": "pool", "select": "priority", "failover": { "errors": ["any"] }, "members": [
                { "id": "a", "kind": "instance", "instance": "agy" },
                { "id": "o", "kind": "instance", "instance": "openai", "models": fixed("gpt-5-mini") }
            ]},
            { "id": "a2", "kind": "instance", "instance": "agy", "when": { "errors": ["any"] },
              "models": fixed("gemini-4-hydrogen-low") },
            { "id": "o2", "kind": "instance", "instance": "openai", "when": { "errors": ["any"] },
              "models": fixed("gpt-5.4") }
        ]}
    }));
    let walk = |model: &str, classes: &[ErrorClass]| {
        let health = Health::new();
        let mut plan = Plan::new(
            Arc::clone(&g),
            request(model, SessionRoute::default(), 1),
            &dir(),
        );
        let mut went = vec![plan.first(&health, &dir()).unwrap()];
        for class in classes {
            went.extend(plan.failed(Failure::new(*class), 1, NOW + 1, &health, &dir()));
        }
        went.iter()
            .map(|p| format!("{}:{}", p.node, p.model.as_deref().unwrap_or(model)))
            .collect::<Vec<_>>()
    };
    // Busy models: each place is tried, the repeated instances with their other model.
    assert_eq!(
        walk("gemini-4-carbon-high", &[ErrorClass::RateLimited; 3]),
        [
            "a:gemini-4-carbon-high",
            "o:gpt-5-mini",
            "a2:gemini-4-hydrogen-low",
            "o2:gpt-5.4"
        ]
    );
    // `openai` lists gpt-5.4, but its place in the pool is fixed to another model.
    assert_eq!(walk("gpt-5.4", &[]), ["o:gpt-5-mini"]);
    // A place that would send what just failed is passed over, and so is an instance that is
    // signed out, whatever the model.
    assert_eq!(
        walk("gemini-4-hydrogen-low", &[ErrorClass::RateLimited; 2]),
        ["a:gemini-4-hydrogen-low", "o:gpt-5-mini", "o2:gpt-5.4"]
    );
    assert_eq!(
        walk("gemini-4-carbon-high", &[ErrorClass::AuthFailed; 3]),
        ["a:gemini-4-carbon-high", "o:gpt-5-mini"]
    );
}

#[test]
fn a_failure_holds_for_its_request_and_only_the_stage_that_takes_it_sets_a_cooldown() {
    // `agy` again with another model, and no cooldown that could say why it failed.
    let g = graph(json!({
        "id": "again", "root": { "id": "c", "kind": "chain", "stages": [
            { "id": "a", "kind": "instance", "instance": "agy" },
            { "id": "a2", "kind": "instance", "instance": "agy",
              "when": { "errors": ["any"], "cooldown": "none" },
              "models": { "only": ["gemini-4-hydrogen-low"], "map": { "*": "gemini-4-hydrogen-low" } } }
        ]}
    }));
    for (class, goes_on) in [
        (ErrorClass::AuthFailed, false),
        (ErrorClass::Connection, false),
        (ErrorClass::RateLimited, true),
    ] {
        let health = Health::new();
        let ask = request("gemini-4-carbon-high", SessionRoute::default(), 1);
        let mut plan = Plan::new(Arc::clone(&g), ask, &dir());
        plan.first(&health, &dir()).unwrap();
        let next = plan.failed(Failure::new(class), 1, NOW, &health, &dir());
        assert_eq!(next.is_some(), goes_on, "{class}");
    }

    // The second stage cannot take the request, so its long cooldown does not count.
    let g = graph(json!({
        "id": "skipped", "root": { "id": "c", "kind": "chain", "stages": [
            { "id": "a", "kind": "instance", "instance": "agy" },
            { "id": "b", "kind": "instance", "instance": "agy-2",
              "when": { "errors": ["any"], "cooldown": 86_400 } },
            { "id": "z", "kind": "instance", "instance": "anthropic",
              "when": { "errors": ["any"], "cooldown": "none" },
              "models": { "map": { "*": "claude-sonnet-4-6" } } }
        ]}
    }));
    let mut dir = dir();
    dir.entries[1].ready = false;
    let health = Health::new();
    let ask = request("gemini-4-carbon-high", SessionRoute::default(), 1);
    let mut plan = Plan::new(g, ask, &dir);
    plan.first(&health, &dir).unwrap();
    let timeout = Failure::new(ErrorClass::Timeout);
    let next = plan.failed(timeout, 1, NOW, &health, &dir).unwrap();
    assert_eq!(next.instance, pid("anthropic"));
    assert!(health.list(NOW).is_empty());
}

#[test]
fn a_stage_that_is_used_up_as_well_is_passed() {
    let health = Health::new();
    let quota = json!({ "errors": ["quota_exhausted"] });
    let g = graph(json!({
        "id": "three", "root": { "id": "c", "kind": "chain", "stages": [
            { "id": "a", "kind": "instance", "instance": "agy" },
            { "id": "p", "kind": "pool", "when": quota, "members": [
                { "id": "b", "kind": "instance", "instance": "agy-2" } ]},
            { "id": "z", "kind": "instance", "instance": "anthropic", "when": quota,
              "models": { "map": { "*": "claude-sonnet-4-6" } } }
        ]}
    }));
    let used_up = Failure::new(ErrorClass::QuotaExhausted);
    // `agy-2` ran out in some other graph.
    let alone = Arc::new(CompiledGraph::single(&pid("agy-2")));
    let ask = || request("gemini-4-carbon-high", SessionRoute::default(), 1);
    let mut plan = Plan::new(alone, ask(), &dir());
    plan.first(&health, &dir()).unwrap();
    plan.failed(used_up, 1, NOW, &health, &dir());

    let mut plan = Plan::new(g, ask(), &dir());
    assert_eq!(plan.first(&health, &dir()).unwrap().instance, pid("agy"));
    let next = plan.failed(used_up, 1, NOW, &health, &dir()).unwrap();
    assert_eq!(next.instance, pid("anthropic"));
}

#[test]
fn accounts_take_turns_as_their_quota_runs_out() {
    let models = ["gemini-4-carbon-high"];
    // `fork` signs in to the first account.
    let dir = |one, two, three| {
        StaticDirectory::default()
            .with(pid("agy"), &models)
            .with(pid("fork"), &models)
            .with(pid("agy-2"), &models)
            .with(pid("agy-3"), &models)
            .with_cli(&pid("agy"), "first", one)
            .with_cli(&pid("fork"), "first", Presence::Offline)
            .with_cli(&pid("agy-2"), "second", two)
            .with_cli(&pid("agy-3"), "third", three)
    };
    let (off, idle, busy) = (Presence::Offline, Presence::Idle, Presence::Busy);
    let g = graph(json!({
        "id": "many", "root": { "id": "p", "kind": "pool", "select": "priority", "max_online": 1,
            "failover": { "errors": ["quota_exhausted"] }, "members": [
                { "id": "a", "kind": "instance", "instance": "agy" },
                { "id": "f", "kind": "instance", "instance": "fork" },
                { "id": "b", "kind": "instance", "instance": "agy-2" },
                { "id": "c", "kind": "instance", "instance": "agy-3" }
            ]}
    }));
    let start = |session: SessionRoute, health: &Health, dir: &StaticDirectory| {
        let mut plan = Plan::new(
            Arc::clone(&g),
            request("gemini-4-carbon-high", session, 1),
            dir,
        );
        let pick = plan.first(health, dir).unwrap();
        (plan, pick)
    };
    let health = Health::new();
    let now = dir(idle, off, off);
    let (mut plan, pick) = start(SessionRoute::default(), &health, &now);
    assert_eq!(pick.instance, pid("agy"));
    plan.succeeded(1, 1);
    let session = plan.session().clone();

    // Used up: the request moves past the fork, which has the same quota. The limit names the
    // account that goes offline first.
    let (mut plan, _) = start(SessionRoute::default(), &health, &now);
    let used_up = Failure::new(ErrorClass::QuotaExhausted);
    let next = plan.failed(used_up, 1, NOW, &health, &now).unwrap();
    assert_eq!(next.instance, pid("agy-2"));
    let limit = next.online.unwrap();
    assert_eq!(limit.max, 1);
    let spent: Vec<&str> = limit
        .members
        .iter()
        .filter(|m| m.spent)
        .map(|m| m.instance.as_str())
        .collect();
    assert_eq!(spent, ["agy", "fork"]);

    // A session of the used-up account goes straight to the next one, unless someone pinned it.
    assert_eq!(
        start(session.clone(), &health, &now).1.instance,
        pid("agy-2")
    );
    let mut pinned = session;
    pinned.pins.insert(nid("p"), nid("a"));
    assert_eq!(start(pinned, &health, &now).1.instance, pid("agy"));

    // With every account used up, one request asks one of them, the first to recover, and tells
    // the client what that one said.
    for (id, hours) in [("agy-2", 2), ("agy-3", 1)] {
        let (mut plan, pick) = start(SessionRoute::default(), &health, &now);
        assert_eq!(pick.instance, pid(id));
        let used_up = Failure {
            retry_after_ms: Some(hours * 60 * 60 * 1_000),
            ..used_up
        };
        plan.failed(used_up, 1, NOW, &health, &now);
    }
    // The first account's reset is unknown, so it is tried again after 300 s: the soonest.
    let (mut plan, pick) = start(SessionRoute::default(), &health, &now);
    assert_eq!(pick.instance, pid("agy"));
    assert!(plan.failed(used_up, 1, NOW, &health, &now).is_none());

    // At the limit, new work joins the busy account instead of waiting for it to finish.
    let fresh = Health::new();
    for (now, expected) in [(dir(off, busy, off), "agy-2"), (dir(off, idle, off), "agy")] {
        let (_, pick) = start(SessionRoute::default(), &fresh, &now);
        assert_eq!(pick.instance, pid(expected));
    }

    // The limit of a pool reaches the pools inside it, which have none of their own.
    let nested = graph(json!({
        "id": "nested", "root": { "id": "p", "kind": "pool", "max_online": 1, "members": [
            { "id": "q", "kind": "pool", "select": "priority", "members": [
                { "id": "a", "kind": "instance", "instance": "agy" },
                { "id": "b", "kind": "instance", "instance": "agy-2" }
            ]}
        ]}
    }));
    for (now, expected) in [(dir(off, busy, off), "agy-2"), (dir(off, idle, off), "agy")] {
        let ask = request("gemini-4-carbon-high", SessionRoute::default(), 1);
        let pick = Plan::new(Arc::clone(&nested), ask, &now)
            .first(&fresh, &now)
            .unwrap();
        assert_eq!(pick.instance, pid(expected));
    }
}
