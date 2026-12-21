use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    let root = PathBuf::from("../../bench");
    let html = root.join("dist/index.html");
    for path in [
        "src",
        "tools/build.js",
        "tasks/catalog.json",
        "data/history.json",
        "data/harnesses.json",
        "data/modes.json",
        "package.json",
        "bun.lock",
        "../web/src/theme.css",
        "../web/src/lib/brands.ts",
    ] {
        println!("cargo:rerun-if-changed={}", root.join(path).display());
    }
    println!("cargo:rerun-if-env-changed=LIFTGATE_SKIP_WEB_BUILD");
    println!("cargo:rerun-if-env-changed=LIFTGATE_REQUIRE_EMBEDDED_WEB");
    let release = env::var("PROFILE").as_deref() == Ok("release");
    let required = env::var("LIFTGATE_REQUIRE_EMBEDDED_WEB").as_deref() == Ok("1");
    if env::var("LIFTGATE_SKIP_WEB_BUILD").as_deref() != Ok("1")
        && (release || root.join("node_modules").is_dir())
    {
        let bun = |args: &[&str]| {
            Command::new("bun")
                .args(args)
                .current_dir(&root)
                .status()
                .is_ok_and(|s| s.success())
        };
        let installed = (!release && root.join("node_modules").is_dir())
            || bun(&["install", "--frozen-lockfile"]);
        if installed {
            assert!(bun(&["run", "build"]), "building Liftgate Bench Web failed");
        }
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("set by Cargo")).join("index.html");
    if html.is_file() {
        println!("cargo:rerun-if-changed={}", html.display());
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
        println!("cargo:rerun-if-changed={}", html.display());
        fs::write(out, "").expect("create empty UI placeholder");
    }
}
