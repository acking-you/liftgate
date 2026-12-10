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
//!   `skills`, `commands`, `CODEBUDDY.md`) are links into the user's own config home when it has
//!   them, so sessions started in plain WorkBuddy and in `lg wb` are listed in both. On Windows,
//!   directories are junctions, which need no privilege; files are shared only where symbolic
//!   links are allowed.
//! - Settings, MCP configuration and approvals are the home's own: they start empty and are
//!   never copied, because the user's `settings.json` may carry credentials.
//!
//! Nothing here writes into the user's own config home: links only point into it.

#![forbid(unsafe_code)]

use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use liftgate_state_file::{StateFileError, create_private_dir_all};
use sha2::{Digest as _, Sha256};
use thiserror::Error;

mod models;

pub use models::{
    CatalogModel, ModelsSync, REDACTED, SyncOutcome, VENDOR, preview_models, preview_removal,
    remove_models, sync_models,
};

/// The variable WorkBuddy reads its config home from first.
pub const CONFIG_DIR_ENV: &str = "WORKBUDDY_CONFIG_DIR";
/// The CodeBuddy Code CLI's own variable, which WorkBuddy reads when [`CONFIG_DIR_ENV`] is unset.
pub const CODEBUDDY_CONFIG_DIR_ENV: &str = "CODEBUDDY_CONFIG_DIR";
/// Set in the WorkBuddy child of `lg wb` to the user's own config home, which
/// [`CONFIG_DIR_ENV`] no longer names there.
pub const SOURCE_HOME_ENV: &str = "LIFTGATE_WORKBUDDY_SOURCE_HOME";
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
    #[error("failed to render the WorkBuddy model list `{}`", path.display())]
    RenderModels {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error("expected `{}` to be a directory of Liftgate's own, not a link", path.display())]
    RedirectedHome { path: PathBuf },
    #[error(transparent)]
    State(#[from] StateFileError),
}

fn io_error(path: &Path, source: io::Error) -> WorkBuddyHomeError {
    WorkBuddyHomeError::Io {
        path: path.to_owned(),
        source,
    }
}

/// The user's own config home when the environment names it: the home `lg wb` was started from
/// ([`SOURCE_HOME_ENV`], set in its WorkBuddy child), else `WORKBUDDY_CONFIG_DIR`, else
/// `CODEBUDDY_CONFIG_DIR`. `None` means the build's default ([`default_native_home`]).
#[must_use]
pub fn native_home_override() -> Option<PathBuf> {
    [SOURCE_HOME_ENV, CONFIG_DIR_ENV, CODEBUDDY_CONFIG_DIR_ENV]
        .into_iter()
        .find_map(|name| std::env::var_os(name).filter(|value| !value.is_empty()))
        .map(PathBuf::from)
}

/// The build's own config home in `user_home`: `.workbuddy` or `.workbuddy-ai`.
#[must_use]
pub fn default_native_home(build: Build, user_home: &Path) -> PathBuf {
    user_home.join(build.default_home_dir_name())
}

/// What is shared with the user's own config home, and how.
const SHARED: [(&str, Shared); 9] = [
    ("projects", Shared::Dir),
    ("file-history", Shared::Dir),
    ("plans", Shared::Dir),
    ("blobs", Shared::Dir),
    ("agents", Shared::Dir),
    ("plugins", Shared::Dir),
    ("skills", Shared::Dir),
    ("commands", Shared::Dir),
    ("CODEBUDDY.md", Shared::File),
];

/// Both kinds are linked only once the user's home has the entry: nothing is created there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shared {
    Dir,
    File,
}

impl Shared {
    const fn is_dir(self) -> bool {
        match self {
            Self::Dir => true,
            Self::File => false,
        }
    }
}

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

/// The managed home `spec` names, without creating it.
pub fn home_path(spec: &HomeSpec<'_>) -> Result<PathBuf, WorkBuddyHomeError> {
    let native = std::path::absolute(spec.native_home)
        .map_err(|source| io_error(spec.native_home, source))?;
    Ok(spec
        .state_root
        .join(HOMES_DIR)
        .join(home_id(spec.build, &native, spec.endpoint)))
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
    for (name, kind) in SHARED {
        share(&native.join(name), &home.join(name), kind)?;
    }
    Ok(ManagedHome {
        home,
        native_home: native,
    })
}

/// Whether any of `paths` is a link, which a directory of Liftgate's own never is.
#[must_use]
pub fn is_redirected(paths: &[&Path]) -> bool {
    paths
        .iter()
        .any(|path| fs::symlink_metadata(path).is_ok_and(|meta| meta.is_symlink()))
}

/// One home per build, config home and endpoint. The key is left out, so a new key replaces the
/// old one in place instead of leaving it behind in another directory.
fn home_id(build: Build, native: &Path, endpoint: &str) -> String {
    let mut digest = Sha256::new();
    for part in [
        build.id().as_bytes(),
        native.as_os_str().as_encoded_bytes(),
        endpoint.as_bytes(),
    ] {
        digest.update(part.len().to_le_bytes());
        digest.update(part);
    }
    let mut id = String::with_capacity(32);
    for byte in digest.finalize().iter().take(16) {
        let _ = write!(id, "{byte:02x}");
    }
    id
}

/// Links `link` to `target` once the user's home has `target`. An entry WorkBuddy created in the
/// managed home before the user's own home had one is kept as it is: replacing it could lose
/// what WorkBuddy wrote there. A link whose target is gone is removed, so WorkBuddy can create
/// the entry again instead of failing on it.
fn share(target: &Path, link: &Path, kind: Shared) -> Result<(), WorkBuddyHomeError> {
    let wanted = target.exists();
    match fs::symlink_metadata(link) {
        Ok(meta) if meta.is_symlink() => {
            if wanted && links_to(link, target) {
                return Ok(());
            }
            remove_link(link, kind).map_err(|source| io_error(link, source))?;
        }
        Ok(_) => return Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(source) => return Err(io_error(link, source)),
    }
    if wanted {
        create_link(target, link, kind)
    } else {
        Ok(())
    }
}

fn links_to(link: &Path, target: &Path) -> bool {
    fs::read_link(link).is_ok_and(|points_to| points_to == target)
        || matches!(
            (dunce::canonicalize(link), dunce::canonicalize(target)),
            (Ok(a), Ok(b)) if a == b
        )
}

/// Windows removes a directory link (a junction or a symbolic link) as a directory.
fn remove_link(link: &Path, kind: Shared) -> io::Result<()> {
    if cfg!(windows) && kind.is_dir() {
        fs::remove_dir(link)
    } else {
        fs::remove_file(link)
    }
}

#[cfg(unix)]
fn create_link(target: &Path, link: &Path, _kind: Shared) -> Result<(), WorkBuddyHomeError> {
    std::os::unix::fs::symlink(target, link).map_err(|source| io_error(link, source))
}

#[cfg(windows)]
fn create_link(target: &Path, link: &Path, kind: Shared) -> Result<(), WorkBuddyHomeError> {
    const ERROR_PRIVILEGE_NOT_HELD: i32 = 1314;
    let linked = if kind.is_dir() {
        junction::create(target, link)
    } else {
        std::os::windows::fs::symlink_file(target, link)
    };
    match linked {
        // Without the right to create symbolic links the file stays unshared.
        Err(err) if !kind.is_dir() && err.raw_os_error() == Some(ERROR_PRIVILEGE_NOT_HELD) => {
            Ok(())
        }
        linked => linked.map_err(|source| io_error(link, source)),
    }
}

#[cfg(test)]
mod tests;
