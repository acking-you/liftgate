use super::*;

pub(super) fn cleanup_session_journal(journal_path: &Path, journal: &DesktopSessionJournal) {
    match &journal.payload {
        DesktopSessionPayload::CodexApp {
            session_dir,
            user_data_dir,
            ephemeral_user_data,
        } => {
            if *ephemeral_user_data {
                remove_dir_all_best_effort(user_data_dir);
            }
            remove_dir_all_best_effort(session_dir);
        }
        DesktopSessionPayload::ClaudeDesktop { backups } => {
            restore_claude_desktop_backups(backups);
        }
    }
    let _ = fs::remove_file(journal_path);
}

pub(super) fn restore_or_unlink_new_config_file(path: &Path, key_to_strip: &str) {
    let Ok(mut obj) = read_json_object_or_empty(path) else {
        let _ = fs::remove_file(path);
        return;
    };
    obj.remove(key_to_strip);
    if obj.is_empty() {
        let _ = fs::remove_file(path);
    } else {
        let _ = write_json_object_atomic(path, &obj, false);
    }
}

pub(super) fn remove_dir_if_empty(dir: &Path) -> std::io::Result<()> {
    let mut iter = fs::read_dir(dir)?;
    if iter.next().is_none() {
        fs::remove_dir(dir)?;
    }
    Ok(())
}

pub(super) fn remove_dir_all_best_effort(dir: &Path) {
    for attempt in 0..3u8 {
        if !dir.exists() || fs::remove_dir_all(dir).is_ok() {
            return;
        }
        if attempt < 2 {
            std::thread::sleep(Duration::from_millis(120));
        }
    }
}

pub(super) fn read_optional_json_key(
    path: &Path,
    key: &str,
) -> Result<(bool, Option<Value>), CliError> {
    if !path.is_file() {
        return Ok((false, None));
    }
    let obj = read_json_object_or_empty(path)?;
    Ok((true, obj.get(key).cloned()))
}

pub(super) fn read_json_object_or_empty(path: &Path) -> Result<Map<String, Value>, CliError> {
    let bytes = match read_bounded_bytes(path, MAX_DESKTOP_CONFIG_BYTES) {
        Ok(b) => b,
        Err(CliError::StateIo { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Map::new());
        }
        Err(err) => return Err(err),
    };
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(Map::new());
    }
    let value: Value = serde_json::from_slice(&bytes).map_err(|source| CliError::StateJson {
        path: path.to_path_buf(),
        source,
    })?;
    match value {
        Value::Object(map) => Ok(map),
        _ => Ok(Map::new()),
    }
}

pub(super) fn patch_json_key_atomic(
    path: &Path,
    key: &str,
    new_value: Option<Value>,
    secret_mode: bool,
) -> Result<(), CliError> {
    let mut obj = read_json_object_or_empty(path)?;
    match new_value {
        Some(v) => {
            obj.insert(key.to_owned(), v);
        }
        None => {
            obj.remove(key);
        }
    }
    write_json_object_atomic(path, &obj, secret_mode)
}

pub(super) fn write_json_object_atomic(
    path: &Path,
    obj: &Map<String, Value>,
    secret_mode: bool,
) -> Result<(), CliError> {
    let mut bytes = serde_json::to_vec_pretty(&Value::Object(obj.clone())).map_err(|source| {
        CliError::StateJson {
            path: path.to_path_buf(),
            source,
        }
    })?;
    bytes.push(b'\n');
    write_file_atomic(path, &bytes, secret_mode)
}

pub(super) fn read_journal_file(path: &Path) -> Result<DesktopSessionJournal, CliError> {
    let bytes = read_bounded_bytes(path, MAX_DESKTOP_CONFIG_BYTES)?;
    serde_json::from_slice(&bytes).map_err(|source| CliError::StateJson {
        path: path.to_path_buf(),
        source,
    })
}

pub(super) fn write_journal_file(
    path: &Path,
    journal: &DesktopSessionJournal,
) -> Result<(), CliError> {
    let mut bytes = serde_json::to_vec_pretty(journal).map_err(|source| CliError::StateJson {
        path: path.to_path_buf(),
        source,
    })?;
    bytes.push(b'\n');
    write_file_atomic(path, &bytes, true)
}

pub(super) fn read_bounded_bytes(path: &Path, limit: u64) -> Result<Vec<u8>, CliError> {
    let file = File::open(path).map_err(|source| CliError::StateIo {
        path: path.to_path_buf(),
        source,
    })?;
    let mut buf = Vec::new();
    file.take(limit.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|source| CliError::StateIo {
            path: path.to_path_buf(),
            source,
        })?;
    if u64::try_from(buf.len()).unwrap_or(u64::MAX) > limit {
        return Err(CliError::ConfigFileTooLarge {
            path: path.to_path_buf(),
            limit,
        });
    }
    Ok(buf)
}

pub(super) fn read_bounded_utf8(path: &Path, limit: u64) -> Result<String, CliError> {
    let bytes = read_bounded_bytes(path, limit)?;
    String::from_utf8(bytes).map_err(|source| CliError::StateUtf8 {
        path: path.to_path_buf(),
        source,
    })
}
