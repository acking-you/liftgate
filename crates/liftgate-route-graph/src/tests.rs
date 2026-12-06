use std::collections::BTreeMap;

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

fn rid(s: &str) -> RouteId {
    RouteId::try_new(s).unwrap()
}

fn harness_label(id: &str) -> &'static str {
    HARNESSES
        .iter()
        .find(|(known, _)| *known == id)
        .map_or("Other clients", |(_, label)| label)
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
fn cooldowns_parse_as_words_or_seconds() {
    let parse = |v| serde_json::from_value::<CooldownSpec>(v).unwrap();
    assert_eq!(parse(json!("auto")), CooldownSpec::Auto);
    assert_eq!(parse(json!("none")), CooldownSpec::Off);
    assert_eq!(parse(json!(120)), CooldownSpec::Secs(120));
    assert_eq!(parse(json!("whatever-next")), CooldownSpec::Auto);
    assert_eq!(
        serde_json::to_value(CooldownSpec::Secs(5)).unwrap(),
        json!(5)
    );
    assert_eq!(
        serde_json::to_value(CooldownSpec::Off).unwrap(),
        json!("none")
    );
}

#[test]
fn conditions_accept_their_classes_any_and_slow_starts() {
    let quota = When::on(vec![ErrorClass::QuotaExhausted]);
    assert!(quota.accepts(ErrorClass::QuotaExhausted));
    assert!(!quota.accepts(ErrorClass::RateLimited));
    assert!(!quota.accepts(ErrorClass::SlowStart));
    let any = When::on(vec![ErrorClass::Any]);
    assert!(ErrorClass::CONCRETE.iter().all(|c| any.accepts(*c)));
    let slow = When {
        slow_start_ms: Some(5_000),
        ..When::default()
    };
    assert!(slow.accepts(ErrorClass::SlowStart));
    assert_eq!(
        ErrorClass::from_slug("Quota-Exhausted"),
        Some(ErrorClass::QuotaExhausted)
    );
    assert_eq!(ErrorClass::from_slug("budget"), None);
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
}

#[test]
fn bindings_must_name_known_harnesses_and_graphs() {
    let mut config = RoutingConfig::builtin();
    assert!(validate_config(&config, &dir()).is_ok());
    config
        .bindings
        .harness
        .insert("codex".into(), rid("missing"));
    config.bindings.harness.insert("vim".into(), rid("default"));
    let codes: Vec<IssueCode> = validate_config(&config, &dir())
        .errors
        .iter()
        .map(|i| i.code)
        .collect();
    assert!(codes.contains(&IssueCode::UnknownGraph));
    assert!(codes.contains(&IssueCode::UnknownHarness));
}

#[test]
fn edits_add_move_update_and_remove_nodes() {
    let mut graph = coding();
    let added = apply_graph_op(
        &mut graph,
        &Op::Add {
            route: None,
            parent: nid("n2"),
            index: Some(1),
            node: Node::instance(NodeId::default(), pid("codex")),
        },
    )
    .unwrap();
    let new_id = added.created[0].clone();
    assert_eq!(graph.root.stages[0].members[1].id, new_id);
    assert_eq!(new_id.as_str(), "n8");

    // Moving within a pool counts positions after the node left.
    apply_graph_op(
        &mut graph,
        &Op::Move {
            route: None,
            node: nid("n3"),
            parent: nid("n2"),
            index: Some(3),
        },
    )
    .unwrap();
    let order: Vec<&str> = graph.root.stages[0]
        .members
        .iter()
        .map(|m| m.id.as_str())
        .collect();
    assert_eq!(order, ["n8", "n4", "n3", "n5"]);

    // A pool member moved into the chain becomes a stage: its weight goes, a condition comes.
    let effect = apply_graph_op(
        &mut graph,
        &Op::Move {
            route: None,
            node: nid("n4"),
            parent: nid("n1"),
            index: None,
        },
    )
    .unwrap();
    assert_eq!(effect.dropped, ["n4.weight"]);
    let stage = graph.root.stages.last().unwrap();
    assert_eq!(stage.id, nid("n4"));
    assert_eq!(stage.when, Some(When::on(vec![ErrorClass::QuotaExhausted])));

    assert_eq!(
        apply_graph_op(
            &mut graph,
            &Op::Move {
                route: None,
                node: nid("n1"),
                parent: nid("n2"),
                index: None
            }
        ),
        Err(OpError::RootLocked)
    );
    assert_eq!(
        apply_graph_op(
            &mut graph,
            &Op::Move {
                route: None,
                node: nid("n2"),
                parent: nid("n2"),
                index: None
            }
        ),
        Err(OpError::IntoOwnSubtree(nid("n2")))
    );

    // A pool turned into a chain: members become stages with conditions.
    apply_graph_op(
        &mut graph,
        &Op::Update {
            route: None,
            node: nid("n2"),
            set: NodePatch {
                kind: Some(NodeKind::Chain),
                ..NodePatch::default()
            },
            clear: Vec::new(),
        },
    )
    .unwrap();
    let inner = graph.find(&nid("n2")).unwrap();
    assert_eq!(inner.kind, NodeKind::Chain);
    assert!(inner.stages[0].when.is_none() && inner.stages[1].when.is_some());
    assert!(inner.stages.iter().all(|s| s.weight.is_none()));

    apply_graph_op(
        &mut graph,
        &Op::Remove {
            route: None,
            node: nid("n6"),
        },
    )
    .unwrap();
    assert!(graph.find(&nid("n6")).is_none());
    assert_eq!(
        apply_graph_op(
            &mut graph,
            &Op::Remove {
                route: None,
                node: nid("n1")
            }
        ),
        Err(OpError::RootLocked)
    );
    let taken = apply_graph_op(
        &mut graph,
        &Op::Add {
            route: None,
            parent: nid("n1"),
            index: None,
            node: Node::instance(nid("n3"), pid("agy")),
        },
    );
    assert_eq!(taken, Err(OpError::NodeIdTaken(nid("n3"))));
}

#[test]
fn wrap_and_unwrap_keep_order_and_parent_settings() {
    let mut graph = coding();
    apply_graph_op(
        &mut graph,
        &Op::Wrap {
            route: None,
            nodes: vec![nid("n5"), nid("n4")],
            kind: NodeKind::Chain,
            id: None,
        },
    )
    .unwrap();
    let pool = graph.find(&nid("n2")).unwrap();
    assert_eq!(pool.members.len(), 2);
    let chain = &pool.members[1];
    assert_eq!(chain.kind, NodeKind::Chain);
    let stages: Vec<&str> = chain.stages.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(stages, ["n4", "n5"]);
    // The container took the first node's weight in the pool.
    assert_eq!(chain.weight, Some(30));
    assert!(chain.stages[1].when.is_some());

    let chain_id = chain.id.clone();
    apply_graph_op(
        &mut graph,
        &Op::Unwrap {
            route: None,
            node: chain_id,
        },
    )
    .unwrap();
    let ids: Vec<&str> = graph
        .find(&nid("n2"))
        .unwrap()
        .members
        .iter()
        .map(|m| m.id.as_str())
        .collect();
    assert_eq!(ids, ["n3", "n4", "n5"]);
    assert!(graph.find(&nid("n5")).unwrap().when.is_none());

    assert_eq!(
        apply_graph_op(
            &mut graph,
            &Op::Unwrap {
                route: None,
                node: nid("n1")
            }
        ),
        Err(OpError::UnwrapRoot)
    );
    assert_eq!(
        graph.root.stages.len(),
        2,
        "a refused unwrap leaves the root as it was"
    );
}

#[test]
fn paste_goes_beside_below_or_inside_with_new_ids() {
    let fragment = Fragment::of(vec![
        Node::instance(nid("n3"), pid("agy")),
        Node::instance(nid("x"), pid("openai")),
    ]);
    // Beside a pool member.
    let mut graph = coding();
    let effect = apply_graph_op(
        &mut graph,
        &Op::Paste {
            route: None,
            fragment: fragment.clone(),
            at: Some(nid("n3")),
            axis: Axis::Horizontal,
            library: None,
        },
    )
    .unwrap();
    let members: Vec<&str> = graph
        .find(&nid("n2"))
        .unwrap()
        .members
        .iter()
        .map(|m| m.id.as_str())
        .collect();
    assert_eq!(members.len(), 5);
    assert_eq!(
        &members[1..3],
        effect
            .created
            .iter()
            .map(NodeId::as_str)
            .collect::<Vec<_>>()
    );
    assert!(!effect.created.contains(&nid("n3")));

    // Below a member: a new stage after the stage that holds it, the two nodes in one pool.
    let mut graph = coding();
    apply_graph_op(
        &mut graph,
        &Op::Paste {
            route: None,
            fragment: fragment.clone(),
            at: Some(nid("n4")),
            axis: Axis::Vertical,
            library: None,
        },
    )
    .unwrap();
    assert_eq!(graph.root.stages.len(), 3);
    let stage = &graph.root.stages[1];
    assert_eq!(stage.kind, NodeKind::Pool);
    assert_eq!(stage.members.len(), 2);
    assert!(stage.when.is_some());

    // Below a graph that has no chain yet: the root becomes the first stage.
    let mut flat = RouteGraph::empty(rid("flat"), String::new());
    apply_graph_op(
        &mut flat,
        &Op::Add {
            route: None,
            parent: NodeId::root(),
            index: None,
            node: Node::instance(NodeId::default(), pid("agy")),
        },
    )
    .unwrap();
    apply_graph_op(
        &mut flat,
        &Op::Paste {
            route: None,
            fragment: Fragment::of(vec![Node::instance(NodeId::default(), pid("anthropic"))]),
            at: None,
            axis: Axis::Vertical,
            library: None,
        },
    )
    .unwrap();
    assert_eq!(flat.root.kind, NodeKind::Chain);
    assert_eq!(flat.root.stages[0].id, NodeId::root());
    assert_eq!(flat.root.stages[1].instance, Some(pid("anthropic")));

    // Beside a stage leaf of a chain: the leaf and the paste become a pool.
    let mut chain = RouteGraph::empty(rid("c"), String::new());
    chain.root = Node::chain(nid("c1"), vec![Node::instance(nid("c2"), pid("agy"))]);
    apply_graph_op(
        &mut chain,
        &Op::Paste {
            route: None,
            fragment: Fragment::of(vec![Node::instance(NodeId::default(), pid("openai"))]),
            at: Some(nid("c2")),
            axis: Axis::Horizontal,
            library: None,
        },
    )
    .unwrap();
    let pool = &chain.root.stages[0];
    assert_eq!(pool.kind, NodeKind::Pool);
    assert_eq!(pool.members.len(), 2);
}

#[test]
fn config_edits_create_copy_bind_and_refuse_deleting_bound_graphs() {
    let mut config = RoutingConfig::builtin();
    config.graphs.insert(rid("coding"), coding());
    apply_config_op(
        &mut config,
        &Op::CreateRoute {
            id: rid("coding-2"),
            name: None,
            from: Some(rid("coding")),
            root: None,
        },
    )
    .unwrap();
    let copy = &config.graphs[&rid("coding-2")];
    assert_eq!(copy.name, "Coding copy");
    assert_eq!(copy.revision, 0);
    assert_eq!(copy.root, coding().root);

    apply_config_op(
        &mut config,
        &Op::BindHarness {
            harness: "codex".into(),
            route: Some(rid("coding-2")),
        },
    )
    .unwrap();
    assert_eq!(
        apply_config_op(
            &mut config,
            &Op::DeleteRoute {
                id: rid("coding-2")
            }
        ),
        Err(OpError::RouteInUse {
            route: rid("coding-2"),
            users: "codex".into()
        })
    );
    assert_eq!(
        apply_config_op(
            &mut config,
            &Op::BindHarness {
                harness: "vim".into(),
                route: None
            }
        ),
        Err(OpError::UnknownHarness("vim".into()))
    );
    apply_config_op(
        &mut config,
        &Op::BindHarness {
            harness: "codex".into(),
            route: None,
        },
    )
    .unwrap();
    apply_config_op(
        &mut config,
        &Op::DeleteRoute {
            id: rid("coding-2"),
        },
    )
    .unwrap();
    assert!(matches!(
        apply_config_op(&mut config, &Op::DeleteRoute { id: rid("default") }),
        Err(OpError::RouteInUse { .. })
    ));
    assert_eq!(
        apply_config_op(
            &mut config,
            &Op::Remove {
                route: None,
                node: nid("n3")
            }
        ),
        Err(OpError::MissingRoute)
    );
    assert_eq!(
        apply_config_op(&mut config, &Op::Rebind { instance: None }),
        Err(OpError::SessionOnly)
    );
    let unknown: Op = serde_json::from_value(json!({ "op": "teleport" })).unwrap();
    assert_eq!(
        apply_config_op(&mut config, &unknown),
        Err(OpError::UnknownOp)
    );
}

#[test]
fn diffs_name_added_removed_moved_and_changed_nodes() {
    let old = coding();
    let mut new = coding();
    apply_graph_op(
        &mut new,
        &Op::Remove {
            route: None,
            node: nid("n5"),
        },
    )
    .unwrap();
    apply_graph_op(
        &mut new,
        &Op::Move {
            route: None,
            node: nid("n3"),
            parent: nid("n2"),
            index: None,
        },
    )
    .unwrap();
    apply_graph_op(
        &mut new,
        &Op::Update {
            route: None,
            node: nid("n4"),
            set: NodePatch {
                weight: Some(5),
                ..NodePatch::default()
            },
            clear: Vec::new(),
        },
    )
    .unwrap();
    new.name = "Renamed".into();
    let diff = diff_graphs(Some(&old), Some(&new)).unwrap();
    assert_eq!(diff.fields, ["name"]);
    assert_eq!(diff.removed, [nid("n5")]);
    assert!(diff.moved.contains(&nid("n3")) && diff.moved.contains(&nid("n4")));
    assert_eq!(
        diff.changed,
        [NodeChange {
            node: nid("n4"),
            fields: vec!["weight".to_owned()]
        }]
    );
    assert!(diff_graphs(Some(&old), Some(&old)).is_none());

    let before = RoutingConfig::builtin();
    let mut after = before.clone();
    after
        .bindings
        .harness
        .insert("codex".into(), rid("default"));
    let config = diff_configs(&before, &after);
    assert_eq!(config.harness.len(), 1);
    assert!(config.graphs.is_empty());
}

#[test]
fn compiling_expands_automatic_members_and_finds_paths() {
    let mut graph = RouteGraph::builtin_default();
    graph
        .root
        .members
        .push(Node::instance(nid("pinned-openai"), pid("openai")));
    let auto = graph.root.auto_members.as_mut().unwrap();
    auto.exclude.push(pid("anthropic"));
    auto.weights = BTreeMap::from([(pid("agy-2"), 3)]);
    let instances = dir().instances();
    let compiled = CompiledGraph::compile(&graph, &instances, Some(pid("agy")));
    assert_eq!(compiled.preferred, Some(pid("agy")));
    let members: Vec<(String, u32)> = compiled
        .node(CompiledGraph::ROOT)
        .unwrap()
        .children()
        .iter()
        .map(|&i| {
            let n = compiled.node(i).unwrap();
            (n.id.as_str().to_owned(), n.weight_for(None))
        })
        .collect();
    assert_eq!(
        members,
        [
            ("pinned-openai".to_owned(), 1),
            ("root.agy".to_owned(), 1),
            ("root.agy-2".to_owned(), 3),
        ]
    );

    let coding = CompiledGraph::compile(&coding(), &instances, None);
    let (pins, stages) = coding.route_to_instance(&pid("anthropic")).unwrap();
    assert_eq!(pins, BTreeMap::from([(nid("n6"), nid("n7"))]));
    assert_eq!(stages, BTreeMap::from([(nid("n1"), 1)]));
    assert!(coding.route_to_instance(&pid("codex")).is_none());
    assert_eq!(
        coding.instances(),
        [pid("agy"), pid("agy-2"), pid("openai"), pid("anthropic")]
    );

    let single = CompiledGraph::single(&pid("openai"));
    assert_eq!(single.id, "instance:openai");
    assert_eq!(single.instances(), [pid("openai")]);
}

#[test]
fn leaves_serve_listed_mapped_and_declared_models() {
    let mut rule = ModelRule::default();
    assert_eq!(leaf_serves(&rule, Some(true), "m"), Some("m"));
    assert_eq!(leaf_serves(&rule, Some(false), "m"), None);
    assert_eq!(leaf_serves(&rule, None, "m"), None);
    rule.only = vec!["m".into()];
    assert_eq!(leaf_serves(&rule, None, "m"), Some("m"), "declared by only");
    assert_eq!(
        leaf_serves(&rule, Some(true), "n"),
        None,
        "filtered by only"
    );
    rule.except = vec!["m".into()];
    assert_eq!(leaf_serves(&rule, Some(true), "m"), None);
    rule.map = BTreeMap::from([
        ("fast".into(), "gpt-5-mini".into()),
        ("*".into(), "gpt-5.4".into()),
    ]);
    assert_eq!(leaf_serves(&rule, Some(false), "fast"), Some("gpt-5-mini"));
    assert_eq!(leaf_serves(&rule, Some(false), "other"), Some("gpt-5.4"));

    let instances = [pid("openai")];
    assert_eq!(
        split_qualified_model("gpt-5.4@openai", &instances),
        Some(("gpt-5.4", pid("openai")))
    );
    assert_eq!(split_qualified_model("claude@20240620", &instances), None);
    assert_eq!(split_qualified_model("@openai", &instances), None);
}

#[test]
fn harness_ids_normalize_to_known_ones() {
    assert_eq!(normalize_harness("Codex"), "codex");
    assert_eq!(normalize_harness("generic"), "other");
    assert_eq!(harness_label("claude-code"), "Claude Code");
    let mut config = RoutingConfig::default();
    config.ensure_default();
    assert!(config.graphs.contains_key(&RouteId::default_route()));
    config
        .bindings
        .harness
        .insert("codex".into(), RouteId::default_route());
    let (graph, source) = config.graph_for_harness(Some("codex")).unwrap();
    assert_eq!(source, RouteSource::Harness);
    assert_eq!(graph.id, RouteId::default_route());
    let (_, source) = config.graph_for_harness(Some("pi")).unwrap();
    assert_eq!(source, RouteSource::Default);
}

fn backup() -> RouteGraph {
    serde_json::from_value(json!({
        "id": "backup",
        "name": "Backup",
        "revision": 2,
        "root": { "id": "b1", "kind": "pool", "select": "priority", "members": [
            { "id": "b2", "kind": "instance", "instance": "anthropic" },
            { "id": "b3", "kind": "instance", "instance": "openai" }
        ]}
    }))
    .unwrap()
}

fn referring(id: &str, target: &str) -> RouteGraph {
    let mut graph = RouteGraph::empty(rid(id), String::new());
    graph
        .root
        .members
        .push(Node::reference(nid("r1"), rid(target)));
    graph
}

#[test]
fn a_route_node_expands_the_graph_it_names_in_place() {
    let mut main = coding();
    let stage = main.find_mut(&nid("n6")).unwrap();
    *stage = {
        let mut node = Node::reference(nid("n6"), rid("backup"));
        node.when = Some(When::on(vec![ErrorClass::QuotaExhausted]));
        node
    };
    let graphs: BTreeMap<RouteId, RouteGraph> =
        [(rid("coding"), main.clone()), (rid("backup"), backup())].into();
    let compiled = CompiledGraph::compile_in(&main, &graphs, &[], None);
    let stage = compiled
        .node(compiled.index_of(&nid("n6")).unwrap())
        .unwrap();
    assert_eq!(stage.reference, Some(rid("backup")));
    assert!(
        stage.when.is_some(),
        "the reference keeps its own condition"
    );
    assert!(matches!(
        stage.kind,
        CKind::Pool {
            select: Select::Priority,
            ..
        }
    ));
    assert!(compiled.index_of(&nid("n6:b2")).is_some());
    assert!(compiled.instances().contains(&pid("anthropic")));
    assert!(compiled.duplicates().is_empty());

    // On its own, the same graph's reference takes nothing.
    let alone = CompiledGraph::compile(&main, &[], None);
    let stage = alone.node(alone.index_of(&nid("n6")).unwrap()).unwrap();
    assert!(matches!(stage.kind, CKind::Inert));

    let mut config = RoutingConfig::builtin();
    config.graphs.extend(graphs);
    let report = validate_config(&config, &dir());
    assert!(report.is_ok(), "{report:?}");
}

#[test]
fn references_that_loop_go_nowhere_or_vanish_are_refused() {
    let mut config = RoutingConfig::builtin();
    config.graphs.insert(rid("a"), referring("a", "b"));
    config.graphs.insert(rid("b"), referring("b", "a"));
    let report = validate_config(&config, &dir());
    assert!(
        report
            .errors
            .iter()
            .any(|i| i.code == IssueCode::ReferenceCycle),
        "{report:?}"
    );
    let a = config.graphs.get(&rid("a")).unwrap();
    let compiled = CompiledGraph::compile_in(a, &config.graphs, &[], None);
    let back = compiled.index_of(&nid("r1:r1")).unwrap();
    assert!(matches!(compiled.node(back).unwrap().kind, CKind::Inert));

    let mut config = RoutingConfig::builtin();
    config.graphs.insert(rid("a"), referring("a", "gone"));
    let report = validate_config(&config, &dir());
    assert!(
        report
            .errors
            .iter()
            .any(|i| i.code == IssueCode::UnknownReference && i.node == Some(nid("r1")))
    );

    // A graph another one refers to cannot be deleted.
    let mut config = RoutingConfig::builtin();
    config.graphs.insert(rid("backup"), backup());
    config.graphs.insert(rid("a"), referring("a", "backup"));
    let err = apply_config_op(&mut config, &Op::DeleteRoute { id: rid("backup") }).unwrap_err();
    assert!(matches!(err, OpError::RouteInUse { .. }), "{err:?}");

    // Too deep: a → b → c → d → e → f.
    let mut config = RoutingConfig::builtin();
    let chain = ["a", "b", "c", "d", "e", "f"];
    for pair in chain.windows(2) {
        config
            .graphs
            .insert(rid(pair[0]), referring(pair[0], pair[1]));
    }
    config.graphs.insert(rid("f"), backup_as("f"));
    let report = validate_config(&config, &dir());
    assert!(
        report
            .errors
            .iter()
            .any(|i| i.code == IssueCode::ReferencesTooDeep && i.route == Some(rid("a"))),
        "{report:?}"
    );
    assert!(
        report.errors.iter().all(|i| i.route != Some(rid("c"))),
        "{report:?}"
    );
}

fn backup_as(id: &str) -> RouteGraph {
    let mut graph = backup();
    graph.id = rid(id);
    graph
}

#[test]
fn a_route_node_takes_its_graph_through_edits_and_diffs() {
    let mut config = RoutingConfig::builtin();
    config.graphs.insert(rid("backup"), backup());
    config.graphs.insert(rid("coding"), coding());
    apply_config_op(
        &mut config,
        &Op::Add {
            route: Some(rid("coding")),
            parent: nid("n1"),
            index: None,
            node: Node::reference(NodeId::default(), rid("backup")),
        },
    )
    .unwrap();
    let before = config.clone();
    let added = config
        .graphs
        .get(&rid("coding"))
        .unwrap()
        .root
        .stages
        .last()
        .unwrap()
        .clone();
    assert_eq!(added.kind, NodeKind::Route);
    assert!(added.when.is_some(), "a new stage gets a condition");
    apply_config_op(
        &mut config,
        &Op::Update {
            route: Some(rid("coding")),
            node: added.id.clone(),
            set: NodePatch {
                route: Some(rid("default")),
                ..NodePatch::default()
            },
            clear: Vec::new(),
        },
    )
    .unwrap();
    let diff = diff_configs(&before, &config);
    let graph = diff.graphs.first().unwrap();
    assert_eq!(
        graph.changed.first().unwrap().fields,
        vec!["route".to_owned()]
    );
    assert!(
        config
            .graphs
            .get(&rid("coding"))
            .unwrap()
            .references()
            .contains(&rid("default"))
    );
}

#[test]
fn trace_words_are_their_wire_names() {
    for status in [
        TraceStatus::Running,
        TraceStatus::Ok,
        TraceStatus::Failed,
        TraceStatus::Rejected,
        TraceStatus::Unknown,
    ] {
        assert_eq!(
            serde_json::to_value(status).unwrap(),
            json!(status.as_str())
        );
    }
    for decision in [
        PoolDecision::Sticky,
        PoolDecision::Pinned,
        PoolDecision::Weighted,
        PoolDecision::Priority,
        PoolDecision::LeastBusy,
        PoolDecision::Quota,
        PoolDecision::Soonest,
        PoolDecision::Preferred,
        PoolDecision::Failover,
        PoolDecision::Unknown,
    ] {
        assert_eq!(
            serde_json::to_value(decision).unwrap(),
            json!(decision.as_str())
        );
    }
    for via in [FailoverVia::Pool, FailoverVia::Chain, FailoverVia::Unknown] {
        assert_eq!(serde_json::to_value(via).unwrap(), json!(via.as_str()));
    }
}
