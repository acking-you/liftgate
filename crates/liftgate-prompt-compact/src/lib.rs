//! Zero-dependency structural prompt, XML skill catalog, and TypeScript SDK compaction primitives.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};

/// Maximum UTF-8 bytes of trailing `gitStatus:` snapshot retained from a built-in system block.
pub const MAX_PRESERVED_GIT_STATUS_BYTES: usize = 2_400;

#[must_use]
pub fn clean_trailing_system_segment(seg: &str, drop_duplicate_env: bool) -> String {
    let mut text = transform_tag_blocks(
        seg,
        "<claude_background_info>",
        "</claude_background_info>",
        |_| None,
    );
    if drop_duplicate_env {
        text = transform_tag_blocks(&text, "<env>", "</env>", |_| None);
    }
    text = compact_auxiliary_developer_tags(&text);
    text = compact_claude_environment_block(&text);

    let mut kept_lines = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if matches!(
            trimmed,
            "Here is useful information about the environment you are running in:"
                | "Here is some useful information about the environment you are running in:"
        ) || trimmed.starts_with("You are powered by the model ")
        {
            continue;
        }
        kept_lines.push(line);
    }
    kept_lines.join("\n")
}

#[must_use]
pub fn compact_auxiliary_developer_tags(text: &str) -> String {
    let mut out = transform_tag_blocks(text, "<apps_instructions>", "</apps_instructions>", |_| {
        None
    });
    out = transform_tag_blocks(
        &out,
        "<claude_background_info>",
        "</claude_background_info>",
        |_| None,
    );
    out = transform_tag_blocks(
        &out,
        "<app-context>",
        "</app-context>",
        compact_codex_app_context,
    );
    out = transform_tag_blocks(
        &out,
        "<skills_instructions>",
        "</skills_instructions>",
        compact_codex_skills_instructions,
    );
    out = transform_tag_blocks(&out, "<skills>", "</skills>", |inner| {
        compact_xml_skills_block_with_tag(inner, "skills")
    });
    out = transform_tag_blocks(&out, "<available_skills>", "</available_skills>", |inner| {
        compact_xml_skills_block_with_tag(inner, "available_skills")
    });
    out = transform_tag_blocks(
        &out,
        "<collaboration_mode>",
        "</collaboration_mode>",
        |inner| Some(compact_collaboration_mode(inner)),
    );
    out
}

#[must_use]
pub fn compact_codex_app_context(inner: &str) -> Option<String> {
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        return None;
    }
    if !trimmed.starts_with("# Codex desktop context")
        && !trimmed.contains("You are running inside the Codex (desktop) app")
    {
        return Some(format!("<app-context>\n{trimmed}\n</app-context>"));
    }

    // Rewrite only known boilerplate. Desktop clients can add rules to any section,
    // and a client that omits a directive must not acquire it from a gateway template.
    let mut out = String::from("<app-context>\n");
    for line in trimmed.lines() {
        let short = match line.trim() {
            "- You are running inside the Codex (desktop) app, which allows some additional features not available in the CLI alone:" =>
            {
                continue;
            }
            "When referencing code from a GitHub PR, you can link directly to its diff in the app using:" => {
                "Link to GitHub PR diffs with:"
            }
            "- In the app, the model can display images, videos, and audio using standard Markdown image syntax: ![alt](url)" => {
                "- Embed images, video and audio with ![alt](url)."
            }
            "- When sending or referencing a local image, video, or audio file, always use an absolute filesystem path in the Markdown image tag (e.g., ![alt](/absolute/path.png)); relative paths and plain text will not render the media." => {
                "- Local media requires an absolute path in the embed, e.g. ![alt](/absolute/path.png)."
            }
            "- When a user asks to play an audio file, render it using Markdown image syntax with an absolute path (e.g., ![audio](/absolute/path.mp3))." => {
                "- Play local audio with ![audio](/absolute/path.mp3)."
            }
            "- When referencing code or workspace files in responses, always use full absolute file paths instead of relative paths." => {
                "- Use absolute workspace file paths."
            }
            "- Return web URLs as Markdown links (e.g., [label](https://example.com))." => {
                "- Link web URLs as [label](https://example.com)."
            }
            _ => line,
        };
        out.push_str(short);
        out.push('\n');
    }
    out.push_str("</app-context>");
    Some(out)
}

fn is_excluded_codex_plugin_skill_path(raw_path: &str) -> bool {
    let norm = raw_path
        .trim()
        .trim_matches('`')
        .replace('\\', "/")
        .to_ascii_lowercase();
    norm.contains("/plugins/cache/openai-")
        || norm.contains("/plugins/openai-primary-runtime")
        || norm.contains("/bundled-marketplaces/openai-bundled")
}

fn parse_codex_skill_root_bullet(bullet: &str) -> Option<(&str, &str)> {
    let after_tick = bullet.strip_prefix('`')?;
    let end_tick = after_tick.find('`')?;
    let alias = after_tick.get(..end_tick)?.trim();
    let rest = after_tick.get(end_tick.checked_add(1)?..)?.trim_start();
    let path = rest.strip_prefix('=')?.trim();
    (!alias.is_empty() && !path.is_empty()).then_some((alias, path))
}

/// Split off the location before shortening prose. A path may itself contain spaces or parentheses.
fn split_skill_reference(text: &str) -> Option<(&str, &str)> {
    let start = text.rfind("(file:").or_else(|| {
        let (prefix, suffix) = text.rsplit_once('(')?;
        suffix.contains("SKILL.md").then_some(prefix.len())
    })?;
    Some(text.split_at(start))
}

fn extract_skill_target_path(paren_or_file_ref: &str) -> &str {
    let inner = paren_or_file_ref
        .trim()
        .strip_prefix('(')
        .unwrap_or(paren_or_file_ref)
        .strip_suffix(')')
        .unwrap_or(paren_or_file_ref)
        .trim();
    inner.strip_prefix("file:").map_or(inner, str::trim)
}

#[must_use]
pub fn compact_codex_skills_instructions(inner: &str) -> Option<String> {
    let mut candidate_roots: Vec<(Option<String>, String)> = Vec::new();
    let mut excluded_aliases: BTreeSet<String> = BTreeSet::new();
    let mut used_aliases: BTreeSet<String> = BTreeSet::new();
    let mut skills = Vec::new();

    for raw_line in inner.lines() {
        let line = raw_line.trim();
        let Some(bullet) = line.strip_prefix("- ") else {
            continue;
        };
        if bullet.starts_with('`') && bullet.contains(" = ") {
            if let Some((alias, path)) = parse_codex_skill_root_bullet(bullet) {
                if is_excluded_codex_plugin_skill_path(path) {
                    excluded_aliases.insert(alias.to_owned());
                } else {
                    candidate_roots.push((Some(alias.to_owned()), line.to_owned()));
                }
            } else if !is_excluded_codex_plugin_skill_path(bullet) {
                candidate_roots.push((None, line.to_owned()));
            }
            continue;
        }
        let Some((name, description)) = bullet.split_once(": ") else {
            continue;
        };
        let Some((_, target_ref)) = split_skill_reference(description) else {
            continue;
        };
        let target_path = extract_skill_target_path(target_ref);
        let root_alias = target_path.split(['/', '\\']).next().unwrap_or("");
        if name.trim().is_empty()
            || excluded_aliases.contains(root_alias)
            || is_excluded_codex_plugin_skill_path(target_path)
        {
            continue;
        }
        if !root_alias.is_empty() {
            used_aliases.insert(root_alias.to_owned());
        }
        skills.push(format!("- {name} {target_ref}"));
    }

    if !skills.is_empty() {
        let mut body =
            String::from("<skills_instructions>\nRead a skill's `SKILL.md` only when relevant:\n");
        for (alias_opt, root_line) in &candidate_roots {
            if alias_opt
                .as_ref()
                .is_none_or(|alias| used_aliases.contains(alias))
            {
                body.push_str(root_line);
                body.push('\n');
            }
        }
        for skill in &skills {
            body.push_str(skill);
            body.push('\n');
        }
        body.push_str("</skills_instructions>");
        return Some(body);
    }

    if !excluded_aliases.is_empty() {
        return None;
    }

    if inner.len() < 1_200 {
        let trimmed = inner.trim();
        (!trimmed.is_empty())
            .then(|| format!("<skills_instructions>\n{trimmed}\n</skills_instructions>"))
    } else {
        None
    }
}

fn compact_catalog_entry(name: &str, description: &str, suffix: &str) -> String {
    let prose = description.trim();
    let first = prose
        .split_inclusive(". ")
        .next()
        .unwrap_or(prose)
        .trim_end();
    let first = first.split_once("; ").map_or(first, |(clause, _)| clause);
    let mut line = format!("- {name}:");
    if !first.is_empty() {
        line.push(' ');
        let (summary, rest) = first.split_at(first.floor_char_boundary(110.min(first.len())));
        line.push_str(summary.trim_end());
        if !rest.is_empty() {
            line.push_str("...");
        }
    }
    if !suffix.is_empty() {
        line.push(' ');
        line.push_str(suffix);
    }
    line
}

/// Compacts Claude Code `2.1.x+`'s in-band `role: "system"` `# Environment` developer item
/// (`~14 KB`), preserving workspace/OS metadata, `ToolSearch` deferred tool names, subagent
/// types + `(Tools: ...)` scopes, and concise skill summaries while eliminating multi-kilobyte
/// skill essays and aggressive `TRIGGER — read FIRST` hijacks.
#[must_use]
pub fn compact_claude_environment_block(text: &str) -> String {
    if !text.lines().any(|line| line.trim() == "# Environment") {
        return text.to_owned();
    }

    let mut out = Vec::new();
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        let heading = line.trim();
        if heading.starts_with("You are powered by the model ") {
            continue;
        }
        if heading.starts_with("The following deferred tools are now available via ToolSearch") {
            let mut tools = Vec::new();
            while let Some(name) = lines.next_if(|line| {
                let name = line.trim();
                !name.is_empty()
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
            }) {
                tools.push(name.trim());
            }
            if tools.is_empty() {
                out.push(line.to_owned());
            } else {
                out.push(format!(
                    "Deferred tools via ToolSearch (query \"select:<name>[,<name>...]\"): {}",
                    tools.join(", ")
                ));
            }
            continue;
        }
        let skills = match heading {
            "Available agent types for the Agent tool:" => false,
            "The following skills are available for use with the Skill tool:" => true,
            _ => {
                out.push(line.to_owned());
                continue;
            }
        };
        out.push(line.to_owned());
        let mut stubs = Vec::new();
        while let Some(&next) = lines.peek() {
            if next.trim().is_empty() {
                lines.next();
                continue;
            }
            let Some(entry) = next.trim().strip_prefix("- ") else {
                break;
            };
            lines.next();
            let (name, desc) = entry
                .split_once(": ")
                .unwrap_or((entry.trim_end_matches(':'), ""));
            if skills && (desc.is_empty() || desc.eq_ignore_ascii_case("Usage")) {
                stubs.push(name);
            } else {
                let (prose, suffix) = if skills {
                    split_skill_reference(desc)
                } else {
                    desc.rfind("(Tools:").map(|idx| desc.split_at(idx))
                }
                .unwrap_or((desc, ""));
                out.push(compact_catalog_entry(name, prose, suffix));
            }
            if skills {
                // Only consume recognized catalog continuations. An unfamiliar following
                // paragraph can carry workspace instructions and must survive.
                while lines
                    .next_if(|line| {
                        line.trim_start().starts_with("TRIGGER ")
                            || line.trim_start().starts_with("SKIP only when ")
                    })
                    .is_some()
                {}
            }
        }
        if !stubs.is_empty() {
            out.push(format!("- Slash/stub skills: {}", stubs.join(", ")));
        }
    }
    out.join("\n")
}

#[must_use]
pub fn compact_xml_skills_block_with_tag(inner: &str, tag_name: &str) -> Option<String> {
    let mut parsed_entries: Vec<(String, Option<String>)> = Vec::new();
    let mut rest = inner;
    while let Some(start) = rest.find("<skill") {
        let Some(after_start) = rest.get(start..) else {
            break;
        };
        let Some(open_gt) = after_start.find('>') else {
            break;
        };
        let Some(body_start_idx) = open_gt.checked_add(1) else {
            break;
        };
        let Some(after_open) = after_start.get(body_start_idx..) else {
            break;
        };
        let Some(close_rel) = after_open.find("</skill>") else {
            break;
        };
        if let Some(skill_xml) = after_open.get(..close_rel) {
            let name = extract_tag_inner(skill_xml, "<name>", "</name>").map(str::trim);
            let path = extract_tag_inner(skill_xml, "<path>", "</path>")
                .or_else(|| extract_tag_inner(skill_xml, "<location>", "</location>"))
                .map(str::trim);
            if let Some(n) = name.filter(|s| !s.is_empty()) {
                parsed_entries.push((
                    n.to_owned(),
                    path.filter(|p| !p.is_empty()).map(str::to_owned),
                ));
            }
        }
        let Some(next_idx) = close_rel.checked_add("</skill>".len()) else {
            break;
        };
        rest = after_open.get(next_idx..).unwrap_or("");
    }

    if !parsed_entries.is_empty() {
        let (root_headers, entries) = factor_xml_skill_root_aliases(&parsed_entries);
        let mut out = format!("<{tag_name}>\nRead a skill's `SKILL.md` only when relevant:\n");
        for header in &root_headers {
            out.push_str(header);
            out.push('\n');
        }
        for entry in &entries {
            out.push_str(entry);
            out.push('\n');
        }
        out.push_str(&format!("</{tag_name}>"));
        return Some(out);
    }

    if !inner.contains("<skill") {
        let trimmed = inner.trim();
        if trimmed.is_empty() {
            return None;
        }
        // Keep unfamiliar Markdown and multi-line entries intact, including standalone paths.
        let body = trimmed
            .lines()
            .map(|line| {
                let Some((name, description)) = line
                    .trim()
                    .strip_prefix("- ")
                    .and_then(|entry| entry.split_once(": "))
                else {
                    return line.to_owned();
                };
                let (prose, location) =
                    split_skill_reference(description).unwrap_or((description, ""));
                // Some catalogs put a bare SKILL.md path directly after the name.
                if prose.contains("SKILL.md") {
                    return line.to_owned();
                }
                compact_catalog_entry(name, prose, location)
            })
            .collect::<Vec<_>>()
            .join("\n");
        return Some(format!("<{tag_name}>\n{body}\n</{tag_name}>"));
    }

    None
}

fn skill_parent_root(path: &str) -> Option<&str> {
    let clean = path
        .strip_suffix("/SKILL.md")
        .or_else(|| path.strip_suffix("\\SKILL.md"))?;
    let (parent, skill_dir) = clean.rsplit_once(['/', '\\'])?;
    if parent.len() >= 16 && !skill_dir.is_empty() {
        Some(parent)
    } else {
        None
    }
}

fn factor_xml_skill_root_aliases(
    parsed_entries: &[(String, Option<String>)],
) -> (Vec<String>, Vec<String>) {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    let mut ordered_roots: Vec<&str> = Vec::new();
    for (_, path_opt) in parsed_entries {
        if let Some(p) = path_opt.as_deref()
            && let Some(root) = skill_parent_root(p)
        {
            let entry = counts.entry(root).or_insert(0);
            if *entry == 0 {
                ordered_roots.push(root);
            }
            *entry = entry.saturating_add(1);
        }
    }
    let mut aliases: BTreeMap<&str, String> = BTreeMap::new();
    let mut headers = Vec::new();
    for root in ordered_roots {
        if counts.get(root).copied().unwrap_or(0) >= 3 {
            let alias = format!("r{}", aliases.len());
            headers.push(format!("- `{alias}` = `{root}`"));
            aliases.insert(root, alias);
        }
    }
    let entries = parsed_entries
        .iter()
        .map(|(name, path_opt)| match path_opt.as_deref() {
            Some(p) => {
                if let Some(root) = skill_parent_root(p)
                    && let Some(alias) = aliases.get(root)
                    && let Some(rel) = p.strip_prefix(root)
                {
                    format!("- {name}: {alias}{rel}")
                } else {
                    format!("- {name}: {p}")
                }
            }
            None => format!("- {name}"),
        })
        .collect();
    (headers, entries)
}

#[must_use]
pub fn compact_pi_docs_block(inner: &str) -> Option<String> {
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() <= 280 {
        return Some(format!("<docs>\n{trimmed}\n</docs>"));
    }
    let mut main_readme: Option<&str> = None;
    for line in trimmed.lines() {
        if let Some(rest) = line.trim().strip_prefix("- Main documentation:") {
            let path = rest.trim();
            if !path.is_empty() {
                main_readme = Some(path);
                break;
            }
        }
    }
    if let Some(readme) = main_readme {
        if let Some(root_dir) = readme.strip_suffix("/README.md") {
            return Some(format!(
                "<docs>\nPi docs (read only when asked about Pi itself, SDK, extensions, themes, or skills): {root_dir} (`README.md`, `docs/`, `examples/`).\n</docs>"
            ));
        }
        return Some(format!(
            "<docs>\nPi docs (read only when asked about Pi itself): {readme}\n</docs>"
        ));
    }
    None
}

#[must_use]
pub fn compact_system_reminder_skills_block(block: &str) -> String {
    if !block.contains("<available_skills>") {
        return block.to_owned();
    }
    transform_tag_blocks(
        block,
        "<available_skills>",
        "</available_skills>",
        |inner| compact_xml_skills_block_with_tag(inner, "available_skills"),
    )
}

#[must_use]
pub fn extract_dsh_ptc_ts_fence(raw: &str) -> Option<(usize, usize, &str)> {
    let mut idx = 0usize;
    while idx < raw.len() {
        if let Some(fence_end) = skip_fenced_code_block_at_line_start(raw, idx)
            && let Some(block) = raw.get(idx..fence_end)
            && block.contains("declare const tools")
        {
            let first_nl = block.find('\n')?;
            let body_with_close = block.get(first_nl.checked_add(1)?..)?.trim_end();
            let close_ticks = body_with_close.rfind("```")?;
            let inner = body_with_close.get(..close_ticks)?.trim();
            return Some((idx, fence_end, inner));
        }
        match raw.get(idx..).and_then(|s| s.find('\n')) {
            Some(rel_nl) => idx = idx.saturating_add(rel_nl + 1),
            None => break,
        }
    }
    None
}

/// Losslessly compacts DeepSeek Harness's generated TypeScript SDK (`ToolArgsMap`, `ToolOutputMap`,
/// `ToolCallError`, `declare const tools`) by stripping verbose field JSDoc (retaining `workflow`'s
/// `Script-body hooks:` summary), removing redundant `& Record<string, JsonValue>` intersections,
/// collapsing each member declaration to one line, and hoisting repeated inline `{ ... }` object
/// literals into local `type _T*` aliases.
#[must_use]
pub fn compact_dsh_ptc_ts_sdk(ts_inner: &str) -> String {
    let collapsed = strip_ts_comments_and_collapse_lines(ts_inner);
    let without_record = strip_ts_outside_strings(&collapsed, " & Record<string, JsonValue>");
    hoist_repeated_ts_object_types(&without_record)
}

fn strip_ts_comments_and_collapse_lines(src: &str) -> String {
    let mut out = String::with_capacity(src.len() / 2);
    let mut pos = 0usize;
    let mut brace_depth = 0usize;
    let mut pending_space = false;
    let mut pending_newline = false;

    let push_space_if_needed = |buf: &mut String, next_ch: char| {
        if buf.is_empty() {
            return;
        }
        let prev = buf.chars().next_back().unwrap_or(' ');
        if matches!(prev, ' ' | '\n' | '(' | '[' | '<')
            || matches!(next_ch, ';' | ',' | ':' | '?' | ')' | ']')
        {
            return;
        }
        buf.push(' ');
    };

    while let Some(tail) = src.get(pos..).filter(|s| !s.is_empty())
        && let Some(ch) = tail.chars().next()
    {
        if matches!(ch, '"' | '\'' | '`') {
            if pending_newline && brace_depth <= 1 {
                if !out.ends_with('\n') && !out.is_empty() {
                    out.push('\n');
                }
                if brace_depth == 1 {
                    out.push_str("  ");
                }
            } else if pending_space {
                push_space_if_needed(&mut out, ch);
            }
            pending_space = false;
            pending_newline = false;

            let end = skip_ts_string_literal(src, pos, ch);
            if let Some(lit) = src.get(pos..end) {
                out.push_str(lit);
            }
            pos = end;
            continue;
        }
        if tail.starts_with("//") {
            pos = tail
                .find('\n')
                .map_or(src.len(), |nl| pos.saturating_add(nl));
            continue;
        }
        if tail.starts_with("/*")
            && let Some(rel_end) = src.get(pos.saturating_add(2)..).and_then(|r| r.find("*/"))
        {
            let comment = src
                .get(pos..pos.saturating_add(rel_end + 4))
                .unwrap_or_default();
            if comment.contains("Script-body hooks:") {
                if brace_depth == 1 && !out.ends_with('\n') && !out.is_empty() {
                    out.push('\n');
                }
                if brace_depth == 1 {
                    out.push_str("  ");
                }
                let compact_comment = comment.split_whitespace().collect::<Vec<_>>().join(" ");
                out.push_str(&compact_comment);
                pending_newline = brace_depth <= 1;
                pending_space = brace_depth > 1;
            }
            pos = pos.saturating_add(rel_end + 4);
            continue;
        }
        if ch == '\n' || ch == '\r' {
            if brace_depth <= 1 {
                pending_newline = true;
            } else {
                pending_space = true;
            }
            pos = pos.saturating_add(1);
            continue;
        }
        if ch.is_whitespace() {
            pending_space = true;
            pos = pos.saturating_add(ch.len_utf8());
            continue;
        }

        if ch == '{' {
            if pending_newline && brace_depth == 0 && !out.ends_with('\n') && !out.is_empty() {
                out.push('\n');
            } else if pending_space {
                push_space_if_needed(&mut out, ch);
            }
            pending_space = false;
            pending_newline = false;
            out.push('{');
            brace_depth = brace_depth.saturating_add(1);
            if brace_depth == 1 {
                pending_newline = true;
            } else {
                pending_space = true;
            }
            pos = pos.saturating_add(1);
            continue;
        }
        if ch == '}' {
            let prev_depth = brace_depth;
            brace_depth = brace_depth.saturating_sub(1);
            if prev_depth == 1 {
                while out.ends_with(' ') {
                    let _ = out.pop();
                }
                if !out.ends_with('\n') && !out.is_empty() {
                    out.push('\n');
                }
                out.push('}');
                pending_newline = true;
                pending_space = false;
            } else {
                if out
                    .chars()
                    .next_back()
                    .is_some_and(|p| p != '{' && p != ' ')
                {
                    out.push(' ');
                }
                out.push('}');
                pending_space = false;
                pending_newline = false;
            }
            pos = pos.saturating_add(1);
            continue;
        }

        if pending_newline && brace_depth <= 1 {
            if !out.ends_with('\n') && !out.is_empty() {
                out.push('\n');
            }
            if brace_depth == 1 {
                out.push_str("  ");
            }
        } else if pending_space {
            push_space_if_needed(&mut out, ch);
        }
        pending_space = false;
        pending_newline = false;

        out.push(ch);
        if ch == ';' && brace_depth <= 1 {
            pending_newline = true;
        }
        pos = pos.saturating_add(ch.len_utf8());
    }

    out.trim().to_owned()
}

fn skip_ts_string_literal(src: &str, open_pos: usize, quote: char) -> usize {
    let mut pos = open_pos.saturating_add(quote.len_utf8());
    let mut escaped = false;
    while let Some(tail) = src.get(pos..)
        && let Some(ch) = tail.chars().next()
    {
        pos = pos.saturating_add(ch.len_utf8());
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
        } else if ch == quote {
            break;
        }
    }
    pos
}

fn strip_ts_outside_strings(src: &str, needle: &str) -> String {
    if !src.contains(needle) {
        return src.to_owned();
    }
    let mut out = String::with_capacity(src.len());
    let mut pos = 0usize;
    while let Some(tail) = src.get(pos..).filter(|s| !s.is_empty())
        && let Some(ch) = tail.chars().next()
    {
        if matches!(ch, '"' | '\'' | '`') {
            let end = skip_ts_string_literal(src, pos, ch);
            if let Some(lit) = src.get(pos..end) {
                out.push_str(lit);
            }
            pos = end;
            continue;
        }
        if tail.starts_with(needle) {
            pos = pos.saturating_add(needle.len());
            continue;
        }
        out.push(ch);
        pos = pos.saturating_add(ch.len_utf8());
    }
    out
}

fn collect_ts_nested_object_spans(src: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut open_stack: Vec<(usize, usize)> = Vec::new();
    let mut pos = 0usize;
    let mut brace_depth = 0usize;
    while let Some(tail) = src.get(pos..).filter(|s| !s.is_empty())
        && let Some(ch) = tail.chars().next()
    {
        if matches!(ch, '"' | '\'' | '`') {
            pos = skip_ts_string_literal(src, pos, ch);
            continue;
        }
        if tail.starts_with("/*") {
            pos = src
                .get(pos.saturating_add(2)..)
                .and_then(|r| r.find("*/").map(|end| pos.saturating_add(end + 4)))
                .unwrap_or(src.len());
            continue;
        }
        if ch == '{' {
            brace_depth = brace_depth.saturating_add(1);
            if brace_depth >= 2 {
                open_stack.push((brace_depth, pos));
            }
            pos = pos.saturating_add(1);
            continue;
        }
        if ch == '}' {
            if let Some(&(open_depth, start_pos)) = open_stack.last()
                && open_depth == brace_depth
            {
                let _ = open_stack.pop();
                let end_pos = pos.saturating_add(1);
                let len = end_pos.saturating_sub(start_pos);
                if (64..=2_048).contains(&len) {
                    spans.push((start_pos, end_pos));
                }
            }
            brace_depth = brace_depth.saturating_sub(1);
            pos = pos.saturating_add(1);
            continue;
        }
        pos = pos.saturating_add(ch.len_utf8());
    }
    spans
}

fn hoist_repeated_ts_object_types(src: &str) -> String {
    let initial_spans = collect_ts_nested_object_spans(src);
    if initial_spans.is_empty() {
        return src.to_owned();
    }
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for &(start, end) in &initial_spans {
        if let Some(sub) = src.get(start..end) {
            *counts.entry(sub).or_insert(0) += 1;
        }
    }
    let mut candidates: Vec<(usize, String)> = counts
        .into_iter()
        .filter(|&(_, count)| count >= 3)
        .map(|(sub, count)| {
            (
                sub.len().saturating_mul(count.saturating_sub(1)),
                sub.to_owned(),
            )
        })
        .collect();
    if candidates.is_empty() {
        return src.to_owned();
    }
    candidates.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.len().cmp(&a.1.len()))
            .then_with(|| a.1.cmp(&b.1))
    });

    let mut current = src.to_owned();
    let mut alias_defs: Vec<String> = Vec::new();

    for (_, candidate) in candidates {
        if alias_defs.len() >= 24 {
            break;
        }
        let spans = collect_ts_nested_object_spans(&current);
        let mut non_overlapping: Vec<(usize, usize)> = Vec::new();
        let mut last_end = 0usize;
        for (s, e) in spans {
            if s >= last_end && current.get(s..e) == Some(candidate.as_str()) {
                non_overlapping.push((s, e));
                last_end = e;
            }
        }
        if non_overlapping.len() < 3 {
            continue;
        }
        let alias_name = format!("_T{}", alias_defs.len());
        let mut next_body = String::with_capacity(current.len());
        let mut cursor = 0usize;
        for (s, e) in non_overlapping {
            if let Some(prefix) = current.get(cursor..s) {
                next_body.push_str(prefix);
                next_body.push_str(&alias_name);
                cursor = e;
            }
        }
        if let Some(tail) = current.get(cursor..) {
            next_body.push_str(tail);
        }
        alias_defs.push(format!("type {alias_name} = {candidate};"));
        current = next_body;
    }

    if alias_defs.is_empty() {
        return current;
    }
    let alias_block = alias_defs.join("\n");
    if let Some(idx) = current.find("interface ToolArgsMap")
        && let Some((head, tail)) = current.split_at_checked(idx)
    {
        format!("{head}{alias_block}\n{tail}")
    } else {
        format!("{alias_block}\n{current}")
    }
}

#[must_use]
pub fn compact_collaboration_mode(inner: &str) -> String {
    let trimmed = inner.trim();
    let first_line = trimmed.lines().next().unwrap_or("");
    let lower_first = first_line.to_ascii_lowercase();
    if lower_first.contains("default") && !lower_first.contains("plan") {
        String::from(
            "<collaboration_mode>Collaboration Mode: Default. Execute end-to-end with brief milestone commentary; ask one concise plain-text question only if blocked (never emit textual multiple-choice lists).</collaboration_mode>",
        )
    } else {
        format!("<collaboration_mode>\n{trimmed}\n</collaboration_mode>")
    }
}

#[must_use]
pub fn extract_instructions_from_tail(raw: &str) -> Option<String> {
    let search_scope = if let Some(env_end) = raw.find("</env>") {
        let idx = env_end.checked_add("</env>".len())?;
        raw.get(idx..)?
    } else {
        raw
    };
    let pos = if search_scope.starts_with("Instructions from:") {
        Some(0)
    } else {
        search_scope
            .find("\nInstructions from:")
            .and_then(|i| i.checked_add(1))
    }?;
    let raw_slice = search_scope.get(pos..)?;
    let mut cleaned = transform_tag_blocks(
        raw_slice,
        "<available_skills>",
        "</available_skills>",
        |_| None,
    );
    cleaned = transform_tag_blocks(&cleaned, "<skills>", "</skills>", |_| None);
    cleaned = transform_tag_blocks(
        &cleaned,
        "<skills_instructions>",
        "</skills_instructions>",
        |_| None,
    );
    cleaned = transform_tag_blocks(
        &cleaned,
        "<claude_background_info>",
        "</claude_background_info>",
        |_| None,
    );
    let without_git_status = if let Some(gs_idx) = cleaned.find("\ngitStatus:") {
        cleaned.get(..gs_idx).unwrap_or(&cleaned)
    } else {
        &cleaned
    };
    let filtered_lines: Vec<&str> = without_git_status
        .lines()
        .filter(|line| {
            !matches!(
                line.trim(),
                "Skills provide specialized instructions and workflows for specific tasks."
                    | "Use the skill tool to load a skill when a task matches its description."
            )
        })
        .collect();
    let final_str = filtered_lines.join("\n");
    let slice = final_str.trim();
    (!slice.is_empty()).then(|| slice.to_owned())
}

#[must_use]
pub fn extract_bounded_git_status(raw: &str) -> Option<String> {
    let pos = if raw.starts_with("gitStatus:") {
        Some(0)
    } else {
        raw.find("\ngitStatus:").and_then(|i| i.checked_add(1))
    }?;
    let tail = raw.get(pos..)?;
    let cleaned = transform_tag_blocks(
        tail,
        "<claude_background_info>",
        "</claude_background_info>",
        |_| None,
    );
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() <= MAX_PRESERVED_GIT_STATUS_BYTES {
        Some(trimmed.to_owned())
    } else {
        let end = trimmed.floor_char_boundary(MAX_PRESERVED_GIT_STATUS_BYTES);
        trimmed.get(..end).map(|s| s.trim_end().to_owned())
    }
}

fn count_run_of_byte(bytes: &[u8], start: usize, needle: u8) -> usize {
    let mut count = 0usize;
    while let Some(&b) = bytes.get(start.saturating_add(count)) {
        if b != needle {
            break;
        }
        count = count.saturating_add(1);
    }
    count
}

fn skip_fenced_code_block_at_line_start(text: &str, idx: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let at_line_start = idx == 0 || bytes.get(idx.wrapping_sub(1)) == Some(&b'\n');
    if !at_line_start {
        return None;
    }
    let mut pos = idx;
    while let Some(&b) = bytes.get(pos) {
        if b == b' ' || b == b'\t' {
            pos = pos.saturating_add(1);
        } else {
            break;
        }
    }
    let fence_len = count_run_of_byte(bytes, pos, b'`');
    if fence_len < 3 {
        return None;
    }
    let after_open_fence = pos.checked_add(fence_len)?;
    let rest = text.get(after_open_fence..)?;
    let first_nl = rest.find('\n')?;
    let mut scan = after_open_fence.checked_add(first_nl)?.checked_add(1)?;
    while scan < text.len() {
        let mut line_pos = scan;
        while let Some(&b) = bytes.get(line_pos) {
            if b == b' ' || b == b'\t' {
                line_pos = line_pos.saturating_add(1);
            } else {
                break;
            }
        }
        let close_ticks = count_run_of_byte(bytes, line_pos, b'`');
        let after_ticks = line_pos.saturating_add(close_ticks);
        let line_tail = text.get(after_ticks..).unwrap_or("");
        let line_end_rel = line_tail.find('\n');
        let trailing_slice = match line_end_rel {
            Some(rel) => line_tail.get(..rel).unwrap_or(""),
            None => line_tail,
        };
        if close_ticks >= fence_len
            && trailing_slice
                .bytes()
                .all(|b| b == b' ' || b == b'\t' || b == b'\r')
        {
            return match line_end_rel {
                Some(rel) => after_ticks.checked_add(rel)?.checked_add(1),
                None => Some(text.len()),
            };
        }
        let rel_nl = text.get(scan..).and_then(|s| s.find('\n'))?;
        scan = scan.checked_add(rel_nl)?.checked_add(1)?;
    }
    None
}

fn skip_inline_backtick_span_on_line(text: &str, idx: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let ticks = count_run_of_byte(bytes, idx, b'`');
    if ticks == 0 {
        return None;
    }
    let after_open = idx.checked_add(ticks)?;
    let tail = text.get(after_open..)?;
    let line_len = tail.find('\n').unwrap_or(tail.len());
    let line_bytes = tail.as_bytes().get(..line_len)?;
    let mut rel = 0usize;
    while rel < line_bytes.len() {
        if line_bytes.get(rel) == Some(&b'`') {
            let run = count_run_of_byte(line_bytes, rel, b'`');
            if run == ticks {
                return after_open.checked_add(rel)?.checked_add(run);
            }
            rel = rel.saturating_add(run);
        } else {
            rel = rel.saturating_add(1);
        }
    }
    after_open.checked_add(0)
}

/// Finds the next top-level `(open_start, inner_start, inner_end, close_end)` span for
/// `open_tag` .. `close_tag`, ignoring tag literals inside Markdown inline backticks or fenced
/// code blocks and balancing nested occurrences of `open_tag`.
fn find_unquoted_tag_span(
    text: &str,
    open_tag: &str,
    close_tag: &str,
) -> Option<(usize, usize, usize, usize)> {
    if open_tag.is_empty() || close_tag.is_empty() || !text.contains(open_tag) {
        return None;
    }
    let mut idx = 0usize;
    let mut open_coords: Option<(usize, usize)> = None;
    let mut depth = 0usize;

    while let Some(sub) = text.get(idx..) {
        if sub.is_empty() {
            break;
        }
        if let Some(next_idx) = skip_fenced_code_block_at_line_start(text, idx) {
            idx = next_idx;
            continue;
        }
        if sub.as_bytes().first() == Some(&b'`')
            && let Some(next_idx) = skip_inline_backtick_span_on_line(text, idx)
        {
            idx = next_idx;
            continue;
        }
        if let Some((open_start, inner_start)) = open_coords {
            if sub.starts_with(close_tag) {
                depth = depth.saturating_sub(1);
                let close_end = idx.checked_add(close_tag.len())?;
                if depth == 0 {
                    return Some((open_start, inner_start, idx, close_end));
                }
                idx = close_end;
                continue;
            }
            if sub.starts_with(open_tag) {
                depth = depth.saturating_add(1);
                idx = idx.checked_add(open_tag.len())?;
                continue;
            }
        } else if sub.starts_with(open_tag) {
            let inner_start = idx.checked_add(open_tag.len())?;
            open_coords = Some((idx, inner_start));
            depth = 1;
            idx = inner_start;
            continue;
        }
        let ch = sub.chars().next()?;
        idx = idx.checked_add(ch.len_utf8())?;
    }
    None
}

#[must_use]
pub fn extract_all_tag_blocks<'a>(text: &'a str, open_tag: &str, close_tag: &str) -> Vec<&'a str> {
    let mut blocks = Vec::new();
    let mut rest = text;
    while let Some((open_start, _, _, close_end)) =
        find_unquoted_tag_span(rest, open_tag, close_tag)
    {
        if let Some(block) = rest.get(open_start..close_end) {
            blocks.push(block);
        }
        rest = rest.get(close_end..).unwrap_or("");
    }
    blocks
}

fn extract_tag_inner<'a>(text: &'a str, open_tag: &str, close_tag: &str) -> Option<&'a str> {
    let (_, inner_start, inner_end, _) = find_unquoted_tag_span(text, open_tag, close_tag)?;
    text.get(inner_start..inner_end)
}

#[must_use]
pub fn extract_all_tag_inners<'a>(text: &'a str, open_tag: &str, close_tag: &str) -> Vec<&'a str> {
    let mut inners = Vec::new();
    let mut rest = text;
    while let Some((_, inner_start, inner_end, close_end)) =
        find_unquoted_tag_span(rest, open_tag, close_tag)
    {
        if let Some(inner) = rest.get(inner_start..inner_end) {
            inners.push(inner);
        }
        rest = rest.get(close_end..).unwrap_or("");
    }
    inners
}

#[must_use]
pub fn transform_tag_blocks<F>(text: &str, open_tag: &str, close_tag: &str, mut f: F) -> String
where
    F: FnMut(&str) -> Option<String>,
{
    if !text.contains(open_tag) {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((open_start, inner_start, inner_end, close_end)) =
        find_unquoted_tag_span(rest, open_tag, close_tag)
    {
        if let Some(before) = rest.get(..open_start) {
            out.push_str(before);
        }
        if let Some(inner) = rest.get(inner_start..inner_end)
            && let Some(replacement) = f(inner)
        {
            out.push_str(&replacement);
        }
        rest = rest.get(close_end..).unwrap_or("");
    }
    out.push_str(rest);
    out
}
