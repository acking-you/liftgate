use std::{env, fs, path::PathBuf, process::Command};

fn enabled(name: &str) -> bool {
    println!("cargo:rerun-if-env-changed={name}");
    env::var(name).is_ok_and(|s| s == "1" || s.eq_ignore_ascii_case("true"))
}

fn main() {
    let root = PathBuf::from("../../bench");
    let html = root.join("dist/index.html");
    for path in [
        "src",
        "tools/build.js",
        "tasks/catalog.json",
        "openapi.json",
        "data/difficulty.json",
        "data/en.json",
        "data/history.json",
        "data/harnesses.json",
        "data/modes.json",
        "package.json",
        "bun.lock",
        "tsconfig.json",
        "../web/tsconfig.json",
        "../web/THIRD_PARTY_NOTICES.txt",
        "../web/src/theme.css",
        "../web/src/lib/brands.ts",
        "../web/src/lib/locale.ts",
    ] {
        println!("cargo:rerun-if-changed={}", root.join(path).display());
    }
    let skip = enabled("LIFTGATE_SKIP_WEB_BUILD");
    let required = enabled("LIFTGATE_REQUIRE_EMBEDDED_WEB");
    let release = env::var("PROFILE").as_deref() == Ok("release");
    let installed = root.join("node_modules").is_dir();
    if !skip
        && (release || required || installed)
        && let Some(bun) = liftgate_executable_path::resolve_bun_binary()
    {
        // The package's build script also runs Bun as a subprocess.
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
                .current_dir(&root)
                .status()
                .is_ok_and(|s| s.success())
        };
        if (!release && installed) || run(&["install", "--frozen-lockfile"]) {
            assert!(run(&["run", "build"]), "building Liftgate Bench Web failed");
        } else {
            assert!(
                !required,
                "installing Liftgate Bench Web dependencies failed"
            );
            println!("cargo:warning=Could not install Bench Web dependencies");
        }
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("set by Cargo")).join("index.html");
    println!("cargo:rerun-if-changed={}", html.display());
    if html.is_file() {
        let bundle = fs::read_to_string(html).expect("read Bench web bundle");
        let embedded = bundle
            .replacen(
                "<head>",
                "<head><meta name=\"lg-bench-api\" content=\"/api/v1\">",
                1,
            )
            .replacen(
                "default-src 'none';",
                "default-src 'none'; connect-src 'self';",
                1,
            );
        fs::write(out, embedded).expect("embed Bench web bundle");
    } else {
        assert!(!required, "Build the Bench UI with bun run build in bench/");
        println!("cargo:warning=No Bench web bundle. Building the CLI and REST service only.");
        fs::write(out, "").expect("create empty UI placeholder");
    }
}
