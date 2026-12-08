use liftgate_route_graph::{
    Axis, ErrorClass, Fragment, Node, NodeId, NodeKind, Op, RouteSource, StaticDirectory,
    TraceStatus, When,
};
use liftgate_types::provider::ProviderId;

use super::*;

const NOW: u64 = 1_800_000_000_000;

fn pid(s: &str) -> ProviderId {
    ProviderId::try_new(s).unwrap()
}

fn rid(s: &str) -> RouteId {
    RouteId::try_new(s).unwrap()
}

fn dir() -> StaticDirectory {
    let mut dir = StaticDirectory::default()
        .with(pid("agy"), &["gemini-4-carbon-high"])
        .with(pid("agy-2"), &["gemini-4-carbon-high"])
        .with(pid("openai"), &["gpt-5.4"])
        .with(pid("anthropic"), &["claude-sonnet-4-6"]);
    dir.preferred = Some(pid("agy"));
    dir
}

fn keys(k: &str) -> Vec<String> {
    vec![k.to_owned()]
}

fn request(model: &str, key: &str, new_user_turn: bool) -> RouteRequest {
    RouteRequest {
        keys: keys(key),
        model: Some(model.to_owned()),
        new_user_turn,
        ..RouteRequest::default()
    }
}

/// Routes and succeeds at once; the instance it went to.
fn run(
    routing: &Routing,
    req: RouteRequest,
    now: u64,
) -> (ProviderId, Option<SessionId>, RouteSource) {
    let (routed, pick) = routing.route(req, &dir(), now).unwrap();
    let source = routed.graph.source;
    let outcome = routing.succeeded(routed, Some(10), now, None);
    (pick.instance, outcome.session, source)
}

/// Commits a config draft of \`ops\`.
fn commit_ops(routing: &Routing, ops: &[Op], apply: Apply) -> CommitOutcome {
    let cs = routing
        .open_changeset(Scope::Config, Author::default(), NOW)
        .unwrap();
    routing.apply(&cs.summary.id, ops, NOW, &dir()).unwrap();
    routing
        .commit(
            &cs.summary.id,
            &CommitOptions {
                message: None,
                apply,
                rebase: false,
                expect_version: None,
            },
            Author::default(),
            NOW,
            &dir(),
        )
        .unwrap()
}

/// chain[ pool(agy), quota → pool(anthropic, any → sonnet) ]
fn coding_root() -> Node {
    let mut fallback = Node::instance(NodeId::default(), pid("anthropic"));
    fallback
        .models
        .map
        .insert("*".into(), "claude-sonnet-4-6".into());
    let mut stage2 = Node::pool(NodeId::default(), vec![fallback]);
    stage2.when = Some(When::on(vec![ErrorClass::QuotaExhausted]));
    Node::chain(
        NodeId::default(),
        vec![
            Node::pool(
                NodeId::default(),
                vec![Node::instance(NodeId::default(), pid("agy"))],
            ),
            stage2,
        ],
    )
}

#[test]
fn the_default_graph_routes_by_model_and_sessions_stick() {
    let routing = Routing::in_memory(&dir(), NOW);
    let (instance, session, source) = run(&routing, request("gpt-5.4", "sess:id:a", true), NOW);
    assert_eq!(instance, pid("openai"));
    assert_eq!(source, RouteSource::Default);
    let session = session.unwrap();

    let (first, _, _) = run(
        &routing,
        request("gemini-4-carbon-high", "sess:id:b", true),
        NOW,
    );
    for _ in 0..10 {
        let (again, _, _) = run(
            &routing,
            request("gemini-4-carbon-high", "sess:id:b", false),
            NOW + 1,
        );
        assert_eq!(again, first);
    }
    let view = routing.session_view(&session, NOW).unwrap();
    assert_eq!(view.last.unwrap().instance, pid("openai"));
    assert_eq!(view.turns, 1);
    let traces = routing.traces(&TraceFilter::default());
    assert!(traces.iter().all(|t| t.result.status == TraceStatus::Ok));
    assert_eq!(traces.len(), 12);
}

#[test]
fn explicit_targets_win_and_unknown_routes_are_errors() {
    let routing = Routing::in_memory(&dir(), NOW);
    let (routed, pick) = routing
        .route(
            RouteRequest {
                target: Some((Target::Instance(pid("anthropic")), RouteSource::Path)),
                model: Some("gpt-5.4".into()),
                ..RouteRequest::default()
            },
            &dir(),
            NOW,
        )
        .unwrap();
    assert_eq!(pick.instance, pid("anthropic"));
    assert_eq!(routed.graph.id, "instance:anthropic");
    routing.gave_up(routed, Some(ErrorClass::Protocol), NOW);
    let missing = routing.route(
        RouteRequest {
            target: Some((Target::Route(rid("nope")), RouteSource::Header)),
            ..RouteRequest::default()
        },
        &dir(),
        NOW,
    );
    assert!(matches!(missing, Err(RouteError::UnknownRoute(_))));
}

#[test]
fn harness_bindings_commits_and_the_next_user_turn() {
    let routing = Routing::in_memory(&dir(), NOW);
    let (_, session, _) = run(
        &routing,
        request("gemini-4-carbon-high", "sess:id:codex", true),
        NOW,
    );
    assert!(session.is_some());
    let outcome = commit_ops(
        &routing,
        &[
            Op::CreateRoute {
                id: rid("coding"),
                name: Some("Coding".into()),
                from: None,
                root: Some(coding_root()),
            },
            Op::BindHarness {
                harness: "codex".into(),
                route: Some(rid("coding")),
            },
        ],
        Apply::NextUserTurn,
    );
    assert!(outcome.committed);
    assert_eq!(outcome.revision, 1);
    assert_eq!(routing.graph(&rid("coding")).unwrap().revision, 1);

    // The running session finishes its turn on the configuration it started with.
    let mid_turn = RouteRequest {
        harness: Some("codex".into()),
        ..request("gemini-4-carbon-high", "sess:id:codex", false)
    };
    let (_, _, source) = run(&routing, mid_turn, NOW + 1);
    assert_eq!(source, RouteSource::Default);
    // Its next user turn uses the harness's graph.
    let next_turn = RouteRequest {
        harness: Some("codex".into()),
        ..request("gemini-4-carbon-high", "sess:id:codex", true)
    };
    let (instance, _, source) = run(&routing, next_turn, NOW + 2);
    assert_eq!((instance, source), (pid("agy"), RouteSource::Harness));
    // A new session uses it at once.
    let fresh = RouteRequest {
        harness: Some("codex".into()),
        ..request("gemini-4-carbon-high", "sess:id:new", false)
    };
    assert_eq!(run(&routing, fresh, NOW + 3).2, RouteSource::Harness);

    // A commit that asks for it moves sessions at their next request.
    commit_ops(
        &routing,
        &[Op::BindHarness {
            harness: "codex".into(),
            route: None,
        }],
        Apply::NextRequest,
    );
    let mid_turn = RouteRequest {
        harness: Some("codex".into()),
        ..request("gemini-4-carbon-high", "sess:id:codex", false)
    };
    assert_eq!(run(&routing, mid_turn, NOW + 4).2, RouteSource::Default);
}

#[test]
fn concurrent_drafts_conflict_and_rebase_by_replaying_their_edits() {
    let routing = Routing::in_memory(&dir(), NOW);
    let a = routing
        .open_changeset(Scope::Config, Author::default(), NOW)
        .unwrap()
        .summary
        .id;
    let b = routing
        .open_changeset(Scope::Config, Author::default(), NOW)
        .unwrap()
        .summary
        .id;
    routing
        .apply(
            &a,
            &[Op::CreateRoute {
                id: rid("one"),
                name: None,
                from: Some(rid("default")),
                root: None,
            }],
            NOW,
            &dir(),
        )
        .unwrap();
    routing
        .apply(
            &b,
            &[Op::CreateRoute {
                id: rid("two"),
                name: None,
                from: Some(rid("default")),
                root: None,
            }],
            NOW,
            &dir(),
        )
        .unwrap();
    routing
        .commit(
            &a,
            &CommitOptions::default(),
            Author::default(),
            NOW,
            &dir(),
        )
        .unwrap();
    assert!(routing.diff(&b).unwrap().conflict.is_some());
    let refused = routing.commit(
        &b,
        &CommitOptions::default(),
        Author::default(),
        NOW,
        &dir(),
    );
    assert!(matches!(refused, Err(ManageError::Conflict(_))));
    // A batch taken back and applied again is replayed too.
    routing
        .apply(
            &b,
            &[Op::CreateRoute {
                id: rid("three"),
                name: None,
                from: Some(rid("default")),
                root: None,
            }],
            NOW,
            &dir(),
        )
        .unwrap();
    routing.step_back(&b, true, None, NOW, &dir()).unwrap();
    routing.step_back(&b, false, None, NOW, &dir()).unwrap();
    let rebased = routing
        .commit(
            &b,
            &CommitOptions {
                rebase: true,
                ..CommitOptions::default()
            },
            Author::default(),
            NOW,
            &dir(),
        )
        .unwrap();
    assert_eq!(rebased.revision, 2);
    let config = routing.config();
    assert!(
        ["one", "two", "three"]
            .iter()
            .all(|id| config.graphs.contains_key(&rid(id)))
    );
    assert_eq!(routing.history().len(), 2);
}

#[test]
fn invalid_drafts_are_not_committed_and_batches_are_all_or_nothing() {
    let routing = Routing::in_memory(&dir(), NOW);
    let cs = routing
        .open_changeset(Scope::Config, Author::default(), NOW)
        .unwrap()
        .summary
        .id;
    let view = routing
        .apply(
            &cs,
            &[
                Op::CreateRoute {
                    id: rid("x"),
                    name: None,
                    from: None,
                    root: None,
                },
                Op::Add {
                    route: Some(rid("x")),
                    parent: NodeId::root(),
                    index: None,
                    node: Node::instance(NodeId::default(), pid("ghost")),
                },
            ],
            NOW,
            &dir(),
        )
        .unwrap();
    assert!(!view.report.is_ok());
    assert!(matches!(
        routing.commit(
            &cs,
            &CommitOptions::default(),
            Author::default(),
            NOW,
            &dir()
        ),
        Err(ManageError::Invalid(_))
    ));
    // A batch whose second edit fails leaves the draft as it was.
    let before = routing.changeset(&cs).unwrap().summary.ops;
    let refused = routing.apply(
        &cs,
        &[
            Op::CreateRoute {
                id: rid("y"),
                name: None,
                from: None,
                root: None,
            },
            Op::Remove {
                route: Some(rid("y")),
                node: NodeId::root(),
            },
        ],
        NOW,
        &dir(),
    );
    assert!(matches!(refused, Err(ManageError::Op { index: 1, .. })));
    let after = routing.changeset(&cs).unwrap();
    assert_eq!(after.summary.ops, before);
    assert!(!after.config.unwrap().graphs.contains_key(&rid("y")));
    // Undo and redo.
    routing.step_back(&cs, true, None, NOW, &dir()).unwrap();
    assert!(
        !routing
            .changeset(&cs)
            .unwrap()
            .config
            .unwrap()
            .graphs
            .contains_key(&rid("x"))
    );
    routing.step_back(&cs, false, None, NOW, &dir()).unwrap();
    assert!(
        routing
            .changeset(&cs)
            .unwrap()
            .config
            .unwrap()
            .graphs
            .contains_key(&rid("x"))
    );
    routing.discard(&cs).unwrap();
    assert!(routing.changesets().is_empty());
}

#[test]
fn a_session_is_tuned_rebound_and_saved_as_a_graph() {
    let routing = Routing::in_memory(&dir(), NOW);
    let (first, session, _) = run(
        &routing,
        request("gemini-4-carbon-high", "sess:id:t", true),
        NOW,
    );
    let session = session.unwrap();

    // Rebind to the other account, at the next request.
    let other = if first == pid("agy") {
        pid("agy-2")
    } else {
        pid("agy")
    };
    let cs = routing
        .open_changeset(Scope::Session(session.clone()), Author::default(), NOW)
        .unwrap()
        .summary
        .id;
    routing
        .apply(
            &cs,
            &[Op::Rebind {
                instance: Some(other.clone()),
            }],
            NOW,
            &dir(),
        )
        .unwrap();
    routing
        .commit(
            &cs,
            &CommitOptions {
                apply: Apply::NextRequest,
                ..CommitOptions::default()
            },
            Author::default(),
            NOW,
            &dir(),
        )
        .unwrap();
    let (now_on, _, _) = run(
        &routing,
        request("gemini-4-carbon-high", "sess:id:t", false),
        NOW + 1,
    );
    assert_eq!(now_on, other);

    // Tune: add a fallback stage below the pool (paste vertical), from the next user turn.
    let cs = routing
        .open_changeset(Scope::Session(session.clone()), Author::default(), NOW)
        .unwrap();
    let draft_graph = cs.session.unwrap().graph;
    let fragment = Fragment::of(vec![{
        let mut n = Node::instance(NodeId::default(), pid("anthropic"));
        n.models.map.insert("*".into(), "claude-sonnet-4-6".into());
        n
    }]);
    routing
        .apply(
            &cs.summary.id,
            &[Op::Paste {
                route: None,
                fragment,
                at: Some(draft_graph.root.id.clone()),
                axis: Axis::Vertical,
                library: None,
            }],
            NOW,
            &dir(),
        )
        .unwrap();
    assert!(routing.diff(&cs.summary.id).unwrap().graph.is_some());
    routing
        .commit(
            &cs.summary.id,
            &CommitOptions::default(),
            Author::default(),
            NOW,
            &dir(),
        )
        .unwrap();
    let pending = routing
        .session_view(&session, NOW)
        .unwrap()
        .pending
        .unwrap();
    assert_eq!(pending.overlay, Some(true));
    let (routed, _) = routing
        .route(
            request("gemini-4-carbon-high", "sess:id:t", false),
            &dir(),
            NOW + 2,
        )
        .unwrap();
    assert_eq!(
        routed.graph.source,
        RouteSource::Default,
        "mid-turn: not yet"
    );
    routing.gave_up(routed, None, NOW + 2);
    let (routed, pick) = routing
        .route(
            request("gemini-4-carbon-high", "sess:id:t", true),
            &dir(),
            NOW + 3,
        )
        .unwrap();
    assert_eq!(routed.graph.source, RouteSource::Overlay);
    assert_eq!(
        pick.instance, other,
        "the overlay keeps the session's binding"
    );
    assert!(pick.can_fail_over);
    routing.succeeded(routed, Some(5), NOW + 3, None);

    // Save the tuned graph and move the session onto it.
    let cs = routing
        .open_changeset(Scope::Session(session.clone()), Author::default(), NOW)
        .unwrap()
        .summary
        .id;
    let saved = routing
        .save_as(
            &cs,
            &SaveAs {
                id: rid("tuned"),
                name: Some("Tuned".into()),
                switch_session: true,
                bind_harness: Some("pi".into()),
                message: None,
            },
            Author::default(),
            NOW,
            &dir(),
        )
        .unwrap();
    assert!(saved.committed);
    assert_eq!(
        routing.graph(&rid("tuned")).unwrap().root.kind,
        NodeKind::Chain
    );
    assert_eq!(
        routing.config().bindings.harness.get("pi"),
        Some(&rid("tuned"))
    );
    let (routed, _) = routing
        .route(
            request("gemini-4-carbon-high", "sess:id:t", true),
            &dir(),
            NOW + 4,
        )
        .unwrap();
    assert_eq!(
        (routed.graph.source, routed.graph.id.as_str()),
        (RouteSource::Session, "tuned")
    );
}

#[test]
fn session_commits_waiting_for_the_same_user_turn_add_up() {
    let routing = Routing::in_memory(&dir(), NOW);
    let (first, session, _) = run(
        &routing,
        request("gemini-4-carbon-high", "sess:id:q", true),
        NOW,
    );
    let session = session.unwrap();
    let other = if first == pid("agy") {
        pid("agy-2")
    } else {
        pid("agy")
    };
    // A fallback stage below the pool, from the next user turn.
    let cs = routing
        .open_changeset(Scope::Session(session.clone()), Author::default(), NOW)
        .unwrap();
    let root = cs.session.unwrap().graph.root.id;
    let fragment = Fragment::of(vec![{
        let mut n = Node::instance(NodeId::default(), pid("anthropic"));
        n.models.map.insert("*".into(), "claude-sonnet-4-6".into());
        n
    }]);
    routing
        .apply(
            &cs.summary.id,
            &[Op::Paste {
                route: None,
                fragment,
                at: Some(root),
                axis: Axis::Vertical,
                library: None,
            }],
            NOW,
            &dir(),
        )
        .unwrap();
    routing
        .commit(
            &cs.summary.id,
            &CommitOptions::default(),
            Author::default(),
            NOW,
            &dir(),
        )
        .unwrap();
    // Before that turn, a rebind, also from the next user turn: it starts from the tuned graph.
    let cs = routing
        .open_changeset(Scope::Session(session.clone()), Author::default(), NOW)
        .unwrap();
    assert_eq!(
        cs.session.as_ref().map(|s| s.graph.root.kind),
        Some(NodeKind::Chain)
    );
    routing
        .apply(
            &cs.summary.id,
            &[Op::Rebind {
                instance: Some(other.clone()),
            }],
            NOW,
            &dir(),
        )
        .unwrap();
    routing
        .commit(
            &cs.summary.id,
            &CommitOptions::default(),
            Author::default(),
            NOW,
            &dir(),
        )
        .unwrap();
    let (routed, pick) = routing
        .route(
            request("gemini-4-carbon-high", "sess:id:q", true),
            &dir(),
            NOW + 1,
        )
        .unwrap();
    assert_eq!(
        routed.graph.source,
        RouteSource::Overlay,
        "the tuning still came"
    );
    assert_eq!(pick.instance, other, "and so did the rebind");
}

#[test]
fn an_auxiliary_request_follows_its_session_without_changing_it() {
    let routing = Routing::in_memory(&dir(), NOW);
    let (first, session, _) = run(&routing, request("gpt-5.4", "sess:id:aux", true), NOW);
    assert_eq!(first, pid("openai"));
    let session = session.unwrap();
    // A rebind waits for the next user turn.
    let cs = routing
        .open_changeset(Scope::Session(session.clone()), Author::default(), NOW)
        .unwrap()
        .summary
        .id;
    routing
        .apply(
            &cs,
            &[Op::Rebind {
                instance: Some(pid("agy")),
            }],
            NOW,
            &dir(),
        )
        .unwrap();
    routing
        .commit(
            &cs,
            &CommitOptions::default(),
            Author::default(),
            NOW,
            &dir(),
        )
        .unwrap();
    // A title request for another model, carrying the session's key and ending in a user message.
    let mut title = request("gemini-4-carbon-high", "sess:id:aux", true);
    title.auxiliary = true;
    let (routed, pick) = routing.route(title, &dir(), NOW + 1).unwrap();
    assert!(!routed.new_user_turn);
    assert_ne!(
        pick.instance,
        pid("openai"),
        "it goes where its model is served"
    );
    routing.succeeded(routed, Some(5), NOW + 1, None);
    let view = routing.session_view(&session, NOW + 1).unwrap();
    assert!(
        view.pending.is_some(),
        "the rebind still waits for a user turn"
    );
    // The session's next real request keeps its member.
    let (next, _, _) = run(&routing, request("gpt-5.4", "sess:id:aux", false), NOW + 2);
    assert_eq!(next, pid("openai"));
}

#[test]
fn signing_in_again_lifts_a_sign_in_failure() {
    let mut directory = dir();
    let openai = directory
        .entries
        .iter()
        .position(|e| e.id == pid("openai"))
        .unwrap();
    directory.entries[openai].verified_ms = Some(NOW - 1_000);
    let routing = Routing::in_memory(&directory, NOW);
    routing.instances_changed(&directory);
    let (mut routed, _) = routing
        .route(request("gpt-5.4", "sess:id:key", true), &directory, NOW)
        .unwrap();
    let _ = routing.failed(&mut routed, ErrorClass::AuthFailed, None, NOW, &directory);
    routing.gave_up(routed, Some(ErrorClass::AuthFailed), NOW);
    let cooling = |routing: &Routing| {
        routing
            .cooldowns(NOW + 1)
            .iter()
            .any(|c| c.instance == pid("openai"))
    };
    assert!(cooling(&routing), "a refused key cools the instance");
    routing.instances_changed(&directory);
    assert!(cooling(&routing), "nothing changed: it stays out");
    // A new key passed its test.
    directory.entries[openai].verified_ms = Some(NOW + 10);
    routing.instances_changed(&directory);
    assert!(!cooling(&routing));
}

#[test]
fn a_commit_due_now_does_not_bring_a_later_one_waiting_for_the_user_turn() {
    let routing = Routing::in_memory(&dir(), NOW);
    let codex = |new_user_turn| RouteRequest {
        harness: Some("codex".into()),
        ..request("gemini-4-carbon-high", "sess:id:due", new_user_turn)
    };
    run(&routing, codex(true), NOW);
    commit_ops(
        &routing,
        &[Op::CreateRoute {
            id: rid("coding"),
            name: None,
            from: None,
            root: Some(coding_root()),
        }],
        Apply::NextRequest,
    );
    commit_ops(
        &routing,
        &[Op::BindHarness {
            harness: "codex".into(),
            route: Some(rid("coding")),
        }],
        Apply::NextUserTurn,
    );
    let (routed, _) = routing.route(codex(false), &dir(), NOW + 1).unwrap();
    assert_eq!(
        routed.revision, 1,
        "the immediate commit, not the one after it"
    );
    assert_eq!(routed.graph.id, "default");
    routing.gave_up(routed, None, NOW + 1);
    let (routed, _) = routing.route(codex(true), &dir(), NOW + 2).unwrap();
    assert_eq!((routed.revision, routed.graph.id.as_str()), (2, "coding"));
}

#[test]
fn a_session_keeps_its_configuration_until_its_user_turn_however_many_commits_come() {
    let routing = Routing::in_memory(&dir(), NOW);
    let codex = |new_user_turn| RouteRequest {
        harness: Some("codex".into()),
        ..request("gemini-4-carbon-high", "sess:id:long", new_user_turn)
    };
    run(&routing, codex(true), NOW);
    let create = |id: &str| Op::CreateRoute {
        id: rid(id),
        name: None,
        from: None,
        root: Some(coding_root()),
    };
    commit_ops(&routing, &[create("coding")], Apply::NextUserTurn);
    commit_ops(
        &routing,
        &[Op::BindHarness {
            harness: "codex".into(),
            route: Some(rid("coding")),
        }],
        Apply::NextUserTurn,
    );
    for i in 0..MAX_SNAPSHOTS {
        commit_ops(
            &routing,
            &[create(&format!("more{i}"))],
            Apply::NextUserTurn,
        );
    }
    let (routed, _) = routing.route(codex(false), &dir(), NOW + 1).unwrap();
    assert_eq!((routed.revision, routed.graph.id.as_str()), (0, "default"));
    routing.gave_up(routed, None, NOW + 1);
    let (routed, _) = routing.route(codex(true), &dir(), NOW + 2).unwrap();
    assert_eq!(routed.graph.id, "coding");
}

#[test]
fn a_commit_claims_its_draft_and_a_failed_one_lets_go() {
    let routing = Routing::in_memory(&dir(), NOW);
    let open = || {
        routing
            .open_changeset(Scope::Config, Author::default(), NOW)
            .unwrap()
            .summary
            .id
    };
    let create = |id: &str| Op::CreateRoute {
        id: rid(id),
        name: None,
        from: None,
        root: Some(coding_root()),
    };
    let (a, b) = (open(), open());
    routing.apply(&a, &[create("a")], NOW, &dir()).unwrap();
    routing.apply(&b, &[create("b")], NOW, &dir()).unwrap();
    routing
        .commit(
            &a,
            &CommitOptions::default(),
            Author::default(),
            NOW,
            &dir(),
        )
        .unwrap();
    // b is behind now: its commit fails, and the draft stays editable.
    assert!(matches!(
        routing.commit(
            &b,
            &CommitOptions::default(),
            Author::default(),
            NOW,
            &dir()
        ),
        Err(ManageError::Conflict(_))
    ));
    routing.apply(&b, &[create("c")], NOW, &dir()).unwrap();
    // While a commit runs, edits are refused rather than acknowledged and lost.
    if let Some(entry) = lock(&routing.changesets).get_mut(&b) {
        entry.committing = true;
    }
    assert!(matches!(
        routing.apply(&b, &[create("d")], NOW, &dir()),
        Err(ManageError::Committing)
    ));
    assert!(matches!(routing.discard(&b), Err(ManageError::Committing)));
    assert!(
        routing.validate(&b, &dir()).is_ok(),
        "reading it is no edit"
    );
}

#[test]
fn simulations_try_failures_without_touching_live_cooldowns() {
    let routing = Routing::in_memory(&dir(), NOW);
    let cs = routing
        .open_changeset(Scope::Config, Author::default(), NOW)
        .unwrap()
        .summary
        .id;
    routing
        .apply(
            &cs,
            &[Op::CreateRoute {
                id: rid("coding"),
                name: None,
                from: None,
                root: Some(coding_root()),
            }],
            NOW,
            &dir(),
        )
        .unwrap();
    let trace = routing
        .simulate(
            &cs,
            &SimulateInput {
                harness: None,
                model: Some("gemini-4-carbon-high".into()),
                session: None,
                route: Some(rid("coding")),
                failures: vec![SimulateFailure {
                    instance: pid("agy"),
                    error: ErrorClass::QuotaExhausted,
                }],
                seed: Some(3),
                new_user_turn: true,
            },
            &dir(),
            NOW,
        )
        .unwrap();
    assert_eq!(trace.result.status, TraceStatus::Ok);
    assert_eq!(trace.result.instance, Some(pid("anthropic")));
    assert_eq!(trace.result.model.as_deref(), Some("claude-sonnet-4-6"));
    assert!(
        routing.cooldowns(NOW).is_empty(),
        "the live cooldowns are untouched"
    );
}

#[test]
fn traces_by_instance_include_requests_that_moved_away_from_it() {
    let routing = Routing::in_memory(&dir(), NOW);
    commit_ops(
        &routing,
        &[Op::CreateRoute {
            id: rid("coding"),
            name: None,
            from: None,
            root: Some(coding_root()),
        }],
        Apply::NextUserTurn,
    );
    let (mut routed, pick) = routing
        .route(
            RouteRequest {
                target: Some((Target::Route(rid("coding")), RouteSource::Header)),
                ..request("gemini-4-carbon-high", "sess:id:moved", true)
            },
            &dir(),
            NOW,
        )
        .unwrap();
    assert_eq!(pick.instance, pid("agy"));
    let next = routing
        .failed(
            &mut routed,
            ErrorClass::QuotaExhausted,
            None,
            NOW + 5,
            &dir(),
        )
        .unwrap();
    assert_eq!(next.instance, pid("anthropic"));
    routing.succeeded(routed, Some(10), NOW + 6, None);

    let by = |instance: &str| {
        routing.traces(&TraceFilter {
            instance: Some(pid(instance)),
            ..TraceFilter::default()
        })
    };
    // The instance it moved away from and the one that served it both list the trace.
    assert_eq!(by("agy").len(), 1);
    assert_eq!(by("anthropic").len(), 1);
    assert_eq!(by("agy")[0].result.instance, Some(pid("anthropic")));
    assert!(by("openai").is_empty());
}

#[test]
fn failures_nothing_takes_over_cool_the_instance_and_fail_the_trace() {
    let routing = Routing::in_memory(&dir(), NOW);
    let (mut routed, pick) = routing
        .route(request("gpt-5.4", "sess:id:f", true), &dir(), NOW)
        .unwrap();
    assert!(!pick.can_fail_over);
    assert!(
        routing
            .failed(
                &mut routed,
                ErrorClass::QuotaExhausted,
                None,
                NOW + 5,
                &dir()
            )
            .is_none()
    );
    routing.gave_up(routed, Some(ErrorClass::QuotaExhausted), NOW + 5);
    assert_eq!(routing.cooldowns(NOW + 5).len(), 1);
    let trace = routing
        .traces(&TraceFilter::default())
        .into_iter()
        .next()
        .unwrap();
    assert_eq!(trace.result.status, TraceStatus::Failed);
    assert_eq!(trace.result.error, Some(ErrorClass::QuotaExhausted));
    // Failed attempts are counted by class and by instance, per graph.
    let stats = routing.failure_stats(Some("default"), NOW - 1);
    assert_eq!(stats.traces, 1);
    assert_eq!(stats.classes.get("quota_exhausted"), Some(&1));
    assert_eq!(
        stats
            .instances
            .get("openai")
            .and_then(|m| m.get("quota_exhausted")),
        Some(&1)
    );
    assert_eq!(routing.failure_stats(Some("coding"), 0).traces, 0);
    assert!(routing.clear_cooldowns(&pid("openai"), None, NOW + 6));
}

#[test]
fn a_keyless_request_is_remembered_once_it_has_a_key() {
    let routing = Routing::in_memory(&dir(), NOW);
    let (routed, _) = routing
        .route(
            RouteRequest {
                model: Some("gpt-5.4".into()),
                new_user_turn: true,
                ..RouteRequest::default()
            },
            &dir(),
            NOW,
        )
        .unwrap();
    let outcome = routing.succeeded(routed, Some(1), NOW, None);
    assert!(outcome.session.is_none());
    let remember = outcome.remember.unwrap();
    let session = routing.remember(&remember, &keys("conv:abc"), NOW).unwrap();
    assert_eq!(
        routing.sessions.find(&keys("conv:abc"), NOW).map(|s| s.id),
        Some(session)
    );
}

#[test]
fn the_configuration_and_drafts_survive_a_restart() {
    let root = std::env::temp_dir().join(format!("lg-routing-svc-{}", uuid::Uuid::new_v4()));
    {
        let routing = Routing::open(Some(&root), &dir(), NOW);
        commit_ops(
            &routing,
            &[Op::CreateRoute {
                id: rid("coding"),
                name: None,
                from: None,
                root: Some(coding_root()),
            }],
            Apply::NextUserTurn,
        );
        let cs = routing
            .open_changeset(Scope::Config, Author::default(), NOW)
            .unwrap()
            .summary
            .id;
        routing
            .apply(
                &cs,
                &[Op::SetDefault {
                    route: rid("coding"),
                }],
                NOW,
                &dir(),
            )
            .unwrap();
        run(&routing, request("gpt-5.4", "sess:id:keep", true), NOW);
        assert!(routing.flush_sessions().unwrap());
    }
    let routing = Routing::open(Some(&root), &dir(), NOW);
    assert_eq!(routing.revision(), 1);
    assert!(routing.graph(&rid("coding")).is_some());
    assert_eq!(routing.changesets().len(), 1, "the draft is still there");
    assert!(routing.sessions.find(&keys("sess:id:keep"), NOW).is_some());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn catalogs_list_models_with_their_instances_and_shares() {
    let routing = Routing::in_memory(&dir(), NOW);
    let catalog = routing.catalog(&RouteId::default_route(), &dir()).unwrap();
    let gemini = catalog
        .models
        .iter()
        .find(|m| m.id == "gemini-4-carbon-high")
        .unwrap();
    assert_eq!(gemini.served_by.len(), 2);
    assert!(
        gemini
            .served_by
            .iter()
            .all(|s| (s.share - 0.5).abs() < 1e-9)
    );
    let gpt = catalog.models.iter().find(|m| m.id == "gpt-5.4").unwrap();
    assert_eq!(gpt.served_by.len(), 1);
    assert!((gpt.served_by[0].share - 1.0).abs() < 1e-9);
    let overview = routing.overview(NOW);
    assert_eq!(overview.graphs.len(), 1);
    assert!(overview.graphs[0].automatic && overview.graphs[0].default);

    // A member that maps every model takes its share of each model the others list.
    commit_ops(
        &routing,
        &[Op::CreateRoute {
            id: rid("star"),
            name: None,
            from: None,
            root: Some(Node::pool(
                NodeId::root(),
                vec![
                    {
                        let mut agy =
                            Node::instance(NodeId::try_new("star.agy").unwrap(), pid("agy"));
                        agy.weight = Some(3);
                        agy
                    },
                    {
                        let mut any =
                            Node::instance(NodeId::try_new("star.any").unwrap(), pid("anthropic"));
                        any.models
                            .map
                            .insert("*".into(), "claude-sonnet-4-6".into());
                        any
                    },
                    Node::pool(
                        NodeId::try_new("grp").unwrap(),
                        vec![Node::instance(
                            NodeId::try_new("grp.openai").unwrap(),
                            pid("openai"),
                        )],
                    ),
                ],
            )),
        }],
        Apply::NextRequest,
    );
    let star = routing.catalog(&rid("star"), &dir()).unwrap();
    let gemini = star
        .models
        .iter()
        .find(|m| m.id == "gemini-4-carbon-high")
        .unwrap();
    let share = |instance: &str| {
        gemini
            .served_by
            .iter()
            .find(|s| s.instance == pid(instance))
            .map(|s| (s.share, s.served_as.clone()))
    };
    assert_eq!(share("agy").map(|s| s.0), Some(0.75));
    assert_eq!(
        share("anthropic"),
        Some((0.25, Some("claude-sonnet-4-6".to_owned())))
    );
    // A member of a nested pool gets its share of the stage, not of its pool.
    let gpt = star.models.iter().find(|m| m.id == "gpt-5.4").unwrap();
    let total: f64 = gpt.served_by.iter().map(|s| s.share).sum();
    assert!((total - 1.0).abs() < 1e-9, "{gpt:?}");
    assert!(
        gpt.served_by
            .iter()
            .any(|s| s.instance == pid("openai") && (s.share - 0.5).abs() < 1e-9)
    );
    assert_eq!(
        overview.harnesses.len(),
        liftgate_route_graph::HARNESSES.len()
    );
}

fn agent() -> Author {
    Author {
        kind: AuthorKind::Agent,
        session: None,
    }
}

fn person() -> Author {
    Author {
        kind: AuthorKind::Dashboard,
        session: None,
    }
}

#[test]
fn with_review_on_an_agents_commit_waits_for_a_person() {
    let routing = Routing::in_memory(&dir(), NOW);
    let events: std::sync::Arc<std::sync::Mutex<Vec<RoutingEvent>>> = std::sync::Arc::default();
    let sink = std::sync::Arc::clone(&events);
    routing.set_event_listener(std::sync::Arc::new(move |e: &RoutingEvent| {
        sink.lock().unwrap().push(e.clone());
    }));
    assert!(matches!(
        routing.set_settings(
            RoutingSettings {
                agent_commits: AgentCommits::Review,
                ..RoutingSettings::default()
            },
            &agent(),
            NOW
        ),
        Err(ManageError::PersonOnly)
    ));
    routing
        .set_settings(
            RoutingSettings {
                agent_commits: AgentCommits::Review,
                ..RoutingSettings::default()
            },
            &person(),
            NOW,
        )
        .unwrap();

    let cs = routing
        .open_changeset(Scope::Config, agent(), NOW)
        .unwrap()
        .summary
        .id;
    let create = Op::CreateRoute {
        id: rid("coding"),
        name: None,
        from: None,
        root: Some(coding_root()),
    };
    routing.apply(&cs, &[create], NOW, &dir()).unwrap();
    let outcome = routing
        .commit(
            &cs,
            &CommitOptions {
                message: Some("add coding".into()),
                ..CommitOptions::default()
            },
            agent(),
            NOW,
            &dir(),
        )
        .unwrap();
    assert!(!outcome.committed && outcome.awaiting_review);
    assert!(
        routing.graph(&rid("coding")).is_none(),
        "nothing changed yet"
    );
    let waiting = routing.changeset(&cs).unwrap().summary;
    assert_eq!(
        waiting.submitted.as_ref().unwrap().author.kind,
        AuthorKind::Agent
    );

    // A person commits it: the agent's message and name go with it.
    let done = routing
        .commit(&cs, &CommitOptions::default(), person(), NOW + 1, &dir())
        .unwrap();
    assert!(done.committed);
    let record = routing.history().into_iter().next().unwrap();
    assert_eq!(record.message.as_deref(), Some("add coding"));
    assert_eq!(record.proposed_by.unwrap().kind, AuthorKind::Agent);
    let seen = events.lock().unwrap();
    assert!(seen.iter().any(|e| matches!(
        e,
        RoutingEvent::Changeset {
            change: ChangesetChange::Submitted,
            ..
        }
    )));
    assert!(
        seen.iter()
            .any(|e| matches!(e, RoutingEvent::Committed { .. }))
    );
}

#[test]
fn editing_a_submitted_draft_takes_the_submission_back_and_versions_guard_edits() {
    let routing = Routing::in_memory(&dir(), NOW);
    routing
        .set_settings(
            RoutingSettings {
                agent_commits: AgentCommits::Review,
                ..RoutingSettings::default()
            },
            &person(),
            NOW,
        )
        .unwrap();
    let view = routing.open_changeset(Scope::Config, agent(), NOW).unwrap();
    let cs = view.summary.id;
    assert_eq!(view.summary.version, 1);
    let bind = Op::BindHarness {
        harness: "pi".into(),
        route: Some(RouteId::default_route()),
    };
    let stale = routing.apply_expecting(&cs, std::slice::from_ref(&bind), Some(7), NOW, &dir());
    assert!(matches!(
        stale,
        Err(ManageError::VersionMismatch {
            expected: 7,
            actual: 1
        })
    ));
    let edited = routing
        .apply_expecting(&cs, &[bind], Some(1), NOW, &dir())
        .unwrap();
    assert_eq!(edited.summary.version, 2);
    routing
        .commit(&cs, &CommitOptions::default(), agent(), NOW, &dir())
        .unwrap();
    assert!(routing.changeset(&cs).unwrap().summary.submitted.is_some());
    routing.step_back(&cs, true, None, NOW, &dir()).unwrap();
    assert!(routing.changeset(&cs).unwrap().summary.submitted.is_none());
}

#[test]
fn the_fragment_library_saves_pastes_by_name_and_deletes() {
    let routing = Routing::in_memory(&dir(), NOW);
    let fragment = Fragment::of(vec![Node::instance(NodeId::default(), pid("anthropic"))]);
    let bad = SavedFragment {
        name: "-bad".into(),
        description: String::new(),
        fragment: fragment.clone(),
        saved_ms: 0,
        author: person(),
        extra: std::collections::BTreeMap::new(),
    };
    assert!(matches!(
        routing.save_fragment(bad, NOW),
        Err(ManageError::Fragment(FragmentError::InvalidName))
    ));
    routing
        .save_fragment(
            SavedFragment {
                name: "claude-backup".into(),
                description: "Anthropic as a fallback".into(),
                fragment,
                saved_ms: 0,
                author: person(),
                extra: std::collections::BTreeMap::new(),
            },
            NOW,
        )
        .unwrap();
    assert_eq!(routing.fragments().len(), 1);
    let cs = routing
        .open_changeset(Scope::Config, person(), NOW)
        .unwrap()
        .summary
        .id;
    let paste = |name: &str| Op::Paste {
        route: Some(RouteId::default_route()),
        fragment: Fragment::default(),
        library: Some(name.to_owned()),
        at: None,
        axis: Axis::Vertical,
    };
    let missing = routing.apply(&cs, &[paste("nope")], NOW, &dir());
    assert!(matches!(missing, Err(ManageError::Op { index: 0, .. })));
    let view = routing
        .apply(&cs, &[paste("claude-backup")], NOW, &dir())
        .unwrap();
    let graph = view
        .config
        .unwrap()
        .graphs
        .get(&RouteId::default_route())
        .unwrap()
        .clone();
    assert_eq!(graph.root.kind, NodeKind::Chain);
    assert!(graph.root.instances().contains(&pid("anthropic")));
    assert!(routing.delete_fragment("claude-backup", NOW).unwrap());
    assert!(routing.fragments().is_empty());
}

#[test]
fn a_revision_is_put_back_through_a_draft_and_revisions_diff() {
    let root = std::env::temp_dir().join(format!("lg-routing-rev-{}", uuid::Uuid::new_v4()));
    let routing = Routing::open(Some(&root), &dir(), NOW);
    commit_ops(
        &routing,
        &[Op::CreateRoute {
            id: rid("coding"),
            name: Some("One".into()),
            from: None,
            root: Some(coding_root()),
        }],
        Apply::NextUserTurn,
    );
    commit_ops(
        &routing,
        &[Op::SetRoute {
            route: Some(rid("coding")),
            set: liftgate_route_graph::GraphPatch {
                name: Some("Two".into()),
                ..liftgate_route_graph::GraphPatch::default()
            },
            clear: Vec::new(),
        }],
        Apply::NextUserTurn,
    );
    assert_eq!(routing.graph(&rid("coding")).unwrap().revision, 2);
    let diff = routing.revision_diff(&rid("coding"), 1, None).unwrap();
    assert_eq!(diff.diff.unwrap().fields, vec!["name".to_owned()]);
    let draft = routing
        .open_at_revision(&rid("coding"), 1, person(), NOW, &dir())
        .unwrap();
    assert_eq!(
        draft
            .config
            .unwrap()
            .graphs
            .get(&rid("coding"))
            .unwrap()
            .name,
        "One"
    );
    assert!(matches!(
        routing.open_at_revision(&rid("coding"), 9, person(), NOW, &dir()),
        Err(ManageError::UnknownRevision { revision: 9, .. })
    ));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_tuned_graph_is_made_again_on_a_newer_base_and_noted_on_the_session() {
    let routing = Routing::in_memory(&dir(), NOW);
    let (_, session, _) = run(&routing, request("gpt-5.4", "sess:id:r", true), NOW);
    let session = session.unwrap();
    // Tune: add anthropic beside the default pool's members.
    let cs = routing
        .open_changeset(Scope::Session(session.clone()), agent(), NOW)
        .unwrap();
    let root = cs.session.unwrap().graph.root.id;
    routing
        .apply(
            &cs.summary.id,
            &[Op::Update {
                route: None,
                node: root,
                set: liftgate_route_graph::NodePatch {
                    label: Some("tuned".into()),
                    ..liftgate_route_graph::NodePatch::default()
                },
                clear: Vec::new(),
            }],
            NOW,
            &dir(),
        )
        .unwrap();
    routing
        .commit(
            &cs.summary.id,
            &CommitOptions {
                apply: Apply::NextRequest,
                message: Some("label it".into()),
                ..CommitOptions::default()
            },
            agent(),
            NOW,
            &dir(),
        )
        .unwrap();
    let view = routing.session_view(&session, NOW).unwrap();
    assert_eq!(view.overlay_base_revision, Some(0));
    assert_eq!(view.notes.first().unwrap().changes, vec![NoteKind::Tuned]);
    assert_eq!(
        view.notes.first().unwrap().message.as_deref(),
        Some("label it")
    );

    // The default graph moves on; the tuned copy is behind until it is made again.
    commit_ops(
        &routing,
        &[Op::SetRoute {
            route: Some(RouteId::default_route()),
            set: liftgate_route_graph::GraphPatch {
                name: Some("Everything".into()),
                ..liftgate_route_graph::GraphPatch::default()
            },
            clear: Vec::new(),
        }],
        Apply::NextUserTurn,
    );
    let view = routing.session_view(&session, NOW).unwrap();
    assert_eq!(view.overlay_base_live, Some(1));
    let cs = routing
        .open_changeset(Scope::Session(session.clone()), person(), NOW)
        .unwrap()
        .summary
        .id;
    let rebased = routing
        .apply(&cs, &[Op::RebaseOverlay], NOW, &dir())
        .unwrap();
    let graph = rebased.session.unwrap().graph;
    assert_eq!(graph.name, "Everything");
    assert_eq!(graph.root.label.as_deref(), Some("tuned"));
}

#[test]
fn a_model_with_a_fallback_stage_keeps_its_plain_menu_entry() {
    let routing = Routing::in_memory(&dir(), NOW);
    commit_ops(
        &routing,
        &[Op::CreateRoute {
            id: rid("coding"),
            name: None,
            from: None,
            root: Some(coding_root()),
        }],
        Apply::NextUserTurn,
    );
    let catalog = routing.catalog(&rid("coding"), &dir()).unwrap();
    // The stage below only takes the model over after a failure. The instances do not share
    // it, so the plain id stays listed (the entry that follows the chain) and nothing is
    // split into `model@instance`, which would pin an instance and skip the fallback.
    let carbon = catalog
        .models
        .iter()
        .find(|m| m.id == "gemini-4-carbon-high")
        .unwrap();
    assert!(carbon.listed);
    let served: Vec<(&str, bool)> = carbon
        .served_by
        .iter()
        .map(|s| (s.instance.as_str(), s.fallback))
        .collect();
    assert_eq!(served, [("agy", false), ("anthropic", true)]);
    assert_eq!(carbon.sharing(), [&pid("agy")]);
    assert!(catalog.models.iter().all(|m| !m.qualified));
}

#[test]
fn catalogs_split_shared_models_by_instance_and_list_model_groups_first() {
    let routing = Routing::in_memory(&dir(), NOW);
    let listed = |catalog: &GraphCatalog| -> Vec<String> {
        catalog
            .models
            .iter()
            .filter(|m| m.listed)
            .map(|m| m.id.clone())
            .collect()
    };
    // By default a model two instances serve is listed once per instance; the others as such.
    let catalog = routing.catalog(&RouteId::default_route(), &dir()).unwrap();
    assert_eq!(catalog.listing, liftgate_route_graph::ModelListing::Split);
    assert_eq!(
        listed(&catalog),
        [
            "gpt-5.4",
            "claude-sonnet-4-6",
            "gemini-4-carbon-high@agy",
            "gemini-4-carbon-high@agy-2"
        ]
    );
    let bare = catalog
        .models
        .iter()
        .find(|m| m.id == "gemini-4-carbon-high")
        .unwrap();
    assert!(!bare.listed, "still there for requests that name it");

    // A group of the shared model takes its place, first, with its weights as shares.
    let outcome = commit_ops(
        &routing,
        &[
            Op::SetModelGroup {
                route: Some(RouteId::default_route()),
                name: "gemini-4-carbon-high".to_owned(),
                group: serde_json::from_value(serde_json::json!({
                    "label": "Carbon", "members": [
                        { "instance": "agy", "weight": 1 },
                        { "instance": "agy-2", "weight": 3 }
                    ]
                }))
                .unwrap(),
            },
            Op::SetRoute {
                route: Some(RouteId::default_route()),
                set: liftgate_route_graph::GraphPatch {
                    listing: Some(liftgate_route_graph::ModelListing::Merged),
                    ..liftgate_route_graph::GraphPatch::default()
                },
                clear: Vec::new(),
            },
        ],
        Apply::NextRequest,
    );
    assert!(outcome.committed);
    let catalog = routing.catalog(&RouteId::default_route(), &dir()).unwrap();
    assert_eq!(
        listed(&catalog),
        ["gemini-4-carbon-high", "gpt-5.4", "claude-sonnet-4-6"]
    );
    let group = catalog.models.first().unwrap();
    assert!(group.group);
    assert_eq!(group.label.as_deref(), Some("Carbon"));
    let share = |instance: &str| {
        group
            .served_by
            .iter()
            .find(|s| s.instance == pid(instance))
            .map(|s| s.share)
    };
    assert_eq!(share("agy"), Some(0.25));
    assert_eq!(share("agy-2"), Some(0.75));
    // Requests for the group follow its weights.
    let mut on_agy_2 = 0;
    for i in 0..200 {
        let (instance, _, _) = run(
            &routing,
            request("gemini-4-carbon-high", &format!("sess:id:g{i}"), true),
            NOW,
        );
        if instance == pid("agy-2") {
            on_agy_2 += 1;
        }
    }
    assert!((120..180).contains(&on_agy_2), "{on_agy_2}");

    // Removing the group gives the name back; an unknown group is refused.
    commit_ops(
        &routing,
        &[Op::RemoveModelGroup {
            route: Some(RouteId::default_route()),
            name: "gemini-4-carbon-high".to_owned(),
        }],
        Apply::NextRequest,
    );
    let cs = routing
        .open_changeset(Scope::Config, Author::default(), NOW)
        .unwrap();
    assert!(
        routing
            .apply(
                &cs.summary.id,
                &[Op::RemoveModelGroup {
                    route: Some(RouteId::default_route()),
                    name: "gemini-4-carbon-high".to_owned(),
                }],
                NOW,
                &dir(),
            )
            .is_err()
    );
    let catalog = routing.catalog(&RouteId::default_route(), &dir()).unwrap();
    assert!(catalog.models.iter().all(|m| !m.group));
}
