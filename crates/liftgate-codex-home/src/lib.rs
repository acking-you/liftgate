//! The Codex home `lg cx` runs Codex in.
//!
//! A saved Codex thread keeps the provider it started with (`openai` or `agy`), and a
//! `-c model_provider=...` override would replace it when the thread is resumed. `lg cx` therefore
//! points both providers at the gateway through a home of its own, `<state root>/codex-cli/<id>`,
//! one per Codex home and gateway endpoint:
//!
//! - `config.toml` is the user's own configuration without the keys that pick an endpoint or a
//!   login ([`is_gateway_owned_key`]), with the gateway's provider, endpoint and API-key login.
//!   Project trust and dismissed notices Codex records in it are kept on the next launch.
//! - `auth.json` holds the gateway key ([`write_gateway_auth`]), never the user's own sign-in.
//! - History and harness assets (`sessions`, `skills`, `history.jsonl`, ...) are links into the
//!   user's own Codex home (`liftgate-home-links`), so threads stay where they always were.

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};

use liftgate_home_links::{LinkError, Shared, is_redirected, share_all};
use liftgate_state_file::{
    StateFileError, create_private_dir_all, remove_if_exists, write_json_private, write_private,
};
use serde::Serialize;
use thiserror::Error;
use toml::{Table, Value};

mod desktop;
pub use desktop::{
    DesktopConfig, remember_desktop_plugins, session_tool_pair, update_desktop_model,
};

/// Set in the Codex child of `lg cx` to the user's own Codex home, which `CODEX_HOME` no longer
/// names there.
pub const SOURCE_HOME_ENV: &str = "LIFTGATE_CODEX_SOURCE_HOME";

/// The environment variable the gateway key reaches Codex through.
pub const GATEWAY_KEY_ENV: &str = "AGY_GATEWAY_API_KEY";

/// Credentials and endpoints Codex would take from the caller's environment in place of the
/// gateway home's login.
pub const INHERITED_CODEX_CREDENTIALS: [&str; 10] = [
    "AGY_API_KEY",
    "OPENAI_API_KEY",
    "CODEX_API_KEY",
    "CODEX_ACCESS_TOKEN",
    "OPENAI_IDENTITY_TOKEN_FILE",
    "OPENAI_IDENTITY_TOKEN_SOURCE",
    "OPENAI_FEDERATION_RULE_ID",
    "OPENAI_BASE_URL",
    "OPENAI_ORGANIZATION",
    "OPENAI_PROJECT",
];

/// Where gateway homes live, under Liftgate's state root.
const HOMES_DIR: &str = "codex-cli";
const CONFIG_FILE: &str = "config.toml";
const MAX_CONFIG_BYTES: usize = 4 * 1024 * 1024;

/// Root keys that choose the endpoint or the login. `model_providers` is decided per field.
const ENDPOINT_AND_LOGIN_KEYS: [&str; 6] = [
    "model_provider",
    "openai_base_url",
    "chatgpt_base_url",
    "forced_chatgpt_workspace_id",
    "forced_login_method",
    "cli_auth_credentials_store",
];

/// Provider fields that choose where requests go or which credential they carry.
const PROVIDER_ENDPOINT_AND_LOGIN_FIELDS: [&str; 10] = [
    "base_url",
    "env_key",
    "experimental_bearer_token",
    "requires_openai_auth",
    "wire_api",
    "query_params",
    "http_headers",
    "env_http_headers",
    "auth",
    "gateway_oauth",
];

/// Tables Codex writes into its own `config.toml` while it runs: project trust and the notices
/// the user dismissed.
const CODEX_RECORDED_TABLES: [&str; 2] = ["projects", "notice"];

/// What is shared with the user's own Codex home, and how.
const SHARED: [(&str, Shared); 11] = [
    ("sessions", Shared::HistoryDir),
    ("archived_sessions", Shared::HistoryDir),
    ("skills", Shared::Dir),
    ("agents", Shared::Dir),
    ("rules", Shared::Dir),
    ("plugins", Shared::Dir),
    ("memories", Shared::Dir),
    ("AGENTS.md", Shared::File),
    ("instructions.md", Shared::File),
    ("session_index.jsonl", Shared::Log),
    ("history.jsonl", Shared::Log),
];

/// Why a gateway home could not be prepared.
#[derive(Debug, Error)]
pub enum CodexHomeError {
    #[error("failed to access `{}`", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("`{}` is larger than {limit} bytes", path.display())]
    ConfigTooLarge { path: PathBuf, limit: usize },
    /// The parse error is left out: it quotes the file, which may hold credentials.
    #[error("`{}` is not a valid Codex configuration", path.display())]
    InvalidConfig { path: PathBuf },
    #[error("failed to write the Codex configuration `{}`", path.display())]
    RenderConfig {
        path: PathBuf,
        #[source]
        source: toml::ser::Error,
    },
    #[error("expected `{}` to be a directory of Liftgate's own, not a link", path.display())]
    RedirectedHome { path: PathBuf },
    #[error(transparent)]
    State(#[from] StateFileError),
    #[error(transparent)]
    Link(#[from] LinkError),
}

fn io_error(path: &Path, source: io::Error) -> CodexHomeError {
    CodexHomeError::Io {
        path: path.to_owned(),
        source,
    }
}

/// The user's own Codex home when the environment names it: the home `lg cx` was started from
/// ([`SOURCE_HOME_ENV`], set in its Codex child), else `CODEX_HOME`. `None` means Codex's
/// default, `.codex` in the user's home directory.
#[must_use]
pub fn native_home_override() -> Option<PathBuf> {
    [SOURCE_HOME_ENV, "CODEX_HOME"]
        .into_iter()
        .find_map(|name| std::env::var_os(name).filter(|value| !value.is_empty()))
        .map(PathBuf::from)
}

/// Where Codex keeps its state database: `CODEX_SQLITE_HOME` when the user set one, else their
/// own Codex home, so threads started through a gateway home are listed with their own.
#[must_use]
pub fn sqlite_home(native_home: &Path) -> PathBuf {
    sqlite_home_override().unwrap_or_else(|| native_home.to_owned())
}

/// Codex trims the environment override and ignores blank values.
#[must_use]
pub fn sqlite_home_override() -> Option<PathBuf> {
    let raw = std::env::var("CODEX_SQLITE_HOME").ok()?;
    let path = raw.trim();
    (!path.is_empty()).then(|| PathBuf::from(path))
}

/// Match the desktop launcher's state directory and Codex's `CODEX_HOME`.
/// Unix follows symlinks before processing `..`. A first launch may still
/// have missing components. Resolve their parents without creating anything.
pub fn physical_home(path: &Path) -> Result<PathBuf, CodexHomeError> {
    match dunce::canonicalize(path) {
        Ok(resolved) => return Ok(resolved),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(io_error(path, e)),
    }
    let absolute = std::path::absolute(path).map_err(|e| io_error(path, e))?;
    let mut resolved = PathBuf::new();
    for part in absolute.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                resolved.pop();
            }
            std::path::Component::Normal(name) => {
                resolved.push(name);
                match std::fs::symlink_metadata(&resolved) {
                    Ok(_) => {
                        resolved =
                            dunce::canonicalize(&resolved).map_err(|e| io_error(&resolved, e))?;
                    }
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => return Err(io_error(&resolved, e)),
                }
            }
            _ => resolved.push(part.as_os_str()),
        }
    }
    Ok(resolved)
}

// Codex resolves SQLite settings lexically before filesystem access.
fn storage_path(path: &Path) -> Result<PathBuf, CodexHomeError> {
    let absolute = std::path::absolute(path).map_err(|e| io_error(path, e))?;
    let mut normalized = PathBuf::new();
    for part in absolute.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            _ => normalized.push(part.as_os_str()),
        }
    }
    physical_home(&normalized)
}

/// Match the official App Server's precedence for a profile's state store.
/// Configuration paths are relative to the containing home. The environment
/// override has already been resolved relative to the caller's directory.
pub fn profile_sqlite_home(home: &Path, fallback: &Path) -> Result<PathBuf, CodexHomeError> {
    let file = home.join(CONFIG_FILE);
    if liftgate_home_links::is_redirected(&[&file]) {
        return Err(CodexHomeError::RedirectedHome { path: file });
    }
    let config = read_config(&file)?;
    let configured = config
        .as_ref()
        .and_then(|t| t.get("sqlite_home"))
        .and_then(Value::as_str)
        .map(Path::new);
    let path = configured.unwrap_or(fallback);
    if let Ok(suffix) = path.strip_prefix("~") {
        let user = std::env::home_dir().ok_or(CodexHomeError::InvalidConfig { path: file })?;
        return storage_path(&user.join(suffix));
    }
    if configured.is_some() {
        storage_path(&home.join(path))
    } else {
        storage_path(path)
    }
}

/// Whether a configuration key, split into its TOML segments, picks the endpoint or the login.
/// A gateway home sets those itself, so the user's own values are left out of it and `lg cx`
/// rejects them as `-c` overrides. Provider tuning such as `model_providers.agy.stream_max_retries`
/// is not one of them.
#[must_use]
pub fn is_gateway_owned_key(segments: &[&str]) -> bool {
    match segments {
        ["model_providers"] | ["model_providers", _] => true,
        ["model_providers", _, field, ..] => PROVIDER_ENDPOINT_AND_LOGIN_FIELDS.contains(field),
        ["profiles", _, rest @ ..] if !rest.is_empty() => is_gateway_owned_key(rest),
        [root, ..] => ENDPOINT_AND_LOGIN_KEYS.contains(root),
        [] => false,
    }
}

#[derive(Serialize)]
struct ApiKeyAuth<'a> {
    auth_mode: &'static str,
    #[serde(rename = "OPENAI_API_KEY")]
    openai_api_key: &'a str,
}

/// Writes `auth.json` signing Codex in with the gateway key, readable by its owner only. Copying
/// the user's own `auth.json` instead would send their ChatGPT sign-in to the gateway.
pub fn write_gateway_auth(codex_home: &Path, api_key: &str) -> Result<(), CodexHomeError> {
    let auth = ApiKeyAuth {
        auth_mode: "apikey",
        openai_api_key: api_key,
    };
    Ok(write_json_private(&codex_home.join("auth.json"), &auth)?)
}

/// What a gateway home is made from.
#[derive(Debug, Clone, Copy)]
pub struct GatewayHomeSpec<'a> {
    /// Liftgate's state root.
    pub state_root: &'a Path,
    /// The user's own Codex home.
    pub native_home: &'a Path,
    /// The gateway's base URL with its provider route, without a launch scope.
    pub endpoint: &'a str,
    /// The gateway key, or the placeholder a keyless gateway accepts.
    pub api_key: &'a str,
    /// The profile named on the command line (`-p`), if any.
    pub profile: Option<&'a str>,
    /// The caller explicitly configured a search feature on the command line.
    pub search_override: bool,
}

/// A prepared gateway home.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayHome {
    /// The directory to run Codex with as `CODEX_HOME`.
    pub home: PathBuf,
    /// The user's own Codex home, absolute.
    pub native_home: PathBuf,
}

/// Creates or refreshes the gateway home for `spec`.
pub fn prepare(spec: &GatewayHomeSpec<'_>) -> Result<GatewayHome, CodexHomeError> {
    let native = std::path::absolute(spec.native_home)
        .map_err(|source| io_error(spec.native_home, source))?;
    let homes = spec.state_root.join(HOMES_DIR);
    let home = homes.join(home_id(&native, spec.endpoint));
    // Never write a credential through a link put in place of these directories.
    if is_redirected(&[&homes, &home]) {
        return Err(CodexHomeError::RedirectedHome { path: home });
    }
    create_private_dir_all(&home)?;
    let home = dunce::canonicalize(&home).map_err(|source| io_error(&home, source))?;

    let mut native_config = read_config(&native.join(CONFIG_FILE))?.unwrap_or_default();
    let profile = spec
        .profile
        .or_else(|| native_config.get("profile").and_then(Value::as_str));
    let file_search = profile
        .filter(|name| is_profile_file_stem(name))
        .map(|name| copy_profile_file(&native, &home, name))
        .transpose()?
        .unwrap_or(false);
    let inline_search = profile
        .and_then(|name| native_config.get("profiles")?.get(name)?.as_table())
        .is_some_and(has_search_preference);
    if !spec.search_override && !file_search && !inline_search {
        default_search(&mut native_config);
    }
    // Codex may have rewritten its own copy in a way this reader rejects; start over then.
    let previous = read_config(&home.join(CONFIG_FILE))
        .ok()
        .flatten()
        .unwrap_or_default();
    let base_v1 = format!("{}/v1", spec.endpoint.trim_end_matches('/'));
    write_config(
        &home.join(CONFIG_FILE),
        &gateway_config(native_config, previous, &base_v1),
    )?;
    write_gateway_auth(&home, spec.api_key)?;
    share_all(&native, &home, &SHARED)?;
    Ok(GatewayHome {
        home,
        native_home: native,
    })
}

/// One home per Codex home and endpoint. The key is left out, so a new key replaces the old one
/// in place instead of leaving it behind in another directory.
fn home_id(native: &Path, endpoint: &str) -> String {
    liftgate_home_links::home_id(&[native.as_os_str().as_encoded_bytes(), endpoint.as_bytes()])
}

/// `Ok(None)` when the file does not exist.
fn read_config(path: &Path) -> Result<Option<Table>, CodexHomeError> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => return Err(io_error(path, source)),
    };
    let mut text = String::new();
    file.take(MAX_CONFIG_BYTES as u64 + 1)
        .read_to_string(&mut text)
        .map_err(|source| io_error(path, source))?;
    if text.len() > MAX_CONFIG_BYTES {
        return Err(CodexHomeError::ConfigTooLarge {
            path: path.to_owned(),
            limit: MAX_CONFIG_BYTES,
        });
    }
    text.parse()
        .map(Some)
        .map_err(|_| CodexHomeError::InvalidConfig {
            path: path.to_owned(),
        })
}

fn write_config(path: &Path, config: &Table) -> Result<(), CodexHomeError> {
    let text = toml::to_string(config).map_err(|source| CodexHomeError::RenderConfig {
        path: path.to_owned(),
        source,
    })?;
    Ok(write_private(path, text.as_bytes())?)
}

fn strip_gateway_owned(table: &mut Table) {
    table.retain(|key, _| !is_gateway_owned_key(&[key]));
}

fn strip_provider_settings(config: &mut Table) {
    strip_gateway_owned(config);
    if let Some(Value::Table(profiles)) = config.get_mut("profiles") {
        for (_, profile) in profiles.iter_mut() {
            if let Value::Table(profile) = profile {
                strip_gateway_owned(profile);
            }
        }
    }
}

/// Codex resolves explicit modes before feature flags, even across layers.
pub const SEARCH_FEATURES: [&str; 3] = ["web_search", "web_search_cached", "web_search_request"];

/// Check a `-c features={...}` table. Unrelated flags keep the launcher's default.
#[must_use]
pub fn has_inline_search_feature(value: &str) -> bool {
    format!("features = {value}")
        .parse::<Table>()
        .is_ok_and(|config| has_search_preference(&config))
}

fn has_search_preference(config: &Table) -> bool {
    config.contains_key("web_search")
        || config
            .get("features")
            .and_then(Value::as_table)
            .is_some_and(|flags| SEARCH_FEATURES.iter().any(|name| flags.contains_key(*name)))
}

/// Many gateway routes cannot satisfy Codex's implicit cached search.
fn default_search(config: &mut Table) {
    if !has_search_preference(config) {
        config.insert("web_search".into(), Value::from("live"));
    }
}

/// The user's configuration with the gateway's provider, endpoint and login in place of theirs,
/// keeping what Codex recorded in `previous`, the home's earlier copy, that the user's own
/// configuration does not set.
fn gateway_config(mut config: Table, previous: Table, base_v1: &str) -> Table {
    strip_provider_settings(&mut config);
    for (name, recorded) in previous {
        if !CODEX_RECORDED_TABLES.contains(&name.as_str()) {
            continue;
        }
        let Value::Table(recorded) = recorded else {
            continue;
        };
        if let Value::Table(own) = config
            .entry(name)
            .or_insert_with(|| Value::Table(Table::new()))
        {
            for (key, value) in recorded {
                own.entry(key).or_insert(value);
            }
        }
    }
    let provider = Table::from_iter([
        ("name".to_owned(), Value::from("Liftgate")),
        ("base_url".to_owned(), Value::from(base_v1)),
        ("wire_api".to_owned(), Value::from("responses")),
        ("env_key".to_owned(), Value::from(GATEWAY_KEY_ENV)),
        ("requires_openai_auth".to_owned(), Value::from(false)),
    ]);
    // A thread saved under the built-in `openai` provider reaches the gateway through
    // `openai_base_url` and the API-key login; every other thread uses `agy`.
    config.extend([
        ("model_provider".to_owned(), Value::from("agy")),
        ("openai_base_url".to_owned(), Value::from(base_v1)),
        ("cli_auth_credentials_store".to_owned(), Value::from("file")),
        ("forced_login_method".to_owned(), Value::from("api")),
        (
            "model_providers".to_owned(),
            Value::Table(Table::from_iter([(
                "agy".to_owned(),
                Value::Table(provider),
            )])),
        ),
    ]);
    config
}

/// Profile files are named after the profile, so only a plain file stem is looked up.
fn is_profile_file_stem(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

/// A profile kept in a file of its own (`<name>.config.toml`) is copied without its endpoint and
/// login. Report any search preference before writing defaults to `config.toml`.
fn copy_profile_file(native: &Path, home: &Path, name: &str) -> Result<bool, CodexHomeError> {
    let file = format!("{name}.config.toml");
    let target = home.join(&file);
    match read_config(&native.join(&file))? {
        Some(mut profile) => {
            strip_gateway_owned(&mut profile);
            write_config(&target, &profile)?;
            Ok(has_search_preference(&profile))
        }
        None => {
            remove_if_exists(&target)?;
            Ok(false)
        }
    }
}

#[cfg(test)]
mod tests;
