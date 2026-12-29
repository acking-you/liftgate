//! One writer owns this directory. No caller can select a path. A history
//! consists of one bounded JSON file, including any image payloads.
use super::model::{Policy, Record, valid_id};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

pub(crate) struct Disk {
    root: PathBuf,
    _lock: File,
}

#[cfg(unix)]
fn uid() -> u32 {
    // SAFETY: geteuid has no arguments or preconditions.
    unsafe { libc::geteuid() }
}

fn invalid() -> io::Error {
    io::Error::other("unsafe recovery storage")
}

fn directory(path: &Path, create: bool) -> io::Result<()> {
    if create {
        let options = &mut fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            options.mode(0o700);
        }
        if let Err(err) = options.create(path)
            && err.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(err);
        }
    }
    let meta = path.symlink_metadata()?;
    if !meta.is_dir() {
        return Err(invalid());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.mode() & 0o777 != 0o700 || meta.uid() != uid() {
            return Err(invalid());
        }
    }
    Ok(())
}

fn private_file(path: &Path, new: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(new).create_new(new);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    if !new && !path.symlink_metadata()?.is_file() {
        return Err(invalid());
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(invalid());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.mode() & 0o777 != 0o600 || meta.nlink() != 1 || meta.uid() != uid() {
            return Err(invalid());
        }
    }
    Ok(file)
}

fn read_meta<T: serde::de::DeserializeOwned>(path: &Path) -> io::Result<T> {
    let file = private_file(path, false)?;
    if file.metadata()?.len() > 8192 {
        return Err(invalid());
    }
    Ok(serde_json::from_reader(file.take(8193))?)
}

fn atomic<T: serde::Serialize>(path: &Path, data: &T) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    if tmp.try_exists()? {
        // A previous, interrupted atomic write may have left this exact file.
        drop(private_file(&tmp, false)?);
        fs::remove_file(&tmp)?;
    }
    let mut file = private_file(&tmp, true)?;
    serde_json::to_writer(&file, data)?;
    file.flush()?;
    drop(file);
    fs::rename(tmp, path)
}

impl Disk {
    pub fn open(home: &Path) -> io::Result<Self> {
        let root = home.join("claude-recovery");
        directory(&root, true)?;
        let path = root.join("writer.lock");
        let lock = private_file(&path, !path.try_exists()?)?;
        lock.try_lock().map_err(|_| invalid())?;
        directory(&root.join("metadata"), true)?;
        directory(&root.join("imports"), true)?;
        Ok(Self { root, _lock: lock })
    }

    pub fn policy(&self) -> io::Result<Policy> {
        let path = self.root.join("policy.json");
        if !path.try_exists()? {
            return Ok(Policy::default());
        }
        let policy: Policy = read_meta(&path)?;
        policy.valid().then_some(policy).ok_or_else(invalid)
    }

    pub fn set_policy(&self, policy: Policy) -> io::Result<()> {
        directory(&self.root, false)?;
        atomic(&self.root.join("policy.json"), &policy)
    }

    fn subdir(&self, name: &str) -> io::Result<PathBuf> {
        directory(&self.root, false)?;
        let dir = self.root.join(name);
        directory(&dir, false)?;
        Ok(dir)
    }

    pub fn restore(&self, mut add: impl FnMut(Record), limit: usize) -> io::Result<usize> {
        let mut issues = 0;
        for entry in fs::read_dir(self.subdir("metadata")?)?.take(limit + 1) {
            let entry = entry?;
            let name = entry.file_name();
            let Some(id) = name
                .to_str()
                .and_then(|s| s.strip_suffix(".json"))
                .filter(|id| valid_id(id))
            else {
                continue;
            };
            match read_meta::<Record>(&entry.path()) {
                Ok(row) if row.id == id => add(row),
                _ => issues += 1,
            }
        }
        Ok(issues)
    }

    pub fn record(&self, id: &str, row: Option<&Record>) -> io::Result<()> {
        if !valid_id(id) {
            return Err(invalid());
        }
        let path = self.subdir("metadata")?.join(format!("{id}.json"));
        if let Some(row) = row {
            atomic(&path, row)
        } else {
            match fs::remove_file(&path) {
                Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
                result => result,
            }
        }
    }

    /// Read back exactly the bytes that were staged through a fresh, read-only
    /// descriptor. The only path accepted by --resume is a verified export.
    pub fn roundtrip(&self, id: &str, bytes: &[u8], fork: bool) -> io::Result<Vec<u8>> {
        if !valid_id(id) {
            return Err(invalid());
        }
        let dir = self.subdir("imports")?.join(id);
        if dir.try_exists()? {
            return Err(invalid());
        }
        directory(&dir, true)?;
        let path = dir.join(if fork {
            "history.jsonl"
        } else {
            "history.json"
        });
        let mut file = private_file(&path, true)?;
        file.write_all(bytes)?;
        file.flush()?;
        drop(file);
        let mut loaded = Vec::with_capacity(bytes.len());
        private_file(&path, false)?
            .take(bytes.len() as u64 + 1)
            .read_to_end(&mut loaded)?;
        if loaded.len() != bytes.len() || Sha256::digest(&loaded) != Sha256::digest(bytes) {
            return Err(invalid());
        }
        Ok(loaded)
    }

    pub fn export_path(&self, id: &str) -> io::Result<PathBuf> {
        if !valid_id(id) {
            return Err(invalid());
        }
        let dir = self.subdir("imports")?.join(id);
        directory(&dir, false)?;
        let path = dir.join("history.jsonl");
        private_file(&path, false)?;
        path.canonicalize()
    }

    pub fn erase(&self, id: &str) -> io::Result<()> {
        if !valid_id(id) {
            return Err(invalid());
        }
        let dir = self.subdir("imports")?.join(id);
        match directory(&dir, false) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            other => other?,
        }
        for entry in ["history.json", "history.jsonl"] {
            let file = dir.join(entry);
            match private_file(&file, false) {
                Ok(handle) => {
                    drop(handle);
                    fs::remove_file(&file)?;
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => return Err(err),
            }
        }
        // Never recursively remove an unknown directory entry.
        fs::remove_dir(dir)
    }

    pub fn remove_orphans(&self, limit: usize) -> io::Result<(usize, usize)> {
        let mut erased = 0;
        let mut errors = 0;
        for entry in fs::read_dir(self.subdir("imports")?)?.take(limit + 1) {
            let entry = entry?;
            let name = entry.file_name();
            if let Some(id) = name.to_str().filter(|id| valid_id(id)) {
                if self.erase(id).is_ok() {
                    erased += 1;
                } else {
                    errors += 1;
                }
            }
        }
        Ok((erased, errors))
    }
}
