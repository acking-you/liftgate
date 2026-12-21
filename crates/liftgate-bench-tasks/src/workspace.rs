use super::{
    Error, INSTALL_TIMEOUT, Result, Settings,
    process::{DEFAULT_TIMEOUT, checked, git},
};
use liftgate_bench_core::{CATALOG, Task};
use liftgate_executable_path::{canonicalize_clean, resolve_bun_binary};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::LazyLock,
};
use tempfile::TempDir;
use tokio::{fs, process::Command};

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
pub(super) enum Change {
    Revision(String),
    Replace([String; 2]),
}
pub(super) type Setup = BTreeMap<String, Change>;
pub(super) static SETUPS: LazyLock<BTreeMap<String, Setup>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../bench/tasks/setup.json"))
        .expect("bundled source changes match the schema")
});

pub struct Work {
    _dir: TempDir,
    pub path: PathBuf,
}
impl Work {
    pub fn new() -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let path = canonicalize_clean(dir.path());
        Ok(Self { _dir: dir, path })
    }
}

/// Shared read-only starting tree, materialized from Git objects, never from a working diff.
pub struct Source {
    work: Work,
    pub settings: Settings,
}
impl Source {
    pub async fn load(settings: Settings, tasks: &[&Task]) -> Result<Self> {
        let work = Work::new()?;
        let dest = work.path.join("source");
        archive(&settings.repo, &dest).await?;
        if tasks.iter().any(|t| t.web()) {
            checked(
                Command::new(resolve_bun_binary().ok_or(Error::Bun)?)
                    .args(["install", "--frozen-lockfile", "--ignore-scripts"])
                    .current_dir(dest.join("web")),
                INSTALL_TIMEOUT,
            )
            .await?;
        }
        if tasks.iter().any(|t| !t.web()) && !settings.vendor.is_dir() {
            let parent = settings.vendor.parent().ok_or(Error::Environment)?;
            fs::create_dir_all(parent).await?;
            let scratch = tempfile::tempdir_in(parent)?;
            let vendor = scratch.path().join("vendor");
            checked(
                Command::new("cargo")
                    .args(["vendor", "--locked"])
                    .arg(&vendor)
                    .current_dir(&dest),
                INSTALL_TIMEOUT,
            )
            .await?;
            if let Err(e) = fs::rename(vendor, &settings.vendor).await
                && !settings.vendor.is_dir()
            {
                return Err(e.into());
            }
        }
        Ok(Self { work, settings })
    }

    pub async fn prepare(&self, task: &Task, tree: &Path) -> Result<()> {
        if tree.try_exists()? {
            return Err(Error::Exists);
        }
        if let Some(parent) = tree.parent() {
            fs::create_dir_all(parent).await?;
        }
        let src = self.work.path.join("source");
        let flag = if cfg!(target_os = "macos") {
            "-Rc"
        } else {
            "-a"
        };
        checked(
            Command::new("cp").arg(flag).arg(src).arg(tree),
            DEFAULT_TIMEOUT,
        )
        .await?;
        let root = canonicalize_clean(tree);
        if let Some(setup) = SETUPS.get(&task.id) {
            for (file, change) in setup {
                let path = root.join(file);
                match change {
                    Change::Revision(id) => {
                        let bytes = checked(
                            git(&self.settings.repo)
                                .arg("show")
                                .arg(format!("{id}:{file}")),
                            DEFAULT_TIMEOUT,
                        )
                        .await?;
                        fs::write(path, bytes).await?;
                    }
                    Change::Replace([from, to]) => {
                        let text = fs::read_to_string(&path).await?;
                        if text.matches(from).count() != 1 {
                            return Err(Error::Fixture);
                        }
                        fs::write(path, text.replacen(from, to, 1)).await?;
                    }
                }
            }
        }
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["add", "--all"],
            &["add", "-f", "--", "deps/better_mimalloc_rs"],
            &[
                "-c",
                "user.name=Bench",
                "-c",
                "user.email=bench@localhost",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "Liftgate",
            ],
        ] {
            checked(git(&root).args(args), DEFAULT_TIMEOUT).await?;
        }
        Ok(())
    }
}

async fn archive(repo: &Path, out: &Path) -> Result<()> {
    let mut pending = vec![(repo.to_owned(), CATALOG.base.clone(), out.to_owned())];
    while let Some((source, revision, target)) = pending.pop() {
        fs::create_dir_all(&target).await?;
        let tmp = tempfile::tempdir()?;
        let tar = tmp.path().join("source.tar");
        checked(
            git(&source)
                .args(["archive", "--format=tar", "--output"])
                .arg(&tar)
                .arg(&revision),
            DEFAULT_TIMEOUT,
        )
        .await?;
        checked(
            Command::new("tar")
                .arg("-xf")
                .arg(tar)
                .arg("-C")
                .arg(&target),
            DEFAULT_TIMEOUT,
        )
        .await?;
        let files = checked(
            git(&source).args(["ls-tree", "-r", &revision]),
            DEFAULT_TIMEOUT,
        )
        .await?;
        for line in String::from_utf8(files)?.lines() {
            if let Some(sub) = line.strip_prefix("160000 commit ") {
                let (sha, name) = sub.split_once('\t').ok_or(Error::Fixture)?;
                let path = source.join(name);
                if !path.join(".git").exists() {
                    return Err(Error::Submodules);
                }
                pending.push((path, sha.to_owned(), target.join(name)));
            }
        }
    }
    Ok(())
}

// Use the verifier's index, so candidate commits and ignored build output cannot replace tests.
pub(super) async fn deliver(candidate: &Path, verifier: &Path, task: &Task) -> Result<Option<u64>> {
    if !candidate.is_dir() {
        return Err(Error::Environment);
    }
    let candidate = canonicalize_clean(candidate);
    let mut names = BTreeSet::new();
    for args in [
        &[
            "diff",
            "--name-only",
            "--no-ext-diff",
            "--no-renames",
            "-z",
            "HEAD",
        ][..],
        &["ls-files", "--others", "--exclude-standard", "-z"],
    ] {
        let bytes = checked(
            git(verifier).arg("--work-tree").arg(&candidate).args(args),
            DEFAULT_TIMEOUT,
        )
        .await?;
        let Ok(text) = String::from_utf8(bytes) else {
            return Ok(None);
        };
        names.extend(text.split_terminator('\0').map(String::from));
    }
    if !(1..=30).contains(&names.len()) {
        return Ok(None);
    }
    let prefix = format!("{}/", task.scope_path());
    for name in &names {
        let path = candidate.join(name);
        let valid_type = if task.web() {
            name.ends_with(".ts") || name.ends_with(".tsx")
        } else {
            name.ends_with(".rs")
        };
        if !name.starts_with(&prefix)
            || !valid_type
            || name.contains("/__tests__/")
            || name.contains(".test.")
            || !path.is_file()
            || canonicalize_clean(&path) != path
            || fs::metadata(&path).await?.len() > 2_000_000
        {
            return Ok(None);
        }
        let dest = verifier.join(name);
        fs::create_dir_all(dest.parent().ok_or(Error::Fixture)?).await?;
        fs::copy(path, dest).await?;
    }
    checked(
        git(verifier).args(["add", "--"]).args(names),
        DEFAULT_TIMEOUT,
    )
    .await?;
    let diff = checked(
        git(verifier).args(["diff", "--cached", "--no-ext-diff", "--no-renames"]),
        DEFAULT_TIMEOUT,
    )
    .await?;
    let binary = b"Binary files ";
    Ok(
        ((1..=512_000).contains(&diff.len()) && !diff.windows(binary.len()).any(|s| s == binary))
            .then_some(diff.len() as u64),
    )
}
