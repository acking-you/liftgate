use liftgate_route_graph::{Node, NodeId, Op, apply_config_op};
use liftgate_types::provider::ProviderId;

use super::*;

fn store() -> (RoutingStore, PathBuf) {
    let dir = std::env::temp_dir().join(format!("lg-routing-{}", uuid::Uuid::new_v4()));
    (RoutingStore::new(Some(dir.clone())), dir)
}

fn record(revision: u64) -> CommitRecord {
    CommitRecord {
        revision,
        at_ms: revision,
        author: Author::default(),
        message: None,
        routes: Vec::new(),
        bindings: false,
    }
}

#[test]
fn an_empty_directory_loads_the_builtin_default_graph() {
    let (store, dir) = store();
    let loaded = store.load().unwrap();
    assert_eq!(loaded.config, RoutingConfig::builtin());
    assert_eq!(loaded.revision, 0);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn commits_write_changed_graphs_revisions_bindings_and_the_log() {
    let (store, dir) = store();
    let before = RoutingConfig::builtin();
    let mut after = before.clone();
    let coding = RouteId::try_new("coding").unwrap();
    apply_config_op(
        &mut after,
        &Op::CreateRoute {
            id: coding.clone(),
            name: Some("Coding".into()),
            from: None,
            root: Some(Node::pool(
                NodeId::root(),
                vec![Node::instance(
                    NodeId::default(),
                    ProviderId::try_new("openai").unwrap(),
                )],
            )),
        },
    )
    .unwrap();
    apply_config_op(
        &mut after,
        &Op::BindHarness {
            harness: "codex".into(),
            route: Some(coding.clone()),
        },
    )
    .unwrap();
    after.graphs.get_mut(&coding).unwrap().revision = 1;
    store.commit(&before, &after, &record(1), &[]).unwrap();
    assert!(dir.join("graphs/coding.json").exists());
    assert!(
        !dir.join("graphs/default.json").exists(),
        "the untouched default stays built in"
    );
    assert!(dir.join("revisions/coding/1.json").exists());
    assert!(dir.join("bindings.json").exists());

    let loaded = store.load().unwrap();
    assert_eq!(loaded.config, after);
    assert_eq!(loaded.revision, 1);
    assert_eq!(loaded.history.len(), 1);
    assert_eq!(store.revisions(&coding).unwrap(), [1]);
    assert_eq!(
        store.revision(&coding, 1).unwrap(),
        after.graphs.get(&coding).cloned()
    );

    // Unbinding and deleting remove the files.
    let mut later = after.clone();
    apply_config_op(
        &mut later,
        &Op::BindHarness {
            harness: "codex".into(),
            route: None,
        },
    )
    .unwrap();
    apply_config_op(&mut later, &Op::DeleteRoute { id: coding.clone() }).unwrap();
    store
        .commit(&after, &later, &record(2), &loaded.history)
        .unwrap();
    assert!(!dir.join("graphs/coding.json").exists());
    assert!(!dir.join("bindings.json").exists());
    assert_eq!(store.load().unwrap().history.len(), 2);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_corrupt_or_misfiled_graph_is_reported_not_replaced() {
    let (store, dir) = store();
    fs::create_dir_all(dir.join("graphs")).unwrap();
    fs::write(dir.join("graphs/coding.json"), b"{ nope").unwrap();
    assert!(matches!(
        store.load(),
        Err(StoreError::File(StateFileError::Corrupt { .. }))
    ));
    assert_eq!(fs::read(dir.join("graphs/coding.json")).unwrap(), b"{ nope");

    let mut graph = RouteGraph::builtin_default();
    graph.id = RouteId::try_new("other").unwrap();
    fs::write(
        dir.join("graphs/coding.json"),
        serde_json::to_vec(&graph).unwrap(),
    )
    .unwrap();
    assert!(matches!(store.load(), Err(StoreError::Misfiled { .. })));
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn revisions_and_the_log_stay_bounded() {
    let (store, dir) = store();
    let mut before = RoutingConfig::builtin();
    let mut history = Vec::new();
    for revision in 1..=(MAX_REVISIONS as u64 + 5) {
        let mut after = before.clone();
        let graph = after.graphs.get_mut(&RouteId::default_route()).unwrap();
        graph.revision = revision;
        graph.name = format!("v{revision}");
        let rec = record(revision);
        store.commit(&before, &after, &rec, &history).unwrap();
        history.push(rec);
        before = after;
    }
    let kept = store.revisions(&RouteId::default_route()).unwrap();
    assert_eq!(kept.len(), MAX_REVISIONS);
    assert_eq!(kept.first(), Some(&(MAX_REVISIONS as u64 + 5)));
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn drafts_save_list_and_delete() {
    let (store, dir) = store();
    store
        .save_draft("cs_1", &serde_json::json!({ "id": "cs_1" }))
        .unwrap();
    let drafts: Vec<serde_json::Value> = store.drafts();
    assert_eq!(drafts.len(), 1);
    store.delete_draft("cs_1").unwrap();
    assert!(store.drafts::<serde_json::Value>().is_empty());
    let _ = fs::remove_dir_all(dir);
}
