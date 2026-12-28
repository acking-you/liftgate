//! The operating system's no-sync markers still take precedence. Application
//! exclusions are additional guards, never a guarantee about unmarked text.
use isthmus_pasteboard::{Access, Contents, Error, Pasteboard, Saved, SystemPasteboard};

pub(super) struct Filtered(pub Vec<String>);

#[cfg(any(target_os = "macos", windows))]
fn permitted(app: &str, excluded: &[String]) -> bool {
    let lower = app.to_ascii_lowercase();
    !app.is_empty()
        && !excluded.iter().any(|v| v.trim().eq_ignore_ascii_case(app))
        && ![
            "1password",
            "bitwarden",
            "keepass",
            "keychainaccess",
            "lastpass",
            "com.apple.passwords",
        ]
        .iter()
        .any(|name| lower.contains(name))
}

#[cfg(target_os = "macos")]
pub(super) fn allowed(excluded: &[String], _: bool) -> bool {
    use isthmus_input_apps::{AppClass, classify};
    objc2::rc::autoreleasepool(|_| {
        objc2_app_kit::NSWorkspace::sharedWorkspace()
            .frontmostApplication()
            .and_then(|app| app.bundleIdentifier())
            .is_some_and(|id| {
                let name = id.to_string();
                classify(&name, &[]).class != AppClass::Passthrough && permitted(&name, excluded)
            })
    })
}

#[cfg(windows)]
pub(super) fn allowed(excluded: &[String], clipboard: bool) -> bool {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, HWND},
        System::{
            DataExchange::GetClipboardOwner,
            Threading::{
                OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
            },
        },
        UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId},
    };
    fn check(window: HWND, excluded: &[String]) -> bool {
        if window.is_null() {
            return false;
        }
        let mut pid = 0;
        let mut path = [0u16; 2048];
        let mut len = path.len() as u32;
        // SAFETY: Win32 checks the borrowed window. The buffer and count
        // are valid for the call. Release our sole process handle on all paths.
        unsafe {
            if GetWindowThreadProcessId(window, &mut pid) == 0 || pid == 0 {
                return false;
            }
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process.is_null() {
                return false;
            }
            let ok = QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut len);
            CloseHandle(process);
            if ok == 0 {
                return false;
            }
        }
        let Ok(path) = String::from_utf16(&path[..len as usize]) else {
            return false;
        };
        let app = path.rsplit('\\').next().unwrap_or_default();
        ![
            "mstsc.exe",
            "msrdc.exe",
            "vmware.exe",
            "vmware-view.exe",
            "virtualboxvm.exe",
            "vmconnect.exe",
        ]
        .iter()
        .any(|name| app.eq_ignore_ascii_case(name))
            && permitted(app, excluded)
    }
    // SAFETY: these queries borrow OS-owned handles and have no preconditions.
    unsafe {
        check(GetForegroundWindow(), excluded)
            && (!clipboard || check(GetClipboardOwner(), excluded))
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
pub(super) fn allowed(_: &[String], _: bool) -> bool {
    false
}

#[cfg(target_os = "macos")]
fn foreground_pid() -> Option<u32> {
    objc2::rc::autoreleasepool(|_| {
        let app = objc2_app_kit::NSWorkspace::sharedWorkspace().frontmostApplication()?;
        u32::try_from(app.processIdentifier()).ok()
    })
}

#[cfg(windows)]
fn foreground_pid() -> Option<u32> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowThreadProcessId,
    };
    let mut pid = 0;
    // SAFETY: the OS supplies the handle and writes to a stack-local PID.
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut pid) };
    (pid != 0).then_some(pid)
}

#[cfg(not(any(target_os = "macos", windows)))]
fn foreground_pid() -> Option<u32> {
    None
}

pub(super) fn selection_source(excluded: &[String]) -> Option<u32> {
    let pid = foreground_pid()?;
    (pid != std::process::id() && allowed(excluded, false) && foreground_pid() == Some(pid))
        .then_some(pid)
}

impl Pasteboard for Filtered {
    fn change_count(&self) -> Option<u64> {
        SystemPasteboard.change_count()
    }
    fn access(&self) -> Access {
        SystemPasteboard.access()
    }
    fn read(&self) -> Result<Contents, Error> {
        let before = self.change_count();
        if before.is_none() || !allowed(&self.0, true) {
            return Ok(Contents::Concealed);
        }
        let result = SystemPasteboard.read()?;
        if before != self.change_count() || !allowed(&self.0, true) {
            return Ok(Contents::Concealed);
        }
        Ok(result)
    }
    fn write(&self, text: &str) -> Result<(), Error> {
        SystemPasteboard.write(text)
    }
    fn save(&self) -> Result<Saved, Error> {
        SystemPasteboard.save()
    }
    fn restore(&self, saved: &Saved) -> Result<(), Error> {
        SystemPasteboard.restore(saved)
    }
    fn write_passing(&self, text: &str) -> Result<(), Error> {
        SystemPasteboard.write_passing(text)
    }
    fn holds_an_unselected_line(&self) -> bool {
        SystemPasteboard.holds_an_unselected_line()
    }
}
