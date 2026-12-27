//! Top-level metadata only until explicit confirmation. The manifest is
//! collected off the control lock and consumed exactly once by Link.
use super::{Failure, Result};
use base64::{Engine, engine::general_purpose::STANDARD};
use isthmus_link::{
    files::{Names, safe_relative},
    service::Prepared,
};
use isthmus_link_protocol::{Entry, MAX_ENTRIES};
use serde::Serialize;
use std::{
    fs,
    io::{Cursor, Read},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::SystemTime,
};
use uuid::Uuid;

#[derive(Clone, Serialize)]
pub struct Item {
    pub id: String,
    name: String,
    folder: bool,
    bytes: Option<u64>,
    image: bool,
    #[serde(skip)]
    path: PathBuf,
    #[serde(skip)]
    modified: Option<SystemTime>,
    #[cfg(unix)]
    #[serde(skip)]
    identity: (u64, u64),
}

fn local(path: &Path) -> Result<fs::Metadata> {
    let m = fs::symlink_metadata(path).map_err(|_| Failure::Source)?;
    if !m.is_file() && !m.is_dir() {
        return Err(Failure::Source);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Reparse points, offline files and recall-on-access placeholders.
        if m.file_attributes() & (0x400 | 0x1000 | 0x40000 | 0x400000) != 0 {
            return Err(Failure::Source);
        }
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::macos::fs::MetadataExt;
        if m.st_flags() & 0x40000000 != 0 {
            return Err(Failure::Source);
        }
    }
    Ok(m)
}
impl Item {
    pub fn new(path: &Path) -> Result<Self> {
        if !path.is_absolute() {
            return Err(Failure::Source);
        }
        let m = local(path)?;
        let path = dunce::canonicalize(path).map_err(|_| Failure::Source)?;
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or(Failure::Source)?
            .to_owned();
        let image = m.is_file()
            && m.len() <= 12 * 1024 * 1024
            && matches!(
                path.extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or_default()
                    .to_ascii_lowercase()
                    .as_str(),
                "jpeg" | "jpg" | "webp" | "png"
            );
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Ok(Self {
            id: Uuid::new_v4().to_string(),
            name,
            folder: m.is_dir(),
            bytes: m.is_file().then_some(m.len()),
            image,
            path,
            modified: m.modified().ok(),
            #[cfg(unix)]
            identity: (m.dev(), m.ino()),
        })
    }
    pub fn overlaps(&self, other: &Self) -> bool {
        #[cfg(unix)]
        if self.identity == other.identity {
            return true;
        }
        self.path.starts_with(&other.path) || other.path.starts_with(&self.path)
    }
    fn check(&self) -> Result<()> {
        let now = Self::new(&self.path)?;
        #[cfg(unix)]
        if self.identity != now.identity {
            return Err(Failure::Changed);
        }
        if self.path != now.path || self.modified != now.modified || self.bytes != now.bytes {
            return Err(Failure::Changed);
        }
        Ok(())
    }
    pub fn preview(&self, text: bool) -> Result<String> {
        self.check()?;
        if self.folder {
            return Err(Failure::Source);
        }
        if text {
            let mut s = String::new();
            fs::File::open(&self.path)
                .and_then(|f| f.take(32001).read_to_string(&mut s))
                .map_err(|_| Failure::Source)?;
            if s.contains('\0') || s.chars().count() > 8000 {
                return Err(Failure::Size);
            }
            return Ok(s);
        }
        if !self.image {
            return Err(Failure::Source);
        }
        let mut reader = image::ImageReader::open(&self.path).map_err(|_| Failure::Source)?;
        let mut limits = image::Limits::default();
        limits.max_alloc = Some(64 * 1024 * 1024);
        limits.max_image_width = Some(8192);
        limits.max_image_height = Some(8192);
        reader.limits(limits);
        let thumbnail = reader
            .decode()
            .map_err(|_| Failure::Source)?
            .thumbnail(320, 240);
        let mut bytes = Cursor::new(Vec::new());
        thumbnail
            .write_to(&mut bytes, image::ImageFormat::Png)
            .map_err(|_| Failure::Source)?;
        Ok(STANDARD.encode(bytes.into_inner()))
    }
}

pub fn add(draft: &mut Vec<Item>, items: Vec<Item>) -> Result<()> {
    if draft.len() + items.len() > 256 {
        return Err(Failure::Size);
    }
    let mut duplicate = false;
    for item in items {
        if draft.iter().any(|old| old.overlaps(&item)) {
            duplicate = true;
            continue;
        }
        draft.push(item)
    }
    if duplicate {
        return Err(Failure::Overlap);
    }
    Ok(())
}

pub fn scan(items: &[Item], stop: &AtomicBool) -> Result<Prepared> {
    let mut out = Prepared::default();
    let mut names = Names::default();
    for item in items {
        item.check()?;
        let relative = names.free("", &item.name, item.folder);
        walk(&mut out, &item.path, relative, stop, 0)?;
    }
    out.entries()
        .iter()
        .try_fold(0_u64, |sum, e| sum.checked_add(e.size))
        .ok_or(Failure::Size)?;
    Ok(out)
}

fn walk(
    out: &mut Prepared,
    path: &Path,
    relative: String,
    stop: &AtomicBool,
    depth: u8,
) -> Result<()> {
    if stop.load(Ordering::Acquire) {
        return Err(Failure::Cancelled);
    }
    if out.entries().len() >= MAX_ENTRIES || depth > 96 || safe_relative(&relative).is_none() {
        return Err(Failure::Size);
    }
    let m = local(path)?;
    let dir = m.is_dir();
    out.push(
        Entry {
            path: relative.clone(),
            size: if dir { 0 } else { m.len() },
            dir,
        },
        path,
        &m,
    );
    if !dir {
        return Ok(());
    }
    let mut children = Vec::new();
    for entry in fs::read_dir(path).map_err(|_| Failure::Source)? {
        if stop.load(Ordering::Acquire) {
            return Err(Failure::Cancelled);
        }
        let child = entry.map_err(|_| Failure::Source)?;
        let name = child
            .file_name()
            .into_string()
            .map_err(|_| Failure::Source)?;
        if matches!(name.as_str(), ".DS_Store" | "desktop.ini" | "Thumbs.db") {
            continue;
        }
        let kind = child.file_type().map_err(|_| Failure::Source)?;
        if !kind.is_file() && !kind.is_dir() {
            continue;
        }
        if children.len() >= MAX_ENTRIES - out.entries().len() {
            return Err(Failure::Size);
        }
        children.push((name, child.path(), kind.is_dir()));
    }
    children.sort_unstable();
    let mut names = Names::default();
    for (name, path, folder) in children {
        let free = names.free("", &name, folder);
        walk(out, &path, format!("{relative}/{free}"), stop, depth + 1)?;
    }
    Ok(())
}
