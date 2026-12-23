//! Desktop sessions keep their own history and only persist selected plugin switches.
use super::{
    CONFIG_FILE, CodexHomeError, SEARCH_FEATURES, default_search, gateway_config,
    is_profile_file_stem, read_config, write_config,
};
use liftgate_home_links::is_redirected;
use liftgate_state_file::remove_if_exists;
use std::path::Path;
use toml::{Table, Value};

const DESKTOP_SWITCHES: &str = "liftgate-desktop-plugins.toml";
const DESKTOP_PLUGINS: [&str; 4] = [
    "browser@openai-bundled",
    "computer-use@openai-bundled",
    "unified-computer-use@openai-bundled",
    "codex-app-tools@openai-bundled",
];

/// App Server tracks local installations with plugin switches in config.toml.
/// Keep only the switches when the launcher's temporary config is discarded.
/// In particular, do not retain grants, server environments or login settings.
pub fn remember_desktop_plugins(home: &Path) -> Result<(), CodexHomeError> {
    let config_path = home.join(CONFIG_FILE);
    if is_redirected(&[&config_path]) {
        return Err(CodexHomeError::RedirectedHome { path: config_path });
    }
    let Some(config) = read_config(&config_path)? else {
        return Ok(());
    };
    let plugins = config.get("plugins").and_then(Value::as_table);
    let flags: Table = DESKTOP_PLUGINS
        .into_iter()
        .filter_map(|name| {
            let enabled = plugins?.get(name)?.get("enabled")?.as_bool()?;
            Some((name.to_owned(), Value::Boolean(enabled)))
        })
        .collect();
    let path = home.join(DESKTOP_SWITCHES);
    if flags.is_empty() {
        return Ok(remove_if_exists(&path)?);
    }
    write_config(&path, &flags)
}

/// Read the desktop template structurally so quoted, inline, dotted and profile-specific
/// gateway settings cannot carry a native provider or its credentials into the isolated home.
fn desktop_template(native: Option<&Path>, home: &Path) -> Result<Table, CodexHomeError> {
    let mut config = native
        .map(|dir| read_config(&dir.join(CONFIG_FILE)))
        .transpose()?
        .flatten()
        .unwrap_or_default();
    let prefs = home.join(DESKTOP_SWITCHES);
    if !is_redirected(&[&prefs])
        && let Some(flags) = read_config(&prefs)?
    {
        for name in DESKTOP_PLUGINS {
            if let Some(enabled) = flags.get(name).and_then(Value::as_bool)
                && let Some(plugins) = config
                    .entry("plugins")
                    .or_insert_with(|| Value::Table(Table::new()))
                    .as_table_mut()
            {
                // Explicit user settings take precedence over the previous launch.
                plugins.entry(name).or_insert_with(|| {
                    Value::Table(Table::from_iter([(
                        "enabled".to_owned(),
                        Value::Boolean(enabled),
                    )]))
                });
            }
        }
    }
    Ok(config)
}

/// Settings specific to one Codex App launch. Credentials are supplied separately.
pub struct DesktopConfig<'a> {
    pub gateway_base_url: &'a str,
    pub primary_model: &'a str,
    pub catalog_path: &'a Path,
    pub no_bypass: bool,
    pub approve_for_me: bool,
    pub no_code_mode: bool,
    pub code_mode_only: bool,
}

/// Validate the managed MCP invocation, including the optional absolute
/// paths that survive a change of launcher environment. Reject other flags.
pub fn session_tool_pair<'a>(
    args: impl Iterator<Item = Option<&'a str>>,
) -> Option<(&'a str, &'a str)> {
    let mut args = args.fuse();
    let [
        Some("--state-dir"),
        Some(root),
        Some("codex-sessions"),
        Some("mcp"),
        Some("--native-home"),
        Some(home),
        Some("--client"),
        Some("native"),
    ] = std::array::from_fn(|_| args.next().flatten())
    else {
        return None;
    };
    let mut sqlite = false;
    let mut cli = false;
    while let Some(flag) = args.next() {
        match flag? {
            "--native-sqlite-home" if !sqlite => sqlite = true,
            "--codex-bin" if !cli => cli = true,
            "--direct" | "--delegate" if args.next().is_none() => return Some((root, home)),
            _ => return None,
        }
        if !Path::new(args.next()??).is_absolute() {
            return None;
        }
    }
    Some((root, home))
}

// Only the enrolled persistent profile is the other side of this pair.
// Disposables, saved profiles and other installations must not inherit it.
fn project_session_tools(config: &mut Table, home: &Path, native: Option<&Path>) {
    let Some(servers) = config.get_mut("mcp_servers").and_then(Value::as_table_mut) else {
        return;
    };
    let Some(args) = servers
        .get_mut("liftgate_sessions")
        .and_then(|m| m.get_mut("args"))
        .and_then(Value::as_array_mut)
    else {
        return;
    };
    let Some((root, original)) = session_tool_pair(args.iter().map(Value::as_str)) else {
        return;
    };
    let paired = liftgate_launcher_history::default_codex_home(Path::new(root)) == home
        && native
            .and_then(|dir| dunce::canonicalize(dir).ok())
            .is_some_and(|dir| Path::new(original) == dir);
    if paired {
        args[7] = Value::from("liftgate");
    } else {
        servers.remove("liftgate_sessions");
    }
}

impl DesktopConfig<'_> {
    /// Project the native settings into a private file. Editing a parsed table keeps
    /// TOML examples in multi-line instructions and quoted keys intact.
    pub fn write(&self, native: Option<&Path>, home: &Path) -> Result<(), CodexHomeError> {
        self.write_with_images(native, home, None)
    }

    /// The managed app connects only through its loopback bridge. Forward
    /// environment variable names, never their values or upstream credentials.
    pub fn write_with_images(
        &self,
        native: Option<&Path>,
        home: &Path,
        images: Option<(&str, &[String])>,
    ) -> Result<(), CodexHomeError> {
        let template = desktop_template(native, home)?;
        let profile = match (native, template.get("profile").and_then(Value::as_str)) {
            (Some(dir), Some(name)) if is_profile_file_stem(name) => {
                read_config(&dir.join(format!("{name}.config.toml")))?
            }
            _ => None,
        };
        let mut config = self.merge(template, profile.as_ref());
        project_session_tools(&mut config, home, native);
        if let Some((program, args)) = images
            && let Some(servers) = child_table(&mut config, "mcp_servers")
        {
            servers.entry("liftgate_images").or_insert_with(|| {
                Value::Table(Table::from_iter([
                    ("command".into(), Value::from(program)),
                    (
                        "args".into(),
                        Value::Array(args.iter().cloned().map(Value::String).collect()),
                    ),
                    (
                        "env_vars".into(),
                        Value::Array(vec![
                            Value::from("LIFTGATE_URL"),
                            Value::from("LIFTGATE_API_KEY"),
                        ]),
                    ),
                    ("tool_timeout_sec".into(), Value::Integer(1800)),
                ]))
            });
        }
        write_config(&home.join(CONFIG_FILE), &config)
    }

    /// Render a caller-provided template without reading either Codex home.
    pub fn render(&self, existing: &str) -> Result<String, CodexHomeError> {
        let path = Path::new(CONFIG_FILE);
        let template = existing
            .parse()
            .map_err(|_| CodexHomeError::InvalidConfig {
                path: path.to_owned(),
            })?;
        toml::to_string(&self.merge(template, None)).map_err(|source| {
            CodexHomeError::RenderConfig {
                path: path.to_owned(),
                source,
            }
        })
    }

    fn merge(&self, mut template: Table, external: Option<&Table>) -> Table {
        inherit_search(&mut template, external);
        default_search(&mut template);
        let base = format!("{}/v1", self.gateway_base_url.trim_end_matches('/'));
        let mut config = gateway_config(template, Table::new(), &base);
        for field in [
            "sqlite_home",
            "profile",
            "review_model",
            "model_context_window",
            "model_auto_compact_token_limit",
            "suppress_unstable_features_warning",
        ] {
            config.remove(field);
        }
        config.insert("model".into(), Value::from(self.primary_model));
        config.insert(
            "model_catalog_json".into(),
            Value::from(self.catalog_path.to_string_lossy().replace('\\', "/")),
        );
        config.insert("check_for_update_on_startup".into(), Value::Boolean(false));
        // Full Access requires both Never and the unrestricted profile.
        // The reviewer is a per-mode choice, never a global MCP policy.
        if self.approve_for_me || !self.no_bypass {
            let (policy, reviewer, sandbox, profile) = if self.approve_for_me {
                ("on-request", "auto_review", "workspace-write", ":workspace")
            } else {
                ("never", "user", "danger-full-access", ":danger-full-access")
            };
            config.insert("approval_policy".into(), Value::from(policy));
            config.insert("approvals_reviewer".into(), Value::from(reviewer));
            // Named and legacy permission selection are mutually exclusive.
            if config.contains_key("default_permissions") || config.contains_key("permissions") {
                config.remove("sandbox_mode");
                config.insert("default_permissions".into(), Value::from(profile));
            } else {
                config.insert("sandbox_mode".into(), Value::from(sandbox));
            }
            // On Windows the App ignores Full Access until a sandbox is ready.
            // Elevated setup is per CODEX_HOME and rejects unrestricted profiles,
            // so it can never finish here. The unelevated sandbox needs no setup.
            if cfg!(windows)
                && !self.approve_for_me
                && let Some(windows) = child_table(&mut config, "windows")
                && windows.get("sandbox").and_then(Value::as_str) != Some("mxc")
            {
                windows.insert("sandbox".into(), Value::from("unelevated"));
            }
        }
        if !self.no_code_mode {
            config.insert(
                "suppress_unstable_features_warning".into(),
                Value::Boolean(true),
            );
        }
        // The bundled marketplace is installed by the running App under its own home.
        if let Some(Value::Table(markets)) = config.get_mut("marketplaces") {
            markets.remove("openai-bundled");
        }
        if let Some(features) = child_table(&mut config, "features") {
            features.insert("code_mode".into(), Value::Boolean(!self.no_code_mode));
            features.insert(
                "code_mode_only".into(),
                Value::Boolean(!self.no_code_mode && self.code_mode_only),
            );
            for name in [
                "apps",
                "remote_control",
                "in_app_updates",
                "remote_plugin",
                "recommended_plugins",
            ] {
                features.insert(name.into(), Value::Boolean(false));
            }
        }
        if let Some(plan) =
            child_table(&mut config, "tools").and_then(|t| child_table(t, "update_plan"))
        {
            plan.entry("enabled").or_insert(Value::Boolean(true));
        }
        config
    }
}

/// The App drops the native profile to keep its provider and sandbox isolated.
/// Carry over just the selected profile's search preferences.
fn inherit_search(config: &mut Table, external: Option<&Table>) {
    let Some(profile) = external.or_else(|| {
        let name = config.get("profile")?.as_str()?;
        config.get("profiles")?.get(name)?.as_table()
    }) else {
        return;
    };
    let flags = SEARCH_FEATURES.map(|name| {
        (
            name,
            profile.get("features").and_then(|f| f.get(name)).cloned(),
        )
    });
    if let Some(mode) = profile.get("web_search") {
        config.insert("web_search".into(), mode.clone());
    }
    for (name, flag) in flags {
        if let Some(flag) = flag
            && let Some(features) = child_table(config, "features")
        {
            features.insert(name.into(), flag);
        }
    }
}

fn child_table<'a>(table: &'a mut Table, key: &str) -> Option<&'a mut Table> {
    table
        .entry(key)
        .or_insert_with(|| Value::Table(Table::new()))
        .as_table_mut()
}

/// A running App may have added project settings since launch. Change only
/// the default for new threads, leaving open threads and their tools intact.
pub fn update_desktop_model(home: &Path, model: &str) -> Result<(), CodexHomeError> {
    let path = home.join(CONFIG_FILE);
    if is_redirected(&[&path]) {
        return Err(CodexHomeError::RedirectedHome { path });
    }
    let mut config =
        read_config(&path)?.ok_or_else(|| CodexHomeError::InvalidConfig { path: path.clone() })?;
    if config.get("model").and_then(Value::as_str) != Some(model) {
        config.insert("model".into(), Value::from(model));
        write_config(&path, &config)?;
    }
    Ok(())
}
