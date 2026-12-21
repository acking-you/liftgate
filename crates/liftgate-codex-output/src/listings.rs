//! Alternate display for successful structured searches and numbered reads.
//! The shell, client output, reader offsets and stored content stay unchanged.

use std::fmt::Write as _;

use super::OutputLayout;

/// Positions in a structured batch, without retaining shell commands.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ListingBatch {
    count: usize,
    mask: u64,
    paths: u64,
}

impl OutputLayout {
    /// Short searches can contain many repeated paths even when the
    /// complete reply fits comfortably inside an inline preview.
    pub const MIN_LISTING_BYTES: usize = 256;

    /// Match each requested command to a bounded, successful text item.
    /// Use the client's item boundaries, never separators in shell output.
    #[must_use]
    pub fn complete_commands(&self, input: &str, count: usize, item_limit: usize) -> bool {
        let mut items = self.items(input);
        items.len() == count
            && self
                .header(input)
                .is_some_and(|h| h.starts_with("Script completed\n"))
            && items.all(|item| item.is_some_and(|s| s.len() <= item_limit && finished(s)))
    }

    /// A display hint only, never used to authorize or change a command.
    #[must_use]
    pub fn listings(input: &serde_json::Value) -> Option<ListingBatch> {
        let commands = input.get("commands")?.as_array()?;
        const { assert!(super::MAX_SECTIONS < u64::BITS as usize) };
        if commands.len() > super::MAX_SECTIONS
            || input.get("patch").is_some()
            || input.get("code").is_some()
        {
            return None;
        }
        let mut mask = 0;
        let mut paths = 0;
        for (i, cmd) in commands.iter().enumerate() {
            let cmd = cmd.as_str()?;
            let files = file_list(cmd);
            if listing(cmd, files) {
                mask |= 1 << i;
                if files {
                    paths |= 1 << i;
                }
            }
        }
        (mask != 0).then_some(ListingBatch {
            count: commands.len(),
            mask,
            paths,
        })
    }

    /// Compact runs in the final preview. Reset at every cut so a tail
    /// still names its file. The number of rows makes each change reversible.
    #[must_use]
    pub fn compact_listings(
        &self,
        input: &str,
        preview: &str,
        batch: ListingBatch,
    ) -> Option<String> {
        if self.items(input).len() != batch.count
            || !self.header(input)?.starts_with("Script completed\n")
            || preview.len() < Self::MIN_LISTING_BYTES
            || preview.contains(['\r', '\x1b'])
            || preview.contains("[matches in ")
            || preview.contains("[files in ")
            || preview.contains("[numbered rows ")
        {
            return None;
        }
        // A clipped preview no longer has the original offsets. Every
        // command must be a successful listing before grouping its lines.
        if input != preview {
            if batch.paths != 0
                || batch.mask != (1 << batch.count) - 1
                || !self.items(input).all(|item| item.is_some_and(finished))
            {
                return None;
            }
            return compact_runs(preview, false);
        }
        let mut out = String::new();
        let mut consumed = 0;
        // One search with no hits (exit 1) need not prevent grouping the
        // successful results next to it. Keep all other items byte-for-byte.
        for (i, &[start, end]) in self.ends.array_windows().enumerate() {
            if batch.mask & (1 << i) != 0
                && let Some(item) = input.get(start..end)?.strip_prefix('\n')
                && finished(item)
                && let Some(shorter) = compact_runs(item, batch.paths & (1 << i) != 0)
            {
                out.push_str(input.get(consumed..=start)?);
                out.push_str(&shorter);
                consumed = end;
            }
        }
        if consumed == 0 {
            return None;
        }
        out.push_str(input.get(consumed..)?);
        Some(out)
    }
}

fn finished(item: &str) -> bool {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Finished {
        exit_code: i32,
        #[serde(rename = "original_token_count")]
        _tokens: usize,
    }
    item.split_once('\n').is_some_and(|(header, _)| {
        header.len() <= 128
            && serde_json::from_str::<Finished>(header).is_ok_and(|v| v.exit_code == 0)
    })
}

fn file_list(command: &str) -> bool {
    let mut words = command.split_ascii_whitespace();
    match words.next() {
        Some("find") => !words.any(|arg| {
            arg.starts_with("-exec") || arg.starts_with("-ok") || arg.starts_with("-printf")
        }),
        Some("rg") => matches!(
            words.next(),
            Some("-l" | "--files" | "--files-with-matches")
        ),
        Some("git") => words.next() == Some("ls-files"),
        _ => false,
    }
}

fn listing(command: &str, files: bool) -> bool {
    if command.contains(['\r', '\n', ';', '&', '>', '<', '`', '$']) {
        return false;
    }
    let command = command.trim();
    if files || command.starts_with("rg -n ") || command.starts_with("rg --line-number ") {
        // Allow quoted alternations and a final numeric head limit, as in
        // rg -n -C 3 'foo|bar' src | head -80. No other pipeline stages.
        if command.contains("--pre") || command.contains("\\'") || command.contains("\\\"") {
            return false;
        }
        let mut quote = None;
        for (i, c) in command.char_indices() {
            match (quote, c) {
                (Some(q), _) if q == c => quote = None,
                (None, '\'' | '"') => quote = Some(c),
                (None, '|') => {
                    return command
                        .get(i + 1..)
                        .map(str::trim_start)
                        .and_then(|s| s.strip_prefix("head -"))
                        .is_some_and(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()));
                }
                _ => {}
            }
        }
        return quote.is_none();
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
    // Both ripgrep separators (:line: and -line-) can occur in a filename.
    // If there are multiple candidates, keep the entire row verbatim.
    let mut separators = row.match_indices([':', '-']).filter_map(|(i, sep)| {
        let rest = row.get(i + 1..)?;
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        (digits > 0 && rest.get(digits..)?.starts_with(sep)).then_some(i)
    });
    let path = row.get(..separators.next()?)?;
    if separators.next().is_some() {
        return None;
    }
    (path.contains('/')
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"./_-@".contains(&b)))
    .then_some(path)
}

fn directory(row: &str) -> Option<&str> {
    let path = row.trim_end_matches('\n');
    let end = path.rfind('/')? + 1;
    path.get(..end).filter(|_| end < path.len())
}

fn compact_runs(preview: &str, files: bool) -> Option<String> {
    // Never infer a directory from source text, a partial filename or a
    // diagnostic. A file list must be a complete, plain, one-path-per-line item.
    if files
        && !preview
            .split_once('\n')?
            .1
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"./_-@\n".contains(&c))
    {
        return None;
    }
    let prefix = if files { directory } else { filename };
    let mut rest = preview;
    let mut out = String::new();
    let mut consumed = 0;
    while !rest.is_empty() {
        let mut lines = rest.split_inclusive('\n');
        let first = lines.next()?;
        let name = prefix(first);
        let number = numbered(first);
        let mut len = first.len();
        let mut count = 1;
        if name.is_some() || number.is_some() {
            for row in lines {
                let same = match number {
                    Some(n) => numbered(row) == Some(n + count),
                    None => prefix(row) == name,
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
            // A filename can itself contain "-123-". Require a hit with
            // the same path before grouping any surrounding context.
            if !files
                && !block
                    .lines()
                    .any(|row| row.as_bytes().get(path.len()) == Some(&b':'))
            {
                continue;
            }
            path.len() * count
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
            let kind = if files { "files" } else { "matches" };
            writeln!(out, "[{kind} in {path} | {count} rows]").ok()?;
            for row in block.split_inclusive('\n') {
                out.push_str(row.get(path.len()..)?.trim_start_matches(':'));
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
