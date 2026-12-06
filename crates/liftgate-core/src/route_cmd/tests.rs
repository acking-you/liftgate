use std::path::PathBuf;

use liftgate_route_graph::NodeKind;

use super::*;
use crate::cli::{RouteBindArgs, RouteIdArg, RouteIdStageArgs};

fn temp_state(tag: &str) -> (StatePaths, PathBuf) {
    let root = std::env::temp_dir().join(format!(
        "liftgate-route-cmd-{tag}-{}-{}",
        std::process::id(),
        unix_timestamp_ms()
    ));
    let paths = StatePaths::resolve(Some(root.clone())).expect("state paths");
    (paths, root)
}

fn add_args(id: &str, members: &[&str], fallbacks: &[&str]) -> RouteAddArgs {
    RouteAddArgs {
        id: id.to_owned(),
        members: members.iter().map(|m| (*m).to_owned()).collect(),
        fallbacks: fallbacks.iter().map(|m| (*m).to_owned()).collect(),
        select: "weighted".to_owned(),
        fallback_on: Vec::new(),
        cooldown: "auto".to_owned(),
        stick: "session".to_owned(),
        name: None,
        stage: StageArgs {
            commit: true,
            ..StageArgs::default()
        },
    }
}

#[test]
fn member_specs_take_instance_model_and_weight() {
    let (instance, model, weight) = parse_member_spec("agy").expect("bare instance");
    assert_eq!(instance.as_str(), "agy");
    assert!(model.is_none());
    assert_eq!(weight, 1);

    let (instance, model, weight) = parse_member_spec("openai:gpt-5.4=30").expect("full spec");
    assert_eq!(instance.as_str(), "openai");
    assert_eq!(model.as_ref().map(ModelId::as_str), Some("gpt-5.4"));
    assert_eq!(weight, 30);

    for bad in ["", "agy=0", "agy=abc", "agy:", "bad id=10"] {
        assert!(parse_member_spec(bad).is_err(), "{bad:?} must be refused");
    }
}

#[test]
fn route_ids_take_the_spec_prefix_in_any_case() {
    for raw in ["coding", "route:coding", " ROUTE:Coding "] {
        assert_eq!(
            parse_route_id(raw).map(|id| id.as_str().to_owned()).ok(),
            Some("coding".to_owned()),
            "{raw:?}"
        );
    }
}

#[test]
fn shortcut_graph_pools_members_and_chains_fallbacks() {
    let id = parse_route_id("coding").expect("id");
    let single =
        shortcut_graph(&id, &add_args("coding", &["agy=70", "codex=30"], &[])).expect("pool");
    assert_eq!(single.root.kind, NodeKind::Pool);
    assert_eq!(single.root.members.len(), 2);
    assert_eq!(
        single.root.failover.as_ref().map(|w| w.errors.clone()),
        Some(vec![ErrorClass::QuotaExhausted])
    );

    let mut args = add_args("coding", &["agy", "openai:gpt-5.4"], &["anthropic"]);
    args.fallback_on = vec!["quota_exhausted".to_owned(), "rate_limited".to_owned()];
    args.cooldown = "90".to_owned();
    let chained = shortcut_graph(&id, &args).expect("chain");
    assert_eq!(chained.root.kind, NodeKind::Chain);
    let [primary, fallback] = chained.root.stages.as_slice() else {
        panic!("two stages expected, got {:?}", chained.root.stages);
    };
    assert_eq!(primary.members.len(), 2);
    assert_eq!(
        primary
            .members
            .get(1)
            .and_then(|m| m.models.map.get("*"))
            .map(String::as_str),
        Some("gpt-5.4")
    );
    let when = fallback.when.as_ref().expect("fallback condition");
    assert_eq!(
        when.errors,
        vec![ErrorClass::QuotaExhausted, ErrorClass::RateLimited]
    );
    assert_eq!(when.cooldown, CooldownSpec::Secs(90));
    assert_eq!(fallback.select, Some(Select::Priority));

    let mut bad = add_args("coding", &["agy"], &[]);
    bad.select = "fastest".to_owned();
    assert!(matches!(
        shortcut_graph(&id, &bad),
        Err(CliError::UnknownSelect { .. })
    ));
    let mut bad = add_args("coding", &["agy"], &[]);
    bad.fallback_on = vec!["sometimes".to_owned()];
    assert!(matches!(
        shortcut_graph(&id, &bad),
        Err(CliError::UnknownErrorClass { .. })
    ));
}

#[tokio::test]
async fn offline_edits_go_through_changesets_into_the_local_store() {
    let (paths, root) = temp_state("offline");

    let added = execute_route_command(
        &paths,
        Some(RouteCommand::Add(Box::new(add_args(
            "coding",
            &["agy=70"],
            &["agy"],
        )))),
    )
    .await
    .expect("add");
    let RouteCommandOutcome::Staged(report) = added else {
        panic!("expected a staged edit, got {added:?}");
    };
    assert_eq!(report.source, RegistrySource::LocalFile);
    assert!(report.commit.as_ref().is_some_and(|c| c.committed));

    let shown = execute_route_command(
        &paths,
        Some(RouteCommand::Show(RouteShowArgs {
            id: Some("route:coding".to_owned()),
            revision: None,
        })),
    )
    .await
    .expect("show");
    let RouteCommandOutcome::Graph(graph) = shown else {
        panic!("expected a graph");
    };
    assert_eq!(graph.graph.root.kind, NodeKind::Chain);
    assert!(!graph.default);

    // Without --commit an edit waits in a draft; the next edit joins the same draft.
    let drafted = execute_route_command(
        &paths,
        Some(RouteCommand::Bind(RouteBindArgs {
            harness: "codex".to_owned(),
            id: "coding".to_owned(),
            stage: StageArgs::default(),
        })),
    )
    .await
    .expect("draft bind");
    let RouteCommandOutcome::Staged(draft) = drafted else {
        panic!("expected a staged draft");
    };
    assert!(draft.commit.is_none());
    assert!(draft.diff.is_some());
    let joined = execute_route_command(
        &paths,
        Some(RouteCommand::Bind(RouteBindArgs {
            harness: "opencode".to_owned(),
            id: "coding".to_owned(),
            stage: StageArgs::default(),
        })),
    )
    .await
    .expect("second draft edit");
    let RouteCommandOutcome::Staged(joined) = joined else {
        panic!("expected a staged draft");
    };
    assert_eq!(
        joined.changeset, draft.changeset,
        "edits gather in one draft"
    );
    let before = execute_route_command(&paths, Some(RouteCommand::List))
        .await
        .expect("list");
    let RouteCommandOutcome::Overview(before) = before else {
        panic!("expected the overview");
    };
    assert!(
        before
            .overview
            .harnesses
            .iter()
            .any(|h| h.id == "codex" && h.route.is_none()),
        "the draft must not apply before its commit"
    );
    assert_eq!(before.overview.changesets.len(), 1);

    let committed = execute_route_command(
        &paths,
        Some(RouteCommand::Commit(RouteCommitArgs {
            message: Some("codex on coding".to_owned()),
            ..RouteCommitArgs::default()
        })),
    )
    .await
    .expect("commit");
    assert!(matches!(committed, RouteCommandOutcome::Committed(_)));
    let after = execute_route_command(&paths, Some(RouteCommand::List))
        .await
        .expect("list");
    let RouteCommandOutcome::Overview(after) = after else {
        panic!("expected the overview");
    };
    assert!(
        after.overview.harnesses.iter().any(|h| {
            h.id == "codex" && h.route.as_ref().map(RouteId::as_str) == Some("coding")
        })
    );
    assert!(after.overview.changesets.is_empty());

    // A bound graph cannot be deleted; the history keeps every commit.
    let refused = execute_route_command(
        &paths,
        Some(RouteCommand::Remove(RouteIdStageArgs {
            id: "coding".to_owned(),
            stage: StageArgs {
                commit: true,
                ..StageArgs::default()
            },
        })),
    )
    .await;
    assert!(
        matches!(refused, Err(CliError::RoutingChange { .. })),
        "{refused:?}"
    );
    let history = execute_route_command(&paths, Some(RouteCommand::History))
        .await
        .expect("history");
    let RouteCommandOutcome::History(history) = history else {
        panic!("expected the history");
    };
    assert_eq!(history.commits.len(), 2);
    let revisions = execute_route_command(
        &paths,
        Some(RouteCommand::Revisions(RouteIdArg {
            id: "coding".to_owned(),
        })),
    )
    .await
    .expect("revisions");
    assert!(matches!(revisions, RouteCommandOutcome::Revisions(r) if !r.revisions.is_empty()));

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn sessions_need_a_running_gateway() {
    let (paths, root) = temp_state("sessions");
    let listed = execute_session_command(&paths, None).await;
    assert!(
        matches!(listed, Err(CliError::RoutingNeedsGateway { .. })),
        "{listed:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn fragments_settings_comparisons_and_graph_members_work_offline() {
    use crate::cli::{
        FragmentArgs, FragmentNameArg, FragmentPasteArgs, FragmentSaveArgs, RouteCompareArgs,
        RouteSettingsArgs,
    };

    let (paths, root) = temp_state("library");
    execute_route_command(
        &paths,
        Some(RouteCommand::Add(Box::new(add_args(
            "backup",
            &["agy"],
            &[],
        )))),
    )
    .await
    .expect("backup graph");
    // A member may be another graph.
    let added = execute_route_command(
        &paths,
        Some(RouteCommand::Add(Box::new(add_args(
            "coding",
            &["agy=70"],
            &["route:backup"],
        )))),
    )
    .await
    .expect("graph member");
    let RouteCommandOutcome::Staged(report) = added else {
        panic!("expected a staged edit, got {added:?}");
    };
    assert!(report.commit.as_ref().is_some_and(|c| c.committed));
    let link = RoutingLink::connect(&paths).await.expect("link");
    let coding = link
        .graph(&parse_route_id("coding").unwrap())
        .await
        .unwrap();
    assert!(
        coding
            .references()
            .contains(&parse_route_id("backup").unwrap())
    );

    let saved = execute_route_command(
        &paths,
        Some(RouteCommand::Fragment(FragmentArgs {
            action: Some(FragmentCommand::Save(FragmentSaveArgs {
                name: "primary-pool".to_owned(),
                from: Some("coding".to_owned()),
                node: vec!["primary".to_owned()],
                file: None,
                description: Some("the primary pool".to_owned()),
            })),
        })),
    )
    .await
    .expect("save fragment");
    assert!(matches!(saved, RouteCommandOutcome::Done(_)), "{saved:?}");
    let listed = execute_route_command(
        &paths,
        Some(RouteCommand::Fragment(FragmentArgs { action: None })),
    )
    .await
    .expect("list fragments");
    let RouteCommandOutcome::Fragments(list) = listed else {
        panic!("expected fragments");
    };
    assert_eq!(list.fragments.len(), 1);
    let pasted = execute_route_command(
        &paths,
        Some(RouteCommand::Fragment(FragmentArgs {
            action: Some(FragmentCommand::Paste(FragmentPasteArgs {
                name: "primary-pool".to_owned(),
                route: "backup".to_owned(),
                at: None,
                axis: "vertical".to_owned(),
                stage: StageArgs {
                    commit: true,
                    ..StageArgs::default()
                },
            })),
        })),
    )
    .await
    .expect("paste fragment");
    assert!(
        matches!(pasted, RouteCommandOutcome::Staged(_)),
        "{pasted:?}"
    );
    // Each command reads the store afresh; so does this look.
    let link = RoutingLink::connect(&paths).await.expect("link");
    let backup = link
        .graph(&parse_route_id("backup").unwrap())
        .await
        .unwrap();
    assert_eq!(
        backup.root.kind,
        NodeKind::Chain,
        "pasted below as a new stage"
    );
    let compared = execute_route_command(
        &paths,
        Some(RouteCommand::Compare(RouteCompareArgs {
            id: "backup".to_owned(),
            from: 1,
            to: None,
        })),
    )
    .await
    .expect("compare");
    let RouteCommandOutcome::Compare(report) = compared else {
        panic!("expected a comparison");
    };
    assert!(report.diff.diff.is_some());
    let removed = execute_route_command(
        &paths,
        Some(RouteCommand::Fragment(FragmentArgs {
            action: Some(FragmentCommand::Remove(FragmentNameArg {
                name: "primary-pool".to_owned(),
            })),
        })),
    )
    .await
    .expect("remove fragment");
    assert!(matches!(removed, RouteCommandOutcome::Done(_)));

    let settings = execute_route_command(
        &paths,
        Some(RouteCommand::Settings(RouteSettingsArgs {
            agent_commits: Some("review".to_owned()),
        })),
    )
    .await
    .expect("settings");
    let RouteCommandOutcome::Settings(settings) = settings else {
        panic!("expected settings");
    };
    assert!(settings.agent_commits.needs_review());
    let bad = execute_route_command(
        &paths,
        Some(RouteCommand::Settings(RouteSettingsArgs {
            agent_commits: Some("sometimes".to_owned()),
        })),
    )
    .await;
    assert!(matches!(bad, Err(CliError::UnknownAgentCommits { .. })));
    let _ = std::fs::remove_dir_all(&root);
}
