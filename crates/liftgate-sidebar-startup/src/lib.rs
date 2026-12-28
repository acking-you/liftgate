//! Register only a stable CLI path. Uninstall removes a registration only
//! if it still matches this installation, including the user's CLI path.
use std::{fs, io, path::Path};

const RECEIPT: &str = "login-owned-v1";

#[cfg(target_os = "macos")]
mod platform {
    use std::{
        fs,
        io::{self, Write},
        path::{Path, PathBuf},
    };
    fn path() -> io::Result<PathBuf> {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or(io::ErrorKind::NotFound)?;
        Ok(home.join("Library/LaunchAgents/dev.liftgate.sidebar.plist"))
    }
    pub fn get() -> io::Result<Option<String>> {
        let path = path()?;
        if !path.try_exists()? {
            return Ok(None);
        }
        fs::read_to_string(path).map(Some)
    }
    pub fn set(data: Option<&str>) -> io::Result<()> {
        let path = path()?;
        let Some(xml) = data else {
            return fs::remove_file(path);
        };
        let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        fs::create_dir_all(parent)?;
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        tmp.write_all(xml.as_bytes())?;
        tmp.as_file().sync_all()?;
        tmp.persist_noclobber(path)?;
        Ok(())
    }
    pub fn render(cli: &Path, state: &Path) -> String {
        let escape = |path: &Path| {
            path.to_string_lossy()
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
        };
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>Label</key><string>dev.liftgate.sidebar</string>
<key>ProgramArguments</key><array><string>{}</string><string>--state-dir</string><string>{}</string><string>sidebar</string><string>--foreground</string></array>
<key>RunAtLoad</key><true/></dict></plist>
"#,
            escape(cli),
            escape(state)
        )
    }
}

#[cfg(windows)]
mod platform {
    use std::{io, path::Path};
    use winreg::{RegKey, enums::HKEY_CURRENT_USER};
    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const KEY: &str = "LiftgateSidebar";
    pub fn get() -> io::Result<Option<String>> {
        match RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(RUN)
            .and_then(|k| k.get_value(KEY))
        {
            Ok(value) => Ok(Some(value)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
    pub fn set(data: Option<&str>) -> io::Result<()> {
        let (k, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RUN)?;
        if let Some(s) = data {
            k.set_value(KEY, &s)
        } else {
            k.delete_value(KEY)
        }
    }
    pub fn render(cli: &Path, state: &Path) -> String {
        format!(
            r#""{}" --state-dir "{}" sidebar"#,
            cli.display(),
            state.display()
        )
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod platform {
    use std::{io, path::Path};
    pub fn get() -> io::Result<Option<String>> {
        Ok(None)
    }
    pub fn set(_: Option<&str>) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
    pub fn render(_: &Path, _: &Path) -> String {
        String::new()
    }
}
fn command(root: &Path, cli: &Path) -> io::Result<String> {
    let state = root.parent().ok_or(io::ErrorKind::InvalidInput)?;
    if !cli.is_absolute()
        || !state.is_absolute()
        || cli.to_str().is_none()
        || state.to_str().is_none()
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(platform::render(cli, state))
}
pub fn enabled(root: &Path) -> io::Result<bool> {
    let marker = root.join(RECEIPT);
    if !marker.try_exists()? {
        return Ok(false);
    }
    let cli = fs::read_to_string(marker)?;
    let Some(registered) = platform::get()? else {
        return Ok(false);
    };
    let expected = command(root, Path::new(&cli))?;
    // Older LaunchAgents did not wait for the child. Keep recognizing only
    // an exact owned registration so disabling or uninstalling still works.
    #[cfg(target_os = "macos")]
    if registered == expected.replace("<string>--foreground</string></array>", "</array>") {
        return Ok(true);
    }
    Ok(registered == expected)
}
pub fn disable(root: &Path) -> io::Result<()> {
    if enabled(root)? {
        platform::set(None)?;
        fs::remove_file(root.join(RECEIPT))?;
    }
    Ok(())
}
pub fn enable(root: &Path, cli: &Path) -> io::Result<()> {
    use std::io::Write;
    let rendered = command(root, cli)?;
    if !cli.is_file() || !root.join("app").is_dir() || platform::get()?.is_some() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    let marker = root.join(RECEIPT);
    let mut tmp = tempfile::NamedTempFile::new_in(root)?;
    tmp.write_all(cli.as_os_str().as_encoded_bytes())?;
    tmp.as_file().sync_all()?;
    tmp.persist(marker)?;
    platform::set(Some(&rendered))
}
