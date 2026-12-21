//! Build-time only. Each binary decides how to embed its dashboard.
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    time::SystemTime,
};

fn enabled(name: &str) -> bool {
    println!("cargo:rerun-if-env-changed={name}");
    env::var(name).is_ok_and(|s| s == "1" || s.eq_ignore_ascii_case("true"))
}

fn newer(path: &Path, since: SystemTime) -> bool {
    let Ok(meta) = path.symlink_metadata() else {
        return false;
    };
    meta.modified().is_ok_and(|t| t > since)
        || meta.is_dir()
            && fs::read_dir(path)
                .is_ok_and(|mut dir| dir.any(|entry| entry.is_ok_and(|e| newer(&e.path(), since))))
}

/// Watch all build inputs and return the available distribution directory.
/// A prebuilt dashboard can be embedded without Bun during cross-compilation.
pub fn prepare(root: &Path, sources: &[&str], build_debug: bool) -> Option<PathBuf> {
    let skip = enabled("LIFTGATE_SKIP_WEB_BUILD");
    let force = enabled("LIFTGATE_REBUILD_WEB");
    let required = enabled("LIFTGATE_REQUIRE_EMBEDDED_WEB");
    let release = env::var("PROFILE").as_deref() == Ok("release");
    let dist = root.join("dist");
    let html = dist.join("index.html");
    let inputs = ["src", "package.json", "bun.lock", "tsconfig.json"]
        .into_iter()
        .chain(sources.iter().copied())
        .map(|p| root.join(p));
    if root.join("package.json").is_file() {
        for path in inputs.clone() {
            println!("cargo:rerun-if-changed={}", path.display());
        }
        let installed = root.join("node_modules").is_dir();
        let stale = || {
            fs::metadata(&html)
                .and_then(|m| m.modified())
                .ok()
                .is_none_or(|time| inputs.into_iter().any(|path| newer(&path, time)))
        };
        let build = release || build_debug && (installed || required);
        if !skip
            && (force || build && stale())
            && let Some(bun) = liftgate_executable_path::resolve_bun_binary()
        {
            // Package scripts may themselves invoke Bun by name.
            let path = env::var_os("PATH").unwrap_or_default();
            let path = env::join_paths(
                bun.parent()
                    .into_iter()
                    .map(PathBuf::from)
                    .chain(env::split_paths(&path)),
            )
            .unwrap_or(path);
            let run = |args: &[&str]| {
                Command::new(&bun)
                    .env("PATH", &path)
                    .args(args)
                    .current_dir(root)
                    .status()
                    .is_ok_and(|s| s.success())
            };
            let ready = !release && installed || run(&["install", "--frozen-lockfile"]);
            if !ready || !run(&["run", "build"]) {
                assert!(!required, "building {} failed", root.display());
                println!(
                    "cargo:warning=Could not rebuild the dashboard in {}",
                    root.display()
                );
            }
        }
    }
    if html.is_file() {
        println!("cargo:rerun-if-changed={}", dist.display());
        Some(dist)
    } else {
        assert!(!required, "missing required dashboard {}", html.display());
        None
    }
}
