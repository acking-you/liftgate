//! Alternate display for successful structured searches and numbered reads.
//! The shell, client output, reader offsets and stored content stay unchanged.

use std::fmt::Write as _;

use super::OutputLayout;

impl OutputLayout {
    /// Short searches can contain many repeated paths even when the
    /// complete reply fits comfortably inside an inline preview.
    pub const MIN_LISTING_BYTES: usize = 256;

    /// Only select display formatting for a batch consisting of file listings.
    /// This is a display hint, never used to authorize or change a command.
    #[must_use]
    pub fn listing_count(input: &serde_json::Value) -> usize {
        let Some(commands) = input.get("commands").and_then(serde_json::Value::as_array) else {
            return 0;
        };
        if commands.len() > super::MAX_SECTIONS
            || input.get("patch").is_some()
            || input.get("code").is_some()
        {
            return 0;
        }
        if commands.iter().all(|cmd| cmd.as_str().is_some_and(listing)) {
            commands.len()
        } else {
            0
        }
    }

    /// Compact runs in the final preview. Reset at every cut so a tail
    /// still names its file. The number of rows makes each change reversible.
    #[must_use]
    pub fn compact_listings(&self, input: &str, preview: &str, count: usize) -> Option<String> {
        if count == 0
            || self.items(input).len() != count
            || !self.header(input)?.starts_with("Script completed\n")
            || preview.len() < Self::MIN_LISTING_BYTES
            || preview.contains(['\r', '\x1b'])
            || preview.contains("[matches in ")
            || preview.contains("[numbered rows ")
        {
            return None;
        }
        // Check every result against the original item boundaries, before
        // clipping. A running command or an error leaves this batch alone.
        for item in self.items(input) {
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Finished {
                exit_code: i32,
                #[serde(rename = "original_token_count")]
                _tokens: usize,
            }
            let header = item?.split_once('\n')?.0;
            if header.len() > 128 || serde_json::from_str::<Finished>(header).ok()?.exit_code != 0 {
                return None;
            }
        }
        compact_runs(preview)
    }
}

fn listing(command: &str) -> bool {
    if command.contains(['\r', '\n', ';', '&', '>', '<', '`', '$']) {
        return false;
    }
    let command = command.trim();
    if let Some(query) = command
        .strip_prefix("rg -n ")
        .or_else(|| command.strip_prefix("rg --line-number "))
    {
        // A literal alternation in one quoted pattern is common. Any
        // further pipe, option that runs another process, or ambiguous
        // quoting leaves the original presentation intact.
        if query.contains("--pre") {
            return false;
        }
        if !query.contains('|') {
            return true;
        }
        let Some(quote @ ('\'' | '"')) = query.chars().next() else {
            return false;
        };
        return query
            .strip_prefix(quote)
            .and_then(|s| s.split_once(quote))
            .is_some_and(|(pattern, tail)| {
                !pattern.ends_with('\\')
                    && tail
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b". /_-".contains(&b))
            });
    }
    if let Some((left, right)) = command.split_once('|') {
        let right = right.trim_start();
        return !right.contains('|')
            && ((left.starts_with("nl ") && printed_range(right))
                || (printed_range(left) && right.starts_with("nl ")));
    }
    command.starts_with("nl ") || command.starts_with("cat -n ")
}

// Restrict the sed stage to a single print expression. Preserve the
// original display for scripts with additional operations.
fn printed_range(stage: &str) -> bool {
    let Some(script) = stage.strip_prefix("sed -n ") else {
        return false;
    };
    let mut words = script.split_ascii_whitespace();
    let Some(range) = words.next() else {
        return false;
    };
    let range = range
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .or_else(|| range.strip_prefix('"')?.strip_suffix('"'))
        .unwrap_or(range);
    let Some(address) = range.strip_suffix('p') else {
        return false;
    };
    let decimal = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    address.split_once(',').map_or_else(
        || decimal(address),
        |(start, end)| decimal(start) && decimal(end),
    ) && words.all(|path| {
        !path.starts_with('-')
            && path
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"./_-@".contains(&b))
    })
}

fn numbered(row: &str) -> Option<usize> {
    let n = row.get(..6)?;
    if row.as_bytes().get(6) != Some(&b'\t') {
        return None;
    }
    let digits = n.trim_start_matches(' ');
    if digits.starts_with('0') || !digits.bytes().all(|v| v.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

fn filename(row: &str) -> Option<&str> {
    let (name, rest) = row.split_once(':')?;
    let (n, _) = rest.split_once(':')?;
    (name.contains('/')
        && !n.is_empty()
        && n.bytes().all(|c| c.is_ascii_digit())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"./_-@".contains(&b)))
    .then_some(name)
}

fn compact_runs(preview: &str) -> Option<String> {
    let mut rest = preview;
    let mut out = String::new();
    let mut consumed = 0;
    while !rest.is_empty() {
        let mut lines = rest.split_inclusive('\n');
        let first = lines.next()?;
        let name = filename(first);
        let number = numbered(first);
        let mut len = first.len();
        let mut count = 1;
        if name.is_some() || number.is_some() {
            for row in lines {
                let same = match number {
                    Some(n) => numbered(row) == Some(n + count),
                    None => filename(row) == name,
                };
                if !same {
                    break;
                }
                len += row.len();
                count += 1;
            }
        }
        let (block, tail) = rest.split_at_checked(len)?;
        rest = tail;
        if count < 2 {
            continue;
        }
        let removed = if let Some(path) = name {
            (path.len() + 1) * count
        } else {
            block
                .split_inclusive('\n')
                .map(|s| s.len() - s.trim_start_matches(' ').len())
                .sum()
        };
        if removed < 96 + name.map_or(0, str::len) {
            continue;
        }
        let start = preview.len() - rest.len() - block.len();
        out.push_str(preview.get(consumed..start)?);
        if let Some(path) = name {
            writeln!(out, "[matches in {path} | {count} rows]").ok()?;
            for row in block.split_inclusive('\n') {
                out.push_str(row.get(path.len() + 1..)?);
            }
        } else {
            writeln!(out, "[numbered rows {count} | width 6]").ok()?;
            for row in block.split_inclusive('\n') {
                out.push_str(row.trim_start_matches(' '));
            }
        }
        consumed = start + len;
    }
    if consumed == 0 {
        return None;
    }
    out.push_str(preview.get(consumed..)?);
    (out.len() + 96 <= preview.len()).then_some(out)
}
