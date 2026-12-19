//! The WorkBuddy config home `lg wb` runs WorkBuddy in.
//!
//! WorkBuddy (the China build `WorkBuddy.app` and the international build `WorkBuddy AI.app`)
//! runs every agent turn in its bundled CodeBuddy Code CLI, which reads its configuration from
//! `WORKBUDDY_CONFIG_DIR`, else `CODEBUDDY_CONFIG_DIR`, else `~/.workbuddy` (China) or
//! `~/.workbuddy-ai` (international). `lg wb` starts the app with `WORKBUDDY_CONFIG_DIR` pointing
//! at a home of its own, `<state root>/workbuddy/<id>`, one per build, native config home and
//! gateway endpoint, so the same `<id>` comes back on every launch and earlier sessions stay
//! listed:
//!
//! - `models.json` lists the gateway's models as Responses-API entries (`"api":
//!   "openai-responses"`), merged around the user's own entries and edits ([`sync_models`]).
//! - History and assets (`projects`, `file-history`, `plans`, `blobs`, `agents`, `plugins`,
//!   `skills`, `commands`, `CODEBUDDY.md`) are links into the user's own config home
//!   (`liftgate-home-links`), so sessions started in plain WorkBuddy and in `lg wb` are listed in
//!   both. The two history directories are created there when missing (empty, owner-only), so a
//!   first `lg wb` session never starts a history of its own; the rest is linked once it exists.
//! - Settings, MCP configuration and approvals are the home's own: they start empty and are
//!   never copied, because the user's `settings.json` may carry credentials.
//!
//! Apart from those two empty directories, nothing here writes into the user's own config home.

#![forbid(unsafe_code)]

use std::io;
use std::path::{Path, PathBuf};

use liftgate_home_links::{LinkError, Shared, is_redirected, share_all};
use liftgate_state_file::{StateFileError, create_private_dir_all};
use thiserror::Error;

mod models;

/// Only the separate launch home receives this registration. Remember exactly
/// what we wrote so a replacement or an edited definition stays user-owned.
/// Report whether the configured entry belongs to this launch.
pub fn sync_image_server(
    home: &Path,
    server: Option<&serde_json::Value>,
) -> Result<bool, WorkBuddyHomeError> {
    use liftgate_state_file::{read_json_bounded, remove_if_exists, write_json_private};
    use serde_json::{Map, Value, json};

    let path = home.join("mcp.json");
    let record = home.join("liftgate-images.json");
    if is_redirected(&[home, &path, &record]) {
        return Err(WorkBuddyHomeError::RedirectedHome {
            path: home.to_owned(),
        });
    }
    let previous = read_json_bounded::<Value>(&record, 64 * 1024)?;
    if previous.is_none() && server.is_none() {
        return Ok(false);
    }
    let mut config =
        read_json_bounded::<Map<String, Value>>(&path, 4 * 1024 * 1024)?.unwrap_or_default();
    let Some(servers) = config
        .entry("mcpServers")
        .or_insert_with(|| json!({}))
        .as_object_mut()
    else {
        return Ok(false);
    };
    if servers
        .get("liftgate_images")
        .is_some_and(|entry| Some(entry) != previous.as_ref())
    {
        return Ok(false);
    }
    if let Some(next) = server {
        if servers.get("liftgate_images") == Some(next) {
            return Ok(true);
        }
        servers.insert("liftgate_images".into(), next.clone());
        write_json_private(&path, &config)?;
        write_json_private(&record, next)?;
    } else {
        if servers.remove("liftgate_images").is_some() {
            write_json_private(&path, &config)?;
        }
        remove_if_exists(&record)?;
    }
    Ok(server.is_some())
}

pub use models::{
    CatalogModel, ModelsSync, REDACTED, SyncOutcome, VENDOR, preview_models, preview_removal,
    remove_models, sync_models,
};

/// The variable WorkBuddy reads its config home from first.
pub const CONFIG_DIR_ENV: &str = "WORKBUDDY_CONFIG_DIR";
/// The CodeBuddy Code CLI's own variable, which WorkBuddy reads when [`CONFIG_DIR_ENV`] is unset.
pub const CODEBUDDY_CONFIG_DIR_ENV: &str = "CODEBUDDY_CONFIG_DIR";
/// The harness name of `lg wb`'s launch scope (`/l/workbuddy/<launch>`).
pub const LAUNCH_HARNESS: &str = "workbuddy";

/// Where managed homes live, under Liftgate's state root.
const HOMES_DIR: &str = "workbuddy";

/// One of the two WorkBuddy builds. Each keeps its own config home.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Build {
    /// `WorkBuddy.app` (`com.tencent.workbuddy.mac`), `~/.workbuddy`.
    China,
    /// `WorkBuddy AI.app` (`com.workbuddy.workbuddy-ai`), `~/.workbuddy-ai`.
    International,
}

impl Build {
    /// A short stable name, part of the managed home's id.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::China => "cn",
            Self::International => "ai",
        }
    }

    /// The application's name.
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::China => "WorkBuddy",
            Self::International => "WorkBuddy AI",
        }
    }

    /// The macOS bundle id.
    #[must_use]
    pub const fn bundle_id(self) -> &'static str {
        match self {
            Self::China => "com.tencent.workbuddy.mac",
            Self::International => "com.workbuddy.workbuddy-ai",
        }
    }

    /// Set in the WorkBuddy child of `lg wb` to the user's own config home, which
    /// [`CONFIG_DIR_ENV`] no longer names there. One per build, so an `lg wba` run inside the
    /// China build's child never takes the China home for its own.
    #[must_use]
    pub const fn source_home_env(self) -> &'static str {
        match self {
            Self::China => "LIFTGATE_WORKBUDDY_SOURCE_HOME",
            Self::International => "LIFTGATE_WORKBUDDY_AI_SOURCE_HOME",
        }
    }

    /// The variable naming the build's application for `lg wb`, like `--workbuddy-bin`.
    #[must_use]
    pub const fn bin_env(self) -> &'static str {
        match self {
            Self::China => "WORKBUDDY_BIN",
            Self::International => "WORKBUDDY_AI_BIN",
        }
    }

    const fn other(self) -> Self {
        match self {
            Self::China => Self::International,
            Self::International => Self::China,
        }
    }

    /// The config home's directory name in the user's home directory.
    #[must_use]
    pub const fn default_home_dir_name(self) -> &'static str {
        match self {
            Self::China => ".workbuddy",
            Self::International => ".workbuddy-ai",
        }
    }
}

/// Why a managed home could not be prepared or its models written.
#[derive(Debug, Error)]
pub enum WorkBuddyHomeError {
    #[error("failed to access `{}`", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("`{}` is larger than {limit} bytes", path.display())]
    ModelsTooLarge { path: PathBuf, limit: u64 },
    /// The parse error is left out: it quotes the file, which may hold keys.
    #[error(
        "`{}` is not a WorkBuddy model list (a JSON list, or an object with a `models` list)",
        path.display()
    )]
    InvalidModels { path: PathBuf },
    #[error("expected `{}` to be a directory of Liftgate's own, not a link", path.display())]
    RedirectedHome { path: PathBuf },
    #[error(transparent)]
    State(#[from] StateFileError),
    #[error(transparent)]
    Link(#[from] LinkError),
}

fn io_error(path: &Path, source: io::Error) -> WorkBuddyHomeError {
    WorkBuddyHomeError::Io {
        path: path.to_owned(),
        source,
    }
}

/// The user's own config home of `build` when the environment names it: the home `lg wb` was
/// started from ([`Build::source_home_env`], set in its WorkBuddy child), else
/// `WORKBUDDY_CONFIG_DIR`, else `CODEBUDDY_CONFIG_DIR`. Inside the other build's `lg wb` child
/// those two name that child's managed home, so they are not read there. `None` means the
/// build's default ([`default_native_home`]).
#[must_use]
pub fn native_home_override(build: Build) -> Option<PathBuf> {
    let var = |name| std::env::var_os(name).filter(|value| !value.is_empty());
    if let Some(home) = var(build.source_home_env()) {
        return Some(PathBuf::from(home));
    }
    if var(build.other().source_home_env()).is_some() {
        return None;
    }
    var(CONFIG_DIR_ENV)
        .or_else(|| var(CODEBUDDY_CONFIG_DIR_ENV))
        .map(PathBuf::from)
}

/// The build's own config home in `user_home`: `.workbuddy` or `.workbuddy-ai`.
#[must_use]
pub fn default_native_home(build: Build, user_home: &Path) -> PathBuf {
    user_home.join(build.default_home_dir_name())
}

/// What is shared with the user's own config home, and how.
const SHARED: [(&str, Shared); 9] = [
    ("projects", Shared::HistoryDir),
    ("file-history", Shared::HistoryDir),
    ("plans", Shared::Dir),
    ("blobs", Shared::Dir),
    ("agents", Shared::Dir),
    ("plugins", Shared::Dir),
    ("skills", Shared::Dir),
    ("commands", Shared::Dir),
    ("CODEBUDDY.md", Shared::File),
];

/// What a managed home is made from.
#[derive(Debug, Clone, Copy)]
pub struct HomeSpec<'a> {
    /// Liftgate's state root.
    pub state_root: &'a Path,
    pub build: Build,
    /// The user's own config home.
    pub native_home: &'a Path,
    /// The gateway's base URL with its provider route, without a launch scope.
    pub endpoint: &'a str,
}

/// A prepared managed home.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedHome {
    /// The directory to run WorkBuddy with as `WORKBUDDY_CONFIG_DIR`.
    pub home: PathBuf,
    /// The user's own config home, absolute.
    pub native_home: PathBuf,
}

impl ManagedHome {
    /// The home's `models.json`.
    #[must_use]
    pub fn models_path(&self) -> PathBuf {
        self.home.join(models::MODELS_FILE)
    }
}

/// Creates the managed home for `spec` (owner-only) and refreshes its links into the user's own
/// config home. The models are written by [`sync_models`].
pub fn prepare(spec: &HomeSpec<'_>) -> Result<ManagedHome, WorkBuddyHomeError> {
    let native = std::path::absolute(spec.native_home)
        .map_err(|source| io_error(spec.native_home, source))?;
    let homes = spec.state_root.join(HOMES_DIR);
    let home = homes.join(home_id(spec.build, &native, spec.endpoint));
    // Never write a key through a link put in place of these directories.
    if is_redirected(&[&homes, &home]) {
        return Err(WorkBuddyHomeError::RedirectedHome { path: home });
    }
    create_private_dir_all(&home)?;
    let home = dunce::canonicalize(&home).map_err(|source| io_error(&home, source))?;
    share_all(&native, &home, &SHARED)?;
    Ok(ManagedHome {
        home,
        native_home: native,
    })
}

/// One home per build, config home and endpoint. The key is left out, so a new key replaces the
/// old one in place instead of leaving it behind in another directory.
fn home_id(build: Build, native: &Path, endpoint: &str) -> String {
    liftgate_home_links::home_id(&[
        build.id().as_bytes(),
        native.as_os_str().as_encoded_bytes(),
        endpoint.as_bytes(),
    ])
}

#[cfg(test)]
mod tests;
