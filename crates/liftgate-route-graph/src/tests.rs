use liftgate_types::provider::ProviderId;
use serde_json::json;

use super::*;
use crate::directory::StaticInstance;

fn nid(s: &str) -> NodeId {
    NodeId::try_new(s).unwrap()
}

fn pid(s: &str) -> ProviderId {
    ProviderId::try_new(s).unwrap()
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

/// chain[ pool(agy w70, agy-2 w30, openai w50) , when quota/rate → pool(anthropic * → sonnet) ]
fn coding() -> RouteGraph {
    serde_json::from_value(json!({
        "id": "coding",
        "name": "Coding",
        "revision": 3,
        "root": {
            "id": "n1", "kind": "chain",
            "stages": [
                { "id": "n2", "kind": "pool", "members": [
                    { "id": "n3", "kind": "instance", "instance": "agy", "weight": 70 },
                    { "id": "n4", "kind": "instance", "instance": "agy-2", "weight": 30 },
                    { "id": "n5", "kind": "instance", "instance": "openai", "weight": 50 }
                ]},
                { "id": "n6", "kind": "pool", "select": "priority",
                  "when": { "errors": ["quota_exhausted", "rate_limited"] },
                  "members": [
                    { "id": "n7", "kind": "instance", "instance": "anthropic",
                      "models": { "map": { "*": "claude-sonnet-4-6" } } }
                  ]}
            ]
        }
    }))
    .unwrap()
}

#[test]
fn documents_round_trip_and_keep_what_a_newer_version_wrote() {
    let graph = coding();
    let back: RouteGraph = serde_json::from_value(serde_json::to_value(&graph).unwrap()).unwrap();
    assert_eq!(back, graph);

    let newer: RouteGraph = serde_json::from_value(json!({
        "id": "future",
        "root": {
            "id": "r", "kind": "pool", "select": "fancy", "stick": "forever", "colour": "blue",
            "members": [
                { "id": "a", "kind": "router", "instance": "agy" },
                { "id": "b", "kind": "instance", "instance": "openai",
                  "when": { "errors": ["budget_exceeded", "rate_limited"], "cooldown": "smart", "tier": 2 } }
            ]
        },
        "owner": "someone"
    }))
    .unwrap();
    assert_eq!(newer.root.select, Some(Select::Unknown));
    assert_eq!(newer.root.stick, Some(Stick::Unknown));
    assert_eq!(newer.root.members[0].kind, NodeKind::Unknown);
    let when = newer.root.members[1].when.clone().unwrap();
    assert_eq!(when.errors, [ErrorClass::Unknown, ErrorClass::RateLimited]);
    assert_eq!(when.cooldown, CooldownSpec::Auto);
    assert!(!when.accepts(ErrorClass::Unknown));
    let out = serde_json::to_value(&newer).unwrap();
    assert_eq!(out["owner"], "someone");
    assert_eq!(out["root"]["colour"], "blue");
    assert_eq!(out["root"]["members"][1]["when"]["tier"], 2);
}

#[test]
fn validation_blocks_broken_graphs_and_warns_about_risky_ones() {
    let ok = validate_graph(&coding(), &dir());
    assert!(ok.is_ok(), "{ok:?}");

    let mut broken = coding();
    broken.root.stages[1].when = None;
    broken.root.stages[0].members[1].id = nid("n3");
    broken.root.stages[0]
        .members
        .push(Node::instance(nid("n9"), pid("ghost")));
    broken.root.stages.push(Node::pool(nid("n10"), Vec::new()));
    let report = validate_graph(&broken, &dir());
    let codes: Vec<IssueCode> = report.errors.iter().map(|i| i.code).collect();
    assert!(codes.contains(&IssueCode::MissingWhen), "{codes:?}");
    assert!(codes.contains(&IssueCode::DuplicateNodeId));
    assert!(codes.contains(&IssueCode::UnknownInstance));
    assert!(codes.contains(&IssueCode::EmptyPool));

    let mut risky = coding();
    risky.root.stages[0].stick = Some(Stick::Request);
    risky.root.stages[1].when = Some(When::on(vec![ErrorClass::Any]));
    let mut stateful = dir();
    stateful.entries[0].stateful = true;
    stateful.entries[1] = StaticInstance {
        ready: false,
        ..stateful.entries[1].clone()
    };
    let report = validate_graph(&risky, &stateful);
    assert!(report.is_ok());
    let warnings: Vec<IssueCode> = report.warnings.iter().map(|i| i.code).collect();
    assert!(warnings.contains(&IssueCode::StatefulPerRequest));
    assert!(warnings.contains(&IssueCode::AnyIncludesInvalidRequest));
    assert!(warnings.contains(&IssueCode::InstanceNotReady));

    // The same instance again with the same models, two members of one account, a model nobody
    // lists, and a limit on accounts where there is only one.
    let mut risky = coding();
    let pool = &mut risky.root.stages[0];
    pool.failover = Some(When::on(vec![ErrorClass::QuotaExhausted]));
    pool.max_online = Some(3);
    pool.members[2].models = ModelRule::fixed("gpt-9");
    let mut again = Node::instance(nid("n9"), pid("agy"));
    pool.members.push(again.clone());
    again.id = nid("n10");
    again.models = ModelRule::fixed("gemini-4-hydrogen-low");
    pool.members.push(again);
    let one_account = dir().with_cli(&pid("agy"), "me", Presence::Idle).with_cli(
        &pid("agy-2"),
        "me",
        Presence::Offline,
    );
    let report = validate_graph(&risky, &one_account);
    assert!(report.is_ok());
    let warnings: Vec<(IssueCode, &str)> = report
        .warnings
        .iter()
        .map(|i| (i.code, i.node.as_ref().map_or("", NodeId::as_str)))
        .collect();
    assert_eq!(
        warnings,
        [
            (IssueCode::SharedAccount, "n2"),
            (IssueCode::OnlineLimitNeedsAccounts, "n2"),
            (IssueCode::ServedModelNotListed, "n5"),
            (IssueCode::RepeatedMember, "n9"),
        ]
    );
}
