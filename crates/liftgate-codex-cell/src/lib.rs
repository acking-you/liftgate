//! The exact client-side template for structured Codex calls. A cold replay
//! can show the original arguments without embedding the renderer on every
//! turn. Never interpret arbitrary JavaScript or use history to run a cell.

use std::fmt::Write as _;
use std::sync::LazyLock;

use serde_json::{Value, value::RawValue};

pub const MAX_COMMANDS: usize = 6;

const PRAGMA: &str = "// @exec: {\"max_output_tokens\":24000}\n";
const PATCH: &str = "const p=await tools.apply_patch(";
// Codex returns {} on success and throws on failure. Leave unexpected
// results visible and never assume the edit succeeded.
const CHECK_PATCH: &str = r#");
if (!p || typeof p !== 'object' || Object.getPrototypeOf(p) !== Object.prototype || Object.keys(p).length) {
    text(p);
    text('Unknown patch result. Checks skipped.');
} else {
    text('Patch applied.');
"#;
const BATCH: &str = "const results = await Promise.allSettled([\n";
const CALL: &str = "  (async () => tools.exec_command({cmd: ";
const WAIT: &str = ", yield_time_ms: 25000";
const END_CALL: &str = "}))(),\n";
const OUTPUT: &str = concat!("]);\n", include_str!("batch_output.js"));

// Codex retains the entire script in its own conversation. Omit source
// comments and indentation from this fixed renderer once, preserving line
// breaks. Never process caller commands, patch text or arbitrary JS here.
static WIRE_OUTPUT: LazyLock<String> = LazyLock::new(|| {
    let mut out = String::with_capacity(OUTPUT.len());
    for line in OUTPUT.lines().map(str::trim_start) {
        if !line.is_empty() && !line.starts_with("//") {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
});

/// Emit a validated batch. Spell out each invocation so Codex and the
/// tool ledger can identify the individual commands before the cell runs.
#[must_use]
pub fn script(commands: &[Value], patch: Option<String>, wait_for_checks: bool) -> String {
    let editing = patch.is_some();
    let mut code = String::new();
    if !commands.is_empty() {
        code.push_str(PRAGMA);
    }
    if let Some(patch) = patch {
        let _ = write!(code, "{PATCH}{}{CHECK_PATCH}", Value::String(patch));
    }
    if !commands.is_empty() {
        // Leave time for the edit inside a 30s cell. Standalone reads
        // keep the client's own default.
        let wait = if editing && wait_for_checks { WAIT } else { "" };
        code.push_str(BATCH);
        for cmd in commands {
            let _ = write!(code, "{CALL}{cmd}{wait}{END_CALL}");
        }
        code.push_str(&WIRE_OUTPUT);
    }
    if editing {
        code.push('}');
    }
    code
}

fn literal(input: &str) -> Option<&str> {
    // Borrow a single JSON string, preserving its quotes and escapes.
    if !input.starts_with('"') || !input.ends_with('"') {
        return None;
    }
    serde_json::from_str::<&RawValue>(input)
        .ok()
        .map(RawValue::get)
}

/// Reconstruct only complete, known cells for the read-only prompt. If the
/// original arguments cannot fit, let the caller spill the full source.
#[must_use]
pub fn archive_summary(script: &str, limit: usize) -> Option<String> {
    let batch = script.strip_prefix(PRAGMA);
    let mut body = batch.unwrap_or(script);
    let mut summary = String::new();
    let editing = body.starts_with(PATCH);
    if let Some(rest) = body.strip_prefix(PATCH) {
        let (patch, rest) = rest.split_once(CHECK_PATCH)?;
        body = rest.strip_suffix('}')?;
        if patch.len() > limit {
            return None;
        }
        write!(summary, "{{\"patch\":{}", literal(patch)?).ok()?;
    }
    if batch.is_some() {
        let batch = body.strip_prefix(BATCH)?;
        // Cold continuations may contain cells generated before compaction.
        let mut calls = batch
            .strip_suffix(WIRE_OUTPUT.as_str())
            .or_else(|| batch.strip_suffix(OUTPUT))?;
        summary.push_str(if editing {
            ",\"commands\":["
        } else {
            "{\"commands\":["
        });
        let mut timed = None;
        for n in 1..=MAX_COMMANDS {
            let (arg, rest) = calls.strip_prefix(CALL)?.split_once(END_CALL)?;
            let wait = arg.ends_with(WAIT);
            if (wait && !editing) || timed.is_some_and(|t| t != wait) {
                return None;
            }
            timed = Some(wait);
            let cmd = arg.strip_suffix(WAIT).unwrap_or(arg);
            if summary.len() + cmd.len() > limit {
                return None;
            }
            if n > 1 {
                summary.push(',');
            }
            summary.push_str(literal(cmd)?);
            calls = rest;
            if calls.is_empty() {
                break;
            }
        }
        if !calls.is_empty() {
            return None;
        }
        summary.push(']');
    } else if !editing || !body.is_empty() {
        return None;
    }
    summary.push('}');
    (summary.len() <= limit).then_some(summary)
}
