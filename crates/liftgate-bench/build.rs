use std::{
    env, fs,
    path::{Path, PathBuf},
};

fn main() {
    let dist = liftgate_web_build::prepare(
        Path::new("../../bench"),
        &[
            "tools/build.js",
            "tasks/catalog.json",
            "openapi.json",
            "data/difficulty.json",
            "data/en.json",
            "data/history.json",
            "data/harnesses.json",
            "data/modes.json",
            "../web/tsconfig.json",
            "../web/THIRD_PARTY_NOTICES.txt",
            "../web/src/theme.css",
            "../web/src/lib/brands.ts",
            "../web/src/lib/locale.ts",
        ],
        true,
    );
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("set by Cargo")).join("index.html");
    if let Some(dist) = dist {
        let bundle = fs::read_to_string(dist.join("index.html")).expect("read Bench web bundle");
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
        println!("cargo:warning=No Bench web bundle. Building the CLI and REST service only.");
        fs::write(out, "").expect("create empty UI placeholder");
    }
}
