//! The routing configuration on disk, under `<state root>/routing/`:
//!
//! - `graphs/<id>.json`: one graph each (the built-in default graph only once it was changed);
//! - `bindings.json`: the global default graph and harness bindings;
//! - `revisions/<id>/<revision>.json`: the last 50 revisions of each graph;
//! - `meta.json`: the configuration revision and the last 200 commits;
//! - `changesets/<id>.json`: drafts not yet committed;
//! - `fragments.json`: the fragment library (at most 64 saved fragments);
//! - `settings.json`: how routing changes are made (whether an agent's commit waits for review).
//!
//! Every file is written atomically and readable by its owner only. A graph or bindings file
//! that does not parse is reported, never replaced. No async runtime or HTTP.

#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};

use std::collections::BTreeMap;

use liftgate_route_graph::{
    Bindings, ConfigDiff, Fragment, GraphChange, MAX_NODES, RouteGraph, RouteId, RoutingConfig,
};
use liftgate_state_file::{
    StateFileError, read_json_lenient, read_json_strict, remove_if_exists, write_json_private,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

/// Revisions kept per graph.
pub const MAX_REVISIONS: usize = 50;
/// Commits kept in the log.
pub const MAX_HISTORY: usize = 200;
/// Fragments the library keeps.
pub const MAX_FRAGMENTS: usize = 64;
/// Longest fragment name.
pub const MAX_FRAGMENT_NAME_BYTES: usize = 64;
/// Longest fragment description.
pub const MAX_FRAGMENT_DESCRIPTION_BYTES: usize = 512;

/// Who made a commit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthorKind {
    Dashboard,
    Cli,
    Agent,
    #[default]
    #[serde(other)]
    Unknown,
}

impl AuthorKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dashboard => "dashboard",
            Self::Cli => "cli",
            Self::Agent => "agent",
            Self::Unknown => "unknown",
        }
    }

    /// A person at the dashboard or a terminal, whose commit never waits for review.
    #[must_use]
    pub const fn is_person(self) -> bool {
        matches!(self, Self::Dashboard | Self::Cli)
    }

    /// Reads `X-Liftgate-Client`.
    #[must_use]
    pub fn from_client(raw: Option<&str>) -> Self {
        match raw.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            Some("dashboard") => Self::Dashboard,
            Some("cli" | "lg") => Self::Cli,
            Some("agent" | "mcp") => Self::Agent,
            _ => Self::Unknown,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Author {
    pub kind: AuthorKind,
    /// The session of an agent that committed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
}

/// One commit in the log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitRecord {
    pub revision: u64,
    pub at_ms: u64,
    pub author: Author,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Graphs it changed.
    #[serde(default)]
    pub routes: Vec<RouteId>,
    /// It changed the default graph or a harness binding.
    #[serde(default)]
    pub bindings: bool,
    /// The agent whose commit a person approved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposed_by: Option<Author>,
}

/// Whether an agent's commit takes effect at once or waits for a person.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentCommits {
    /// An agent commits like anyone else.
    #[default]
    Direct,
    /// An agent's commit (or one that names no client) waits until a person commits it from the
    /// dashboard or the CLI.
    Review,
    /// A value a newer version wrote: treated as `review`.
    #[serde(other)]
    Unknown,
}

impl AgentCommits {
    #[must_use]
    pub const fn needs_review(self) -> bool {
        !matches!(self, Self::Direct)
    }
}

/// How routing changes are made; `settings.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RoutingSettings {
    #[serde(default)]
    pub agent_commits: AgentCommits,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// A fragment kept in the library.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedFragment {
    /// Its name: a letter or digit, then letters, digits, `_`, `-` or `.` (at most 64).
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub fragment: Fragment,
    pub saved_ms: u64,
    #[serde(default)]
    pub author: Author,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Why a fragment cannot be saved.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum FragmentError {
    #[error(
        "a fragment name is a letter or digit, then letters, digits, '_', '-' or '.' (at most 64)"
    )]
    InvalidName,
    #[error("the description exceeds {MAX_FRAGMENT_DESCRIPTION_BYTES} bytes")]
    DescriptionTooLong,
    #[error("the fragment holds no node")]
    Empty,
    #[error("the fragment holds more than {MAX_NODES} nodes")]
    TooLarge,
    #[error("the library holds {MAX_FRAGMENTS} fragments; delete one first")]
    LibraryFull,
}

/// Whether `name` can name a fragment.
#[must_use]
pub fn valid_fragment_name(name: &str) -> bool {
    let Some((first, rest)) = name.as_bytes().split_first() else {
        return false;
    };
    name.len() <= MAX_FRAGMENT_NAME_BYTES
        && first.is_ascii_alphanumeric()
        && rest
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

/// Checks `saved` before it goes into the library.
pub fn check_fragment(saved: &SavedFragment) -> Result<(), FragmentError> {
    if !valid_fragment_name(&saved.name) {
        return Err(FragmentError::InvalidName);
    }
    if saved.description.len() > MAX_FRAGMENT_DESCRIPTION_BYTES {
        return Err(FragmentError::DescriptionTooLong);
    }
    if saved.fragment.nodes.is_empty() {
        return Err(FragmentError::Empty);
    }
    let nodes: usize = saved
        .fragment
        .nodes
        .iter()
        .map(liftgate_route_graph::Node::count)
        .sum();
    if nodes > MAX_NODES {
        return Err(FragmentError::TooLarge);
    }
    Ok(())
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct FragmentFile {
    #[serde(default)]
    fragments: Vec<SavedFragment>,
}

#[derive(Debug, Default, Deserialize)]
struct Meta {
    #[serde(default)]
    revision: u64,
    #[serde(default)]
    history: Vec<CommitRecord>,
}

/// [`Meta`] as it is written, without copying the log.
#[derive(Serialize)]
struct MetaOut<'a> {
    revision: u64,
    history: &'a [CommitRecord],
}

/// The commit log with `record` added last, the oldest commits dropped past [`MAX_HISTORY`].
#[must_use]
pub fn append_commit(history: &[CommitRecord], record: CommitRecord) -> Vec<CommitRecord> {
    let skip = history.len().saturating_add(1).saturating_sub(MAX_HISTORY);
    history
        .iter()
        .skip(skip)
        .cloned()
        .chain(std::iter::once(record))
        .collect()
}

/// What [`RoutingStore::load`] found.
#[derive(Debug, Default)]
pub struct Loaded {
    pub config: RoutingConfig,
    pub revision: u64,
    pub history: Vec<CommitRecord>,
}

/// Why the routing configuration could not be read or written.
#[derive(Debug, Error)]
pub enum StoreError {
    #[error(transparent)]
    File(#[from] StateFileError),
    #[error("`{}` holds route `{found}`, not the one its name says", path.display())]
    Misfiled { path: PathBuf, found: RouteId },
    #[error("failed to list `{}`", path.display())]
    List {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// The routing directory; `None` keeps everything in memory (tests, offline previews).
#[derive(Clone, Debug, Default)]
pub struct RoutingStore {
    root: Option<PathBuf>,
}

impl RoutingStore {
    #[must_use]
    pub const fn new(root: Option<PathBuf>) -> Self {
        Self { root }
    }

    /// `<state root>/routing`.
    #[must_use]
    pub fn under_state_root(state_root: &Path) -> Self {
        Self::new(Some(state_root.join("routing")))
    }

    #[must_use]
    pub fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    fn graph_path(root: &Path, id: &RouteId) -> PathBuf {
        root.join("graphs").join(format!("{id}.json"))
    }

    fn revision_dir(root: &Path, id: &RouteId) -> PathBuf {
        root.join("revisions").join(id.as_str())
    }

    /// The configuration on disk, with the built-in default graph when none is stored.
    pub fn load(&self) -> Result<Loaded, StoreError> {
        let Some(root) = &self.root else {
            return Ok(Loaded {
                config: RoutingConfig::builtin(),
                ..Loaded::default()
            });
        };
        let mut config = RoutingConfig::default();
        let graphs = root.join("graphs");
        match fs::read_dir(&graphs) {
            Ok(entries) => {
                let mut paths: Vec<PathBuf> = entries
                    .filter_map(Result::ok)
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|e| e == "json"))
                    .collect();
                paths.sort();
                for path in paths {
                    let Some(graph) = read_json_strict::<RouteGraph>(&path)? else {
                        continue;
                    };
                    let stem = path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or_default();
                    if graph.id.as_str() != stem {
                        return Err(StoreError::Misfiled {
                            path,
                            found: graph.id,
                        });
                    }
                    config.graphs.insert(graph.id.clone(), graph);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(source) => {
                return Err(StoreError::List {
                    path: graphs,
                    source,
                });
            }
        }
        if let Some(bindings) = read_json_strict::<Bindings>(&root.join("bindings.json"))? {
            config.bindings = bindings;
        }
        config.ensure_default();
        let meta = read_json_lenient::<Meta>(&root.join("meta.json")).unwrap_or_default();
        Ok(Loaded {
            config,
            revision: meta.revision,
            history: meta.history,
        })
    }

    /// Writes the commit from `before` to `after`, whose differences are `diff`: the graphs it
    /// adds or changes (and a revision copy of each), the graphs it removes, the bindings, then
    /// configuration revision `revision` and the commit log `history` (the commit's own record
    /// last, as [`append_commit`] makes it).
    pub fn commit(
        &self,
        before: &RoutingConfig,
        after: &RoutingConfig,
        diff: &ConfigDiff,
        revision: u64,
        history: &[CommitRecord],
    ) -> Result<(), StoreError> {
        let Some(root) = &self.root else {
            return Ok(());
        };
        for change in diff
            .graphs
            .iter()
            .filter(|g| g.change != GraphChange::Removed)
        {
            let Some(graph) = after.graphs.get(&change.route) else {
                continue;
            };
            write_json_private(&Self::graph_path(root, &change.route), graph)?;
            let dir = Self::revision_dir(root, &change.route);
            write_json_private(&dir.join(format!("{}.json", graph.revision)), graph)?;
            prune_revisions(&dir)?;
        }
        for change in diff
            .graphs
            .iter()
            .filter(|g| g.change == GraphChange::Removed)
        {
            remove_if_exists(&Self::graph_path(root, &change.route))?;
            let dir = Self::revision_dir(root, &change.route);
            if dir.exists() {
                let _ = fs::remove_dir_all(&dir);
            }
        }
        let bindings = root.join("bindings.json");
        if after.bindings != before.bindings || bindings.exists() {
            if after.bindings == Bindings::default() {
                remove_if_exists(&bindings)?;
            } else {
                write_json_private(&bindings, &after.bindings)?;
            }
        }
        write_json_private(&root.join("meta.json"), &MetaOut { revision, history })?;
        Ok(())
    }

    /// The revisions kept of graph `id`, newest first.
    pub fn revisions(&self, id: &RouteId) -> Result<Vec<u64>, StoreError> {
        let Some(root) = &self.root else {
            return Ok(Vec::new());
        };
        list_revisions(&Self::revision_dir(root, id))
    }

    /// Revision `revision` of graph `id`, when kept.
    pub fn revision(&self, id: &RouteId, revision: u64) -> Result<Option<RouteGraph>, StoreError> {
        let Some(root) = &self.root else {
            return Ok(None);
        };
        Ok(read_json_strict(
            &Self::revision_dir(root, id).join(format!("{revision}.json")),
        )?)
    }

    /// The fragment library; empty when none is kept. A file that does not parse is reported.
    pub fn fragments(&self) -> Result<Vec<SavedFragment>, StoreError> {
        let Some(root) = &self.root else {
            return Ok(Vec::new());
        };
        Ok(
            read_json_strict::<FragmentFile>(&root.join("fragments.json"))?
                .map(|f| f.fragments)
                .unwrap_or_default(),
        )
    }

    /// Writes the fragment library.
    pub fn save_fragments(&self, fragments: &[SavedFragment]) -> Result<(), StoreError> {
        let Some(root) = &self.root else {
            return Ok(());
        };
        let path = root.join("fragments.json");
        if fragments.is_empty() {
            return Ok(remove_if_exists(&path)?);
        }
        Ok(write_json_private(
            &path,
            &FragmentFile {
                fragments: fragments.to_vec(),
            },
        )?)
    }

    /// The routing settings; the defaults when none are kept. A file that does not parse is
    /// reported.
    pub fn settings(&self) -> Result<RoutingSettings, StoreError> {
        let Some(root) = &self.root else {
            return Ok(RoutingSettings::default());
        };
        Ok(read_json_strict::<RoutingSettings>(&root.join("settings.json"))?.unwrap_or_default())
    }

    /// Writes the routing settings.
    pub fn save_settings(&self, settings: &RoutingSettings) -> Result<(), StoreError> {
        let Some(root) = &self.root else {
            return Ok(());
        };
        Ok(write_json_private(&root.join("settings.json"), settings)?)
    }

    /// Saves a draft.
    pub fn save_draft<T: Serialize>(&self, id: &str, draft: &T) -> Result<(), StoreError> {
        let Some(root) = &self.root else {
            return Ok(());
        };
        Ok(write_json_private(
            &root.join("changesets").join(format!("{id}.json")),
            draft,
        )?)
    }

    /// Every saved draft that still parses.
    #[must_use]
    pub fn drafts<T: DeserializeOwned>(&self) -> Vec<T> {
        let Some(root) = &self.root else {
            return Vec::new();
        };
        let Ok(entries) = fs::read_dir(root.join("changesets")) else {
            return Vec::new();
        };
        entries
            .filter_map(Result::ok)
            .filter_map(|e| read_json_lenient(&e.path()))
            .collect()
    }

    pub fn delete_draft(&self, id: &str) -> Result<(), StoreError> {
        let Some(root) = &self.root else {
            return Ok(());
        };
        Ok(remove_if_exists(
            &root.join("changesets").join(format!("{id}.json")),
        )?)
    }
}

fn list_revisions(dir: &Path) -> Result<Vec<u64>, StoreError> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => {
            return Err(StoreError::List {
                path: dir.to_path_buf(),
                source,
            });
        }
    };
    let mut revisions: Vec<u64> = entries
        .filter_map(Result::ok)
        .filter_map(|e| {
            e.path()
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| s.parse().ok())
        })
        .collect();
    revisions.sort_unstable_by(|a, b| b.cmp(a));
    Ok(revisions)
}

fn prune_revisions(dir: &Path) -> Result<(), StoreError> {
    for old in list_revisions(dir)?.into_iter().skip(MAX_REVISIONS) {
        remove_if_exists(&dir.join(format!("{old}.json")))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
