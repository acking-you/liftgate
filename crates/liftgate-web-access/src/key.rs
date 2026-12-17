use std::{
    fs::{self, File},
    io::Read as _,
    path::Path,
};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use liftgate_state_file::{create_private_dir_all, write_private};

use super::AccessError;

const KEY_FILE: &str = "machine.key";

pub(crate) fn random_secret() -> Result<String, AccessError> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| AccessError::Random)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

pub(crate) fn lock(dir: &Path) -> Result<File, AccessError> {
    create_private_dir_all(dir)?;
    let lock = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join("owner.lock"))?;
    lock.try_lock().map_err(|_| AccessError::InUse)?;
    Ok(lock)
}

fn read(dir: &Path) -> Result<Option<String>, AccessError> {
    let path = dir.join(KEY_FILE);
    let metadata = match fs::symlink_metadata(&path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    if !metadata.is_file() {
        return Err(AccessError::InvalidKey);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(AccessError::InvalidKey);
        }
    }
    let mut key = String::new();
    File::open(path)?.take(64).read_to_string(&mut key)?;
    if key.len() != 43 || URL_SAFE_NO_PAD.decode(&key).is_err() {
        return Err(AccessError::InvalidKey);
    }
    Ok(Some(key))
}

pub(crate) fn load_or_create(dir: &Path) -> Result<String, AccessError> {
    if let Some(key) = read(dir)? {
        return Ok(key);
    }
    let key = random_secret()?;
    write_private(&dir.join(KEY_FILE), key.as_bytes())?;
    Ok(key)
}

/// Display only on the local terminal. No arguments, URLs or log records carry the key.
pub fn show_key(root: &Path) -> Result<(), AccessError> {
    use std::io::{IsTerminal as _, Write as _};
    let mut terminal = std::io::stdout().lock();
    if !terminal.is_terminal() {
        return Err(AccessError::NeedTerminal);
    }
    let key = read(&root.join(super::DIRECTORY))?.ok_or(AccessError::NotEnabled)?;
    writeln!(terminal, "{key}")?;
    Ok(())
}

/// Offline rotation invalidates every prior token, including a restored device file.
pub fn rotate_key(root: &Path) -> Result<(), AccessError> {
    let dir = root.join(super::DIRECTORY);
    let _lock = lock(&dir)?;
    if read(&dir)?.is_none() {
        return Err(AccessError::NotEnabled);
    }
    write_private(&dir.join(KEY_FILE), random_secret()?.as_bytes())?;
    liftgate_state_file::remove_if_exists(&dir.join(super::DEVICES))?;
    Ok(())
}
