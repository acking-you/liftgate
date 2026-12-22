//! The end of an unfinished text. The service renders each frame as if it were the last one: it
//! closes an open code fence and escapes an unpaired Markdown marker, and takes both back in the
//! next frame.

/// `text` without the end a later frame is expected to change.
pub(crate) fn settled(text: &str) -> &str {
    let text = match text.rsplit_once('\n') {
        // In a list or a quote, the fence is indented like its block.
        Some((before, last)) if last.trim_start_matches([' ', '\t', '>']) == "```" => before,
        _ => text,
    };
    let line = text.rfind('\n').map_or(0, |at| at + 1);
    let escape = text
        .get(line..)
        .unwrap_or_default()
        .match_indices('\\')
        .find(|(at, _)| {
            let marker = text.get(line + at..).unwrap_or_default();
            let marker = marker.trim_start_matches('\\');
            marker.is_empty() || marker.starts_with(['`', '*', '_', '~'])
        });
    escape
        .and_then(|(at, _)| text.get(..line + at))
        .unwrap_or(text)
}
