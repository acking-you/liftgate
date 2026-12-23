//! The extension's files, which the browser loads from a folder.

use std::path::Path;
use std::sync::LazyLock;

use sha2::{Digest as _, Sha256};

/// Follows from `key` in the manifest.
pub const EXTENSION_ID: &str = "hofccnfgkffegfejnapkijjlifgengih";

const MANIFEST: &str = "manifest.json";
/// Where the manifest names the build.
const BUILD: &str = "@build@";

macro_rules! files {
    ($($path:literal),* $(,)?) => {
        [$(($path, include_bytes!(concat!("../extension/", $path)).as_slice())),*]
    };
}

static FILES: [(&str, &[u8]); 14] = files![
    "manifest.json",
    "background.js",
    "gateway.js",
    "pages.js",
    "pairings.js",
    "confirm.html",
    "confirm.js",
    "popup.html",
    "popup.js",
    "icon.png",
    "sites/gemini.js",
    "sites/gemini.page.js",
    "_locales/en/messages.json",
    "_locales/zh_CN/messages.json",
];

/// Names the files of this version.
pub(crate) fn build() -> &'static str {
    static BUILD: LazyLock<String> = LazyLock::new(|| {
        let mut hasher = Sha256::new();
        for (path, bytes) in FILES {
            hasher.update(path.as_bytes());
            hasher.update(bytes);
        }
        hex(&hasher.finalize()[..6])
    });
    &BUILD
}

pub(crate) fn digest(text: &str) -> String {
    hex(&Sha256::digest(text.as_bytes()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Writes the files to `dir`.
pub(crate) fn write(dir: &Path) -> std::io::Result<()> {
    for (path, bytes) in FILES {
        let file = dir.join(path);
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if path == MANIFEST {
            let manifest = String::from_utf8_lossy(bytes).replace(BUILD, build());
            std::fs::write(file, manifest)?;
        } else {
            std::fs::write(file, bytes)?;
        }
    }
    Ok(())
}
