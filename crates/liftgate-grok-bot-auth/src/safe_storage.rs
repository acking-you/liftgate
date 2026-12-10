//! Grok Bot.app's Electron `safeStorage` (Chromium OSCrypt): the key the OS keeps for it, and
//! the values it seals — `v10` / `v11` AES-128-CBC on macOS and Linux, `v10` AES-256-GCM on
//! Windows.

use std::fmt;
use std::io;
use std::path::Path;
use std::sync::Arc;

use crate::error::GrokBotAuthError;

/// The key Grok Bot.app's `safeStorage` seals with. `Debug` never shows it.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum SafeStorageKey {
    /// AES-128-CBC key derived from the macOS keychain or Linux Secret Service password.
    #[cfg(not(windows))]
    Cbc([u8; 16]),
    /// AES-256-GCM key that `Local State` keeps wrapped with DPAPI.
    #[cfg(windows)]
    Gcm([u8; 32]),
}

impl fmt::Debug for SafeStorageKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SafeStorageKey([REDACTED])")
    }
}

/// Why a sealed value did not open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpenError {
    /// Not sealed in a format this crate reads.
    Unsupported,
    /// The value needs the OS key and none was given.
    NeedsKey,
    /// The key did not open it: another key, or a damaged value.
    Failed,
}

/// Whether opening `sealed` needs the key the OS keeps. On Linux only `v11` does: `v10` uses
/// the fixed key Chromium seals with when no keyring is available.
pub(crate) fn needs_key(sealed: &[u8]) -> bool {
    cfg!(any(windows, target_os = "macos")) || sealed.starts_with(b"v11")
}

/// Opens a value Grok Bot.app's `safeStorage` sealed.
pub(crate) fn open(sealed: &[u8], key: Option<&SafeStorageKey>) -> Result<Vec<u8>, OpenError> {
    #[cfg(windows)]
    {
        let body = sealed.strip_prefix(b"v10").ok_or(OpenError::Unsupported)?;
        let Some(SafeStorageKey::Gcm(key)) = key else {
            return Err(OpenError::NeedsKey);
        };
        gcm_open(key, body).ok_or(OpenError::Failed)
    }
    #[cfg(target_os = "macos")]
    {
        let body = sealed.strip_prefix(b"v10").ok_or(OpenError::Unsupported)?;
        let Some(SafeStorageKey::Cbc(key)) = key else {
            return Err(OpenError::NeedsKey);
        };
        cbc_open(key, body).ok_or(OpenError::Failed)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        if let Some(body) = sealed.strip_prefix(b"v10") {
            return cbc_open(&cbc_key(b"peanuts", LINUX_ITERATIONS), body).ok_or(OpenError::Failed);
        }
        let body = sealed.strip_prefix(b"v11").ok_or(OpenError::Unsupported)?;
        let Some(SafeStorageKey::Cbc(key)) = key else {
            return Err(OpenError::NeedsKey);
        };
        cbc_open(key, body).ok_or(OpenError::Failed)
    }
}

/// Reads the key Grok Bot.app keeps for `user_data_dir` from the OS: the macOS keychain, the
/// Linux Secret Service or Windows DPAPI.
pub(crate) async fn load_key(user_data_dir: &Path) -> Result<SafeStorageKey, GrokBotAuthError> {
    #[cfg(windows)]
    {
        let local_state = user_data_dir.join("Local State");
        crate::desktop::off_worker(move || dpapi_key(&local_state)).await?
    }
    #[cfg(target_os = "macos")]
    {
        let _ = user_data_dir;
        keychain_key().await
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = user_data_dir;
        secret_service_key().await
    }
}

fn unavailable(backend: &'static str, source: io::Error) -> GrokBotAuthError {
    GrokBotAuthError::SafeStorage {
        backend,
        source: Arc::new(source),
    }
}

/// Chromium's OSCrypt salt, IV and PBKDF2 rounds.
#[cfg(not(windows))]
const SALT: &[u8] = b"saltysalt";
#[cfg(not(windows))]
const CBC_IV: [u8; 16] = [b' '; 16];
#[cfg(any(target_os = "macos", all(test, not(windows))))]
const MACOS_ITERATIONS: u32 = 1003;
#[cfg(not(any(windows, target_os = "macos")))]
const LINUX_ITERATIONS: u32 = 1;

/// The AES-128 key OSCrypt derives from `password`.
#[cfg(not(windows))]
fn cbc_key(password: &[u8], iterations: u32) -> [u8; 16] {
    pbkdf2::pbkdf2_hmac_array::<sha1::Sha1, 16>(password, SALT, iterations)
}

#[cfg(not(windows))]
fn cbc_open(key: &[u8; 16], body: &[u8]) -> Option<Vec<u8>> {
    use cbc::cipher::block_padding::Pkcs7;
    use cbc::cipher::{BlockModeDecrypt as _, KeyIvInit as _};

    let mut buf = body.to_vec();
    let len = cbc::Decryptor::<aes::Aes128>::new_from_slices(key, &CBC_IV)
        .ok()?
        .decrypt_padded::<Pkcs7>(&mut buf)
        .ok()?
        .len();
    buf.truncate(len);
    Some(buf)
}

#[cfg(windows)]
fn gcm_open(key: &[u8; 32], body: &[u8]) -> Option<Vec<u8>> {
    use aes_gcm::aead::{Aead as _, KeyInit as _};

    let (nonce, sealed) = body.split_at_checked(12)?;
    let cipher = aes_gcm::Aes256Gcm::new_from_slice(key).ok()?;
    cipher.decrypt(nonce.try_into().ok()?, sealed).ok()
}

/// How long a keyring helper may run: long enough for a person to answer the keychain prompt.
#[cfg(not(windows))]
const HELPER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);
#[cfg(not(windows))]
const MAX_HELPER_STDOUT: usize = 4 * 1024;

/// Runs a keyring helper in a process group of its own, with no stdin, at most 4 KiB of stdout
/// kept, stderr dropped, and killed after [`HELPER_TIMEOUT`]. Its exit status and stdout.
#[cfg(not(windows))]
async fn run_helper(
    program: &str,
    args: &[&str],
) -> io::Result<(std::process::ExitStatus, Vec<u8>)> {
    use std::process::Stdio;
    use tokio::io::AsyncReadExt as _;

    let mut cmd = tokio::process::Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    liftgate_process_group::configure_command_group(&mut cmd);
    let mut child = cmd.spawn()?;
    let _group =
        liftgate_process_group::ProcessGroupGuard::attach(&child).map_err(io::Error::other)?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("no stdout pipe"))?;
    let run = async {
        let mut out = Vec::new();
        let cap = u64::try_from(MAX_HELPER_STDOUT).unwrap_or(u64::MAX);
        stdout
            .take(cap.saturating_add(1))
            .read_to_end(&mut out)
            .await?;
        if out.len() > MAX_HELPER_STDOUT {
            return Err(io::Error::other(format!(
                "`{program}` printed more than 4 KiB"
            )));
        }
        Ok((child.wait().await?, out))
    };
    tokio::time::timeout(HELPER_TIMEOUT, run)
        .await
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                format!("`{program}` did not answer within 60 s"),
            )
        })?
}

#[cfg(not(windows))]
fn trim_line_end(mut raw: &[u8]) -> &[u8] {
    while let Some((b'\n' | b'\r', head)) = raw.split_last() {
        raw = head;
    }
    raw
}

/// The keychain item Electron names `<app> Safe Storage` (Grok Bot.app was once Sand).
#[cfg(target_os = "macos")]
async fn keychain_key() -> Result<SafeStorageKey, GrokBotAuthError> {
    const BACKEND: &str = "macOS keychain";
    /// `security` exits with `errSecItemNotFound` when no item matches.
    const NOT_FOUND: i32 = 44;
    for service in ["Grok Bot Safe Storage", "Sand Safe Storage"] {
        let (status, out) = run_helper(
            "/usr/bin/security",
            &["find-generic-password", "-w", "-s", service],
        )
        .await
        .map_err(|source| unavailable(BACKEND, source))?;
        if status.code() == Some(NOT_FOUND) {
            continue;
        }
        if !status.success() {
            let source = io::Error::other(format!("`security` exited with {status}"));
            return Err(unavailable(BACKEND, source));
        }
        let password = trim_line_end(&out);
        if password.is_empty() {
            return Err(unavailable(BACKEND, io::Error::other("the item is empty")));
        }
        return Ok(SafeStorageKey::Cbc(cbc_key(password, MACOS_ITERATIONS)));
    }
    let source = io::Error::new(io::ErrorKind::NotFound, "no Grok Bot Safe Storage item");
    Err(unavailable(BACKEND, source))
}

/// The Secret Service item Electron files under the application's name (once `sand`).
#[cfg(not(any(windows, target_os = "macos")))]
async fn secret_service_key() -> Result<SafeStorageKey, GrokBotAuthError> {
    const BACKEND: &str = "Secret Service";
    for application in ["Grok Bot", "sand"] {
        let (status, out) = run_helper("secret-tool", &["lookup", "application", application])
            .await
            .map_err(|source| unavailable(BACKEND, source))?;
        let password = trim_line_end(&out);
        if status.success() && !password.is_empty() {
            return Ok(SafeStorageKey::Cbc(cbc_key(password, LINUX_ITERATIONS)));
        }
    }
    let source = io::Error::new(io::ErrorKind::NotFound, "no Grok Bot item");
    Err(unavailable(BACKEND, source))
}

/// The key `Local State` keeps as `os_crypt.encrypted_key`: `DPAPI` and the DPAPI-wrapped key,
/// in base64. Blocking.
#[cfg(windows)]
fn dpapi_key(local_state: &Path) -> Result<SafeStorageKey, GrokBotAuthError> {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;

    #[derive(serde::Deserialize)]
    struct LocalState {
        #[serde(default)]
        os_crypt: Option<OsCrypt>,
    }
    #[derive(serde::Deserialize)]
    struct OsCrypt {
        #[serde(default)]
        encrypted_key: Option<String>,
    }

    const BACKEND: &str = "Windows DPAPI";
    let failed = |reason: &'static str| unavailable(BACKEND, io::Error::other(reason));
    let state = liftgate_state_file::read_json_bounded::<LocalState>(local_state, 4 * 1024 * 1024)
        .map_err(|source| GrokBotAuthError::DesktopFile {
            source: Arc::new(source),
        })?;
    let encoded = state
        .and_then(|state| state.os_crypt)
        .and_then(|os_crypt| os_crypt.encrypted_key)
        .ok_or_else(|| failed("`Local State` holds no `os_crypt.encrypted_key`"))?;
    let wrapped = STANDARD
        .decode(encoded.trim())
        .map_err(|_| failed("`os_crypt.encrypted_key` is not base64"))?;
    let wrapped = wrapped
        .strip_prefix(b"DPAPI")
        .ok_or_else(|| failed("`os_crypt.encrypted_key` is not DPAPI-wrapped"))?;
    let key = dpapi_unprotect(wrapped).map_err(|source| unavailable(BACKEND, source))?;
    let key = <[u8; 32]>::try_from(key.as_slice())
        .map_err(|_| failed("the unwrapped key is not 32 bytes"))?;
    Ok(SafeStorageKey::Gcm(key))
}

/// `CryptUnprotectData` for the current user, never showing UI.
#[cfg(windows)]
fn dpapi_unprotect(wrapped: &[u8]) -> io::Result<Vec<u8>> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptUnprotectData,
    };

    let mut input = wrapped.to_vec();
    let input_blob = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(input.len()).map_err(io::Error::other)?,
        pbData: input.as_mut_ptr(),
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    // SAFETY: `input_blob` points at `input`, alive and `cbData` bytes long for the call; the
    // optional arguments are null; `CRYPTPROTECT_UI_FORBIDDEN` keeps DPAPI from showing UI; and
    // `output` is a writable blob DPAPI fills in.
    let ok = unsafe {
        CryptUnprotectData(
            &raw const input_blob,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &raw mut output,
        )
    };
    if ok == 0 || output.pbData.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: DPAPI succeeded, so `output.pbData` holds `output.cbData` initialized bytes, which
    // are copied out before the buffer is freed below.
    let key = unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize) }.to_vec();
    // SAFETY: `output.pbData` was allocated by DPAPI with `LocalAlloc` and is freed once, here.
    unsafe {
        LocalFree(output.pbData.cast());
    }
    Ok(key)
}

/// Seals `plain` as Grok Bot.app does here, with the key to give the cache (none on Linux,
/// where `v10` uses the fixed key).
#[cfg(all(test, not(windows)))]
pub(crate) fn seal_for_test(plain: &[u8]) -> (Vec<u8>, Option<SafeStorageKey>) {
    use cbc::cipher::block_padding::Pkcs7;
    use cbc::cipher::{BlockModeEncrypt as _, KeyIvInit as _};

    let key = if cfg!(target_os = "macos") {
        [7; 16]
    } else {
        cbc_key(b"peanuts", 1)
    };
    let mut buf = plain.to_vec();
    buf.resize(plain.len() + 16, 0);
    let sealed = cbc::Encryptor::<aes::Aes128>::new_from_slices(&key, &CBC_IV)
        .unwrap()
        .encrypt_padded::<Pkcs7>(&mut buf, plain.len())
        .unwrap();
    let mut out = b"v10".to_vec();
    out.extend_from_slice(sealed);
    let given = cfg!(target_os = "macos").then_some(SafeStorageKey::Cbc(key));
    (out, given)
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;

    fn unhex(hex: &str) -> Vec<u8> {
        (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect()
    }

    /// Ciphertexts made with `openssl enc -aes-128-cbc -iv 20…20` under the PBKDF2 keys below.
    #[test]
    fn oscrypt_v10_known_answers() {
        // macOS: the keychain password through 1003 rounds ("peanuts" stands in for it).
        let mac_key = cbc_key(b"peanuts", MACOS_ITERATIONS);
        assert_eq!(mac_key.to_vec(), unhex("d9a09d499b4e1b7461f28e67972c6dbd"));
        let sealed = unhex("ee334005ffc4a4f7f2d4d25ff8a82286566d73301bc0d7ccfe28e4a955c24c5c");
        assert_eq!(cbc_open(&mac_key, &sealed).unwrap(), b"cursor-access-token");
        assert_eq!(cbc_open(&[0; 16], &sealed), None);

        // Linux `v10`: the fixed "peanuts" key, one round.
        let linux_key = cbc_key(b"peanuts", 1);
        assert_eq!(
            linux_key.to_vec(),
            unhex("fd621fe5a2b402539dfa147ca9272778")
        );
        let mut sealed = b"v10".to_vec();
        sealed.extend(unhex(
            "077df586bf8d1ea2c7818a2d1ca53712a6781dcf1128eac0794fff5f3259a189",
        ));
        assert_eq!(
            cbc_open(&linux_key, &sealed[3..]).unwrap(),
            b"cursor-access-token"
        );
        #[cfg(target_os = "linux")]
        assert_eq!(open(&sealed, None).unwrap(), b"cursor-access-token");
    }
}
