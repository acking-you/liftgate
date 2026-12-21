//! Optional MCP arguments for Codex's freeform exec tool. The gateway has no
//! workspace access. Each operation still runs through the caller's own tool.

use std::fmt;

use liftgate_codex_cell::{MAX_COMMANDS, MAX_IN_FLIGHT};

use liftgate_types::{
    canonical::CanonicalToolSpec,
    session_key::{is_code_mode_custom_exec, is_codex_exec_orchestrator_tool},
};
use serde_json::{Value, json};

use super::{method_args, tool_declaration};
use crate::schema::{
    ApplyPatchPreflightError, code_mode_exec_input_schema, normalize_apply_patch_text,
    validate_apply_patch_preflight,
};

pub(crate) enum BatchError {
    Commands,
    Command(usize),
    Fields,
    MissingPatchBinding,
    Patch(ApplyPatchPreflightError),
}

impl fmt::Display for BatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Commands => write!(f, "Cell did not run. Provide 1 to {MAX_COMMANDS} non-empty shell strings in commands."),
            Self::Command(index) => write!(f, "Cell did not run. commands[{index}] must be a non-empty shell string."),
            Self::Fields => f.write_str("Cell did not run. Use code alone, commands, a patch, or a patch with commands. Only toolSummary can accompany them."),
            Self::MissingPatchBinding => f.write_str("Cell did not run. A patch requires a raw string and a nested apply_patch binding."),
            Self::Patch(error) => error.fmt(f),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct CommandBatch {
    patch: bool,
    yield_time: bool,
}

impl CommandBatch {
    // Only a single named parameter. An untyped positional argument before
    // it would shift the object (or patch) to the wrong position.
    fn parameter_type(args: &str) -> Option<&str> {
        let (name, ty) = args.split_once(':')?;
        let name = name.trim();
        (!name.is_empty()
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'$')))
        .then(|| ty.trim_start())
    }

    // Recognize Codex's flat, single-argument declaration. A nested type
    // could hide another required field after its closing brace.
    fn command<'a>(args: &'a str, lines: std::str::Lines<'a>) -> Option<Self> {
        let head = Self::parameter_type(args)?.strip_prefix('{')?;
        let mut cmd = false;
        let mut yield_time = false;
        for line in std::iter::once(head).chain(lines) {
            let line = line.split_once("//").map_or(line, |(fields, _)| fields);
            let (fields, end) = match line.split_once('}') {
                Some((fields, tail)) if tail.trim_start().starts_with(')') => (fields, true),
                Some(_) => return None,
                None => (line, false),
            };
            if fields.contains('{') {
                return None;
            }
            for field in fields
                .split([';', ','])
                .map(str::trim)
                .filter(|f| !f.is_empty())
            {
                let (key, ty) = field.split_once(':')?;
                match (key.trim_end(), ty.trim()) {
                    ("cmd", "string") if !cmd => cmd = true,
                    ("yield_time_ms?", "number") => yield_time = true,
                    (key, _) if key.ends_with('?') => {}
                    _ => return None,
                }
            }
            if end {
                return cmd.then_some(Self {
                    patch: false,
                    yield_time,
                });
            }
        }
        None
    }

    /// A client can declare a method on exec itself or on the matching
    /// standalone tool. Examples and section headings do not grant access.
    pub(crate) fn detect(spec: &CanonicalToolSpec, tools: &[CanonicalToolSpec]) -> Option<Self> {
        if !is_code_mode_custom_exec(spec) || !is_codex_exec_orchestrator_tool(spec) {
            return None;
        }
        let declarations = |name: &str| {
            [
                spec.description.as_deref(),
                tool_declaration(tools.iter().find(|t| t.name == name)),
            ]
            .into_iter()
            .flatten()
        };
        // If the orchestrator and the direct tool both declare a binding,
        // advertise only the arguments supported by both.
        let mut command = None;
        for desc in declarations("exec_command") {
            let mut lines = desc.lines();
            while let Some(args) = lines.find_map(|line| method_args(line, "exec_command")) {
                let mut current = Self::command(args, lines.clone())?;
                if let Some(Self { yield_time, .. }) = command {
                    current.yield_time &= yield_time;
                }
                command = Some(current);
            }
        }
        let mut batch = command?;
        let mut patches = declarations("apply_patch")
            .flat_map(str::lines)
            .filter_map(|line| method_args(line, "apply_patch"))
            .peekable();
        batch.patch = patches.peek().is_some()
            && patches.all(|args| {
                Self::parameter_type(args)
                    .and_then(|ty| ty.strip_prefix("string"))
                    .is_some_and(|tail| tail.trim_start().starts_with(')'))
            });
        Some(batch)
    }

    // A lazy MCP host can show only the start of a tool description.
    pub(crate) const fn summary(self) -> &'static str {
        if self.patch {
            "Apply a V4A patch and verify it in one call. Both `patch` and `commands` also work alone. Or send JavaScript in `code` alone.\n"
        } else {
            "Parallel shell commands for searches, reads or checks in `commands`, or JavaScript in `code` alone.\n"
        }
    }

    /// A broken backtick inside a V4A patch can coincide with unified diff
    /// headers. Codex interprets the line numbers as literal search anchors.
    /// Limit this second repair to a single already-healed static invocation.
    pub(crate) fn repair_hunks(self, script: &str) -> Option<String> {
        if !self.patch {
            return None;
        }
        let call = script.trim();
        let patch = call
            .strip_suffix(';')
            .unwrap_or(call)
            .strip_prefix("await tools.apply_patch(`")?
            .strip_suffix("`)")?;
        if !patch.starts_with("*** Begin Patch\n*** Update File: ")
            || !patch.ends_with("\n*** End Patch")
            || patch.contains('\r')
            || patch.contains("${")
            || patch.split("\\`").any(|s| s.contains(['\\', '`']))
        {
            return None;
        }
        let normalized = normalize_apply_patch_text(patch);
        // No changes to file operations, anchors, context or payload.
        let mut lines = normalized.lines();
        for line in patch.lines() {
            let next = lines.next()?;
            if line != next && !(next == "@@" && line.starts_with("@@ -") && line.ends_with(" @@"))
            {
                return None;
            }
        }
        if normalized == patch || lines.next().is_some() {
            return None;
        }
        validate_apply_patch_preflight(&normalized).ok()?;
        Some(script.replacen(patch, &normalized, 1))
    }

    pub(crate) fn schema(self) -> Value {
        let mut schema = code_mode_exec_input_schema();
        schema["properties"]["commands"] = json!({
            "description":format!("Runs in the caller's cwd with up to {MAX_IN_FLIGHT} calls in flight. Returns results in order. The caller's sandbox also covers temporary files used by here-documents."),
            "type":"array", "minItems":1, "maxItems":MAX_COMMANDS,
            "items":{"type":"string","minLength":1}
        });
        schema["properties"]["toolSummary"] = json!({"type":"string"});
        let batch = if self.patch {
            schema["properties"]["patch"] = json!({
                "description":"V4A (*** Begin Patch, *** Update File: path, @@, *** End Patch). Prefix every hunk line with + for new, - for removed or a space for unchanged. Commands run only on success.",
                "type":"string","minLength":1
            });
            json!({"anyOf":[{"required":["commands"]},{"required":["patch"]}]})
        } else {
            json!({"required":["commands"]})
        };
        if let Some(object) = schema.as_object_mut() {
            object.remove("required");
        }
        schema["additionalProperties"] = json!(false);
        schema["oneOf"] = json!([batch,{"required":["code"]}]);
        schema
    }

    /// Only explicit, unambiguous calls reach this path. Use JSON string
    /// literals so shell syntax, patch text and backticks all remain data.
    pub(crate) fn compile(self, args: &Value) -> Result<(String, bool), BatchError> {
        let commands = match args.get("commands") {
            None if args.get("patch").is_some() => &[][..],
            Some(Value::Array(items)) if (1..=MAX_COMMANDS).contains(&items.len()) => {
                if let Some(index) = items
                    .iter()
                    .position(|v| v.as_str().is_none_or(|s| s.trim().is_empty()))
                {
                    return Err(BatchError::Command(index));
                }
                items.as_slice()
            }
            _ => return Err(BatchError::Commands),
        };
        if args.as_object().is_none_or(|fields| {
            fields.iter().any(|(key, value)| match key.as_str() {
                "commands" | "patch" => false,
                "toolSummary" => !value.is_string(),
                _ => true,
            })
        }) {
            return Err(BatchError::Fields);
        }
        let (patch, repaired) = if let Some(raw) = args.get("patch") {
            let Some(patch) = raw.as_str().filter(|_| self.patch) else {
                return Err(BatchError::MissingPatchBinding);
            };
            let normalized = normalize_apply_patch_text(patch);
            validate_apply_patch_preflight(&normalized).map_err(BatchError::Patch)?;
            let repaired = normalized != patch;
            (Some(normalized), repaired)
        } else {
            (None, false)
        };
        Ok((
            liftgate_codex_cell::script(commands, patch, self.yield_time),
            repaired,
        ))
    }
}
