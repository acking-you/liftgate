//! Caller session keys: the identifiers callers send (`sess:id:…` session headers,
//! `sess:thread:…` Codex threads, Claude Code `metadata.user_id`, `resp:…` response ids and
//! `conv:…` first-exchange anchors). Routing keeps sessions under them (`liftgate-routing`).

/// Appends `prefix + raw` to `out` when `raw` is a plausible caller id (4–256 bytes, no control
/// characters) and not already present.
pub fn push_affinity_key(out: &mut Vec<String>, prefix: &str, raw: &str) {
    let trimmed = raw.trim();
    if trimmed.len() < 4 || trimmed.len() > 256 || trimmed.chars().any(char::is_control) {
        return;
    }
    let key = format!("{prefix}{trimmed}");
    if !out.contains(&key) {
        out.push(key);
    }
}
