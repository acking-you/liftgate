//! `Grok Bot.app` (`sand`) local credential discovery (`sand-secrets.json`), zero-popup
//! sign-in presence probe (`has_desktop_sign_in_configured`), and cross-platform Chromium
//! `safeStorage` (`OSCrypt`) decryption.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::process::Stdio;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use liftgate_process_group::{ProcessGroupGuard, configure_command_group};
use liftgate_state_file::read_json_bounded;
use serde::Deserialize;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use tokio::io::AsyncReadExt as _;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use tokio::process::Command;

#[cfg(any(target_os = "macos", test))]
use crate::crypto::OSCRYPT_MACOS_ITERATIONS;
#[cfg(any(target_os = "linux", test))]
use crate::crypto::{OSCRYPT_LINUX_ITERATIONS, OSCRYPT_LINUX_PEANUTS_PASSWORD};
#[cfg(any(target_os = "macos", target_os = "linux", test))]
use crate::crypto::{OSCRYPT_PBKDF2_SALT, pbkdf2_hmac_sha1_array};
use crate::crypto::{decrypt_oscrypt_aes128_cbc, decrypt_oscrypt_aes256_gcm};
use crate::error::GrokBotAuthError;
use crate::vault::{
    account_scope_of_token, decode_base64url_flexible, deterministic_machine_id_for_scope,
    jwt_claims,
};

/// Environment variable overriding `Grok Bot.app`'s `userData` directory.
pub const SAND_USER_DATA_DIR_ENV: &str = "SAND_USER_DATA_DIR";

/// Default `Grok Bot.app` version reported when the desktop bundle is not installed locally.
pub const DEFAULT_GROK_BOT_VERSION: &str = "1.9.0";

/// File name of the `Grok Bot.app` secret store inside `userData`.
pub const SAND_SECRETS_FILE_NAME: &str = "sand-secrets.json";

/// Windows `userData` migration marker written by `Grok Bot.app` v1.9+.
pub const GROKBOT_USER_DATA_MARKER: &str = ".grokbot-user-data-v1";

/// Maximum accepted byte size for `sand-secrets.json` (`1 MiB`).
const MAX_SAND_SECRETS_BYTES: u64 = 1024 * 1024;

/// Maximum accepted byte size for Chromium `Local State` on Windows (`4 MiB`).
#[cfg(any(windows, test))]
const MAX_LOCAL_STATE_BYTES: u64 = 4 * 1024 * 1024;

/// Maximum accepted byte size for a keyring lookup stdout response (`4 KiB`).
#[cfg(any(target_os = "macos", target_os = "linux"))]
const MAX_KEYRING_STDOUT_BYTES: usize = 4 * 1024;

/// Default timeout for a supervised OS keyring lookup (`/usr/bin/security` or `secret-tool`).
/// Generous enough on macOS for a human to approve the one-time Keychain prompt (`Always Allow`).
pub const DEFAULT_SAFE_STORAGE_TIMEOUT: Duration = Duration::from_secs(60);

/// Internal `Grok Bot.app` marker prefix for local-exec file keys that must never appear in
/// Cursor auth token slots.
const LOCAL_EXEC_FILE_KEY_BINDING_PREFIX: &str = "\0sand-local-exec-file-key:v1\0";

const KEY_ACCESS_TOKEN: &str = "cursor-access-token";
const KEY_REFRESH_TOKEN: &str = "cursor-refresh-token";
const KEY_SELECTED_TEAM_ID: &str = "cursor-selected-team-id";
const KEY_ACCOUNTS: &str = "cursor-accounts";
const KEY_ACCOUNT_PROFILE: &str = "cursor-account-profile";
const KEY_MACHINE_ID: &str = "cursor-machine-id";

const SCOPED_V1_PREFIX: &str = "scoped:v1:";
const PLAINTEXT_V1_PREFIX: &str = "plaintext:v1:";
const DPOP_V1_PREFIX: &str = "dpop:v1:";

// ============================================================================
// Cross-platform `userData` & installed `Grok Bot.app` version discovery
// ============================================================================

/// Resolves the macOS `Grok Bot.app` `userData` directory (`<home>/Library/Application Support/Grok Bot`).
#[must_use]
pub fn resolve_macos_user_data_dir(home: &Path) -> PathBuf {
    home.join("Library")
        .join("Application Support")
        .join("Grok Bot")
}

/// Resolves the Linux `Grok Bot` `userData` directory (`$XDG_CONFIG_HOME/Grok Bot` or `~/.config/Grok Bot`).
#[must_use]
pub fn resolve_linux_user_data_dir(
    xdg_config_home: Option<&Path>,
    home: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(xdg) = xdg_config_home.filter(|p| !p.as_os_str().is_empty()) {
        return Some(xdg.join("Grok Bot"));
    }
    home.filter(|p| !p.as_os_str().is_empty())
        .map(|h| h.join(".config").join("Grok Bot"))
}

/// Resolves the Windows `Grok Bot` `userData` directory (`%APPDATA%\Grok Bot`, falling back to
/// `%APPDATA%\Sand` when `.grokbot-user-data-v1` has not yet been written and `%APPDATA%\Sand` exists).
#[must_use]
pub fn resolve_windows_user_data_dir(appdata: &Path) -> PathBuf {
    let canonical = appdata.join("Grok Bot");
    if canonical.join(GROKBOT_USER_DATA_MARKER).is_file() {
        return canonical;
    }
    let legacy = appdata.join("Sand");
    if legacy.exists() {
        if canonical.join(SAND_SECRETS_FILE_NAME).is_file()
            && !legacy.join(SAND_SECRETS_FILE_NAME).is_file()
        {
            return canonical;
        }
        return legacy;
    }
    canonical
}

/// Resolves `Grok Bot.app`'s `userData` directory across macOS, Linux, and Windows, honoring an
/// explicit `override_dir` first and `SAND_USER_DATA_DIR` second.
#[must_use]
pub fn resolve_desktop_user_data_dir(override_dir: Option<&Path>) -> Option<PathBuf> {
    if let Some(dir) = override_dir.filter(|p| !p.as_os_str().is_empty()) {
        return Some(dir.to_path_buf());
    }
    if let Some(env_dir) = std::env::var_os(SAND_USER_DATA_DIR_ENV).filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(env_dir));
    }

    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME").filter(|v| !v.is_empty())?;
        Some(resolve_macos_user_data_dir(Path::new(&home)))
    }

    #[cfg(target_os = "linux")]
    {
        let xdg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
        let home = std::env::var_os("HOME").map(PathBuf::from);
        resolve_linux_user_data_dir(xdg.as_deref(), home.as_deref())
    }

    #[cfg(windows)]
    {
        let appdata = std::env::var_os("APPDATA").filter(|v| !v.is_empty())?;
        Some(resolve_windows_user_data_dir(Path::new(&appdata)))
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        None
    }
}

/// Detects the installed `Grok Bot.app` version from standard OS bundle locations (`Info.plist`,
/// `package.json`, or `app.asar`), falling back to [`DEFAULT_GROK_BOT_VERSION`] (`"1.9.0"`).
#[must_use]
pub fn detect_installed_grok_bot_version() -> String {
    let (plist_candidates, resource_dirs): (Vec<PathBuf>, Vec<PathBuf>) = {
        #[cfg(target_os = "macos")]
        {
            let mut plists = vec![PathBuf::from(
                "/Applications/Grok Bot.app/Contents/Info.plist",
            )];
            let mut resources = vec![PathBuf::from(
                "/Applications/Grok Bot.app/Contents/Resources",
            )];
            if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
                let user_app = Path::new(&home).join("Applications").join("Grok Bot.app");
                plists.push(user_app.join("Contents").join("Info.plist"));
                resources.push(user_app.join("Contents").join("Resources"));
            }
            (plists, resources)
        }

        #[cfg(target_os = "linux")]
        {
            let mut resources = vec![
                PathBuf::from("/opt/Grok Bot/resources"),
                PathBuf::from("/usr/lib/grok-bot/resources"),
            ];
            if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
                resources.push(Path::new(&home).join(".local/share/grok-bot/resources"));
            }
            (Vec::new(), resources)
        }

        #[cfg(windows)]
        {
            let mut resources = Vec::new();
            if let Some(local_appdata) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty())
            {
                let base = Path::new(&local_appdata);
                resources.push(base.join("Programs").join("Grok Bot").join("resources"));
                resources.push(base.join("GrokBot").join("resources"));
                resources.push(base.join("Programs").join("Sand").join("resources"));
            }
            if let Some(prog) = std::env::var_os("PROGRAMFILES").filter(|v| !v.is_empty()) {
                resources.push(Path::new(&prog).join("Grok Bot").join("resources"));
            }
            (Vec::new(), resources)
        }

        #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
        {
            (Vec::new(), Vec::new())
        }
    };

    detect_grok_bot_version_from_paths(&plist_candidates, &resource_dirs)
        .unwrap_or_else(|| DEFAULT_GROK_BOT_VERSION.to_owned())
}

pub(crate) fn detect_grok_bot_version_from_paths(
    plist_candidates: &[PathBuf],
    resource_dirs: &[PathBuf],
) -> Option<String> {
    for plist_path in plist_candidates {
        if let Some(ver) = read_version_from_info_plist(plist_path) {
            return Some(ver);
        }
    }
    for res_dir in resource_dirs {
        let unpacked_pkg = res_dir.join("app").join("package.json");
        if let Some(ver) = read_version_from_package_json_file(&unpacked_pkg) {
            return Some(ver);
        }
        let asar_path = res_dir.join("app.asar");
        if let Some(ver) = read_version_from_asar(&asar_path) {
            return Some(ver);
        }
    }
    None
}

fn is_valid_version_token(ver: &str) -> bool {
    !ver.is_empty()
        && ver.len() <= 32
        && ver
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
}

pub(crate) fn parse_info_plist_short_version(xml: &str) -> Option<String> {
    let (_, after_key) = xml.split_once("<key>CFBundleShortVersionString</key>")?;
    let (_, after_open) = after_key.split_once("<string>")?;
    let (raw_ver, _) = after_open.split_once("</string>")?;
    let trimmed = raw_ver.trim();
    is_valid_version_token(trimmed).then(|| trimmed.to_owned())
}

fn read_version_from_info_plist(path: &Path) -> Option<String> {
    let file = File::open(path).ok()?;
    let mut raw = Vec::new();
    file.take(64 * 1024).read_to_end(&mut raw).ok()?;
    let text = std::str::from_utf8(&raw).ok()?;
    parse_info_plist_short_version(text)
}

#[derive(Deserialize)]
struct PackageJsonVersion {
    version: String,
}

fn read_version_from_package_json_file(path: &Path) -> Option<String> {
    let pkg: PackageJsonVersion = read_json_bounded(path, 128 * 1024).ok()??;
    let trimmed = pkg.version.trim();
    is_valid_version_token(trimmed).then(|| trimmed.to_owned())
}

#[derive(Deserialize)]
struct AsarHeader {
    #[serde(default)]
    files: BTreeMap<String, AsarEntry>,
}

#[derive(Deserialize)]
struct AsarEntry {
    #[serde(default)]
    offset: Option<String>,
    #[serde(default)]
    size: Option<u64>,
    #[serde(default)]
    unpacked: bool,
}

pub(crate) fn read_version_from_asar(asar_path: &Path) -> Option<String> {
    let mut file = File::open(asar_path).ok()?;
    let mut preamble = [0u8; 16];
    file.read_exact(&mut preamble).ok()?;
    let [_, _, _, _, h0, h1, h2, h3, _, _, _, _, j0, j1, j2, j3] = preamble;
    let header_size = u64::from(u32::from_le_bytes([h0, h1, h2, h3]));
    let json_size = u64::from(u32::from_le_bytes([j0, j1, j2, j3]));
    if json_size == 0 || json_size > 8 * 1024 * 1024 {
        return None;
    }

    let mut index_bytes = Vec::new();
    (&mut file)
        .take(json_size)
        .read_to_end(&mut index_bytes)
        .ok()?;
    if u64::try_from(index_bytes.len()).ok()? != json_size {
        return None;
    }
    let header: AsarHeader = serde_json::from_slice(&index_bytes).ok()?;
    let pkg_entry = header.files.get("package.json")?;
    if pkg_entry.unpacked {
        return None;
    }
    let rel_offset: u64 = pkg_entry.offset.as_deref()?.parse().ok()?;
    let pkg_size = pkg_entry.size?;
    if pkg_size == 0 || pkg_size > 128 * 1024 {
        return None;
    }

    let base_offset = 8u64.checked_add(header_size)?;
    let abs_offset = base_offset.checked_add(rel_offset)?;
    file.seek(SeekFrom::Start(abs_offset)).ok()?;

    let mut pkg_bytes = Vec::new();
    file.take(pkg_size).read_to_end(&mut pkg_bytes).ok()?;
    let pkg: PackageJsonVersion = serde_json::from_slice(&pkg_bytes).ok()?;
    let trimmed = pkg.version.trim();
    is_valid_version_token(trimmed).then(|| trimmed.to_owned())
}

// ============================================================================
// `sand-secrets.json` structure, scoped slots, and zero-popup presence check
// ============================================================================

#[derive(Deserialize)]
struct RawSandSecretsFile {
    #[serde(default)]
    version: Option<i64>,
    #[serde(flatten)]
    entries: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct RawCursorAccounts {
    #[serde(default)]
    active: Option<String>,
    #[serde(default)]
    accounts: BTreeMap<String, BTreeMap<String, String>>,
}

/// A `sand-secrets.json` value after stripping an optional `scoped:v1:<64-hex>:` prefix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScopedCiphertext<'a> {
    /// Optional 64-character lowercase hex SHA-256 account scope.
    pub account_scope: Option<&'a str>,
    /// Base64-encoded `safeStorage` ciphertext.
    pub ciphertext_base64: &'a str,
}

/// Parses a `sand-secrets.json` secret slot, stripping an optional `scoped:v1:<64hex>:` prefix and
/// rejecting `plaintext:v1:` or malformed values.
#[must_use]
pub fn parse_scoped_ciphertext(raw: &str) -> Option<ScopedCiphertext<'_>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with(PLAINTEXT_V1_PREFIX) {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix(SCOPED_V1_PREFIX) {
        let (scope, ct) = rest.split_once(':')?;
        if !is_64_lowercase_hex(scope) || ct.is_empty() {
            return None;
        }
        return Some(ScopedCiphertext {
            account_scope: Some(scope),
            ciphertext_base64: ct,
        });
    }
    Some(ScopedCiphertext {
        account_scope: None,
        ciphertext_base64: trimmed,
    })
}

fn is_64_lowercase_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Fast, synchronous, file-only check returning `true` when `sand-secrets.json` exists with
/// `version == 1` and a non-empty active-account or top-level `cursor-access-token` ciphertext.
///
/// **Invariant**: This function NEVER invokes `/usr/bin/security`, `secret-tool`, or Win32 DPAPI,
/// guaranteeing that `lg start` and `lg provider list` never trigger an OS keychain dialog.
#[must_use]
pub fn has_desktop_sign_in_configured(override_dir: Option<&Path>) -> bool {
    let Some(user_data_dir) = resolve_desktop_user_data_dir(override_dir) else {
        return false;
    };
    let secrets_path = user_data_dir.join(SAND_SECRETS_FILE_NAME);
    let Ok(Some(file)) =
        read_json_bounded::<RawSandSecretsFile>(&secrets_path, MAX_SAND_SECRETS_BYTES)
    else {
        return false;
    };
    if file.version != Some(1) {
        return false;
    }
    has_valid_access_token_slot(&file)
}

fn string_slot<'a>(entries: &'a BTreeMap<String, serde_json::Value>, key: &str) -> Option<&'a str> {
    entries.get(key).and_then(serde_json::Value::as_str)
}

fn parse_accounts_record(file: &RawSandSecretsFile) -> Option<RawCursorAccounts> {
    let raw_json = string_slot(&file.entries, KEY_ACCOUNTS)?;
    serde_json::from_str::<RawCursorAccounts>(raw_json).ok()
}

fn has_valid_access_token_slot(file: &RawSandSecretsFile) -> bool {
    if let Some(accounts) = parse_accounts_record(file)
        && let Some(active) = accounts.active.as_deref().filter(|s| !s.is_empty())
        && let Some(acct_map) = accounts.accounts.get(active)
        && let Some(raw_tok) = acct_map.get(KEY_ACCESS_TOKEN)
        && parse_scoped_ciphertext(raw_tok).is_some()
    {
        return true;
    }
    string_slot(&file.entries, KEY_ACCESS_TOKEN)
        .and_then(parse_scoped_ciphertext)
        .is_some()
}

// ============================================================================
// `dpop:v1:<base64url>` Refresh Token Parser
// ============================================================================

/// Parsed representation of `cursor-refresh-token` (either a plain OAuth refresh token or a
/// `dpop:v1:<base64url>` DPoP-bound envelope).
#[derive(Clone, PartialEq, Eq)]
pub enum ParsedRefreshToken {
    /// Standard bearer refresh token usable directly with `POST /oauth/token`.
    Plain(String),
    /// `dpop:v1:` token bound to an OS Secure Enclave / TPM hardware key (`"hardware-p256"`).
    HardwareP256 {
        refresh_token: String,
        provider: Option<String>,
        key_id: Option<String>,
    },
    /// `dpop:v1:` token bound to a non-hardware DPoP key kind (e.g. `"webcrypto-p256"`).
    OtherDpop { refresh_token: String, kind: String },
}

impl fmt::Debug for ParsedRefreshToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Plain(_) => f.debug_tuple("Plain").field(&"[REDACTED]").finish(),
            Self::HardwareP256 {
                provider, key_id, ..
            } => f
                .debug_struct("HardwareP256")
                .field("refresh_token", &"[REDACTED]")
                .field("provider", provider)
                .field("key_id", key_id)
                .finish(),
            Self::OtherDpop { kind, .. } => f
                .debug_struct("OtherDpop")
                .field("refresh_token", &"[REDACTED]")
                .field("kind", kind)
                .finish(),
        }
    }
}

#[derive(Deserialize)]
struct RawDpopEnvelope {
    #[serde(rename = "refreshToken")]
    refresh_token: String,
    #[serde(rename = "dpopKey", default)]
    dpop_key: Option<serde_json::Value>,
}

/// Parses a decrypted `cursor-refresh-token` value, recognizing `dpop:v1:<base64url>` envelopes
/// and distinguishing `"hardware-p256"` keys from plain refresh tokens.
pub fn parse_refresh_token(raw: &str) -> Result<ParsedRefreshToken, GrokBotAuthError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(GrokBotAuthError::DesktopSecretsMalformed {
            reason: "refresh token is empty",
        });
    }

    let Some(b64_part) = trimmed.strip_prefix(DPOP_V1_PREFIX) else {
        return Ok(ParsedRefreshToken::Plain(trimmed.to_owned()));
    };

    let json_bytes =
        decode_base64url_flexible(b64_part).ok_or(GrokBotAuthError::DesktopSecretsMalformed {
            reason: "invalid base64url in dpop:v1: refresh token",
        })?;
    let envelope: RawDpopEnvelope = serde_json::from_slice(&json_bytes).map_err(|_| {
        GrokBotAuthError::DesktopSecretsMalformed {
            reason: "invalid JSON in dpop:v1: refresh token",
        }
    })?;
    if envelope.refresh_token.trim().is_empty() {
        return Err(GrokBotAuthError::DesktopSecretsMalformed {
            reason: "empty refreshToken inside dpop:v1: envelope",
        });
    }

    match envelope.dpop_key {
        None | Some(serde_json::Value::Null) => {
            Ok(ParsedRefreshToken::Plain(envelope.refresh_token))
        }
        Some(serde_json::Value::Object(map)) => {
            let kind = map
                .get("kind")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("unknown");
            if kind == "hardware-p256" {
                let provider = map
                    .get("provider")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned);
                let key_id = map
                    .get("keyId")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned);
                Ok(ParsedRefreshToken::HardwareP256 {
                    refresh_token: envelope.refresh_token,
                    provider,
                    key_id,
                })
            } else {
                Ok(ParsedRefreshToken::OtherDpop {
                    refresh_token: envelope.refresh_token,
                    kind: kind.to_owned(),
                })
            }
        }
        Some(_) => Ok(ParsedRefreshToken::OtherDpop {
            refresh_token: envelope.refresh_token,
            kind: "unknown".to_owned(),
        }),
    }
}

// ============================================================================
// Cross-Platform `safeStorage` Key Derivation & Decryption
// ============================================================================

/// Platform `safeStorage` decryption key material (safe to cache in memory so `/usr/bin/security`
/// or `secret-tool` is invoked at most once per gateway lifetime).
#[derive(Clone, PartialEq, Eq)]
pub enum DesktopSafeStorageKey {
    /// macOS Keychain-derived 16-byte AES-128-CBC key (`PBKDF2(secret, "saltysalt", 1003, 16)`).
    MacOsAes128([u8; 16]),
    /// Linux AES-128-CBC keys (`"v10"` -> `"peanuts"`; `"v11"` -> `secret-tool` with `"peanuts"` fallback).
    LinuxAes128 {
        peanuts_key: [u8; 16],
        keyring_key: Option<[u8; 16]>,
    },
    /// Windows DPAPI-unwrapped 32-byte AES-256-GCM master key from `userData/Local State`.
    WindowsAes256Gcm([u8; 32]),
}

impl fmt::Debug for DesktopSafeStorageKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MacOsAes128(_) => f.debug_tuple("MacOsAes128").field(&"[REDACTED]").finish(),
            Self::LinuxAes128 { keyring_key, .. } => f
                .debug_struct("LinuxAes128")
                .field("peanuts_key", &"[REDACTED]")
                .field("has_keyring_key", &keyring_key.is_some())
                .finish(),
            Self::WindowsAes256Gcm(_) => f
                .debug_tuple("WindowsAes256Gcm")
                .field(&"[REDACTED]")
                .finish(),
        }
    }
}

impl DesktopSafeStorageKey {
    /// Decrypts a single Base64-encoded `safeStorage` value into a UTF-8 string.
    pub fn decrypt_base64_string(&self, ciphertext_b64: &str) -> Result<String, GrokBotAuthError> {
        let raw = STANDARD.decode(ciphertext_b64.trim()).map_err(|_| {
            GrokBotAuthError::DesktopSecretsMalformed {
                reason: "invalid base64 in safeStorage ciphertext",
            }
        })?;
        let plaintext_bytes = match self {
            Self::MacOsAes128(key) => decrypt_oscrypt_aes128_cbc(key, &raw)?,
            Self::LinuxAes128 {
                peanuts_key,
                keyring_key,
            } => {
                if raw.starts_with(b"v11") {
                    if let Some(k) = keyring_key {
                        match decrypt_oscrypt_aes128_cbc(k, &raw) {
                            Ok(pt) if std::str::from_utf8(&pt).is_ok() => pt,
                            Ok(_) | Err(_) => decrypt_oscrypt_aes128_cbc(peanuts_key, &raw)?,
                        }
                    } else {
                        decrypt_oscrypt_aes128_cbc(peanuts_key, &raw)?
                    }
                } else {
                    decrypt_oscrypt_aes128_cbc(peanuts_key, &raw)?
                }
            }
            Self::WindowsAes256Gcm(key) => decrypt_oscrypt_aes256_gcm(key, &raw)?,
        };

        let text = String::from_utf8(plaintext_bytes).map_err(|_| {
            GrokBotAuthError::DesktopSecretsMalformed {
                reason: "decrypted safeStorage value is not valid UTF-8",
            }
        })?;
        if text.starts_with(LOCAL_EXEC_FILE_KEY_BINDING_PREFIX) {
            return Err(GrokBotAuthError::DesktopSecretsMalformed {
                reason: "foreign local-exec file-key binding in auth secret slot",
            });
        }
        Ok(text)
    }
}

/// Account profile metadata stored alongside a saved account in `sand-secrets.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct DesktopAccountProfile {
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub avatar: Option<String>,
}

/// Resolved desktop Cursor credentials decrypted from `sand-secrets.json`.
#[derive(Clone, PartialEq, Eq)]
pub struct DesktopGrokBotCredentials {
    /// Active 64-character hex account scope.
    pub account_scope: String,
    /// Decrypted Cursor Bearer access token.
    pub access_token: String,
    /// Raw decrypted `cursor-refresh-token` value (if present).
    pub refresh_token: Option<String>,
    /// Structured refresh token classification (`Plain` vs `HardwareP256` vs `OtherDpop`).
    pub parsed_refresh_token: Option<ParsedRefreshToken>,
    /// Selected positive Cursor team ID (`cursor-selected-team-id`), if configured.
    pub team_id: Option<i64>,
    /// Persistent UUID machine identifier (`cursor-machine-id`).
    pub machine_id: String,
    /// Decrypted or plaintext account profile (`email`, `name`, `avatar`).
    pub profile: DesktopAccountProfile,
}

impl fmt::Debug for DesktopGrokBotCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DesktopGrokBotCredentials")
            .field("account_scope", &self.account_scope)
            .field("access_token", &"[REDACTED]")
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("parsed_refresh_token", &self.parsed_refresh_token)
            .field("team_id", &self.team_id)
            .field("machine_id", &self.machine_id)
            .field("profile", &self.profile)
            .finish()
    }
}

/// Reads and decrypts `sand-secrets.json` inside `user_data_dir` using an already-resolved
/// [`DesktopSafeStorageKey`].
pub fn read_desktop_credentials_with_key(
    user_data_dir: &Path,
    key: &DesktopSafeStorageKey,
) -> Result<DesktopGrokBotCredentials, GrokBotAuthError> {
    let secrets_path = user_data_dir.join(SAND_SECRETS_FILE_NAME);
    let Some(file) =
        read_json_bounded::<RawSandSecretsFile>(&secrets_path, MAX_SAND_SECRETS_BYTES)?
    else {
        return Err(GrokBotAuthError::DesktopSignInNotFound { path: secrets_path });
    };
    if let Some(version) = file.version
        && version != 1
    {
        return Err(GrokBotAuthError::UnsupportedDesktopSecretsVersion {
            path: secrets_path,
            version,
        });
    }

    let accounts = parse_accounts_record(&file);
    let active_scope_in_accounts = accounts
        .as_ref()
        .and_then(|a| a.active.as_deref())
        .filter(|s| !s.is_empty());
    let active_map = active_scope_in_accounts
        .and_then(|scope| accounts.as_ref().and_then(|a| a.accounts.get(scope)));

    let access_slot = active_map
        .and_then(|m| m.get(KEY_ACCESS_TOKEN))
        .and_then(|s| parse_scoped_ciphertext(s))
        .or_else(|| string_slot(&file.entries, KEY_ACCESS_TOKEN).and_then(parse_scoped_ciphertext))
        .ok_or_else(|| GrokBotAuthError::DesktopSignInNotFound {
            path: secrets_path.clone(),
        })?;

    let access_token = key
        .decrypt_base64_string(access_slot.ciphertext_base64)?
        .trim()
        .to_owned();
    if access_token.is_empty() {
        return Err(GrokBotAuthError::DesktopSignInNotFound { path: secrets_path });
    }

    let derived_scope = account_scope_of_token(&access_token);
    let effective_scope = active_scope_in_accounts
        .or(access_slot.account_scope)
        .unwrap_or(derived_scope.as_str())
        .to_owned();

    let refresh_slot = active_map
        .and_then(|m| m.get(KEY_REFRESH_TOKEN))
        .and_then(|s| parse_scoped_ciphertext(s))
        .or_else(|| {
            let top =
                string_slot(&file.entries, KEY_REFRESH_TOKEN).and_then(parse_scoped_ciphertext)?;
            if let Some(scope) = top.account_scope
                && scope != effective_scope
            {
                return None;
            }
            Some(top)
        });

    let (refresh_token, parsed_refresh_token) = if let Some(slot) = refresh_slot {
        let decrypted = key
            .decrypt_base64_string(slot.ciphertext_base64)?
            .trim()
            .to_owned();
        if decrypted.is_empty() {
            (None, None)
        } else {
            let parsed = parse_refresh_token(&decrypted)?;
            (Some(decrypted), Some(parsed))
        }
    } else {
        (None, None)
    };

    let team_slot = active_map
        .and_then(|m| m.get(KEY_SELECTED_TEAM_ID))
        .and_then(|s| parse_scoped_ciphertext(s))
        .or_else(|| {
            let top = string_slot(&file.entries, KEY_SELECTED_TEAM_ID)
                .and_then(parse_scoped_ciphertext)?;
            if let Some(scope) = top.account_scope
                && scope != effective_scope
            {
                return None;
            }
            Some(top)
        });

    let team_id = team_slot
        .and_then(|slot| key.decrypt_base64_string(slot.ciphertext_base64).ok())
        .and_then(|raw_team| raw_team.trim().parse::<i64>().ok())
        .filter(|&id| id > 0);

    let mut profile = active_map
        .and_then(|m| m.get(KEY_ACCOUNT_PROFILE))
        .and_then(|raw_prof| parse_account_profile_slot(raw_prof, key))
        .unwrap_or_default();
    if profile.email.is_none() {
        profile.email = jwt_claims(&access_token).and_then(|c| c.email);
    }

    let machine_id = string_slot(&file.entries, KEY_MACHINE_ID)
        .and_then(parse_scoped_ciphertext)
        .and_then(|slot| key.decrypt_base64_string(slot.ciphertext_base64).ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .or_else(|| read_plain_machineid_file(user_data_dir))
        .unwrap_or_else(|| deterministic_machine_id_for_scope(&effective_scope));

    Ok(DesktopGrokBotCredentials {
        account_scope: effective_scope,
        access_token,
        refresh_token,
        parsed_refresh_token,
        team_id,
        machine_id,
        profile,
    })
}

fn parse_account_profile_slot(
    raw: &str,
    key: &DesktopSafeStorageKey,
) -> Option<DesktopAccountProfile> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with(PLAINTEXT_V1_PREFIX) {
        return None;
    }
    let json_text = if trimmed.starts_with('{') {
        trimmed.to_owned()
    } else {
        let slot = parse_scoped_ciphertext(trimmed)?;
        key.decrypt_base64_string(slot.ciphertext_base64).ok()?
    };
    let mut parsed: DesktopAccountProfile = serde_json::from_str(&json_text).ok()?;
    parsed.email = parsed
        .email
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    parsed.name = parsed
        .name
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    parsed.avatar = parsed
        .avatar
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    Some(parsed)
}

fn read_plain_machineid_file(user_data_dir: &Path) -> Option<String> {
    let file = File::open(user_data_dir.join("machineid")).ok()?;
    let mut buf = Vec::new();
    file.take(256).read_to_end(&mut buf).ok()?;
    let text = std::str::from_utf8(&buf).ok()?.trim();
    (!text.is_empty() && text.len() <= 128).then(|| text.to_owned())
}

// ============================================================================
// Platform Key Loaders (macOS `/usr/bin/security`, Linux `secret-tool`, Windows DPAPI)
// ============================================================================

/// Loads the OS `safeStorage` master key for `user_data_dir`.
pub async fn load_platform_safestorage_key(
    user_data_dir: &Path,
    timeout_limit: Duration,
) -> Result<DesktopSafeStorageKey, GrokBotAuthError> {
    #[cfg(target_os = "macos")]
    {
        let _ = user_data_dir;
        load_macos_safestorage_key(timeout_limit).await
    }

    #[cfg(target_os = "linux")]
    {
        load_linux_safestorage_key(user_data_dir, timeout_limit).await
    }

    #[cfg(windows)]
    {
        let _ = timeout_limit;
        load_windows_safestorage_key(user_data_dir)
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        let _ = (user_data_dir, timeout_limit);
        Err(GrokBotAuthError::SafeStorageUnavailable {
            backend: "unsupported-os",
            reason: "safeStorage decryption is only available on macOS, Linux, and Windows",
        })
    }
}

/// Resolves and decrypts `Grok Bot.app` desktop credentials from `override_dir` (or OS default).
pub async fn load_desktop_credentials(
    override_dir: Option<&Path>,
    timeout_limit: Duration,
) -> Result<DesktopGrokBotCredentials, GrokBotAuthError> {
    let user_data_dir = resolve_desktop_user_data_dir(override_dir).ok_or_else(|| {
        GrokBotAuthError::DesktopSignInNotFound {
            path: PathBuf::from(SAND_SECRETS_FILE_NAME),
        }
    })?;
    let secrets_path = user_data_dir.join(SAND_SECRETS_FILE_NAME);
    if !secrets_path.is_file() {
        return Err(GrokBotAuthError::DesktopSignInNotFound { path: secrets_path });
    }
    let key = load_platform_safestorage_key(&user_data_dir, timeout_limit).await?;
    read_desktop_credentials_with_key(&user_data_dir, &key)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
async fn run_supervised_keyring_command(
    program: &'static str,
    args: &[&str],
    timeout_limit: Duration,
) -> Result<Vec<u8>, GrokBotAuthError> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    configure_command_group(&mut cmd);

    let mut child = cmd
        .spawn()
        .map_err(|source| GrokBotAuthError::SafeStorageSpawn {
            program,
            source: Arc::new(source),
        })?;
    let _group = ProcessGroupGuard::attach(&child)?;
    let stdout = child
        .stdout
        .take()
        .ok_or(GrokBotAuthError::SafeStorageUnavailable {
            backend: program,
            reason: "child stdout pipe unavailable",
        })?;

    let elapsed_ms = u64::try_from(timeout_limit.as_millis()).unwrap_or(u64::MAX);
    let cap = u64::try_from(MAX_KEYRING_STDOUT_BYTES)
        .unwrap_or(u64::MAX)
        .saturating_add(1);

    let io_fut = async {
        let mut buf = Vec::new();
        stdout
            .take(cap)
            .read_to_end(&mut buf)
            .await
            .map_err(|source| GrokBotAuthError::SafeStorageSpawn {
                program,
                source: Arc::new(source),
            })?;
        if buf.len() > MAX_KEYRING_STDOUT_BYTES {
            return Err(GrokBotAuthError::SafeStorageOutputTooLarge {
                program,
                max_bytes: MAX_KEYRING_STDOUT_BYTES,
            });
        }
        let status = child
            .wait()
            .await
            .map_err(|source| GrokBotAuthError::SafeStorageSpawn {
                program,
                source: Arc::new(source),
            })?;
        if !status.success() {
            return Err(GrokBotAuthError::SafeStorageExit {
                program,
                code: status.code(),
            });
        }
        Ok(buf)
    };

    tokio::time::timeout(timeout_limit, io_fut)
        .await
        .map_err(|_| GrokBotAuthError::SafeStorageTimeout {
            program,
            elapsed_ms,
        })?
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn trim_trailing_line_endings(mut raw: &[u8]) -> &[u8] {
    while let Some((&last, head)) = raw.split_last() {
        if last == b'\n' || last == b'\r' {
            raw = head;
        } else {
            break;
        }
    }
    raw
}

#[cfg(target_os = "macos")]
async fn load_macos_safestorage_key(
    timeout_limit: Duration,
) -> Result<DesktopSafeStorageKey, GrokBotAuthError> {
    const SECURITY_BIN: &str = "/usr/bin/security";
    // Exit status 44 from `/usr/bin/security find-generic-password` is `errSecItemNotFound`.
    // Electron `safeStorage` on macOS stores its master secret under service
    // `"<AppName> Safe Storage"` and account `"<AppName> Key"`.
    const ERR_SEC_ITEM_NOT_FOUND_EXIT: i32 = 44;
    const CANDIDATES: &[(&str, Option<&str>)] = &[
        ("Grok Bot Safe Storage", Some("Grok Bot Key")),
        ("Grok Bot Safe Storage", Some("Grok Bot")),
        ("Grok Bot Safe Storage", None),
        ("Sand Safe Storage", Some("Sand Key")),
    ];

    let deadline = tokio::time::Instant::now() + timeout_limit;
    let mut last_not_found: Option<GrokBotAuthError> = None;
    let mut found_raw: Option<Vec<u8>> = None;

    for &(service, account) in CANDIDATES {
        let Some(remaining) = deadline.checked_duration_since(tokio::time::Instant::now()) else {
            return Err(GrokBotAuthError::SafeStorageTimeout {
                program: SECURITY_BIN,
                elapsed_ms: u64::try_from(timeout_limit.as_millis()).unwrap_or(u64::MAX),
            });
        };
        let args: &[&str] = match account {
            Some(acct) => &["find-generic-password", "-w", "-s", service, "-a", acct],
            None => &["find-generic-password", "-w", "-s", service],
        };
        match run_supervised_keyring_command(SECURITY_BIN, args, remaining).await {
            Ok(raw) => {
                found_raw = Some(raw);
                break;
            }
            Err(
                err @ GrokBotAuthError::SafeStorageExit {
                    code: Some(ERR_SEC_ITEM_NOT_FOUND_EXIT),
                    ..
                },
            ) => {
                last_not_found = Some(err);
            }
            Err(err) => return Err(err),
        }
    }

    let raw = match found_raw {
        Some(raw) => raw,
        None => {
            return Err(
                last_not_found.unwrap_or(GrokBotAuthError::SafeStorageUnavailable {
                    backend: "macos-keychain",
                    reason: "Grok Bot Safe Storage keychain item not found",
                }),
            );
        }
    };
    let secret = trim_trailing_line_endings(&raw);
    if secret.is_empty() {
        return Err(GrokBotAuthError::SafeStorageUnavailable {
            backend: "macos-keychain",
            reason: "empty password returned for Grok Bot Safe Storage",
        });
    }
    let key = pbkdf2_hmac_sha1_array::<16>(secret, OSCRYPT_PBKDF2_SALT, OSCRYPT_MACOS_ITERATIONS)?;
    Ok(DesktopSafeStorageKey::MacOsAes128(key))
}

#[cfg(target_os = "linux")]
fn secrets_file_contains_v11_ciphertext(user_data_dir: &Path) -> bool {
    let secrets_path = user_data_dir.join(SAND_SECRETS_FILE_NAME);
    let Ok(Some(file)) =
        read_json_bounded::<RawSandSecretsFile>(&secrets_path, MAX_SAND_SECRETS_BYTES)
    else {
        return true;
    };
    let check_b64 = |val: &str| -> bool {
        parse_scoped_ciphertext(val)
            .and_then(|s| STANDARD.decode(s.ciphertext_base64).ok())
            .is_some_and(|bytes| bytes.starts_with(b"v11"))
    };
    for (k, v) in &file.entries {
        if k == KEY_ACCOUNTS {
            if let Some(s) = v.as_str()
                && let Ok(accts) = serde_json::from_str::<RawCursorAccounts>(s)
            {
                for map in accts.accounts.values() {
                    if map.values().any(|slot| check_b64(slot)) {
                        return true;
                    }
                }
            }
        } else if let Some(s) = v.as_str()
            && check_b64(s)
        {
            return true;
        }
    }
    false
}

#[cfg(target_os = "linux")]
async fn load_linux_safestorage_key(
    user_data_dir: &Path,
    timeout_limit: Duration,
) -> Result<DesktopSafeStorageKey, GrokBotAuthError> {
    let peanuts_key = pbkdf2_hmac_sha1_array::<16>(
        OSCRYPT_LINUX_PEANUTS_PASSWORD,
        OSCRYPT_PBKDF2_SALT,
        OSCRYPT_LINUX_ITERATIONS,
    )?;

    if !secrets_file_contains_v11_ciphertext(user_data_dir) {
        return Ok(DesktopSafeStorageKey::LinuxAes128 {
            peanuts_key,
            keyring_key: None,
        });
    }

    let mut keyring_key = None;
    for app_name in ["Grok Bot", "sand"] {
        if let Ok(raw) = run_supervised_keyring_command(
            "secret-tool",
            &["lookup", "application", app_name],
            timeout_limit,
        )
        .await
        {
            let secret = trim_trailing_line_endings(&raw);
            if !secret.is_empty() {
                keyring_key = Some(pbkdf2_hmac_sha1_array::<16>(
                    secret,
                    OSCRYPT_PBKDF2_SALT,
                    OSCRYPT_LINUX_ITERATIONS,
                )?);
                break;
            }
        }
    }

    Ok(DesktopSafeStorageKey::LinuxAes128 {
        peanuts_key,
        keyring_key,
    })
}

#[cfg(any(windows, test))]
#[derive(Deserialize)]
struct WindowsLocalStateFile {
    #[serde(default)]
    os_crypt: Option<WindowsOsCryptSection>,
}

#[cfg(any(windows, test))]
#[derive(Deserialize)]
struct WindowsOsCryptSection {
    #[serde(default)]
    encrypted_key: Option<String>,
}

/// Extracts and strips the `"DPAPI"` prefix from `Local State` `os_crypt.encrypted_key`.
#[cfg(any(windows, test))]
pub(crate) fn extract_windows_dpapi_blob_from_local_state(
    user_data_dir: &Path,
) -> Result<Vec<u8>, GrokBotAuthError> {
    let local_state_path = user_data_dir.join("Local State");
    let Some(state) =
        read_json_bounded::<WindowsLocalStateFile>(&local_state_path, MAX_LOCAL_STATE_BYTES)?
    else {
        return Err(GrokBotAuthError::SafeStorageUnavailable {
            backend: "windows-dpapi",
            reason: "Local State file not found in userData",
        });
    };
    let b64_key = state.os_crypt.and_then(|c| c.encrypted_key).ok_or(
        GrokBotAuthError::SafeStorageUnavailable {
            backend: "windows-dpapi",
            reason: "os_crypt.encrypted_key missing in Local State",
        },
    )?;
    let decoded =
        STANDARD
            .decode(b64_key.trim())
            .map_err(|_| GrokBotAuthError::DesktopSecretsMalformed {
                reason: "invalid base64 in Local State os_crypt.encrypted_key",
            })?;
    let Some(dpapi_payload) = decoded.strip_prefix(b"DPAPI") else {
        return Err(GrokBotAuthError::DesktopSecretsMalformed {
            reason: "Local State os_crypt.encrypted_key missing DPAPI prefix",
        });
    };
    if dpapi_payload.is_empty() {
        return Err(GrokBotAuthError::DesktopSecretsMalformed {
            reason: "Local State DPAPI encrypted key payload is empty",
        });
    }
    Ok(dpapi_payload.to_vec())
}

#[cfg(windows)]
fn load_windows_safestorage_key(
    user_data_dir: &Path,
) -> Result<DesktopSafeStorageKey, GrokBotAuthError> {
    let mut dpapi_blob = extract_windows_dpapi_blob_from_local_state(user_data_dir)?;
    let raw_key = dpapi_unprotect(&mut dpapi_blob)?;
    let Ok(key_arr) = <[u8; 32]>::try_from(raw_key.as_slice()) else {
        return Err(GrokBotAuthError::DesktopSecretsMalformed {
            reason: "DPAPI-unwrapped Local State key is not 32 bytes",
        });
    };
    Ok(DesktopSafeStorageKey::WindowsAes256Gcm(key_arr))
}

#[cfg(windows)]
fn dpapi_unprotect(encrypted: &mut [u8]) -> Result<Vec<u8>, GrokBotAuthError> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptUnprotectData,
    };

    struct LocalAllocGuard(*mut u8);
    impl Drop for LocalAllocGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was allocated by Win32 `CryptUnprotectData` via `LocalAlloc`
                // and has not yet been freed.
                unsafe {
                    let _ = LocalFree(self.0.cast());
                }
            }
        }
    }

    let cb_in =
        u32::try_from(encrypted.len()).map_err(|_| GrokBotAuthError::DesktopSecretsMalformed {
            reason: "DPAPI encrypted key exceeds u32 length",
        })?;
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: cb_in,
        pbData: encrypted.as_mut_ptr(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: core::ptr::null_mut(),
    };

    // SAFETY: `in_blob` points to `encrypted` (`cb_in` valid bytes) for the duration of the call,
    // optional pointers are null, `CRYPTPROTECT_UI_FORBIDDEN` suppresses UI dialogs, and `out_blob`
    // is a valid writable `CRYPT_INTEGER_BLOB` struct on the stack.
    let ok = unsafe {
        CryptUnprotectData(
            &raw const in_blob,
            core::ptr::null_mut(),
            core::ptr::null(),
            core::ptr::null(),
            core::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &raw mut out_blob,
        )
    };
    if ok == 0 || out_blob.pbData.is_null() {
        return Err(GrokBotAuthError::SafeStorageUnavailable {
            backend: "windows-dpapi",
            reason: "CryptUnprotectData failed to unwrap Local State key",
        });
    }

    let _free_guard = LocalAllocGuard(out_blob.pbData);
    let out_len = usize::try_from(out_blob.cbData).unwrap_or(0);
    // SAFETY: `CryptUnprotectData` succeeded and returned a non-null `out_blob.pbData` buffer of
    // `out_blob.cbData` initialized bytes kept alive until `_free_guard` drops.
    let slice = unsafe { core::slice::from_raw_parts(out_blob.pbData.cast_const(), out_len) };
    Ok(slice.to_vec())
}

#[cfg(test)]
mod tests {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;

    use super::*;
    use crate::crypto::test_helpers::{encrypt_oscrypt_aes128_cbc, encrypt_oscrypt_aes256_gcm};

    fn temp_test_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "lg-grok-bot-auth-{tag}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn make_jwt(sub: &str, email: &str, exp: u64) -> String {
        let h = URL_SAFE_NO_PAD.encode(br#"{"alg":"HS256","typ":"JWT"}"#);
        let p = URL_SAFE_NO_PAD
            .encode(format!(r#"{{"sub":"{sub}","email":"{email}","exp":{exp}}}"#).as_bytes());
        format!("{h}.{p}.sig")
    }

    #[test]
    fn cross_platform_userdata_and_windows_fallback_rules() {
        assert_eq!(
            resolve_macos_user_data_dir(Path::new("/Users/alice")),
            PathBuf::from("/Users/alice/Library/Application Support/Grok Bot")
        );
        assert_eq!(
            resolve_linux_user_data_dir(Some(Path::new("/custom/xdg")), Some(Path::new("/home/a"))),
            Some(PathBuf::from("/custom/xdg/Grok Bot"))
        );
        assert_eq!(
            resolve_linux_user_data_dir(None, Some(Path::new("/home/a"))),
            Some(PathBuf::from("/home/a/.config/Grok Bot"))
        );

        let win_appdata = temp_test_dir("win-appdata");
        // Neither directory exists -> canonical Grok Bot
        assert_eq!(
            resolve_windows_user_data_dir(&win_appdata),
            win_appdata.join("Grok Bot")
        );
        // Legacy Sand exists without .grokbot-user-data-v1 -> fallback to Sand
        std::fs::create_dir_all(win_appdata.join("Sand")).expect("mkdir Sand");
        std::fs::create_dir_all(win_appdata.join("Grok Bot")).expect("mkdir Grok Bot");
        assert_eq!(
            resolve_windows_user_data_dir(&win_appdata),
            win_appdata.join("Sand")
        );
        // Marker present -> canonical Grok Bot
        std::fs::write(
            win_appdata.join("Grok Bot").join(GROKBOT_USER_DATA_MARKER),
            r#"{"version":1}"#,
        )
        .expect("write marker");
        assert_eq!(
            resolve_windows_user_data_dir(&win_appdata),
            win_appdata.join("Grok Bot")
        );
        let _ = std::fs::remove_dir_all(win_appdata);
    }

    #[test]
    fn version_detection_reads_info_plist_and_package_json_and_falls_back() {
        let dir = temp_test_dir("ver");
        let plist = dir.join("Info.plist");
        std::fs::write(
            &plist,
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>Grok Bot</string>
  <key>CFBundleShortVersionString</key><string>1.9.4</string>
</dict></plist>"#,
        )
        .expect("write plist");
        assert_eq!(
            detect_grok_bot_version_from_paths(std::slice::from_ref(&plist), &[]),
            Some("1.9.4".to_owned())
        );

        let res_dir = dir.join("Resources");
        std::fs::create_dir_all(res_dir.join("app")).expect("mkdir app");
        std::fs::write(
            res_dir.join("app").join("package.json"),
            r#"{"name":"sand","version":"2.0.1"}"#,
        )
        .expect("write pkg");
        assert_eq!(
            detect_grok_bot_version_from_paths(&[], &[res_dir]),
            Some("2.0.1".to_owned())
        );

        // Synthetic app.asar archive version extraction
        let asar_res_dir = dir.join("AsarResources");
        std::fs::create_dir_all(&asar_res_dir).expect("mkdir asar res");
        let pkg_body = br#"{"name":"sand","version":"1.9.8"}"#;
        let index_json = serde_json::json!({
            "files": {
                "package.json": {
                    "offset": "0",
                    "size": pkg_body.len()
                }
            }
        })
        .to_string();
        let json_bytes = index_json.as_bytes();
        let json_len = u32::try_from(json_bytes.len()).expect("u32");
        let header_size = 8u32 + json_len;
        let mut asar_bytes = Vec::new();
        asar_bytes.extend_from_slice(&4u32.to_le_bytes());
        asar_bytes.extend_from_slice(&header_size.to_le_bytes());
        asar_bytes.extend_from_slice(&(header_size - 4).to_le_bytes());
        asar_bytes.extend_from_slice(&json_len.to_le_bytes());
        asar_bytes.extend_from_slice(json_bytes);
        asar_bytes.extend_from_slice(pkg_body);
        std::fs::write(asar_res_dir.join("app.asar"), &asar_bytes).expect("write asar");
        assert_eq!(
            detect_grok_bot_version_from_paths(&[], &[asar_res_dir]),
            Some("1.9.8".to_owned())
        );

        assert_eq!(detect_grok_bot_version_from_paths(&[], &[]), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn has_desktop_sign_in_configured_is_pure_file_check() {
        let dir = temp_test_dir("probe");
        assert!(!has_desktop_sign_in_configured(Some(&dir)));

        // Version != 1 rejected
        std::fs::write(
            dir.join(SAND_SECRETS_FILE_NAME),
            r#"{"version":2,"cursor-access-token":"abc"}"#,
        )
        .expect("write v2");
        assert!(!has_desktop_sign_in_configured(Some(&dir)));

        // plaintext:v1: rejected
        std::fs::write(
            dir.join(SAND_SECRETS_FILE_NAME),
            r#"{"version":1,"cursor-access-token":"plaintext:v1:secret"}"#,
        )
        .expect("write plaintext");
        assert!(!has_desktop_sign_in_configured(Some(&dir)));

        // Active account with non-empty ciphertext accepted without touching OS keychain
        let scope = "a".repeat(64);
        let accounts_json = serde_json::json!({
            "active": scope,
            "accounts": {
                scope: {
                    "cursor-access-token": "dGVzdC1jaXBoZXJ0ZXh0",
                }
            }
        })
        .to_string();
        std::fs::write(
            dir.join(SAND_SECRETS_FILE_NAME),
            serde_json::json!({
                "version": 1,
                "cursor-accounts": accounts_json,
            })
            .to_string(),
        )
        .expect("write active");
        assert!(has_desktop_sign_in_configured(Some(&dir)));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn dpop_v1_refresh_token_parser_distinguishes_hardware_p256_and_plain() {
        assert_eq!(
            parse_refresh_token("rt_plain_123").expect("plain"),
            ParsedRefreshToken::Plain("rt_plain_123".to_owned())
        );

        let hw_payload = URL_SAFE_NO_PAD.encode(
            br#"{"refreshToken":"rt_hw_secret","dpopKey":{"kind":"hardware-p256","v":1,"provider":"darwin-se","keyId":"kid-1"}}"#,
        );
        let parsed_hw = parse_refresh_token(&format!("dpop:v1:{hw_payload}")).expect("hw");
        assert_eq!(
            parsed_hw,
            ParsedRefreshToken::HardwareP256 {
                refresh_token: "rt_hw_secret".to_owned(),
                provider: Some("darwin-se".to_owned()),
                key_id: Some("kid-1".to_owned()),
            }
        );
        // Debug redacts refresh_token
        assert!(!format!("{parsed_hw:?}").contains("rt_hw_secret"));

        let sw_payload = URL_SAFE_NO_PAD.encode(
            br#"{"refreshToken":"rt_sw","dpopKey":{"kind":"webcrypto-p256","privateKeyD":"abc"}}"#,
        );
        assert_eq!(
            parse_refresh_token(&format!("dpop:v1:{sw_payload}")).expect("sw"),
            ParsedRefreshToken::OtherDpop {
                refresh_token: "rt_sw".to_owned(),
                kind: "webcrypto-p256".to_owned(),
            }
        );
    }

    #[test]
    fn decrypts_macos_linux_and_windows_sand_secrets_with_scoped_and_dpop_slots() {
        let dir = temp_test_dir("decrypt");
        let jwt = make_jwt("auth0|user42", "user42@example.com", 1_950_000_000);
        let scope = account_scope_of_token(&jwt);

        // 1. macOS AES-128-CBC (iter=1003)
        let mac_key_bytes = pbkdf2_hmac_sha1_array::<16>(
            b"mac-keychain-secret",
            OSCRYPT_PBKDF2_SALT,
            OSCRYPT_MACOS_ITERATIONS,
        )
        .expect("mac key");
        let enc_mac = |pt: &str| -> String {
            STANDARD.encode(encrypt_oscrypt_aes128_cbc(
                b"v10",
                &mac_key_bytes,
                pt.as_bytes(),
            ))
        };

        let hw_dpop = format!(
            "dpop:v1:{}",
            URL_SAFE_NO_PAD.encode(
                br#"{"refreshToken":"rt_inner","dpopKey":{"kind":"hardware-p256","provider":"se","keyId":"k1"}}"#
            )
        );
        let accounts_str = serde_json::json!({
            "active": scope,
            "accounts": {
                &scope: {
                    "cursor-access-token": format!("scoped:v1:{scope}:{}", enc_mac(&jwt)),
                    "cursor-refresh-token": enc_mac(&hw_dpop),
                    "cursor-selected-team-id": enc_mac("7788"),
                    "cursor-account-profile": enc_mac(r#"{"email":"profile@example.com","name":"Ada"}"#),
                }
            }
        })
        .to_string();

        std::fs::write(
            dir.join(SAND_SECRETS_FILE_NAME),
            serde_json::json!({
                "version": 1,
                "cursor-machine-id": enc_mac("11111111-2222-4333-8444-555555555555"),
                "cursor-accounts": accounts_str,
            })
            .to_string(),
        )
        .expect("write mac secrets");

        let mac_key = DesktopSafeStorageKey::MacOsAes128(mac_key_bytes);
        let creds = read_desktop_credentials_with_key(&dir, &mac_key).expect("decrypt mac");
        assert_eq!(creds.account_scope, scope);
        assert_eq!(creds.access_token, jwt);
        assert_eq!(creds.team_id, Some(7788));
        assert_eq!(creds.machine_id, "11111111-2222-4333-8444-555555555555");
        assert_eq!(creds.profile.email.as_deref(), Some("profile@example.com"));
        assert_eq!(creds.profile.name.as_deref(), Some("Ada"));
        assert!(matches!(
            creds.parsed_refresh_token,
            Some(ParsedRefreshToken::HardwareP256 { .. })
        ));

        // 2. Linux v11 keyring + v10 peanuts fallback
        let peanuts = pbkdf2_hmac_sha1_array::<16>(
            OSCRYPT_LINUX_PEANUTS_PASSWORD,
            OSCRYPT_PBKDF2_SALT,
            OSCRYPT_LINUX_ITERATIONS,
        )
        .expect("peanuts");
        let linux_secret = pbkdf2_hmac_sha1_array::<16>(
            b"gnome-keyring-secret",
            OSCRYPT_PBKDF2_SALT,
            OSCRYPT_LINUX_ITERATIONS,
        )
        .expect("linux secret");
        let linux_key = DesktopSafeStorageKey::LinuxAes128 {
            peanuts_key: peanuts,
            keyring_key: Some(linux_secret),
        };
        let v11_b64 = STANDARD.encode(encrypt_oscrypt_aes128_cbc(
            b"v11",
            &linux_secret,
            b"tok-v11",
        ));
        let v10_b64 = STANDARD.encode(encrypt_oscrypt_aes128_cbc(b"v10", &peanuts, b"tok-v10"));
        assert_eq!(
            linux_key.decrypt_base64_string(&v11_b64).expect("v11"),
            "tok-v11"
        );
        assert_eq!(
            linux_key.decrypt_base64_string(&v10_b64).expect("v10"),
            "tok-v10"
        );

        // 3. Windows Local State DPAPI prefix extraction + AES-256-GCM "v10"
        let mut dpapi_prefixed = b"DPAPI".to_vec();
        dpapi_prefixed.extend_from_slice(&[0xAA; 48]);
        std::fs::write(
            dir.join("Local State"),
            serde_json::json!({
                "os_crypt": {
                    "encrypted_key": STANDARD.encode(&dpapi_prefixed)
                }
            })
            .to_string(),
        )
        .expect("write Local State");
        assert_eq!(
            extract_windows_dpapi_blob_from_local_state(&dir).expect("dpapi blob"),
            vec![0xAA; 48]
        );
        let win_key = DesktopSafeStorageKey::WindowsAes256Gcm([0x42; 32]);
        let win_b64 = STANDARD.encode(encrypt_oscrypt_aes256_gcm(
            &[0x42; 32],
            &[0x11; 12],
            b"win-cursor-token",
        ));
        assert_eq!(
            win_key.decrypt_base64_string(&win_b64).expect("win gcm"),
            "win-cursor-token"
        );

        let _ = std::fs::remove_dir_all(dir);
    }
}
