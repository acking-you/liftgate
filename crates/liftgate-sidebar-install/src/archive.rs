//! A fresh private staging directory, with no symlinks while files are written.

use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

use flate2::read::GzDecoder;
use liftgate_executable_path::is_executable_file;
use tar::{Archive, EntryType};
use zip::ZipArchive;

const MAX_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_ENTRIES: usize = 32_768;

/// The installer and launcher agree on a fixed entry point. A receipt never
/// supplies an arbitrary executable, even after moving the state directory.
pub(crate) fn executable(root: &Path, target: &str) -> PathBuf {
    root.join(if target.ends_with("-apple-darwin") {
        "Liftgate Sidebar.app/Contents/MacOS/liftgate_sidebar"
    } else if target.ends_with("-windows-msvc") {
        "liftgate-sidebar/liftgate_sidebar.exe"
    } else {
        "liftgate-sidebar/liftgate_sidebar"
    })
}

pub(crate) fn complete(root: &Path, target: &str) -> bool {
    let exe = executable(root, target);
    let Some(dir) = exe.parent() else {
        return false;
    };
    let required: &[&str] = if target.ends_with("-apple-darwin") {
        &[
            "../Frameworks/libliftgate_sidebar_ffi.dylib",
            "../Frameworks/App.framework/App",
            "../Frameworks/FlutterMacOS.framework/FlutterMacOS",
            "../Frameworks/cnativeapi.framework/cnativeapi",
        ]
    } else if target.ends_with("-windows-msvc") {
        &[
            "liftgate_sidebar_ffi.dll",
            "flutter_windows.dll",
            "data/app.so",
            "data/icudtl.dat",
        ]
    } else {
        &[
            "lib/libliftgate_sidebar_ffi.so",
            "lib/libflutter_linux_gtk.so",
            "lib/libapp.so",
            "data/icudtl.dat",
        ]
    };
    let regular = |p: &Path| p.metadata().is_ok_and(|m| m.is_file() && m.len() > 0);
    is_executable_file(&exe)
        && !exe.is_symlink()
        && regular(&exe)
        && required.iter().all(|name| regular(&dir.join(name)))
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn relative(path: &Path) -> io::Result<()> {
    let valid = !path.as_os_str().is_empty()
        && path.components().all(|part| {
            let Component::Normal(component) = part else {
                return false;
            };
            // Reject alternate data streams and paths with different meanings on Windows.
            component
                .to_str()
                .is_some_and(|s| !s.contains([':', '\\']) && !s.ends_with([' ', '.']))
        });
    if valid {
        Ok(())
    } else {
        Err(invalid("unsafe path in sidebar archive"))
    }
}

struct Extraction<'a> {
    root: &'a Path,
    remaining: u64,
}

impl Extraction<'_> {
    fn destination(&self, path: &Path) -> io::Result<PathBuf> {
        relative(path)?;
        let dest = self.root.join(path);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        Ok(dest)
    }

    fn file(&mut self, path: &Path, size: u64, mode: u32, reader: impl Read) -> io::Result<()> {
        self.remaining = self
            .remaining
            .checked_sub(size)
            .ok_or_else(|| invalid("sidebar archive too large"))?;
        let mut file = File::create_new(self.destination(path)?)?;
        if io::copy(&mut reader.take(size + 1), &mut file)? != size {
            return Err(invalid("sidebar archive entry size mismatch"));
        }
        #[cfg(unix)]
        if mode & 0o111 != 0 {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o755))?;
        }
        #[cfg(not(unix))]
        let _ = mode;
        Ok(())
    }

    fn unzip(&mut self, file: File) -> io::Result<()> {
        let mut zip = ZipArchive::new(file)?;
        if zip.len() > MAX_ENTRIES {
            return Err(invalid("too many sidebar archive entries"));
        }
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i)?;
            let name = entry.name()?.into_owned();
            let path = Path::new(&name);
            if entry.is_symlink() {
                return Err(invalid("unexpected symlink in ZIP"));
            }
            if entry.is_dir() {
                relative(path)?;
            } else {
                self.file(path, entry.size(), 0o644, &mut entry)?;
            }
        }
        Ok(())
    }

    fn untar(&mut self, file: File) -> io::Result<()> {
        let mut tar = Archive::new(GzDecoder::new(file));
        #[cfg(unix)]
        let mut links = Vec::new();
        for (i, entry) in tar.entries()?.enumerate() {
            if i >= MAX_ENTRIES {
                return Err(invalid("too many sidebar archive entries"));
            }
            let mut entry = entry?;
            let path = entry.path()?.into_owned();
            match entry.header().entry_type() {
                EntryType::Directory => relative(&path)?,
                EntryType::Regular => {
                    self.file(&path, entry.size(), entry.header().mode()?, &mut entry)?
                }
                // macOS framework aliases only descend through relative names.
                #[cfg(unix)]
                EntryType::Symlink => {
                    let to = entry
                        .link_name()?
                        .ok_or_else(|| invalid("missing link target"))?;
                    relative(&to)?;
                    links.push((to.into_owned(), self.destination(&path)?));
                }
                _ => return Err(invalid("unsupported sidebar archive entry")),
            }
        }
        #[cfg(unix)]
        for (to, from) in links {
            std::os::unix::fs::symlink(to, from)?;
        }
        Ok(())
    }
}

pub(crate) fn extract(path: &Path, root: &Path) -> io::Result<()> {
    fs::create_dir(root)?;
    let mut extraction = Extraction {
        root,
        remaining: MAX_BYTES,
    };
    let file = File::open(path)?;
    if path.extension().is_some_and(|ext| ext == "zip") {
        extraction.unzip(file)
    } else {
        extraction.untar(file)
    }
}
