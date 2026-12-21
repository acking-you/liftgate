use super::{MAX_DOCUMENT, Result, Run, Summary, Trace, Uuid};
use liftgate_bench_search::{self as search, Hit, Index, Query, Scope};
use liftgate_state_file::{create_private_dir_all, read_json_bounded, write_private};
use serde::{Deserialize, de::DeserializeOwned};
use std::{
    cmp::Reverse,
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::SystemTime,
};
use tokio::task::spawn_blocking;

#[derive(Clone)]
pub(super) struct Directory {
    root: PathBuf,
    runs: Arc<Mutex<HashMap<Uuid, Cached>>>,
    traces: Arc<Mutex<HashMap<Uuid, Cached>>>,
}

#[derive(Deserialize)]
struct Header {
    summary: Summary,
}

#[derive(PartialEq, Eq)]
struct Stamp {
    modified: SystemTime,
    bytes: u64,
}

struct Cached {
    stamp: Stamp,
    summary: Option<Summary>,
    index: Option<Index>,
}

impl Directory {
    pub fn open(root: PathBuf) -> Result<Self> {
        create_private_dir_all(&root.join("runs"))?;
        Ok(Self {
            root,
            runs: Arc::default(),
            traces: Arc::default(),
        })
    }
    fn path(&self, id: Uuid, ordinal: Option<u32>) -> PathBuf {
        match ordinal {
            None => self.root.join(format!("runs/{id}.json")),
            Some(n) => self.root.join(format!("traces/{id}/{n}.json")),
        }
    }
    pub async fn write(&self, id: Uuid, ordinal: Option<u32>, data: String) -> Result<()> {
        let path = self.path(id, ordinal);
        let cache = if ordinal.is_some() {
            self.traces.clone()
        } else {
            self.runs.clone()
        };
        spawn_blocking(move || {
            if let Some(dir) = path.parent() {
                create_private_dir_all(dir)?;
            }
            write_private(&path, data.as_bytes())?;
            cache.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            Ok(())
        })
        .await?
    }
    pub async fn read<T: DeserializeOwned + Send + 'static>(
        &self,
        id: Uuid,
        ordinal: Option<u32>,
    ) -> Result<Option<T>> {
        let path = self.path(id, ordinal);
        Ok(spawn_blocking(move || read_json_bounded(&path, MAX_DOCUMENT as u64)).await??)
    }

    // One lazily built segment per run. File stamps also invalidate changes made by
    // another lg-bench process. Trace folders are append-only and scanned separately.
    fn with_segments<T>(
        &self,
        traces: bool,
        search: bool,
        requested: Option<Uuid>,
        read: impl FnOnce(Vec<&Cached>) -> T,
    ) -> Result<T> {
        let (dir, lock) = if traces {
            ("traces", &self.traces)
        } else {
            ("runs", &self.runs)
        };
        let mut cache = lock.lock().unwrap_or_else(|e| e.into_inner());
        let dir = self.root.join(dir);
        if !dir.try_exists()? {
            cache.clear();
            return Ok(read(Vec::new()));
        }
        let mut ids = Vec::new();
        for item in fs::read_dir(dir)? {
            let item = item?;
            let kind = item.file_type()?;
            let path = item.path();
            let name = if traces && kind.is_dir() {
                path.file_name()
            } else if !traces && kind.is_file() && path.extension().is_some_and(|e| e == "json") {
                path.file_stem()
            } else {
                continue;
            };
            let Some(id) = name
                .and_then(|s| s.to_str())
                .and_then(|s| s.parse::<Uuid>().ok())
            else {
                continue;
            };
            if requested.is_some_and(|filter| filter != id) {
                continue;
            }
            let meta = item.metadata()?;
            let stamp = Stamp {
                modified: meta.modified()?,
                bytes: meta.len(),
            };
            if !cache
                .get(&id)
                .is_some_and(|s| s.stamp == stamp && (!search || s.index.is_some()))
            {
                let (summary, index) = if traces {
                    (None, Some(trace_segment(&path, id)?))
                } else if search {
                    let Some(run) = read_json_bounded::<Run>(&path, MAX_DOCUMENT as u64)? else {
                        continue;
                    };
                    let index = search::pairs(Some(id), &run.report).collect();
                    (Some(run.summary), Some(index))
                } else {
                    let Some(header) = read_json_bounded::<Header>(&path, MAX_DOCUMENT as u64)?
                    else {
                        continue;
                    };
                    (Some(header.summary), None)
                };
                cache.insert(
                    id,
                    Cached {
                        stamp,
                        summary,
                        index,
                    },
                );
            }
            ids.push(id);
        }
        if requested.is_none() && cache.len() != ids.len() {
            let live: std::collections::HashSet<_> = ids.iter().copied().collect();
            cache.retain(|k, _| live.contains(k));
        }
        ids.sort_unstable_by_key(|id| {
            Reverse((
                cache
                    .get(id)
                    .and_then(|v| v.summary.as_ref())
                    .map(|s| s.created_ms),
                *id,
            ))
        });
        Ok(read(ids.iter().filter_map(|id| cache.get(id)).collect()))
    }
    pub async fn list(&self, limit: usize, offset: usize) -> Result<Vec<Summary>> {
        let db = self.clone();
        spawn_blocking(move || {
            db.with_segments(false, false, None, |rows| {
                rows.into_iter()
                    .filter_map(|s| s.summary.as_ref())
                    .skip(offset)
                    .take(limit)
                    .cloned()
                    .collect()
            })
        })
        .await?
    }
    pub async fn search(&self, q: Query) -> Result<Vec<Hit>> {
        let db = self.clone();
        spawn_blocking(move || {
            db.with_segments(q.scope() == Scope::Traces, true, q.run_id(), |rows| {
                rows.into_iter()
                    .filter_map(|s| s.index.as_ref())
                    .flat_map(|i| i.hits(&q))
                    .skip(q.offset())
                    .take(q.limit())
                    .cloned()
                    .collect()
            })
        })
        .await?
    }
}

fn trace_segment(path: &Path, id: Uuid) -> Result<Index> {
    let mut docs = Vec::new();
    for item in fs::read_dir(path)? {
        let item = item?;
        let path = item.path();
        if item.file_type()?.is_file()
            && path.extension().is_some_and(|e| e == "json")
            && let Some(trace) = read_json_bounded::<Trace>(&path, MAX_DOCUMENT as u64)?
        {
            docs.push(search::trace(id, &trace));
        }
    }
    docs.sort_unstable_by_key(|d| d.hit.ordinal);
    Ok(docs.into_iter().collect())
}
