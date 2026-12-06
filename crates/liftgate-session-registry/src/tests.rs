use super::*;

const NOW: u64 = 1_800_000_000_000;

fn keys(list: &[&str]) -> Vec<String> {
    list.iter().map(|k| (*k).to_owned()).collect()
}

/// Whether `path` holds sessions of an earlier version.
fn is_legacy_file(path: &std::path::Path) -> bool {
    liftgate_state_file::read_json_lenient::<StoredSessions>(path)
        .is_some_and(|stored| !stored.entries.is_empty())
}

#[test]
fn keys_find_their_session_and_new_keys_join_it() {
    let reg = SessionRegistry::in_memory();
    assert_eq!(
        reg.remember(None, &[], NOW, |_| {}),
        None,
        "no key, no session"
    );
    let id = reg
        .remember(None, &keys(&["sess:id:alpha"]), NOW, |s| {
            s.harness = Some("codex".into())
        })
        .unwrap();
    assert!(id.as_str().starts_with("ses_"));
    let again = reg
        .remember(None, &keys(&["resp:1", "sess:id:alpha"]), NOW + 5, |s| {
            s.turns += 1
        })
        .unwrap();
    assert_eq!(again, id);
    let record = reg.get(&id).unwrap();
    // Newest last: a key the request used again moves up with the new one.
    assert_eq!(record.aliases, ["resp:1", "sess:id:alpha"]);
    assert_eq!(record.turns, 1);
    assert_eq!(record.last_active_ms, NOW + 5);
    assert_eq!(
        reg.find(&keys(&["resp:1"]), NOW).map(|s| s.id),
        Some(id.clone())
    );

    // A key another session held moves to the session that uses it now.
    let other = reg
        .remember(None, &keys(&["sess:id:beta"]), NOW, |_| {})
        .unwrap();
    reg.remember(Some(&other), &keys(&["resp:1"]), NOW + 6, |_| {});
    assert_eq!(reg.get(&id).unwrap().aliases, ["sess:id:alpha"]);
    assert_eq!(reg.find(&keys(&["resp:1"]), NOW).map(|s| s.id), Some(other));
}

#[test]
fn aliases_sessions_and_graph_places_are_bounded() {
    let reg = SessionRegistry::in_memory();
    let id = reg.remember(None, &keys(&["k0"]), NOW, |_| {}).unwrap();
    for i in 1..(MAX_ALIASES + 10) {
        reg.remember(Some(&id), &[format!("k{i}")], NOW, |_| {});
    }
    let record = reg.get(&id).unwrap();
    assert_eq!(record.aliases.len(), MAX_ALIASES);
    assert!(
        reg.find(&keys(&["k0"]), NOW).is_none(),
        "the oldest alias went"
    );

    for i in 0..(MAX_SESSIONS + 5) {
        reg.remember(None, &[format!("s{i}")], NOW + i as u64, |_| {});
    }
    assert_eq!(reg.len(), MAX_SESSIONS);

    let mut record = SessionRecord::new(SessionId::generate(), NOW);
    for i in 0..(MAX_ROUTES_PER_SESSION + 3) {
        record.set_route(&format!("g{i}"), SessionRoute::default());
    }
    assert_eq!(record.routes.len(), MAX_ROUTES_PER_SESSION);
}

#[test]
fn sessions_persist_expire_and_import_earlier_pins() {
    let dir = std::env::temp_dir().join(format!("lg-sessions-{}", uuid::Uuid::new_v4()));
    let path = dir.join("session-affinity.json");
    std::fs::create_dir_all(&dir).unwrap();
    let opt = serde_json::to_value(OptimizationPolicy::optimized()).unwrap();
    let legacy = serde_json::json!({ "entries": [
        { "key": "sess:id:one", "provider_id": "openai", "optimization": opt, "updated_at_secs": NOW / 1000 },
        { "key": "resp:abc", "provider_id": "openai", "optimization": opt, "updated_at_secs": NOW / 1000 - 5 },
        { "key": "sess:id:old", "provider_id": "agy", "optimization": opt, "updated_at_secs": 1 }
    ]});
    std::fs::write(&path, legacy.to_string()).unwrap();
    assert!(is_legacy_file(&path));
    let reg = SessionRegistry::load(path.clone(), NOW);
    assert_eq!(
        reg.len(),
        2,
        "expired pins are dropped; every other pin is a session of its own"
    );
    let one = reg.find(&keys(&["sess:id:one"]), NOW).unwrap();
    let record = reg.find(&keys(&["resp:abc"]), NOW).unwrap();
    assert_ne!(one.id, record.id);
    assert_eq!(
        record.last.as_ref().map(|l| l.instance.as_str()),
        Some("openai")
    );
    let place = record.routes.get("default").unwrap();
    assert_eq!(
        place.bindings.get(&NodeId::root()).map(NodeId::as_str),
        Some("root.openai")
    );

    let (file, stored) = reg.take_dirty().unwrap();
    assert_eq!(file, path);
    liftgate_state_file::write_json_private(&file, &stored).unwrap();
    assert!(reg.take_dirty().is_none());
    let reloaded = SessionRegistry::load(path.clone(), NOW);
    assert_eq!(
        reloaded.find(&keys(&["sess:id:one"]), NOW).map(|s| s.id),
        Some(one.id.clone())
    );
    assert!(!is_legacy_file(&path));

    assert_eq!(reloaded.sweep(NOW + SESSION_TTL_MS + 1), 2);
    assert!(reloaded.is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_place_in_a_tuned_graph_ends_with_the_gateway() {
    assert!(
        NodeId::try_new(OVERLAY_ROUTE).is_err(),
        "no graph id can be the tuned graph's key"
    );
    let dir = std::env::temp_dir().join(format!("lg-sessions-{}", uuid::Uuid::new_v4()));
    let path = dir.join("session-affinity.json");
    std::fs::create_dir_all(&dir).unwrap();
    let reg = SessionRegistry::load(path.clone(), NOW);
    let id = reg
        .remember(None, &keys(&["sess:id:tuned"]), NOW, |s| {
            s.set_route("coding", SessionRoute::default());
            s.set_route(OVERLAY_ROUTE, SessionRoute::default());
        })
        .unwrap();
    let (file, stored) = reg.take_dirty().unwrap();
    liftgate_state_file::write_json_private(&file, &stored).unwrap();
    let routes = SessionRegistry::load(path, NOW).get(&id).unwrap().routes;
    assert!(routes.contains_key("coding"));
    assert!(!routes.contains_key(OVERLAY_ROUTE));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_key_still_in_use_is_never_pushed_out_by_new_ones() {
    let reg = SessionRegistry::in_memory();
    let id = reg
        .remember(None, &keys(&["sess:id:live"]), NOW, |_| {})
        .unwrap();
    // Every request brings the session's own key and a new response id.
    for i in 0..(MAX_ALIASES * 2) {
        reg.remember(
            None,
            &["sess:id:live".to_owned(), format!("resp:{i}")],
            NOW,
            |_| {},
        );
    }
    assert_eq!(
        reg.find(&keys(&["sess:id:live"]), NOW).map(|s| s.id),
        Some(id)
    );
}

#[test]
fn session_ids_parse_strictly() {
    assert!(SessionId::parse("ses_0123456789ab").is_some());
    assert!(SessionId::parse("ses_ABC123").is_none());
    assert!(SessionId::parse("sess_0123456789").is_none());
    assert!(SessionId::parse("ses_12").is_none());
}
