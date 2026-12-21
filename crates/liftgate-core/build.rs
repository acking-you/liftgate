use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo always sets OUT_DIR"));
    let dist = liftgate_web_build::prepare(
        Path::new("../../web"),
        &[
            "index.html",
            "vite.config.ts",
            "public",
            "THIRD_PARTY_NOTICES.txt",
        ],
        false,
    );
    let generated_rs = out_dir.join("embedded_ui.rs");
    if let Some(dist_dir) = dist {
        let stage_dir = out_dir.join("embedded_ui_stage");
        let _ = fs::remove_dir_all(&stage_dir);
        fs::create_dir_all(&stage_dir)
            .expect("OUT_DIR must be writable when staging embedded web assets");

        let mut entries: Vec<(String, PathBuf)> = Vec::new();
        collect_files(&dist_dir, &dist_dir, &mut entries);
        entries.sort_by(|a, b| a.0.cmp(&b.0));

        let mut code = String::from("pub const EMBEDDED_UI_ASSETS: &[(&str, &[u8])] = &[\n");
        for (idx, (rel_slash, src_path)) in entries.iter().enumerate() {
            println!("cargo:rerun-if-changed={}", src_path.display());
            let staged_file = stage_dir.join(format!("asset_{idx}.bin"));
            fs::copy(src_path, &staged_file).expect("copying dist asset into OUT_DIR must succeed");
            let staged_slash = staged_file.to_string_lossy().replace('\\', "/");
            let _ = writeln!(
                code,
                "    ({rel_slash:?}, include_bytes!({staged_slash:?})),"
            );
        }
        code.push_str("];\n");
        fs::write(&generated_rs, code).expect("writing embedded_ui.rs in OUT_DIR must succeed");
    } else {
        fs::write(
            &generated_rs,
            "pub const EMBEDDED_UI_ASSETS: &[(&str, &[u8])] = &[];\n",
        )
        .expect("writing empty embedded_ui.rs in OUT_DIR must succeed");
    }
}

fn collect_files(root: &Path, current: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(read_dir) = fs::read_dir(current) else {
        return;
    };
    for item in read_dir.flatten() {
        let path = item.path();
        let Ok(meta) = item.metadata() else {
            continue;
        };
        if meta.is_dir() {
            collect_files(root, &path, out);
        } else if meta.is_file()
            && let Ok(rel) = path.strip_prefix(root)
        {
            let parts: Vec<String> = rel
                .components()
                .filter_map(|c| c.as_os_str().to_str().map(str::to_owned))
                .collect();
            if !parts.is_empty() {
                out.push((parts.join("/"), path));
            }
        }
    }
}
