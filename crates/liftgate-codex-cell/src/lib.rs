//! The exact client-side template for structured Codex calls. A cold replay
//! can show the original arguments without embedding the renderer on every
//! turn. Never interpret arbitrary JavaScript or use history to run a cell.

use std::fmt::Write as _;
use std::sync::LazyLock;

use serde_json::{Value, value::RawValue};

/// A single model request can queue more work than the client should
/// start at once. Keep the original fan-out even for a full queue.
pub const MAX_IN_FLIGHT: usize = 6;
pub const MAX_COMMANDS: usize = 2 * MAX_IN_FLIGHT;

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
const QUEUE: &str = "const jobs = [\n";
const CALL: &str = "  (async () => tools.exec_command({cmd: ";
const WAIT: &str = ", yield_time_ms: 25000";
const QUEUED_WAIT: &str = ", yield_time_ms: 12500";
const END_CALL: &str = "}))(),\n";
const QUEUED_CALL: &str = "})),\n";
const END_BATCH: &str = "]);\n";
const OUTPUT: &str = include_str!("batch_output.js");

// Each worker reserves its index before awaiting the caller. Slow tools
// don't block the next free slot, and a rejection affects only that item.
static END_QUEUE: LazyLock<String> = LazyLock::new(|| {
    const RUN: &str = r#"const results=[];
let next=0;
await Promise.all(Array.from({length:workers},async()=>{
while(next<jobs.length){
const i=next++;
[results[i]]=await Promise.allSettled([jobs[i]()]);
}
}));
"#;
    format!("];\nconst workers={MAX_IN_FLIGHT};\n{RUN}")
});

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
        // Share the 25s check window between up to two calls per slot.
        // Standalone reads keep the client's own default.
        let queued = commands.len() > MAX_IN_FLIGHT;
        let wait = match (editing && wait_for_checks, queued) {
            (false, _) => "",
            (true, false) => WAIT,
            (true, true) => QUEUED_WAIT,
        };
        let end = if queued { QUEUED_CALL } else { END_CALL };
        code.push_str(if queued { QUEUE } else { BATCH });
        for cmd in commands {
            let _ = write!(code, "{CALL}{cmd}{wait}{end}");
        }
        code.push_str(if queued { &END_QUEUE } else { END_BATCH });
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
        let (mut calls, end, wait_arg, count) = if let Some(batch) = body.strip_prefix(BATCH) {
            // Cold continuations can precede renderer compaction.
            let calls = batch
                .strip_suffix(WIRE_OUTPUT.as_str())
                .or_else(|| batch.strip_suffix(OUTPUT))?
                .strip_suffix(END_BATCH)?;
            (calls, END_CALL, WAIT, 1..=MAX_IN_FLIGHT)
        } else {
            let calls = body
                .strip_prefix(QUEUE)?
                .strip_suffix(WIRE_OUTPUT.as_str())?
                .strip_suffix(END_QUEUE.as_str())?;
            (
                calls,
                QUEUED_CALL,
                QUEUED_WAIT,
                MAX_IN_FLIGHT + 1..=MAX_COMMANDS,
            )
        };
        summary.push_str(if editing {
            ",\"commands\":["
        } else {
            "{\"commands\":["
        });
        let mut timed = None;
        for n in 1..=*count.end() {
            let (arg, rest) = calls.strip_prefix(CALL)?.split_once(end)?;
            let wait = arg.ends_with(wait_arg);
            if (wait && !editing) || timed.is_some_and(|t| t != wait) {
                return None;
            }
            timed = Some(wait);
            let cmd = arg.strip_suffix(wait_arg).unwrap_or(arg);
            if summary.len() + cmd.len() > limit {
                return None;
            }
            if n > 1 {
                summary.push(',');
            }
            summary.push_str(literal(cmd)?);
            calls = rest;
            if calls.is_empty() {
                if !count.contains(&n) {
                    return None;
                }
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
