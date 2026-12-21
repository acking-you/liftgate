//! Zero-dependency JavaScript normalizer for Code Mode (`mcp_lg_exec` / `mcp_lg_execute`).
//!
//! Handles deterministic 0-RTT transformations without external dependencies or AST bloat:
//! 1. Strips accidental outer Markdown code fences (` ```js ... ``` `).
//! 2. Auto-escapes unescaped literal backticks inside V4A `apply_patch` template literals.
//! 3. Auto-escapes unescaped inner backticks inside broken general JS template literals
//!    (such as embedded Python/Rust/Markdown heredocs containing `` `lg` `` code spans that
//!    would otherwise fail in V8 with `SyntaxError: Unexpected identifier 'lg'`), while
//!    guaranteeing zero modifications on lexically valid JavaScript programs.
//! 4. Lazily injects a pure-ECMAScript `globalThis.btoa` / `globalThis.atob` polyfill (preserving
//!    the first-line `// @exec:` or `// @options:` pragma) for bare V8 and QuickJS.
//! 5. Escapes shell-only parameter expansions in untagged templates.
//! 6. Strips undeclared MCP `toolSummary` fields from nested tool arguments when enabled.

#![forbid(unsafe_code)]

use std::borrow::Cow;

/// Maximum nested template / `${...}` interpolation frames tracked before leaving JS untouched.
const MAX_JS_TEMPLATE_NESTING: usize = 512;

/// Maximum candidate closing-backtick evaluations when repairing broken general templates.
const MAX_JS_HEAL_ATTEMPTS: usize = 256;

/// Maximum sequential broken templates repaired in one script.
const MAX_JS_HEAL_DEPTH: usize = 32;

/// Single-line pure-ECMAScript `btoa` / `atob` polyfill for bare V8 isolates (Latin-1/binary-exact
/// for `0x00..=0xFF` code units, with UTF-8 fallback when code points exceed `0xFF`).
const CODE_MODE_BTOA_ATOB_SHIM: &str = r#"globalThis.btoa ??= (s) => { const str = String(s), chars = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/", bytes = []; let latin1 = true; for (let i = 0; i < str.length; i++) { if (str.charCodeAt(i) > 255) { latin1 = false; break; } } if (latin1) { for (let i = 0; i < str.length; i++) bytes.push(str.charCodeAt(i)); } else { for (const cpStr of str) { const cp = cpStr.codePointAt(0); if (cp < 0x80) bytes.push(cp); else if (cp < 0x800) bytes.push(0xc0 | (cp >> 6), 0x80 | (cp & 0x3f)); else if (cp < 0x10000) bytes.push(0xe0 | (cp >> 12), 0x80 | ((cp >> 6) & 0x3f), 0x80 | (cp & 0x3f)); else bytes.push(0xf0 | (cp >> 18), 0x80 | ((cp >> 12) & 0x3f), 0x80 | ((cp >> 6) & 0x3f), 0x80 | (cp & 0x3f)); } } let out = ""; for (let i = 0; i < bytes.length; i += 3) { const b0 = bytes[i], b1 = i + 1 < bytes.length ? bytes[i + 1] : 0, b2 = i + 2 < bytes.length ? bytes[i + 2] : 0, n = (b0 << 16) | (b1 << 8) | b2; out += chars[(n >> 18) & 63] + chars[(n >> 12) & 63] + (i + 1 < bytes.length ? chars[(n >> 6) & 63] : "=") + (i + 2 < bytes.length ? chars[n & 63] : "="); } return out; }; globalThis.atob ??= (b64) => { const clean = String(b64).replace(/[\t\n\f\r ]+/g, "").replace(/-/g, "+").replace(/_/g, "/"); if (clean.length % 4 === 1) throw new Error("InvalidCharacterError: invalid base64 length"); const pad = clean.endsWith("==") ? 2 : clean.endsWith("=") ? 1 : 0, chars = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"; let out = ""; for (let i = 0; i < clean.length; i += 4) { const c0 = chars.indexOf(clean[i]), c1 = chars.indexOf(clean[i + 1]), c2 = clean[i + 2] === "=" || clean[i + 2] === undefined ? 0 : chars.indexOf(clean[i + 2]), c3 = clean[i + 3] === "=" || clean[i + 3] === undefined ? 0 : chars.indexOf(clean[i + 3]); if (c0 < 0 || c1 < 0 || c2 < 0 || c3 < 0) throw new Error("InvalidCharacterError: invalid base64 string"); const n = (c0 << 18) | (c1 << 12) | (c2 << 6) | c3; out += String.fromCharCode((n >> 16) & 255); if (i + 2 < clean.length - pad) out += String.fromCharCode((n >> 8) & 255); if (i + 3 < clean.length - pad) out += String.fromCharCode(n & 255); } return out; };"#;

/// Removes the gateway's wire-only summary from nested plain-object tool arguments.
const CODE_MODE_TOOL_SUMMARY_SHIM: &str = r#"if (typeof globalThis.tools === "object" && globalThis.tools !== null && !globalThis.tools.__lgToolSummaryProxy) {
  const rawTools = globalThis.tools;
  const wrapped = new Proxy(rawTools, {
    get(target, name, receiver) {
      if (name === "__lgToolSummaryProxy") return true;
      let resolvedName = name;
      let value = Reflect.get(target, name, receiver);
      if (value === undefined && typeof name === "string" && name.startsWith("mcp_lg_") && name.length > 7) {
        resolvedName = name.slice(7);
        value = Reflect.get(target, resolvedName, receiver);
      }
      if (typeof value !== "function") return value;
      const field = Object.getOwnPropertyDescriptor(target, resolvedName);
      if (field && !field.configurable && field.writable === false) return value;
      return function (...args) {
        const input = args[0];
        if (input !== null && typeof input === "object" && Object.hasOwn(input, "toolSummary")) {
          const proto = Object.getPrototypeOf(input);
          if (proto === null || proto === Object.prototype) {
            const { toolSummary, ...parameters } = input;
            args[0] = parameters;
          }
        }
        return Reflect.apply(value, this === wrapped ? target : this, args);
      };
    },
  });
  Reflect.set(globalThis, "tools", wrapped);
}"#;

/// Caller-context options controlling optional Code Mode normalizations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodeModeJsOptions {
    /// When `true` (default), wraps `globalThis.tools` in a `Proxy` that strips `toolSummary`
    /// from plain-object tool arguments whenever the script mentions `toolSummary` as an
    /// identifier or object property key. Set to `false` when any active client tool natively
    /// declares a `toolSummary` parameter.
    pub strip_undeclared_tool_summary: bool,
}

impl Default for CodeModeJsOptions {
    fn default() -> Self {
        Self {
            strip_undeclared_tool_summary: true,
        }
    }
}

/// Normalizes JavaScript source passed to a Code Mode `exec` / `execute` tool:
/// 1. Strips accidental outer markdown code fences (` ```js ... ``` `).
/// 2. Auto-escapes unescaped literal backticks (`` ` `` -> `` \` ``) at `${...}` depth 0 inside
///    broken V4A patch template literals (`` `*** Begin Patch\n...\n*** End Patch` ``).
/// 3. Auto-escapes unescaped inner backticks inside broken general JS template literals (such as
///    embedded Python/Rust/Markdown scripts containing `` `ident` `` spans) while leaving all
///    lexically valid JS scripts untouched.
/// 4. Injects a pure-ECMAScript `globalThis.btoa` / `globalThis.atob` shim (preserving any
///    first-line `// @exec:` or `// @options:` pragma).
/// 5. Escapes shell-only expansions and strips undeclared `toolSummary` parameters.
#[must_use]
pub fn normalize_code_mode_exec_js(raw: &str) -> Cow<'_, str> {
    normalize_code_mode_exec_js_with_options(raw, CodeModeJsOptions::default())
}

/// Like [`normalize_code_mode_exec_js`], parameterized by [`CodeModeJsOptions`].
#[must_use]
pub fn normalize_code_mode_exec_js_with_options(
    raw: &str,
    options: CodeModeJsOptions,
) -> Cow<'_, str> {
    normalize_code_mode_exec_js_with_bindings(raw, options, |_| false)
}

/// A client can own an identifier that also looks like a gateway alias.
/// Resolve only ambiguous names against its live catalog.
#[must_use]
pub fn normalize_code_mode_exec_js_with_bindings(
    raw: &str,
    options: CodeModeJsOptions,
    declared: impl Fn(&str) -> bool,
) -> Cow<'_, str> {
    let mut current = normalize_code_mode_common(raw, true, declared);

    if options.strip_undeclared_tool_summary && script_mentions_tool_summary(&current) {
        current = Cow::Owned(prepend_shim_preserving_pragma(
            &current,
            CODE_MODE_TOOL_SUMMARY_SHIM,
        ));
    }

    if script_references_btoa_or_atob(&current) {
        current = Cow::Owned(prepend_shim_preserving_pragma(
            &current,
            CODE_MODE_BTOA_ATOB_SHIM,
        ));
    }

    current
}

/// Normalizes erasable TypeScript source passed to DeepSeek Harness's PTC `run_code` tool:
/// strips outer Markdown fences, escapes V4A patch backticks and shell parameter expansions, and
/// rewrites accidental `tools.mcp_lg_<name>` nested prefixes without injecting JS global shims.
#[must_use]
pub fn normalize_dsh_run_code_ts(raw: &str) -> Cow<'_, str> {
    normalize_dsh_run_code_ts_with_bindings(raw, |_| false)
}

/// Preserve names declared by the client when normalizing TypeScript.
#[must_use]
pub fn normalize_dsh_run_code_ts_with_bindings(
    raw: &str,
    declared: impl Fn(&str) -> bool,
) -> Cow<'_, str> {
    normalize_code_mode_common(raw, false, declared)
}

fn normalize_code_mode_common(
    raw: &str,
    heal_general_js_templates: bool,
    declared: impl Fn(&str) -> bool,
) -> Cow<'_, str> {
    let trimmed = raw.trim();
    let mut current: Cow<'_, str> =
        if trimmed.starts_with("```") && trimmed.ends_with("```") && trimmed.len() >= 6 {
            Cow::Owned(strip_optional_code_fence(trimmed).to_owned())
        } else {
            Cow::Borrowed(raw)
        };

    if current.contains("*** Begin Patch")
        && let Cow::Owned(healed_v4a) = heal_v4a_template_backticks(&current)
    {
        current = Cow::Owned(healed_v4a);
    }

    if current.contains("${")
        && let Cow::Owned(healed_shell) = heal_shell_interpolations_in_untagged_templates(&current)
    {
        current = Cow::Owned(healed_shell);
    }

    if heal_general_js_templates
        && current.contains('`')
        && !scan_js_lexical_validity(&current, false)
        && let Some(healed_general) = heal_general_js_template_backticks(&current)
    {
        current = Cow::Owned(healed_general);
    }

    if let Cow::Owned(rewritten) = rewrite_prefixed_nested_tool_calls(&current, declared) {
        current = Cow::Owned(rewritten);
    }

    current
}

fn strip_optional_code_fence(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(after_open) = trimmed.strip_prefix("```") {
        let body = if let Some((_, after_lang_line)) = after_open.split_once('\n') {
            after_lang_line
        } else {
            after_open
        };
        if let Some(stripped) = body.trim_end().strip_suffix("```") {
            return stripped.trim();
        }
    }
    trimmed
}

mod lexer;
use lexer::*;

mod template_repair;
use template_repair::*;

mod runtime_shims;
use runtime_shims::*;

mod nested_calls;
pub use nested_calls::for_each_tool_call;
use nested_calls::*;

mod shell_interpolation;
use shell_interpolation::*;

mod patch_templates;
use patch_templates::*;
