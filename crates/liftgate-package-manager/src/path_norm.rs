//! Cross-platform canonical + lexical path normalization without raw indexing.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use liftgate_executable_path::canonicalize_clean;

/// Canonicalizes `path` (or its deepest existing ancestor directory when `path` is not yet on
/// disk), normalizes path separators to `/`, collapses lexical `.` and `..` segments, strips
/// trailing `/`, and lowercases ASCII.
#[must_use]
pub(crate) fn normalize_path_for_match(path: &Path) -> String {
    let skip_macos_autofs = cfg!(target_os = "macos") && path.starts_with("/home");
    let initial = if !skip_macos_autofs && path.exists() {
        canonicalize_clean(path)
    } else {
        let collapsed = collapse_lexical_slash_path(&path.to_string_lossy().replace('\\', "/"));
        if skip_macos_autofs {
            PathBuf::from(collapsed)
        } else {
            canonicalize_deepest_existing_ancestor(Path::new(&collapsed))
        }
    };
    collapse_lexical_slash_path(&initial.to_string_lossy().replace('\\', "/")).to_ascii_lowercase()
}

fn canonicalize_deepest_existing_ancestor(path: &Path) -> PathBuf {
    if path.exists() {
        return canonicalize_clean(path);
    }
    let mut tail: Vec<&OsStr> = Vec::new();
    let mut cursor = path;
    while let Some(parent) = cursor.parent() {
        let Some(name) = cursor.file_name() else {
            break;
        };
        tail.push(name);
        let is_macos_autofs_home = cfg!(target_os = "macos") && parent == Path::new("/home");
        if !parent.as_os_str().is_empty()
            && parent != Path::new("/")
            && !is_macos_autofs_home
            && parent.exists()
        {
            let mut resolved = canonicalize_clean(parent);
            for seg in tail.into_iter().rev() {
                resolved.push(seg);
            }
            return resolved;
        }
        cursor = parent;
    }
    path.to_path_buf()
}

fn collapse_lexical_slash_path(raw: &str) -> String {
    let (prefix, rest) = if let Some(after_unc) = raw.strip_prefix("//") {
        ("//", after_unc)
    } else if let Some(after_root) = raw.strip_prefix('/') {
        ("/", after_root)
    } else if raw.as_bytes().get(1) == Some(&b':')
        && raw.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && let Some((drive, tail)) = raw.split_at_checked(2)
    {
        (drive, tail.trim_start_matches('/'))
    } else {
        ("", raw)
    };

    let mut stack: Vec<&str> = Vec::new();
    for seg in rest.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                let _ = stack.pop();
            }
            other => stack.push(other),
        }
    }

    let joined = stack.join("/");
    let combined = match (prefix, joined.is_empty()) {
        ("", _) => joined,
        ("/" | "//", true) => prefix.to_owned(),
        ("/" | "//", false) => format!("{prefix}{joined}"),
        (drive, true) => drive.to_owned(),
        (drive, false) => format!("{drive}/{joined}"),
    };
    if combined == "/" || combined == "//" {
        combined
    } else {
        combined.trim_end_matches('/').to_owned()
    }
}

/// Case-insensitively locates `marker` (e.g. `"/cellar/"` or `"/caskroom/"`) inside a
/// `/`-normalized path while returning the original-case package segment immediately after it
/// and the remaining suffix after `<segment>/` (or `""` if `<segment>` is terminal).
#[must_use]
pub(crate) fn extract_segment_after_ci<'a>(
    slash_path: &'a str,
    lower_marker: &str,
) -> Option<(&'a str, &'a str)> {
    let lower = slash_path.to_ascii_lowercase();
    let idx = lower.find(lower_marker)?;
    let after_idx = idx.checked_add(lower_marker.len())?;
    let (_, after_marker) = slash_path.split_at_checked(after_idx)?;
    let (segment, rest) = match after_marker.split_once('/') {
        Some((seg, tail)) => (seg, tail),
        None => (after_marker, ""),
    };
    (!segment.is_empty()).then_some((segment, rest))
}
