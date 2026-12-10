use std::path::PathBuf;

use serde_json::{Value, json};

use super::models::{Written, merge_models};
use super::*;

struct Fixture {
    root: PathBuf,
    native: PathBuf,
    state: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("lg-workbuddy-home-{}", uuid::Uuid::new_v4()));
        let native = root.join("native");
        let state = root.join("state");
        fs::create_dir_all(&native).unwrap();
        Self {
            root,
            native,
            state,
        }
    }

    fn spec<'a>(&'a self, build: Build, endpoint: &'a str) -> HomeSpec<'a> {
        HomeSpec {
            state_root: &self.state,
            build,
            native_home: &self.native,
            endpoint,
        }
    }

    fn prepare(&self, build: Build, endpoint: &str) -> ManagedHome {
        prepare(&self.spec(build, endpoint)).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

const GATEWAY: &str = "http://127.0.0.1:9999";
const URL: &str = "http://127.0.0.1:9999/l/workbuddy/labc/v1";
const NEXT_URL: &str = "http://127.0.0.1:9999/l/workbuddy/ldef/v1";

fn model(id: &str) -> CatalogModel {
    CatalogModel {
        id: id.to_owned(),
        name: format!("{id} name"),
        context_window: 400_000,
        default_context: 0,
        max_output_tokens: 128_000,
        supports_images: true,
        efforts: vec!["low".to_owned(), "medium".to_owned(), "high".to_owned()],
        default_effort: Some("high".to_owned()),
    }
}

fn sync<'a>(url: &'a str, models: &'a [CatalogModel]) -> ModelsSync<'a> {
    ModelsSync {
        url,
        api_key: "gateway-key",
        models,
    }
}

fn merge(existing: Option<&Value>, sync: &ModelsSync<'_>, last: &Written) -> (Value, Written) {
    merge_models(existing, sync, last).unwrap()
}

fn entries(file: &Value) -> &Vec<Value> {
    match file {
        Value::Array(entries) => entries,
        other => other["models"].as_array().unwrap(),
    }
}

fn find<'a>(file: &'a Value, id: &str) -> &'a Value {
    entries(file)
        .iter()
        .find(|entry| entry["id"] == id)
        .unwrap_or_else(|| panic!("{id} missing from {file}"))
}

#[test]
fn one_home_per_build_native_home_and_endpoint_and_the_same_one_every_launch() {
    let fx = Fixture::new();
    let first = fx.prepare(Build::China, GATEWAY);
    let again = fx.prepare(Build::China, GATEWAY);
    assert_eq!(first, again);
    assert_eq!(
        first.home,
        home_path(&fx.spec(Build::China, GATEWAY)).unwrap()
    );
    assert!(
        first
            .home
            .starts_with(dunce::canonicalize(&fx.state).unwrap().join("workbuddy"))
    );
    let id = first.home.file_name().unwrap().to_str().unwrap();
    assert_eq!(id.len(), 32);
    assert!(id.bytes().all(|b| b.is_ascii_hexdigit()));

    assert_ne!(fx.prepare(Build::International, GATEWAY), first);
    assert_ne!(
        fx.prepare(Build::China, "http://127.0.0.1:9999/p/route:team"),
        first
    );
    let other_native = fx.root.join("other-native");
    fs::create_dir_all(&other_native).unwrap();
    let elsewhere = prepare(&HomeSpec {
        native_home: &other_native,
        ..fx.spec(Build::China, GATEWAY)
    })
    .unwrap();
    assert_ne!(elsewhere.home, first.home);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(&first.home).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
    }
}

#[test]
fn history_and_assets_link_into_the_native_home_without_writing_there() {
    let fx = Fixture::new();
    for dir in ["projects", "file-history", "agents"] {
        fs::create_dir_all(fx.native.join(dir)).unwrap();
    }
    fs::write(fx.native.join("CODEBUDDY.md"), "instructions").unwrap();
    fs::write(
        fx.native.join("settings.json"),
        "{\"env\":{\"KEY\":\"secret\"}}",
    )
    .unwrap();
    fs::write(fx.native.join("models.json"), "[]").unwrap();
    let before = native_listing(&fx.native);

    let home = fx.prepare(Build::China, GATEWAY);
    for name in ["projects", "file-history", "agents", "CODEBUDDY.md"] {
        let link = home.home.join(name);
        assert!(
            fs::symlink_metadata(&link).unwrap().is_symlink(),
            "{name} is not a link"
        );
        assert_eq!(
            dunce::canonicalize(&link).unwrap(),
            dunce::canonicalize(fx.native.join(name)).unwrap()
        );
    }
    // Missing in the native home: neither linked nor created there.
    for name in ["plans", "blobs", "plugins", "skills", "commands"] {
        assert!(
            fs::symlink_metadata(home.home.join(name)).is_err(),
            "{name}"
        );
    }
    // Settings and models are the home's own, never copied.
    assert!(!home.home.join("settings.json").exists());
    assert!(!home.home.join("models.json").exists());
    assert_eq!(native_listing(&fx.native), before);

    // A session WorkBuddy writes through the link lands in the native history.
    fs::write(home.home.join("projects").join("s.jsonl"), "{}").unwrap();
    assert!(fx.native.join("projects").join("s.jsonl").is_file());
}

#[test]
fn links_follow_the_native_home_and_own_entries_are_kept() {
    let fx = Fixture::new();
    let home = fx.prepare(Build::China, GATEWAY);
    // WorkBuddy made its own `plans` before the native home had one.
    fs::create_dir_all(home.home.join("plans")).unwrap();
    fs::write(home.home.join("plans").join("p.md"), "mine").unwrap();
    fs::create_dir_all(fx.native.join("plans")).unwrap();
    fs::create_dir_all(fx.native.join("blobs")).unwrap();
    fx.prepare(Build::China, GATEWAY);
    assert!(
        !fs::symlink_metadata(home.home.join("plans"))
            .unwrap()
            .is_symlink()
    );
    assert!(home.home.join("plans").join("p.md").is_file());
    assert!(
        fs::symlink_metadata(home.home.join("blobs"))
            .unwrap()
            .is_symlink()
    );

    // A link whose target is gone is removed.
    fs::remove_dir_all(fx.native.join("blobs")).unwrap();
    fx.prepare(Build::China, GATEWAY);
    assert!(fs::symlink_metadata(home.home.join("blobs")).is_err());
}

#[cfg(unix)]
#[test]
fn a_redirected_home_is_refused() {
    let fx = Fixture::new();
    let elsewhere = fx.root.join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    fs::create_dir_all(&fx.state).unwrap();
    std::os::unix::fs::symlink(&elsewhere, fx.state.join("workbuddy")).unwrap();
    assert!(matches!(
        prepare(&fx.spec(Build::China, GATEWAY)),
        Err(WorkBuddyHomeError::RedirectedHome { .. })
    ));
}

fn native_listing(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|entry| {
            let path = entry.path();
            let bytes = if path.is_file() {
                fs::read(&path).unwrap()
            } else {
                Vec::new()
            };
            (entry.file_name().to_string_lossy().into_owned(), bytes)
        })
        .collect();
    out.sort();
    out
}

#[test]
fn a_new_file_lists_every_model_as_a_responses_entry() {
    let models = [model("gpt-5"), model("gpt-5@team")];
    let (file, written) = merge(None, &sync(URL, &models), &Written::default());
    assert_eq!(entries(&file).len(), 2);
    let entry = find(&file, "gpt-5@team");
    assert_eq!(
        *entry,
        json!({
            "id": "gpt-5@team",
            "name": "gpt-5@team name",
            "vendor": "liftgate",
            "api": "openai-responses",
            "url": URL,
            "apiKey": "gateway-key",
            "maxInputTokens": 400_000,
            "maxOutputTokens": 128_000,
            "contextWindow": { "supportedLengths": [200_000, 400_000], "defaultLength": 400_000 },
            "supportsToolCall": true,
            "supportsImages": true,
            "supportsReasoning": true,
            "reasoning": {
                "supportedEfforts": ["low", "medium", "high"],
                "canDisableThinking": false,
                "defaultEffort": "high"
            }
        })
    );
    assert_eq!(written.models.len(), 2);
}

#[test]
fn a_session_window_below_the_whole_one_starts_sessions_there() {
    let mut big = model("gemini");
    big.context_window = 1_000_000;
    big.default_context = 500_000;
    big.efforts.clear();
    big.default_effort = None;
    let (file, _) = merge(None, &sync(URL, &[big]), &Written::default());
    let entry = find(&file, "gemini");
    assert_eq!(
        entry["contextWindow"]["supportedLengths"],
        json!([500_000, 1_000_000])
    );
    assert_eq!(entry["contextWindow"]["defaultLength"], 500_000);
    assert_eq!(entry["maxInputTokens"], 1_000_000);
    assert_eq!(entry["supportsReasoning"], false);
    assert!(entry.get("reasoning").is_none());
}

#[test]
fn foreign_entries_and_unknown_keys_are_untouched_in_both_file_shapes() {
    let foreign = json!({
        "id": "local-qwen", "name": "Qwen", "vendor": "Custom",
        "url": "http://127.0.0.1:11434/v1", "apiKey": "${OLLAMA_KEY}", "extra": [1, 2]
    });
    let other_vendor = json!({ "id": "x", "vendor": "magpie", "url": "http://h/l/workbuddy/q/v1" });
    let ours_before = json!({
        "id": "gpt-5", "vendor": "liftgate", "url": URL, "apiKey": "old",
        "useCustomProtocol": true, "userTag": "kept"
    });
    let models = [model("gpt-5"), model("local-qwen")];
    let shapes = [
        json!([foreign, ours_before, other_vendor]),
        json!({
            "models": [foreign, ours_before, other_vendor],
            "availableModels": ["local-qwen", "gpt-5", "builtin"],
            "unknownTop": true
        }),
    ];
    for existing in shapes {
        let (file, _) = merge(
            Some(&existing),
            &sync(NEXT_URL, &models),
            &Written::default(),
        );
        assert_eq!(
            existing.is_array(),
            file.is_array(),
            "shape changed: {file}"
        );
        let list = entries(&file);
        assert_eq!(list.len(), 3, "{file}");
        assert_eq!(list[0], foreign);
        assert_eq!(list[2], other_vendor);
        let ours = &list[1];
        assert_eq!(ours["id"], "gpt-5");
        assert_eq!(ours["url"], NEXT_URL);
        assert_eq!(ours["apiKey"], "gateway-key");
        assert_eq!(ours["userTag"], "kept");
        assert!(ours.get("useCustomProtocol").is_none());
        // `local-qwen` is the user's own entry: Liftgate's model of that id is left out.
        assert_eq!(
            list.iter().filter(|e| e["id"] == "local-qwen").count(),
            1,
            "{file}"
        );
        if let Some(top) = file.as_object() {
            assert_eq!(top["unknownTop"], true);
            assert_eq!(
                top["availableModels"],
                json!(["local-qwen", "gpt-5", "builtin"])
            );
        }
    }
}

#[test]
fn models_the_catalog_dropped_leave_the_file_and_the_picker() {
    let existing = json!({
        "models": [
            { "id": "old", "vendor": "liftgate", "url": URL },
            { "id": "gpt-5", "vendor": "liftgate", "url": URL }
        ],
        "availableModels": ["builtin", "old", "gpt-5"]
    });
    let models = [model("gpt-5"), model("new")];
    let (file, written) = merge(Some(&existing), &sync(URL, &models), &Written::default());
    let ids: Vec<_> = entries(&file).iter().map(|e| e["id"].clone()).collect();
    assert_eq!(ids, [json!("gpt-5"), json!("new")]);
    assert_eq!(file["availableModels"], json!(["builtin", "gpt-5", "new"]));
    assert!(written.models.contains_key("new") && !written.models.contains_key("old"));
}

#[test]
fn the_users_edits_on_liftgates_entries_survive_a_sync() {
    let models = [model("gpt-5")];
    let (first, written) = merge(None, &sync(URL, &models), &Written::default());

    // The user disables the model, types an output limit and picks an effort.
    let mut edited = first.clone();
    let entry = edited["models"][0].as_object_mut().unwrap();
    entry.insert("disabled".to_owned(), json!(true));
    entry.insert("maxOutputTokens".to_owned(), json!(8_000));
    entry["reasoning"]["defaultEffort"] = json!("low");

    let mut next = model("gpt-5");
    next.max_output_tokens = 64_000;
    next.default_effort = Some("medium".to_owned());
    let (synced, rewritten) = merge(Some(&edited), &sync(NEXT_URL, &[next.clone()]), &written);
    let entry = find(&synced, "gpt-5");
    assert_eq!(entry["disabled"], true);
    assert_eq!(entry["maxOutputTokens"], 8_000);
    assert_eq!(entry["reasoning"]["defaultEffort"], "low");
    assert_eq!(entry["url"], NEXT_URL);
    // Kept on the next sync too.
    let (again, _) = merge(Some(&synced), &sync(NEXT_URL, &[next.clone()]), &rewritten);
    assert_eq!(again, synced);

    // Values the user left alone follow the catalog.
    let (untouched, _) = merge(Some(&first), &sync(URL, &[next]), &written);
    let entry = find(&untouched, "gpt-5");
    assert_eq!(entry["maxOutputTokens"], 64_000);
    assert_eq!(entry["reasoning"]["defaultEffort"], "medium");
}

#[test]
fn an_effort_the_model_no_longer_takes_falls_back_to_the_catalogs() {
    let models = [model("gpt-5")];
    let (mut file, written) = merge(None, &sync(URL, &models), &Written::default());
    file["models"][0]["reasoning"]["defaultEffort"] = json!("xhigh");
    let (synced, _) = merge(Some(&file), &sync(URL, &models), &written);
    assert_eq!(find(&synced, "gpt-5")["reasoning"]["defaultEffort"], "high");
}

#[test]
fn workbuddys_custom_resave_is_recognised_and_keeps_the_users_values() {
    // WorkBuddy saved an edited entry again as `Custom`, encrypting its key.
    let resaved = json!([
        { "id": "gpt-5", "vendor": "liftgate", "url": URL, "apiKey": "gateway-key" },
        {
            "id": "gpt-5", "name": "Mine", "vendor": "Custom", "url": URL,
            "apiKey": "enc:AAAA", "maxOutputTokens": 4_000,
            "reasoning": { "defaultEffort": "low" }
        },
        { "id": "elsewhere", "vendor": "Custom", "url": "http://elsewhere/v1", "apiKey": "gateway-key" }
    ]);
    let models = [model("gpt-5")];
    let (file, _) = merge(
        Some(&resaved),
        &sync(NEXT_URL, &models),
        &Written::default(),
    );
    let list = entries(&file);
    // One entry for `gpt-5`; the entry on another endpoint stays, though it holds the key.
    assert_eq!(list.len(), 2, "{file}");
    assert_eq!(find(&file, "elsewhere")["url"], "http://elsewhere/v1");
    let entry = find(&file, "gpt-5");
    assert_eq!(entry["vendor"], "Custom");
    assert_eq!(entry["name"], "gpt-5 name");
    assert_eq!(entry["apiKey"], "gateway-key");
    assert_eq!(entry["api"], "openai-responses");
    assert_eq!(entry["url"], NEXT_URL);
    assert_eq!(entry["maxOutputTokens"], 4_000);
    assert_eq!(entry["reasoning"]["defaultEffort"], "low");
}

#[test]
fn a_foreign_endpoint_sharing_the_keyless_placeholder_survives_relaunches() {
    // A keyless gateway's placeholder is shared: another local endpoint may use it too.
    let keyless = |url, models| ModelsSync {
        url,
        api_key: "local-agy",
        models,
    };
    let theirs = json!({
        "id": "gpt-5", "name": "My vLLM", "vendor": "Custom",
        "url": "http://127.0.0.1:8000/v1", "apiKey": "local-agy", "maxOutputTokens": 9_000
    });
    let unlisted = json!({
        "id": "qwen-local", "vendor": "Custom",
        "url": "http://127.0.0.1:8000/v1", "apiKey": "local-agy"
    });
    let models = [model("gpt-5"), model("o4")];
    let start = json!({ "models": [theirs.clone(), unlisted.clone()] });
    let (first, written) = merge(Some(&start), &keyless(URL, &models), &Written::default());
    // Relaunch on another launch scope, with what the first sync recorded.
    let (second, _) = merge(Some(&first), &keyless(NEXT_URL, &models), &written);
    for file in [&first, &second] {
        assert_eq!(find(file, "gpt-5"), &theirs, "{file}");
        assert_eq!(find(file, "qwen-local"), &unlisted, "{file}");
        // Liftgate lists only the id the other endpoint does not hold.
        assert_eq!(find(file, "o4")["vendor"], "liftgate");
        assert_eq!(entries(file).len(), 3, "{file}");
    }

    // A `Custom` copy WorkBuddy saved with no url is Liftgate's only by its recorded id.
    let stripped = json!({ "models": [
        { "id": "o4", "vendor": "Custom", "apiKey": "local-agy", "maxOutputTokens": 4_000 },
        { "id": "never-written", "vendor": "Custom", "apiKey": "local-agy" }
    ]});
    let (file, _) = merge(Some(&stripped), &keyless(NEXT_URL, &models), &written);
    assert_eq!(find(&file, "o4")["url"], NEXT_URL);
    assert_eq!(find(&file, "o4")["maxOutputTokens"], 4_000);
    assert_eq!(
        find(&file, "never-written"),
        &json!({ "id": "never-written", "vendor": "Custom", "apiKey": "local-agy" })
    );
}

#[test]
fn files_that_are_not_model_lists_are_refused() {
    let models = [model("gpt-5")];
    for bad in [json!("x"), json!(3), json!({ "models": {} })] {
        assert!(merge_models(Some(&bad), &sync(URL, &models), &Written::default()).is_err());
    }
    let (file, _) = merge(Some(&json!({})), &sync(URL, &models), &Written::default());
    assert_eq!(entries(&file).len(), 1);
}

#[test]
fn sync_writes_privately_only_when_something_changed_and_reports_corrupt_files() {
    let fx = Fixture::new();
    let home = fx.prepare(Build::International, GATEWAY);
    let models = [model("gpt-5")];
    let first = sync_models(&home.home, &sync(URL, &models)).unwrap();
    assert!(first.written);
    assert_eq!(first.listed, 1);
    assert_eq!(first.path, home.models_path());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(&first.path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    let again = sync_models(&home.home, &sync(URL, &models)).unwrap();
    assert!(!again.written);

    // WorkBuddy reformats the file after it starts: the same entries are not written again.
    let value: Value = serde_json::from_slice(&fs::read(&first.path).unwrap()).unwrap();
    fs::write(&first.path, serde_json::to_vec(&value).unwrap()).unwrap();
    assert!(
        !sync_models(&home.home, &sync(URL, &models))
            .unwrap()
            .written
    );

    fs::write(&first.path, "{ not json").unwrap();
    assert!(matches!(
        sync_models(&home.home, &sync(URL, &models)),
        Err(WorkBuddyHomeError::InvalidModels { .. })
    ));
    assert_eq!(fs::read_to_string(&first.path).unwrap(), "{ not json");
}
