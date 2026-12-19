//! Codex CLI invocation classification, TOML inline escaping, and session alias rewriting.

use crate::args_util::slice_before_double_dash;

pub const CODEX_STREAM_IDLE_TIMEOUT_KEY: &str = "model_providers.agy.stream_idle_timeout_ms";
pub const CODEX_UPDATE_PLAN_ENABLED_KEY: &str = "tools.update_plan.enabled";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodexInvocationKind {
    /// Local/session-store/IPC/help/version invocation (`queue`, `archive`, `delete`, `mcp`,
    /// `plugin`, `features`, `completion`, `sandbox`, `--help`, `-V`, etc.) executed directly.
    DirectPassthrough,
    /// Run the native updater with the caller's environment unchanged.
    NativeUpdate,
    /// Gateway-backed subcommand (`review`, `doctor`, `debug`, `app-server`, etc.)
    /// configured solely via `-c` overrides without `--dangerously-bypass-approvals-and-sandbox`.
    GatewayConfigOnly,
    /// Interactive agents overview, with the same config flags as other gateway subcommands.
    AgentsView,
    /// Start, resume, or fork an interactive session.
    InteractiveSession,
    /// Run an agent session non-interactively.
    ExecSession,
}

#[must_use]
pub fn classify_codex_invocation(passthrough_args: &[String]) -> CodexInvocationKind {
    let pre_dd = slice_before_double_dash(passthrough_args);
    let subcommand = find_codex_root_subcommand(pre_dd);
    if matches!(subcommand, Some(("update", _))) {
        return CodexInvocationKind::NativeUpdate;
    }
    if pre_dd
        .iter()
        .any(|a| matches!(a.as_str(), "-h" | "--help" | "-V" | "--version"))
    {
        return CodexInvocationKind::DirectPassthrough;
    }

    let Some((sub, sub_idx)) = subcommand else {
        return CodexInvocationKind::InteractiveSession;
    };

    match sub {
        "help" | "completion" | "queue" | "archive" | "unarchive" | "delete" | "mcp" | "plugin"
        | "features" | "login" | "logout" | "apply" | "a" | "cloud" | "sandbox"
        | "migrate-rollouts" | "migrate-nfs-db" | "app" => CodexInvocationKind::DirectPassthrough,
        "app-server" => {
            if matches!(
                pre_dd.get(sub_idx + 1).map(String::as_str),
                Some("daemon" | "proxy" | "generate-ts" | "generate-json-schema" | "help")
            ) {
                CodexInvocationKind::DirectPassthrough
            } else {
                CodexInvocationKind::GatewayConfigOnly
            }
        }
        "agents" => CodexInvocationKind::AgentsView,
        "review" | "doctor" | "debug" | "remote-control" | "exec-server" => {
            CodexInvocationKind::GatewayConfigOnly
        }
        "exec" | "e" => {
            if pre_dd.get(sub_idx + 1).map(String::as_str) == Some("help") {
                CodexInvocationKind::DirectPassthrough
            } else {
                CodexInvocationKind::ExecSession
            }
        }
        _ => CodexInvocationKind::InteractiveSession,
    }
}

fn find_codex_root_subcommand(pre_dd: &[String]) -> Option<(&str, usize)> {
    const ROOT_VALUE_OPTS: &[&str] = &[
        "-c",
        "--config",
        "--enable",
        "--disable",
        "--remote",
        "--remote-auth-token-env",
        "-i",
        "--image",
        "-m",
        "--model",
        "--local-provider",
        "-p",
        "--profile",
        "-s",
        "--sandbox",
        "-C",
        "--cd",
        "--add-dir",
        "-a",
        "--ask-for-approval",
    ];
    const KNOWN_SUBCOMMANDS: &[&str] = &[
        "agents",
        "exec",
        "e",
        "review",
        "login",
        "logout",
        "mcp",
        "plugin",
        "app-server",
        "remote-control",
        "app",
        "completion",
        "update",
        "doctor",
        "sandbox",
        "debug",
        "apply",
        "a",
        "resume",
        "queue",
        "archive",
        "delete",
        "migrate-rollouts",
        "migrate-nfs-db",
        "unarchive",
        "fork",
        "cloud",
        "exec-server",
        "features",
        "help",
    ];

    let mut idx = 0usize;
    while let Some(tok) = pre_dd.get(idx) {
        let s = tok.as_str();
        if !s.starts_with('-') {
            return KNOWN_SUBCOMMANDS.contains(&s).then_some((s, idx));
        }
        if ROOT_VALUE_OPTS.contains(&s) {
            idx += 2;
            continue;
        }
        idx += 1;
    }
    None
}

fn config_overrides(args: &[String]) -> impl Iterator<Item = (&str, &str)> {
    let mut args = slice_before_double_dash(args).iter().map(String::as_str);
    std::iter::from_fn(move || {
        loop {
            let arg = args.next()?;
            let expr = match arg {
                "-c" | "--config" => args.next(),
                _ => arg
                    .strip_prefix("--config=")
                    .or_else(|| arg.strip_prefix("-c").map(|s| s.trim_start_matches('='))),
            };
            if let Some((lhs, rhs)) = expr.and_then(|s| s.split_once('=')) {
                return Some((lhs.trim(), rhs));
            }
        }
    })
}

fn config_keys(args: &[String]) -> impl Iterator<Item = &str> {
    config_overrides(args).map(|(key, _)| key)
}

#[must_use]
pub fn has_explicit_codex_config_key(args: &[String], key: &str) -> bool {
    config_keys(args).any(|lhs| lhs == key)
}

/// A generated top-level search mode would take priority over the CLI's feature switches.
#[must_use]
pub fn has_explicit_codex_search_config(args: &[String]) -> bool {
    use liftgate_codex_home::SEARCH_FEATURES;

    let args = slice_before_double_dash(args);
    args.iter().enumerate().any(|(index, arg)| {
        let flag = match arg.as_str() {
            "--search" => return true,
            "--enable" | "--disable" => args.get(index + 1).map(String::as_str),
            _ => arg
                .strip_prefix("--enable=")
                .or_else(|| arg.strip_prefix("--disable=")),
        };
        flag.is_some_and(|name| SEARCH_FEATURES.contains(&name))
    }) || config_overrides(args).any(
        |(key, value)| match split_toml_key_segments(key).as_slice() {
            ["web_search"] => true,
            ["features"] => liftgate_codex_home::has_inline_search_feature(value),
            ["features", name] => SEARCH_FEATURES.contains(name),
            _ => false,
        },
    )
}

/// Whether caller flags would send model traffic elsewhere or sign Codex in another way while the
/// launch carries the gateway key ([`liftgate_codex_home::is_gateway_owned_key`]). Native
/// management commands never reach this check.
#[must_use]
pub fn conflicts_with_codex_gateway(args: &[String]) -> bool {
    slice_before_double_dash(args).iter().any(|arg| {
        matches!(arg.as_str(), "--oss" | "--remote" | "--local-provider")
            || arg.starts_with("--remote=")
            || arg.starts_with("--local-provider=")
    }) || config_keys(args)
        .any(|key| liftgate_codex_home::is_gateway_owned_key(&split_toml_key_segments(key)))
}

/// Native launch also pins SQLite to the selected home. Quoted TOML keys
/// and older inline profiles must follow the same rule as plain keys.
#[must_use]
pub fn conflicts_with_native_codex(args: &[String]) -> bool {
    conflicts_with_codex_gateway(args)
        || config_keys(args).any(|key| {
            matches!(
                split_toml_key_segments(key).as_slice(),
                ["sqlite_home"] | ["profiles", _, "sqlite_home"]
            )
        })
}

/// The profile named by the last `-p` / `--profile` before `--`.
#[must_use]
pub fn explicit_codex_profile(args: &[String]) -> Option<&str> {
    let args = slice_before_double_dash(args);
    args.iter()
        .enumerate()
        .rev()
        .find_map(|(idx, arg)| match arg.as_str() {
            "-p" | "--profile" => args.get(idx.saturating_add(1)).map(String::as_str),
            _ => arg.strip_prefix("--profile=").or_else(|| {
                arg.strip_prefix("-p")
                    .map(|value| value.trim_start_matches('='))
                    .filter(|value| !value.is_empty())
            }),
        })
}

#[must_use]
pub fn has_explicit_codex_update_plan_config(args: &[String]) -> bool {
    config_keys(args).any(|lhs| {
        let segs = split_toml_key_segments(lhs);
        segs.as_slice() == ["tools"] || matches!(segs.as_slice(), ["tools", "update_plan", ..])
    })
}

pub(crate) fn split_toml_key_segments(raw_key: &str) -> Vec<&str> {
    let bytes = raw_key.as_bytes();
    let mut segments = Vec::new();
    let mut start = 0usize;
    let mut idx = 0usize;
    let mut in_double = false;
    let mut in_single = false;
    while let Some(&b) = bytes.get(idx) {
        if in_double {
            if b == b'\\' {
                idx = idx.saturating_add(2);
                continue;
            }
            if b == b'"' {
                in_double = false;
            }
        } else if in_single {
            if b == b'\'' {
                in_single = false;
            }
        } else {
            match b {
                b'"' => in_double = true,
                b'\'' => in_single = true,
                b'.' => {
                    if let Some(seg) = raw_key.get(start..idx).map(unquote_toml_segment)
                        && !seg.is_empty()
                    {
                        segments.push(seg);
                    }
                    start = idx + 1;
                }
                _ => {}
            }
        }
        idx += 1;
    }
    if let Some(seg) = raw_key.get(start..).map(unquote_toml_segment)
        && !seg.is_empty()
    {
        segments.push(seg);
    }
    segments
}

fn unquote_toml_segment(seg: &str) -> &str {
    let trimmed = seg.trim();
    trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| {
            trimmed
                .strip_prefix('\'')
                .and_then(|s| s.strip_suffix('\''))
        })
        .unwrap_or(trimmed)
}

#[must_use]
pub fn toml_inline_string(val: &str) -> String {
    if !val.contains('\'') && !val.chars().any(char::is_control) {
        format!("'{val}'")
    } else {
        serde_json::to_string(val).unwrap_or_else(|_| format!("{val:?}"))
    }
}

pub use liftgate_session_aliases::rewrite_codex_session_aliases;
