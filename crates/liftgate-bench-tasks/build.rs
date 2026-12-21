use std::{env, fs, path::PathBuf};
fn main() {
    let dir = PathBuf::from("../../bench/tasks/checks");
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut inputs: Vec<_> = fs::read_dir(&dir)
        .expect("bundled checks directory")
        .map(|e| e.expect("bundled check").path())
        .collect();
    inputs.sort();
    let mut cases = String::from("match id {\n");
    for path in inputs {
        if !matches!(path.extension().and_then(|e| e.to_str()), Some("ts" | "rs")) {
            continue;
        }
        let id = path.file_stem().expect("check filename").to_string_lossy();
        let name = path.file_name().expect("check filename").to_string_lossy();
        cases.push_str(&format!("{id:?} => include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../../bench/tasks/checks/{name}\")),\n"));
    }
    cases.push_str("_ => return Err(Error::Fixture),\n}");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("set by Cargo"));
    fs::write(out.join("checks.rs"), cases).expect("write generated fixture table");
}
