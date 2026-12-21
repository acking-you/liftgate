use std::borrow::Cow;

/// Compacts a verification error using only the caller's patch and output. Paths in those
/// strings name the caller's workspace and must never be opened on the gateway.
#[must_use]
pub fn diagnose_apply_patch_failure(text: &str, patch_arguments: Option<&str>) -> Option<String> {
    diagnose_after_edit(text, patch_arguments, None)
}

/// The previous successful patch is evidence about an earlier edit only.
/// Never change or retry the failed patch based on a historical match.
#[must_use]
pub fn diagnose_after_edit(
    text: &str,
    patch_arguments: Option<&str>,
    previous: Option<&str>,
) -> Option<String> {
    let failure = text
        .trim_start()
        .strip_prefix("apply_patch verification failed:")?
        .trim_start();
    let (header, body) = failure.split_once('\n').unwrap_or((failure, ""));
    let header = header.trim();
    let patch_text = std::cell::LazyCell::new(|| patch_arguments.map(extract_patch_field));
    let mut hint = "Re-read the target in the caller's workspace and use a small V4A hunk with exact unchanged context. V4A searches from the previous hunk's position.";
    let mut out = if header.starts_with("Failed to find context '") {
        format!(
            "apply_patch verification failed: {} (atomic: no files were modified).\n  A named `@@` must match at or after the previous hunk. Check whether an earlier hunk already consumed that line.\n",
            header.get(..header.floor_char_boundary(400))?
        )
    } else {
        let path = header
            .strip_prefix("Failed to find expected lines in ")?
            .strip_suffix(':')?;
        let expected = body
            .split_once("\n[Hint:")
            .map_or(body, |(expected, _)| expected);
        let count = expected.lines().count();
        if count == 0 {
            return None;
        }
        let difference = previous.and_then(|old| previous_difference(old, path, expected, count));
        let hunk = patch_text
            .as_deref()
            .and_then(|patch| locate_failed_hunk(patch, path, expected));
        let hunk_loc = hunk.as_ref().map_or("", |h| h.location.as_str());
        let path = path.get(..path.floor_char_boundary(200))?;
        let mut out = format!(
            "apply_patch verification failed: Failed to find expected lines in {path} (atomic: no files were modified; expected hunk had {count} line(s){hunk_loc}).\n"
        );
        let mut append_lines = |lines: &mut dyn Iterator<Item = &str>| {
            for line in lines {
                out.push_str("  ");
                out.push_str(
                    line.get(..line.floor_char_boundary(200))
                        .unwrap_or_default(),
                );
                out.push('\n');
            }
        };
        if count <= 12 {
            append_lines(&mut expected.lines());
            if let Some((n, added)) = difference {
                use std::fmt::Write as _;
                let _ = writeln!(
                    out,
                    "Earlier applied patch had {added:?} at expected line {n}."
                );
            }
        } else {
            append_lines(&mut expected.lines().take(5));
            out.push_str(&format!(
                "  ... ({} expected line(s) omitted) ...\n",
                count - 10
            ));
            for line in expected.lines().skip(count - 5) {
                out.push_str("  ");
                out.push_str(
                    line.get(..line.floor_char_boundary(200))
                        .unwrap_or_default(),
                );
                out.push('\n');
            }
        }
        // Long context after an addition can be intentional. Report how
        // the patch was parsed, without guessing which lines to change.
        if count > 12
            && let Some(tail @ 6..) = hunk.map(|h| h.context_after_addition)
        {
            use std::fmt::Write as _;
            let _ = writeln!(
                out,
                "Expected lines {}–{count} after the last addition are parsed as unchanged context.",
                count - tail + 1
            );
            hint = "If those lines are new, prefix each with `+`, including blank lines. A leading space means the line must already exist.";
        } else if count >= 35 {
            out.push_str(
                "Read the exact target slice before retrying a large hunk. Split distant edits and retain enough unchanged context to identify each location.\n",
            );
        }
        out
    };

    if let Some(patch) = patch_text.as_deref() {
        let mut targets = Vec::new();
        for path in patch.lines().filter_map(|line| {
            ["*** Update File: ", "*** Add File: ", "*** Delete File: "]
                .into_iter()
                .find_map(|prefix| line.strip_prefix(prefix))
                .map(str::trim)
        }) {
            if !path.is_empty() && !targets.contains(&path) {
                targets.push(path);
                if targets.len() == 6 {
                    break;
                }
            }
        }
        if targets.len() > 1 {
            out.push_str("Atomic multi-file rollback: no patch targets were modified (");
            for (index, path) in targets.iter().take(5).enumerate() {
                if index != 0 {
                    out.push_str(", ");
                }
                out.push_str(
                    path.get(..path.floor_char_boundary(140))
                        .unwrap_or_default(),
                );
            }
            if targets.len() == 6 {
                out.push_str(", …");
            }
            out.push_str(").\n");
        }
    }
    out.push_str("[Hint: ");
    out.push_str(hint);
    out.push(']');
    Some(out)
}

// Only compare short, uniquely anchored runs of newly added lines. An
// intervening hunk, ambiguous location or second difference is inconclusive.
fn previous_difference<'a>(
    previous: &'a str,
    path: &str,
    expected: &str,
    count: usize,
) -> Option<(usize, &'a str)> {
    if !(3..=12).contains(&count) {
        return None;
    }
    let mut wanted = expected.lines();
    let anchor = wanted.next()?;
    if anchor.trim().len() < 12 {
        return None;
    }
    let mut lines = previous.lines();
    let mut target = false;
    let mut candidate = None;
    while let Some(line) = lines.next() {
        if line.starts_with("*** ") {
            target = line
                .strip_prefix("*** Update File: ")
                .or_else(|| line.strip_prefix("*** Add File: "))
                .is_some_and(|file| matches_target(path, file));
        } else if target && line.strip_prefix('+') == Some(anchor) {
            if candidate.is_some() {
                return None;
            }
            candidate = Some(lines.clone());
        }
    }
    let mut added = candidate?;
    let mut difference = None;
    for (i, want) in wanted.enumerate() {
        let prior = added.next()?.strip_prefix('+')?;
        if prior != want {
            if difference.is_some() || prior.len() > 200 {
                return None;
            }
            difference = Some((i + 2, prior));
        }
    }
    difference
}

/// Patch body of a patch tool call, whether it arrived as raw V4A text or inside a JSON field.
#[must_use]
pub fn extract_patch_field(arguments: &str) -> Cow<'_, str> {
    let trimmed = arguments.trim();
    if trimmed.starts_with('{')
        && let Ok(serde_json::Value::Object(map)) =
            serde_json::from_str::<serde_json::Value>(trimmed)
    {
        for key in ["patch", "patchText", "patch_text", "input"] {
            if let Some(text) = map.get(key).and_then(serde_json::Value::as_str) {
                return Cow::Owned(text.trim().replace("\r\n", "\n"));
            }
        }
    }
    if trimmed.contains("\r\n") {
        Cow::Owned(trimmed.replace("\r\n", "\n"))
    } else {
        Cow::Borrowed(trimmed)
    }
}

// Compare path components lexically because the caller may be on a different OS.
fn matches_target(reported: &str, target: &str) -> bool {
    let mut reported_parts = reported.rsplit(['/', '\\']);
    target
        .trim_start_matches("./")
        .rsplit(['/', '\\'])
        .all(|p| reported_parts.next() == Some(p))
}

struct FailedHunk {
    location: String,
    context_after_addition: usize,
}

fn locate_failed_hunk(patch: &str, path: &str, expected: &str) -> Option<FailedHunk> {
    let mut lines = patch.lines().peekable();
    let mut in_update = false;
    let mut target = false;
    let mut matched_path = None;
    let (mut global, mut local) = (0, 0);
    let mut found = None;
    while let Some(line) = lines.peek().copied() {
        if line.starts_with("*** ") {
            lines.next();
            if let Some(file) = line.strip_prefix("*** Update File: ") {
                in_update = true;
                target = matches_target(path, file);
                if target
                    && matched_path
                        .replace(file)
                        .is_some_and(|other| other != file)
                {
                    return None;
                }
            } else if !line.starts_with("*** Move to: ") {
                in_update = false;
            }
            continue;
        }
        if !in_update {
            lines.next();
            continue;
        }
        if line == "@@" || line.starts_with("@@ ") {
            lines.next();
        }
        global += 1;
        local += usize::from(target);
        let mut want = expected.lines();
        let mut matches = target;
        let mut tail = None;
        while let Some(line) =
            lines.next_if(|l| *l != "@@" && !l.starts_with("@@ ") && !l.starts_with("*** "))
        {
            if line.starts_with('+') {
                tail = Some(0);
            } else if let Some(old) = line
                .strip_prefix([' ', '-'])
                .or_else(|| line.is_empty().then_some(""))
            {
                matches = matches && want.next() == Some(old);
                if line.starts_with('-') {
                    tail = None;
                } else if let Some(count) = &mut tail {
                    *count += 1;
                }
            } else {
                matches = false;
            }
        }
        if matches && want.next().is_none() {
            if found.is_some() {
                return None;
            }
            found = Some((local, global, tail.unwrap_or(0)));
        }
    }
    let (index, overall, context_after_addition) = found?;
    let location = if global > local {
        format!("; failed at hunk {index}/{local} of target (hunk {overall}/{global} overall)")
    } else {
        format!("; failed at hunk {index}/{local}")
    };
    Some(FailedHunk {
        location,
        context_after_addition,
    })
}
