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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn affinity_keys_reject_noise() {
        let mut out = Vec::new();
        push_affinity_key(&mut out, "sess:id:", "ab");
        push_affinity_key(&mut out, "sess:id:", "bad\u{7}id");
        push_affinity_key(&mut out, "sess:id:", " good-id ");
        push_affinity_key(&mut out, "sess:id:", "good-id");
        assert_eq!(out, vec!["sess:id:good-id".to_owned()]);
    }
}
