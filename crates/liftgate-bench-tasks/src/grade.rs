use super::{
    Error, Result, Source, Work, checker,
    process::{DEFAULT_TIMEOUT, execute, isolate},
    workspace::deliver,
};
use liftgate_bench_core::{Checks, Task};
use liftgate_executable_path::{find_on_path, resolve_bun_binary};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};
use tokio::{fs, process::Command};

const WEB: &str = r#"
const checks = (await import("./bench-case.ts")).default
if (checks.length !== 6) throw Error()
const mask = checks.map(fn => {
  try { return fn() === true ? "1" : "0" } catch { return "0" }
})
console.log("BENCH_RESULT " + mask.join(""))
"#;
const RUST: &str = r#"
fn main() {
    let bits: String = (0..6)
        .map(|i| match std::panic::catch_unwind(|| cases(i)) {
            Ok(true) => '1',
            _ => '0',
        }).collect();
    println!("BENCH_RESULT {bits}");
}
"#;

#[derive(Serialize)]
pub struct Outcome {
    pub build: bool,
    pub checks: Checks,
    pub scope_ok: bool,
    pub patch_bytes: Option<u64>,
}
impl Outcome {
    pub fn resolved(&self) -> bool {
        self.build && self.scope_ok && self.checks.passes() == 6
    }
}
pub fn sandbox(policy: &str) -> Result<Command> {
    if let Some(path) = std::env::var_os("BENCH_SANDBOX") {
        if !Path::new(&path).is_absolute()
            || !liftgate_executable_path::is_executable_file(Path::new(&path))
        {
            return Err(Error::Sandbox);
        }
        let mut cmd = Command::new(path);
        cmd.args([policy, "--"]);
        return Ok(cmd);
    }
    let mut cmd = Command::new(find_on_path(&["codex"]).ok_or(Error::Sandbox)?);
    cmd.args(["sandbox", "-c"])
        .arg(format!("sandbox_mode=\"{policy}\""));
    Ok(cmd)
}

// A non-terminating candidate fails its checks. Build and infrastructure
// errors still invalidate the trial.
async fn acceptance(cmd: &mut Command) -> Result<Vec<u8>> {
    match execute(cmd, DEFAULT_TIMEOUT).await {
        Ok(out) if out.status.success() => Ok(out.stdout),
        Ok(_) | Err(Error::Timeout) => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

struct Judge<'a> {
    tree: &'a Path,
    home: &'a Path,
    vendor: &'a Path,
}
impl Judge<'_> {
    fn command(&self, program: impl AsRef<std::ffi::OsStr>, read_only: bool) -> Result<Command> {
        let mut cmd = sandbox(if read_only {
            "read-only"
        } else {
            "workspace-write"
        })?;
        isolate(&mut cmd, self.home, self.vendor)?;
        cmd.current_dir(self.tree)
            .env("CARGO_TARGET_DIR", self.tree.join("target"))
            .arg(program);
        Ok(cmd)
    }
    async fn web(&self, source: &str) -> Result<(bool, Vec<u8>)> {
        let cwd = self.tree.join("web");
        let bun = resolve_bun_binary().ok_or(Error::Bun)?;
        let output = execute(
            self.command(&bun, false)?
                .current_dir(&cwd)
                .args(["run", "typecheck"]),
            DEFAULT_TIMEOUT,
        )
        .await?;
        let build = output.status.success();
        // Only compiler diagnostics count as candidate failures. Missing toolchains invalidate the trial.
        if !build
            && ![&output.stdout, &output.stderr]
                .iter()
                .any(|bytes| String::from_utf8_lossy(bytes).contains("error TS"))
        {
            return Err(Error::Environment);
        }
        fs::write(cwd.join("bench-case.ts"), source).await?;
        let result =
            acceptance(self.command(&bun, true)?.current_dir(cwd).args(["-e", WEB])).await?;
        Ok((build, result))
    }
    async fn rust(&self, scope: &str, source: &str) -> Result<(bool, Vec<u8>)> {
        #[derive(Deserialize)]
        struct Event {
            reason: String,
            target: Option<Target>,
            #[serde(default)]
            filenames: Vec<PathBuf>,
        }
        #[derive(Deserialize)]
        struct Target {
            name: String,
        }
        let mut cargo = self.command("cargo", false)?;
        cargo.args([
            "build",
            "--locked",
            "--offline",
            "--message-format=json",
            "-p",
            scope,
        ]);
        if scope == "liftgate-pi-catalog" {
            cargo.args(["-p", "liftgate-acp-catalog"]);
        }
        let build = execute(&mut cargo, DEFAULT_TIMEOUT).await?;
        let mut libraries = BTreeMap::new();
        let mut dirs = BTreeSet::new();
        let mut diagnostic = false;
        for event in serde_json::Deserializer::from_slice(&build.stdout).into_iter::<Event>() {
            let event = event?;
            diagnostic |= event.reason == "compiler-message";
            let Some(target) = event.target else {
                continue;
            };
            for file in event.filenames {
                let ext = file.extension().and_then(|s| s.to_str());
                if matches!(ext, Some("rlib" | "so" | "dylib")) {
                    dirs.insert(file.parent().ok_or(Error::Environment)?.to_owned());
                }
                if ext == Some("rlib") {
                    libraries.insert(target.name.clone(), file);
                }
            }
        }
        if !build.status.success() {
            return if diagnostic {
                Ok((false, vec![]))
            } else {
                Err(Error::Environment)
            };
        }
        fs::write(self.tree.join("bench_case.rs"), format!("{source}\n{RUST}")).await?;
        let mut rustc = self.command("rustc", false)?;
        rustc.args([
            "--edition",
            "2024",
            "-L",
            "dependency=target/debug/deps",
            "bench_case.rs",
            "-o",
            "acceptance",
        ]);
        for dir in dirs {
            rustc.arg("-L").arg(format!("dependency={}", dir.display()));
        }
        let direct = scope.replace('-', "_");
        for (name, path) in libraries {
            if name == direct || source.contains(&format!("{name}::")) {
                rustc
                    .arg("--extern")
                    .arg(format!("{name}={}", path.display()));
            }
        }
        let linked = execute(&mut rustc, DEFAULT_TIMEOUT).await?;
        if !linked.status.success() {
            if String::from_utf8_lossy(&linked.stderr).contains("E0463") {
                return Err(Error::Environment);
            }
            return Ok((true, vec![]));
        }
        if scope == "liftgate-spill" {
            fs::write(
                self.tree.join("long-00.txt"),
                format!("{}MATCH{}", "a".repeat(12200), "b".repeat(20500)),
            )
            .await?;
            fs::write(
                self.tree.join("rows-00.txt"),
                format!("{}\n", "x".repeat(80)).repeat(255),
            )
            .await?;
        }
        let result = acceptance(&mut self.command("./acceptance", true)?).await?;
        Ok((true, result))
    }
}
impl Source {
    /// None runs the task's baseline for an environment audit.
    pub async fn verify(&self, task: &Task, candidate: Option<&Path>) -> Result<Outcome> {
        let work = Work::new()?;
        let tree = work.path.join("verifier");
        self.prepare(task, &tree).await?;
        let patch_bytes = if let Some(dir) = candidate {
            let Some(bytes) = deliver(dir, &tree, task).await? else {
                return Ok(Outcome {
                    scope_ok: false,
                    build: false,
                    checks: Checks::default(),
                    patch_bytes: None,
                });
            };
            Some(bytes)
        } else {
            None
        };
        let source = checker(&task.id)?;
        let judge = Judge {
            tree: &tree,
            home: &work.path.join("judge"),
            vendor: &self.settings.vendor,
        };
        let (build, result) = if task.web() {
            judge.web(source).await?
        } else {
            judge.rust(&task.scope, source).await?
        };
        let text = String::from_utf8_lossy(&result);
        let mut masks = text
            .lines()
            .filter_map(|s| s.strip_prefix("BENCH_RESULT "))
            .filter_map(|s| Checks::try_from(s.to_owned()).ok());
        let checks = match (masks.next(), masks.next()) {
            (Some(mask), None) => mask,
            _ => Checks::default(),
        };
        Ok(Outcome {
            scope_ok: true,
            patch_bytes,
            build,
            checks,
        })
    }
}
