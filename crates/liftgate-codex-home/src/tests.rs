use std::fs;

use super::*;

struct Fixture {
    root: PathBuf,
    native: PathBuf,
    state: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("lg-codex-home-{}", uuid::Uuid::new_v4()));
        let native = root.join("native");
        let state = root.join("state");
        fs::create_dir_all(&native).unwrap();
        Self {
            root,
            native,
            state,
        }
    }

    fn prepare(&self, endpoint: &str, key: &str, profile: Option<&str>) -> GatewayHome {
        prepare(&GatewayHomeSpec {
            state_root: &self.state,
            native_home: &self.native,
            endpoint,
            api_key: key,
            profile,
            search_override: false,
        })
        .unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn config(path: &Path) -> Table {
    read_config(path).unwrap().unwrap()
}

const ROUTE: &str = "http://127.0.0.1:9999/p/route:team";

#[test]
fn threads_share_history_while_endpoints_and_logins_stay_the_gateways() {
    let fx = Fixture::new();
    let user = "model_provider = 'third-party'\nprofile = 'work'\nweb_search = 'cached'\n\
        [model_providers.third-party]\nname = 'Personal'\nbase_url = 'https://example.invalid/v1'\n\
        [profiles.work]\nmodel_provider = 'openai'\nmodel_reasoning_effort = 'low'\n";
    fs::write(fx.native.join("config.toml"), user).unwrap();
    fs::write(fx.native.join("auth.json"), "native login sentinel").unwrap();
    fs::write(
        fx.native.join("team.config.toml"),
        "openai_base_url = 'https://example.invalid/v1'\nmodel = 'x'\n",
    )
    .unwrap();

    let home = fx.prepare(ROUTE, "fixture-key", Some("team"));
    let defaults = config(&home.home.join("config.toml"));
    assert_eq!(defaults["model_provider"].as_str(), Some("agy"));
    assert_eq!(defaults["web_search"].as_str(), Some("cached"));
    assert_eq!(
        defaults["openai_base_url"].as_str(),
        Some("http://127.0.0.1:9999/p/route:team/v1")
    );
    assert_eq!(
        defaults["openai_base_url"],
        defaults["model_providers"]["agy"]["base_url"]
    );
    assert!(defaults["model_providers"].get("third-party").is_none());
    // Profiles kept in `config.toml` stay selectable, without their endpoint or login.
    assert_eq!(defaults["profile"].as_str(), Some("work"));
    let work = &defaults["profiles"]["work"];
    assert!(work.get("model_provider").is_none());
    assert_eq!(work["model_reasoning_effort"].as_str(), Some("low"));
    // So do profiles kept in a file of their own.
    let team = config(&home.home.join("team.config.toml"));
    assert!(team.get("openai_base_url").is_none());
    assert_eq!(team["model"].as_str(), Some("x"));

    let auth = fs::read_to_string(home.home.join("auth.json")).unwrap();
    assert!(
        auth.contains("\"OPENAI_API_KEY\": \"fixture-key\""),
        "{auth}"
    );
    assert_eq!(
        dunce::canonicalize(home.home.join("sessions")).unwrap(),
        dunce::canonicalize(fx.native.join("sessions")).unwrap()
    );
    assert_eq!(
        fs::read_to_string(fx.native.join("config.toml")).unwrap(),
        user
    );
    assert_eq!(
        fs::read_to_string(fx.native.join("auth.json")).unwrap(),
        "native login sentinel"
    );

    // Explicit modes take priority over legacy flags, even in different layers.
    fs::write(
        fx.native.join("config.toml"),
        "profile = 'work'\n[profiles.work.features]\nweb_search_request = false\n",
    )
    .unwrap();
    fs::write(
        fx.native.join("team.config.toml"),
        "[features]\nweb_search_cached = true\n",
    )
    .unwrap();
    let base = home.home.join("config.toml");
    for selected in [Some("team"), None] {
        fx.prepare(ROUTE, "fixture-key", selected);
        assert!(config(&base).get("web_search").is_none());
    }
    let team = config(&home.home.join("team.config.toml"));
    assert_eq!(team["features"]["web_search_cached"].as_bool(), Some(true));
    fx.prepare(ROUTE, "fixture-key", Some("other"));
    assert_eq!(config(&base)["web_search"].as_str(), Some("live"));
}
