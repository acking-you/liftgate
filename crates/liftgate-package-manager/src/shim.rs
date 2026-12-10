//! Bounded plain-text Node `cmd-shim` unwrapping for Unix `sh`, Windows `.cmd`, and PowerShell `.ps1` wrappers.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use crate::CommandInvocation;
use crate::path_norm::normalize_path_for_match;
use crate::specs::{NodePackageMatcher, NodePackageRule};

const MAX_CMD_SHIM_BYTES: u64 = 64 * 1024;

/// Collects `invocation.program`, `invocation.prefix_args`, and any target JS entrypoint
/// referenced inside a plain-text Node `cmd-shim` (`$PNPM_HOME/<bin>`, `<bin>.cmd`, `<bin>.ps1`).
#[must_use]
pub(crate) fn collect_effective_paths(
    invocation: CommandInvocation<'_>,
    node_rules: &[NodePackageRule],
) -> Vec<PathBuf> {
    let mut out = Vec::with_capacity(2 + invocation.prefix_args.len());
    out.push(invocation.program.to_path_buf());
    if let Some(target) = unwrap_node_cmd_shim_target(invocation.program, node_rules) {
        out.push(target);
    }
    for arg in invocation.prefix_args {
        out.push(arg.clone());
        if let Some(target) = unwrap_node_cmd_shim_target(arg, node_rules) {
            out.push(target);
        }
    }
    out
}

#[must_use]
pub(crate) fn path_mentions_node_package(normalized_path: &str, pkg: &str) -> bool {
    let needle_mid = format!("/{pkg}/");
    let needle_end = format!("/{pkg}");
    normalized_path.contains(&needle_mid) || normalized_path.ends_with(&needle_end)
}

/// Matches `normalized_path` against `rule`, returning the concrete installed package directory
/// name (for example `"@openai/codex"` or `"@openai/codex-darwin-arm64"`).
#[must_use]
pub(crate) fn match_node_package_in_path(
    normalized_path: &str,
    rule: NodePackageRule,
) -> Option<&str> {
    match rule.matcher {
        NodePackageMatcher::Exact(pkg) => {
            path_mentions_node_package(normalized_path, pkg).then_some(pkg)
        }
        NodePackageMatcher::CompanionPrefix(prefix) => {
            let nm_needle = format!("/node_modules/{prefix}");
            let idx = normalized_path.rfind(&nm_needle)?;
            let pkg_start = idx.checked_add("/node_modules/".len())?;
            let (_, from_pkg) = normalized_path.split_at_checked(pkg_start)?;
            let pkg_len = if let Some((_, name_prefix)) = prefix.split_once('/') {
                let (scope, after_scope) = from_pkg.split_once('/')?;
                let name = after_scope.split('/').next()?;
                if name.len() <= name_prefix.len() {
                    return None;
                }
                scope.len().checked_add(1)?.checked_add(name.len())?
            } else {
                let name = from_pkg.split('/').next()?;
                if name.len() <= prefix.len() {
                    return None;
                }
                name.len()
            };
            from_pkg.get(..pkg_len)
        }
    }
}

fn unwrap_node_cmd_shim_target(path: &Path, node_rules: &[NodePackageRule]) -> Option<PathBuf> {
    if node_rules.is_empty() {
        return None;
    }
    let normalized = normalize_path_for_match(path);
    if node_rules
        .iter()
        .any(|rule| match_node_package_in_path(&normalized, *rule).is_some())
    {
        return None;
    }
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_CMD_SHIM_BYTES {
        return None;
    }
    let mut buf = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX_CMD_SHIM_BYTES + 1)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() as u64 > MAX_CMD_SHIM_BYTES || buf.contains(&0) {
        return None;
    }
    let text = std::str::from_utf8(&buf).ok()?;
    let trimmed_start = text.trim_start_matches('\u{feff}').trim_start();
    let looks_like_shim = trimmed_start.starts_with("#!")
        || trimmed_start.starts_with('@')
        || trimmed_start
            .get(..8)
            .is_some_and(|head| head.eq_ignore_ascii_case("$basedir"));
    if !looks_like_shim {
        return None;
    }
    let shim_dir = path.parent()?;
    parse_cmd_shim_package_script(text, shim_dir, node_rules)
}

fn parse_cmd_shim_package_script(
    text: &str,
    shim_dir: &Path,
    node_rules: &[NodePackageRule],
) -> Option<PathBuf> {
    for line in text.lines() {
        let lower_line = line.to_ascii_lowercase();
        if lower_line.contains("node_path") || lower_line.contains("prepend_path") {
            continue;
        }
        for quote in ['"', '\''] {
            let mut rest = line;
            while let Some((_, after_open)) = rest.split_once(quote) {
                let Some((quoted, after_close)) = after_open.split_once(quote) else {
                    break;
                };
                rest = after_close;
                if let Some(resolved) = resolve_quoted_shim_target(quoted, shim_dir, node_rules) {
                    return Some(resolved);
                }
            }
        }
    }
    None
}

fn resolve_quoted_shim_target(
    quoted: &str,
    shim_dir: &Path,
    node_rules: &[NodePackageRule],
) -> Option<PathBuf> {
    let slash_quoted = quoted.replace('\\', "/");
    let lower_q = slash_quoted.to_ascii_lowercase();
    if slash_quoted.contains(';')
        || lower_q.ends_with("/node_modules")
        || lower_q.contains("/node_modules:")
        || !node_rules
            .iter()
            .any(|rule| match_node_package_in_path(&lower_q, *rule).is_some())
    {
        return None;
    }
    if let Some(rel) = slash_quoted.strip_prefix("$basedir/") {
        return Some(shim_dir.join(rel));
    }
    if (lower_q.starts_with("%~dp0/") || lower_q.starts_with("%dp0%/"))
        && let Some((_, rel)) = slash_quoted.split_once('/')
    {
        return Some(shim_dir.join(rel));
    }
    let has_win_drive = slash_quoted.as_bytes().get(1) == Some(&b':')
        && slash_quoted
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphabetic);
    let candidate = Path::new(quoted);
    if candidate.is_absolute() || slash_quoted.starts_with('/') || has_win_drive {
        return Some(candidate.to_path_buf());
    }
    None
}
