use super::*;

#[test]
fn normalize_code_mode_exec_js_heals_v4a_templates_and_fences() {
    let plain = "const r = await tools.exec_command({ cmd: `echo ${1 + 1}` });\ntext(r.output);\n";
    assert!(matches!(
        normalize_code_mode_exec_js(plain),
        Cow::Borrowed(_)
    ));

    let fenced = "```javascript\ntext('ok');\n```";
    assert_eq!(normalize_code_mode_exec_js(fenced).as_ref(), "text('ok');");

    let broken = "const patches = [\n  `*** Begin Patch\n*** Update File: ${wt}/CHANGELOG.md\n@@\n+- **Codex `exec` `JSON.parse` fix**: keep \\`escaped\\` intact\n*** End Patch`,\n  `*** Begin Patch\n*** Update File: ${wt}/README.md\n@@\n+- Run `lg cx`\n*** End Patch`\n];\nawait Promise.allSettled(patches.map(p => tools.apply_patch(p)));";
    let expected = "const patches = [\n  `*** Begin Patch\n*** Update File: ${wt}/CHANGELOG.md\n@@\n+- **Codex \\`exec\\` \\`JSON.parse\\` fix**: keep \\`escaped\\` intact\n*** End Patch`,\n  `*** Begin Patch\n*** Update File: ${wt}/README.md\n@@\n+- Run \\`lg cx\\`\n*** End Patch`\n];\nawait Promise.allSettled(patches.map(p => tools.apply_patch(p)));";
    let healed = normalize_code_mode_exec_js(broken);
    assert_eq!(healed.as_ref(), expected);
    assert!(matches!(
        normalize_code_mode_exec_js(expected),
        Cow::Borrowed(_)
    ));
}

#[test]
fn heals_unescaped_backticks_in_python_heredoc_and_rust_comments_without_touching_interpolations() {
    // Exact production failure: `SyntaxError: Unexpected identifier 'lg'`
    let broken_py = concat!(
        "const pyScript = `\n",
        "from pathlib import Path\n",
        "adapter = \"\"\"// Dedicated Auto-Update Manager TUI (`lg auto-update` / Cockpit `[v]` / Top `u`)\n",
        "#[derive(Clone)]\n",
        "struct CoreAutoUpdateTuiController { state_paths: StatePaths }\n",
        "\"\"\"\n",
        "`;\n",
        "const pyRes = await tools.exec_command({\n",
        "  cmd: `python3 - <<'PY'\\n${pyScript}\\nPY`,\n",
        "  workdir: '/tmp'\n",
        "});\n",
        "text(pyRes.output);\n",
    );
    let expected_py = concat!(
        "const pyScript = `\n",
        "from pathlib import Path\n",
        "adapter = \"\"\"// Dedicated Auto-Update Manager TUI (\\`lg auto-update\\` / Cockpit \\`[v]\\` / Top \\`u\\`)\n",
        "#[derive(Clone)]\n",
        "struct CoreAutoUpdateTuiController { state_paths: StatePaths }\n",
        "\"\"\"\n",
        "`;\n",
        "const pyRes = await tools.exec_command({\n",
        "  cmd: `python3 - <<'PY'\\n${pyScript}\\nPY`,\n",
        "  workdir: '/tmp'\n",
        "});\n",
        "text(pyRes.output);\n",
    );
    let healed = normalize_code_mode_exec_js(broken_py);
    assert_eq!(healed.as_ref(), expected_py);
    // Idempotent once healed.
    assert!(matches!(
        normalize_code_mode_exec_js(expected_py),
        Cow::Borrowed(_)
    ));
}

#[test]
fn heals_multiple_sequential_broken_templates_and_semicolon_terminated_inner_code() {
    let multi = concat!(
        "const a = `run `lg up` first`;\n",
        "const b = `then run `lg status` next`;\n",
        "text(a + b);\n",
    );
    let expected_multi = concat!(
        "const a = `run \\`lg up\\` first`;\n",
        "const b = `then run \\`lg status\\` next`;\n",
        "text(a + b);\n",
    );
    assert_eq!(normalize_code_mode_exec_js(multi).as_ref(), expected_multi);

    let with_semis = concat!(
        "const rs1 = `\nlet x = `foo`;\nlet y = 2;\n`;\n",
        "const rs2 = `\nlet z = `bar`;\n`;\n",
        "text(rs1 + rs2);\n",
    );
    let expected_semis = concat!(
        "const rs1 = `\nlet x = \\`foo\\`;\nlet y = 2;\n`;\n",
        "const rs2 = `\nlet z = \\`bar\\`;\n`;\n",
        "text(rs1 + rs2);\n",
    );
    assert_eq!(
        normalize_code_mode_exec_js(with_semis).as_ref(),
        expected_semis
    );
}

#[test]
fn preserves_valid_tagged_templates_control_flow_and_asi_newlines_untouched() {
    let valid_scripts = [
        "if (ok) run();\nconst r = String.raw`keep \\` and ${1 + 2}`;\ntext(r);\n",
        "const a = `line 1`\nconst b = `line 2`\ntext(a + b)\n",
        "const ok = `item` in obj && `x` instanceof String;\ntext(ok);\n",
        "const msg = 'mention btoa in string only';\n// btoa in comment\ntext(msg);\n",
    ];
    for script in valid_scripts {
        assert!(
            matches!(normalize_code_mode_exec_js(script), Cow::Borrowed(_)),
            "valid script must remain Cow::Borrowed: {script}"
        );
    }
}

#[test]
fn injects_btoa_atob_shim_after_exec_pragma_and_stays_idempotent() {
    let with_pragma =
        "// @exec: {\"yield_time_ms\": 30000}\nconst b64 = btoa('hello');\ntext(atob(b64));\n";
    let normalized = normalize_code_mode_exec_js(with_pragma);
    assert!(
        normalized.starts_with("// @exec: {\"yield_time_ms\": 30000}\nglobalThis.btoa ??="),
        "first-line // @exec: pragma must stay on line 1: {normalized}"
    );
    assert!(normalized.ends_with("const b64 = btoa('hello');\ntext(atob(b64));\n"));
    assert!(matches!(
        normalize_code_mode_exec_js(&normalized),
        Cow::Borrowed(_)
    ));

    let in_interp = "const url = `data:text/plain;base64,${btoa('hi')}`;\ntext(url);\n";
    let norm_interp = normalize_code_mode_exec_js(in_interp);
    assert!(norm_interp.starts_with("globalThis.btoa ??="));

    let with_pi_options = "// @options: {\"max_output_tokens\": 2000, \"timeout_ms\": 30000}\nconst b64 = btoa('pi');\ntext(atob(b64));\n";
    let normalized_pi = normalize_code_mode_exec_js(with_pi_options);
    assert!(
        normalized_pi.starts_with(
            "// @options: {\"max_output_tokens\": 2000, \"timeout_ms\": 30000}\nglobalThis.btoa ??="
        ),
        "first-line // @options: pragma must stay on line 1 for Pi codemode: {normalized_pi}"
    );
    assert!(matches!(
        normalize_code_mode_exec_js(&normalized_pi),
        Cow::Borrowed(_)
    ));
}

#[test]
fn heals_shell_only_expansions_and_preserves_valid_interpolation() {
    let command = r#"tools.exec_command({cmd: `echo ${pwd:-/tmp} ${#arr[@]} ${f##*/} ${v//a/b}`})"#;
    let healed = normalize_code_mode_exec_js(command);
    assert_eq!(
        healed,
        r#"tools.exec_command({cmd: `echo \${pwd:-/tmp} \${#arr[@]} \${f##*/} \${v//a/b}`})"#
    );
    assert!(matches!(
        normalize_code_mode_exec_js(&healed),
        Cow::Borrowed(_)
    ));

    let valid_js = concat!(
        "const a = 6, b = 2; text(`${a/b}/${a/2}/${a % /pattern/}`);\n",
        "text(`${a// keep this/comment }\n+ b}`);\n",
        "text(`for i in 1 2; do echo ${i}; done`);",
    );
    assert!(matches!(
        normalize_code_mode_exec_js(valid_js),
        Cow::Borrowed(_)
    ));
}

#[test]
fn injects_tool_summary_proxy_shim_only_when_undeclared_and_referenced() {
    // Historical failure #3 (`call_168bc27cb039`): `toolSummary` passed into `tools.update_plan`.
    let script = concat!(
        "// @exec: {\"yield_time_ms\": 10000}\n",
        "await tools.update_plan({\n",
        "  toolSummary: \"Initialize plan\",\n",
        "  plan: [{ step: \"Check status\", status: \"in_progress\" }]\n",
        "});\n",
    );
    let shimmed = normalize_code_mode_exec_js(script);
    assert!(
        shimmed.starts_with("// @exec: {\"yield_time_ms\": 10000}\nif (typeof globalThis.tools")
    );
    assert!(shimmed.contains("__lgToolSummaryProxy"));
    assert!(matches!(
        normalize_code_mode_exec_js(&shimmed),
        Cow::Borrowed(_)
    ));

    // Disabled when client declares `toolSummary` natively.
    let unshimmed = normalize_code_mode_exec_js_with_options(
        script,
        CodeModeJsOptions {
            strip_undeclared_tool_summary: false,
        },
    );
    assert!(matches!(unshimmed, Cow::Borrowed(_)));

    // Plain prose mentioning `toolSummary` without property key/ident is untouched.
    let prose = "const note = 'see toolSummary docs';\ntext(note);\n";
    assert!(matches!(
        normalize_code_mode_exec_js(prose),
        Cow::Borrowed(_)
    ));
}

#[test]
fn rewrites_prefixed_nested_tools_and_normalizes_dsh_run_code_ts() {
    let js_prefixed = "const [a, b] = await Promise.all([tools.mcp_lg_read({ path: 'a.ts' }), tools['mcp_lg_bash']({ command: 'pwd' })]);\nconst msg = 'tools.mcp_lg_read stays literal';\n";
    let healed_js = normalize_code_mode_exec_js(js_prefixed);
    assert!(healed_js.contains("tools.read({ path: 'a.ts' })"));
    assert!(healed_js.contains("tools['bash']({ command: 'pwd' })"));
    assert!(healed_js.contains("'tools.mcp_lg_read stays literal'"));

    let clean_ts = "const values: string[] = [btoa('x')]; return values;";
    assert!(matches!(
        normalize_dsh_run_code_ts(clean_ts),
        Cow::Borrowed(_)
    ));

    let fenced_ts = "```ts\nconst out = await tools.mcp_lg_bash({ description: 'Check dir', command: `rm -rf ${TARGET_DIR:?}` });\nreturn out;\n```";
    let healed_ts = normalize_dsh_run_code_ts(fenced_ts);
    assert!(!healed_ts.contains("```"));
    assert!(healed_ts.contains("tools.bash("));
    assert!(healed_ts.contains("\\${TARGET_DIR:?}"));
    assert!(!healed_ts.contains("globalThis.btoa"));
}
