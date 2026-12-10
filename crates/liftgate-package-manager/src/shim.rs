//! Path normalization plus bounded plain-text `cmd-shim` and Windows `.bunx` sidecar unwrapping.

use std::ffi::OsStr;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use liftgate_executable_path::canonicalize_clean;

use crate::CommandInvocation;

const MAX_SHIM_BYTES: u64 = 64 * 1024;

/// Collects `invocation.program`, `invocation.prefix_args`, symlink targets, plain-text
/// `sh`/`.cmd`/`.ps1` wrapper targets, and Windows Bun `<exe>.bunx` sidecar targets.
#[must_use]
pub(crate) fn collect_effective_paths(
    invocation: CommandInvocation<'_>,
    node_packages: &[(&str, &str)],
) -> Vec<PathBuf> {
    let mut out = Vec::with_capacity(3 + invocation.prefix_args.len());
    for path in std::iter::once(invocation.program)
        .chain(invocation.prefix_args.iter().map(PathBuf::as_path))
    {
        out.push(path.to_path_buf());
        if let Ok(link) = std::fs::read_link(path) {
            let resolved = match (link.is_absolute(), path.parent()) {
                (false, Some(dir)) => dir.join(link),
                _ => link,
            };
            out.push(resolved);
        }
        if let Some(target) = unwrap_text_shim(path, node_packages) {
            out.push(target);
        }
        if let Some(target) = unwrap_bunx_sidecar(path, node_packages) {
            out.push(target);
        }
    }
    out
}

/// Matches `normalized_path` against `pattern` (exact package name, or a companion prefix ending
/// with `'-'` inside `node_modules/`), returning the concrete installed package directory name.
#[must_use]
pub(crate) fn match_node_package<'a>(
    normalized_path: &'a str,
    pattern: &'a str,
) -> Option<&'a str> {
    if !pattern.ends_with('-') {
        let mid = format!("/{pattern}/");
        let end = format!("/{pattern}");
        return (normalized_path.contains(&mid) || normalized_path.ends_with(&end))
            .then_some(pattern);
    }
    let idx = normalized_path.rfind(&format!("/node_modules/{pattern}"))?;
    let (_, from_pkg) =
        normalized_path.split_at_checked(idx.checked_add("/node_modules/".len())?)?;
    let pkg_len = if let Some((_, name_prefix)) = pattern.split_once('/') {
        let (scope, after_scope) = from_pkg.split_once('/')?;
        let name = after_scope.split('/').next()?;
        (name.len() > name_prefix.len())
            .then(|| scope.len().checked_add(1)?.checked_add(name.len()))??
    } else {
        let name = from_pkg.split('/').next()?;
        (name.len() > pattern.len()).then_some(name.len())?
    };
    from_pkg.get(..pkg_len)
}

/// Case-insensitively locates `lower_marker` (e.g. `"/cellar/"`) inside a `/`-normalized path,
/// returning `(prefix_before_marker, segment_after_marker, remaining_tail)`.
#[must_use]
pub(crate) fn extract_segment_after_ci<'a>(
    slash_path: &'a str,
    lower_marker: &str,
) -> Option<(&'a str, &'a str, &'a str)> {
    let idx = slash_path.to_ascii_lowercase().find(lower_marker)?;
    let (prefix, rest_with_marker) = slash_path.split_at_checked(idx)?;
    let (_, after_marker) = rest_with_marker.split_at_checked(lower_marker.len())?;
    let (seg, tail) = after_marker.split_once('/').unwrap_or((after_marker, ""));
    (!seg.is_empty()).then_some((prefix, seg, tail))
}

/// Canonicalizes `path` (or its deepest existing non-autofs ancestor), normalizes slashes to `/`,
/// collapses lexical `.` and `..` segments, strips trailing `/`, and lowercases ASCII.
#[must_use]
pub(crate) fn normalize_path(path: &Path) -> String {
    let skip_autofs = cfg!(target_os = "macos") && path.starts_with("/home");
    let initial = if !skip_autofs && path.exists() {
        canonicalize_clean(path)
    } else {
        let collapsed = collapse_lexical(&path.to_string_lossy().replace('\\', "/"));
        if skip_autofs {
            PathBuf::from(collapsed)
        } else {
            canonicalize_existing_ancestor(Path::new(&collapsed))
        }
    };
    collapse_lexical(&initial.to_string_lossy().replace('\\', "/")).to_ascii_lowercase()
}

fn canonicalize_existing_ancestor(path: &Path) -> PathBuf {
    let mut tail: Vec<&OsStr> = Vec::new();
    let mut cursor = path;
    while let Some(parent) = cursor.parent() {
        let Some(name) = cursor.file_name() else {
            break;
        };
        tail.push(name);
        let skip_autofs = cfg!(target_os = "macos") && parent == Path::new("/home");
        if !parent.as_os_str().is_empty()
            && parent != Path::new("/")
            && !skip_autofs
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

fn collapse_lexical(raw: &str) -> String {
    let (prefix, rest) = if let Some(t) = raw.strip_prefix("//") {
        ("//", t)
    } else if let Some(t) = raw.strip_prefix('/') {
        ("/", t)
    } else if has_win_drive(raw)
        && let Some((d, t)) = raw.split_at_checked(2)
    {
        (d, t.trim_start_matches('/'))
    } else {
        ("", raw)
    };
    let mut stack = Vec::new();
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
    match (prefix, joined.is_empty()) {
        ("", _) => joined,
        ("/" | "//", true) => prefix.to_owned(),
        ("/" | "//", false) => format!("{prefix}{joined}"),
        (drive, true) => drive.to_owned(),
        (drive, false) => format!("{drive}/{joined}"),
    }
}

pub(crate) fn read_bounded_file(path: &Path) -> Option<Vec<u8>> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_SHIM_BYTES {
        return None;
    }
    let mut buf = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX_SHIM_BYTES + 1)
        .read_to_end(&mut buf)
        .ok()?;
    (buf.len() as u64 <= MAX_SHIM_BYTES).then_some(buf)
}

fn unwrap_text_shim(path: &Path, node_packages: &[(&str, &str)]) -> Option<PathBuf> {
    let norm = normalize_path(path);
    if node_packages
        .iter()
        .any(|&(pat, _)| match_node_package(&norm, pat).is_some())
        || norm.contains("/caskroom/")
        || norm.contains("/cellar/")
    {
        return None;
    }
    let buf = read_bounded_file(path)?;
    if buf.contains(&0) {
        return None;
    }
    let text = std::str::from_utf8(&buf).ok()?;
    let head = text.trim_start_matches('\u{feff}').trim_start();
    if !head.starts_with("#!")
        && !head.starts_with('@')
        && !head
            .get(..8)
            .is_some_and(|s| s.eq_ignore_ascii_case("$basedir"))
    {
        return None;
    }
    let shim_dir = path.parent()?;
    for line in text.lines() {
        let lower = line.to_ascii_lowercase();
        if lower.contains("node_path") || lower.contains("prepend_path") {
            continue;
        }
        for quote in ['"', '\''] {
            let mut rest = line;
            while let Some((_, after_open)) = rest.split_once(quote) {
                let Some((quoted, after_close)) = after_open.split_once(quote) else {
                    break;
                };
                rest = after_close;
                if let Some(resolved) = resolve_quoted_target(quoted, shim_dir, node_packages) {
                    return Some(resolved);
                }
            }
        }
    }
    None
}

fn resolve_quoted_target(
    quoted: &str,
    shim_dir: &Path,
    node_packages: &[(&str, &str)],
) -> Option<PathBuf> {
    let slash = quoted.replace('\\', "/");
    let lower = slash.to_ascii_lowercase();
    let matches_pkg = node_packages
        .iter()
        .any(|&(pat, _)| match_node_package(&lower, pat).is_some())
        || lower.contains("/caskroom/")
        || lower.contains("/cellar/");
    if slash.contains(';')
        || lower.ends_with("/node_modules")
        || lower.contains("/node_modules:")
        || !matches_pkg
    {
        return None;
    }
    if let Some(rel) = slash.strip_prefix("$basedir/") {
        return Some(shim_dir.join(rel));
    }
    if (lower.starts_with("%~dp0/") || lower.starts_with("%dp0%/"))
        && let Some((_, rel)) = slash.split_once('/')
    {
        return Some(shim_dir.join(rel));
    }
    if Path::new(quoted).is_absolute() || slash.starts_with('/') || has_win_drive(&slash) {
        return Some(PathBuf::from(quoted));
    }
    None
}

/// Decodes Windows Bun `<name>.bunx` sidecars (`[WSTR:bin_path][u16 '"'][u16 0]...` relative to
/// `shim_dir.parent()` unless absolute, or UTF-8 path text).
fn unwrap_bunx_sidecar(path: &Path, node_packages: &[(&str, &str)]) -> Option<PathBuf> {
    if node_packages.is_empty()
        || path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("bunx"))
    {
        return None;
    }
    let buf = read_bounded_file(&path.with_extension("bunx"))?;
    let decoded = if buf.len() >= 4 && (buf.starts_with(&[0xFF, 0xFE]) || buf.get(1) == Some(&0)) {
        let bytes = buf.strip_prefix(&[0xFF, 0xFE]).unwrap_or(&buf);
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_le_bytes)
            .take_while(|&u| u != 0 && u != u16::from(b'"'))
            .collect();
        String::from_utf16(&units).ok()?
    } else {
        std::str::from_utf8(&buf)
            .ok()?
            .trim()
            .trim_matches('"')
            .to_owned()
    };
    let cleaned = decoded.strip_prefix(r"\\?\").unwrap_or(&decoded).trim();
    let slash = cleaned.replace('\\', "/");
    let lower = slash.to_ascii_lowercase();
    if !node_packages
        .iter()
        .any(|&(pat, _)| match_node_package(&lower, pat).is_some())
    {
        return None;
    }
    if Path::new(cleaned).is_absolute() || slash.starts_with('/') || has_win_drive(&slash) {
        return Some(PathBuf::from(cleaned));
    }
    let shim_dir = path.parent()?;
    if slash.starts_with("../") {
        Some(shim_dir.join(slash))
    } else {
        Some(shim_dir.parent().unwrap_or(shim_dir).join(slash))
    }
}

pub(crate) fn has_win_drive(slash: &str) -> bool {
    slash.as_bytes().get(1) == Some(&b':')
        && slash
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphabetic)
}
