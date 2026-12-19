use std::fs;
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
fn history_and_assets_link_into_the_native_home_without_touching_its_content() {
    let fx = Fixture::new();
    // `file-history` is missing: as a history directory it is created there, empty.
    for dir in ["projects", "agents"] {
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
    let mcp = home.home.join("mcp.json");
    let foreign = json!({"mcpServers":{"mine":{"command":"my-server"}}});
    fs::write(&mcp, foreign.to_string()).unwrap();
    let images = json!({"command":"lg","args":["mcp","--images-only"]});
    assert!(sync_image_server(&home.home, Some(&images)).unwrap());
    let read = || serde_json::from_slice::<Value>(&fs::read(&mcp).unwrap()).unwrap();
    assert_eq!(read()["mcpServers"]["liftgate_images"], images);
    // A relaunch must not rewrite a trusted, unchanged command.
    let unchanged = read().to_string();
    fs::write(&mcp, &unchanged).unwrap();
    assert!(sync_image_server(&home.home, Some(&images)).unwrap());
    assert_eq!(fs::read_to_string(&mcp).unwrap(), unchanged);
    assert!(!sync_image_server(&home.home, None).unwrap());
    assert_eq!(read(), foreign);
    let user = json!({"mcpServers":{"liftgate_images":{"command":"my-server"}}});
    fs::write(&mcp, user.to_string()).unwrap();
    assert!(!sync_image_server(&home.home, Some(&images)).unwrap());
    assert_eq!(read(), user);
    // Settings and models are the home's own, never copied.
    assert!(!home.home.join("settings.json").exists());
    assert!(!home.home.join("models.json").exists());
    let mut expected = before;
    expected.push(("file-history".to_owned(), Vec::new()));
    expected.sort();
    assert_eq!(native_listing(&fx.native), expected);

    // A session WorkBuddy writes through the link lands in the native history.
    fs::write(home.home.join("projects").join("s.jsonl"), "{}").unwrap();
    assert!(fx.native.join("projects").join("s.jsonl").is_file());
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
    let models = [model("gpt-5"), model("local-qwen"), model("o5")];
    let shapes = [
        json!([foreign, ours_before, other_vendor]),
        // The user took Liftgate's `gpt-5` out of the picker.
        json!({
            "models": [foreign, ours_before, other_vendor],
            "availableModels": ["local-qwen", "builtin"],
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
        assert_eq!(list.len(), 4, "{file}");
        assert_eq!(list[0], foreign);
        assert_eq!(list[2], other_vendor);
        assert_eq!(list[3]["id"], "o5");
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
            // `gpt-5` stays out; only the newly listed `o5` joins.
            assert_eq!(
                top["availableModels"],
                json!(["local-qwen", "builtin", "o5"])
            );
        }
    }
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

    // A `Custom` copy WorkBuddy saved with no url (and its key encrypted) is Liftgate's only by
    // its recorded id, on a sync and on removal.
    let stripped = json!({ "models": [
        { "id": "o4", "vendor": "Custom", "apiKey": "enc:9f2c", "maxOutputTokens": 4_000 },
        { "id": "never-written", "vendor": "Custom", "apiKey": "local-agy" }
    ]});
    let (file, _) = merge(Some(&stripped), &keyless(NEXT_URL, &models), &written);
    assert_eq!(find(&file, "o4")["url"], NEXT_URL);
    assert_eq!(find(&file, "o4")["maxOutputTokens"], 4_000);
    let never_written = json!({ "id": "never-written", "vendor": "Custom", "apiKey": "local-agy" });
    assert_eq!(find(&file, "never-written"), &never_written);
    let (removed, _) = merge(Some(&stripped), &keyless("", &[]), &written);
    assert_eq!(removed, json!({ "models": [never_written] }));
    // `--print` writes nothing and hides every key, the other endpoint's included.
    let fx = Fixture::new();
    let path = fx.native.join("models.json");
    let on_disk = json!({ "models": [
        { "id": "mine", "vendor": "Custom", "url": "http://127.0.0.1:9/v1?key=sk-query",
          "apiKey": "sk-theirs", "headers": { "Ocp-Apim-Subscription-Key": "sk-header" } }
    ]});
    fs::write(&path, on_disk.to_string()).unwrap();
    let preview = preview_models(&fx.native, &sync(URL, &models)).unwrap();
    for secret in ["sk-theirs", "sk-query", "sk-header"] {
        assert!(!preview.to_string().contains(secret), "{preview}");
    }
    assert!(!preview.to_string().contains("gateway-key"), "{preview}");
    assert_eq!(find(&preview, "mine")["apiKey"], REDACTED);
    sync_models(&fx.native, &sync(URL, &models)).unwrap();
    let synced = fs::read(&path).unwrap();
    let left = preview_removal(&fx.native).unwrap().expect("a models.json");
    assert_eq!(entries(&left).len(), 1, "{left}");
    assert_eq!(find(&left, "mine")["apiKey"], REDACTED);
    assert_eq!(fs::read(&path).unwrap(), synced);
}
