//! Local image files. Neither a remote gateway nor model output gets to choose
//! a destination or read arbitrary client paths as reference images.

use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    time::SystemTime,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use liftgate_state_file::{StateFileError, create_private_dir_all, write_private};
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum Error {
    #[error("Could not access the image file")]
    Io(#[from] io::Error),
    #[error("Could not save the image file")]
    Write(#[from] StateFileError),
    #[error("Invalid image file")]
    Invalid,
    #[error("Image exceeds the byte limit")]
    Oversize,
}

/// Check the open handle as well as the directory entry. Never block on
/// a FIFO or follow a symlink supplied in place of a generated file.
pub fn read_regular(
    path: &Path,
    limit: usize,
    since: Option<SystemTime>,
) -> Result<Vec<u8>, Error> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file()
        || (if let Some(started) = since {
            meta.modified()? < started
        } else {
            false
        })
    {
        return Err(Error::Invalid);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return Err(Error::Invalid);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(Error::Invalid);
        }
    }
    if meta.len() > limit as u64 {
        return Err(Error::Oversize);
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take((limit as u64).saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(Error::Oversize);
    }
    Ok(bytes)
}

fn matches_format(bytes: &[u8], format: &str) -> bool {
    match format {
        "png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "jpeg" => bytes.starts_with(b"\xff\xd8\xff"),
        "webp" => bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"),
        _ => false,
    }
}

/// Distinguish inline image data from client paths before forwarding to a
/// remote gateway. Full decoding and pixel validation happen at the gateway.
#[must_use]
pub fn is_inline(input: &str) -> bool {
    let encoded = match input.split_once(',') {
        Some((
            "data:image/png;base64" | "data:image/jpeg;base64" | "data:image/webp;base64",
            data,
        )) => data,
        None => input,
        Some(_) => return false,
    };
    (encoded.starts_with("iVBORw0KGg")
        || encoded.starts_with("/9j/")
        || encoded.starts_with("UklG"))
        && encoded
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
}

fn image_dir(dir: &Path) -> Result<PathBuf, Error> {
    if !fs::symlink_metadata(dir)?.is_dir() {
        return Err(Error::Invalid);
    }
    Ok(dunce::canonicalize(dir)?)
}

pub fn save(dir: &Path, data: &str, format: &str) -> Result<PathBuf, Error> {
    let bytes = STANDARD.decode(data).map_err(|_| Error::Invalid)?;
    if !matches_format(&bytes, format) {
        return Err(Error::Invalid);
    }
    create_private_dir_all(dir)?;
    let path = image_dir(dir)?.join(format!("{}.{format}", Uuid::new_v4()));
    write_private(&path, &bytes)?;
    Ok(path)
}

/// Accept only a path returned by this client's image store. Inline data is
/// validated by the gateway. No local path is sent across the network.
pub fn reference(dir: &Path, path: &Path, limit: usize) -> Result<String, Error> {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or(Error::Invalid)?;
    let format = path
        .extension()
        .and_then(|s| s.to_str())
        .ok_or(Error::Invalid)?;
    if !matches!(format, "png" | "jpeg" | "webp")
        || !Uuid::parse_str(stem).is_ok_and(|id| id.to_string() == stem)
        || path.parent() != Some(image_dir(dir)?.as_path())
    {
        return Err(Error::Invalid);
    }
    let bytes = read_regular(path, limit, None)?;
    if !matches_format(&bytes, format) {
        return Err(Error::Invalid);
    }
    Ok(STANDARD.encode(bytes))
}
