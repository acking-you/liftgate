//! Grok Bot.app's own sign-in: where the app keeps `sand-secrets.json`, which account in it is
//! active, and the installed app's version.

use std::collections::HashMap;
use std::fs::File;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Deserializer};

use crate::cache::GrokBotAuthSession;
use crate::error::GrokBotAuthError;
use crate::safe_storage::{self, OpenError, SafeStorageKey};
use crate::vault::{account_scope, claims, hex_sha256, machine_id_for_scope};

/// The file Grok Bot.app keeps its sign-in in, inside its data directory.
pub(crate) const SECRETS_FILE: &str = "sand-secrets.json";
const MAX_SECRETS_BYTES: u64 = 1024 * 1024;
/// Grok Bot.app's own variable for its data directory.
const USER_DATA_ENV: &str = "SAND_USER_DATA_DIR";
const DEFAULT_CLIENT_VERSION: &str = "1.9.0";

/// The directory Grok Bot.app keeps its data in: `override_dir`, else `$SAND_USER_DATA_DIR`,
/// else the platform's default. Blocking on Windows, which checks for a moved directory.
pub(crate) fn user_data_dir(override_dir: Option<&Path>) -> Option<PathBuf> {
    if let Some(dir) = override_dir.filter(|dir| !dir.as_os_str().is_empty()) {
        return Some(dir.to_path_buf());
    }
    if let Some(dir) = std::env::var_os(USER_DATA_ENV).filter(|dir| !dir.is_empty()) {
        return Some(dir.into());
    }
    default_user_data_dir()
}

#[cfg(not(windows))]
fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
}

#[cfg(target_os = "macos")]
fn default_user_data_dir() -> Option<PathBuf> {
    Some(home()?.join("Library/Application Support/Grok Bot"))
}

#[cfg(windows)]
fn default_user_data_dir() -> Option<PathBuf> {
    let appdata = PathBuf::from(std::env::var_os("APPDATA").filter(|dir| !dir.is_empty())?);
    let current = appdata.join("Grok Bot");
    let legacy = appdata.join("Sand");
    // Grok Bot.app moved its data out of `Sand` and marks the move with this file.
    let moved = current.join(".grokbot-user-data-v1").is_file()
        || !legacy.exists()
        || (current.join(SECRETS_FILE).is_file() && !legacy.join(SECRETS_FILE).is_file());
    Some(if moved { current } else { legacy })
}

#[cfg(not(any(windows, target_os = "macos")))]
fn default_user_data_dir() -> Option<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| Some(home()?.join(".config")))?;
    Some(config.join("Grok Bot"))
}

/// Whether Grok Bot.app holds a sign-in in `user_data_dir` (or its default directory): a typed,
/// size-bounded read of `sand-secrets.json` that never asks the OS key store. Blocking.
#[must_use]
pub fn has_desktop_sign_in(user_data_dir: Option<&Path>) -> bool {
    self::user_data_dir(user_data_dir).is_some_and(|dir| read_sealed(&dir).is_ok())
}

/// The client version requests report: the installed Grok Bot.app's on macOS (its
/// `CFBundleShortVersionString`), else 1.9.0. Read once.
#[must_use]
pub fn client_version() -> &'static str {
    static VERSION: OnceLock<String> = OnceLock::new();
    VERSION.get_or_init(|| installed_version().unwrap_or_else(|| DEFAULT_CLIENT_VERSION.to_owned()))
}

#[cfg(target_os = "macos")]
fn installed_version() -> Option<String> {
    const PLIST: &str = "Grok Bot.app/Contents/Info.plist";
    let system = Path::new("/Applications").join(PLIST);
    let user = home().map(|home| home.join("Applications").join(PLIST));
    std::iter::once(system)
        .chain(user)
        .find_map(|plist| bundle_version(&plist))
}

#[cfg(not(target_os = "macos"))]
fn installed_version() -> Option<String> {
    None
}

#[cfg(target_os = "macos")]
fn bundle_version(plist: &Path) -> Option<String> {
    let mut xml = String::new();
    File::open(plist)
        .ok()?
        .take(64 * 1024)
        .read_to_string(&mut xml)
        .ok()?;
    let (_, rest) = xml.split_once("<key>CFBundleShortVersionString</key>")?;
    let (_, rest) = rest.split_once("<string>")?;
    let (version, _) = rest.split_once("</string>")?;
    let version = version.trim();
    let plain = version
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b".-+".contains(&b));
    (plain && !version.is_empty() && version.len() <= 32).then(|| version.to_owned())
}

/// `sand-secrets.json` (version 1). Slots hold `safeStorage`-sealed values in base64, some
/// prefixed `scoped:v1:<account scope>:`. Any slot that is not a string is ignored, so one odd
/// slot never hides the sign-in.
#[derive(Deserialize)]
struct SecretsFile {
    #[serde(default)]
    version: serde_json::Value,
    #[serde(
        default,
        rename = "cursor-access-token",
        deserialize_with = "string_slot"
    )]
    access_token: Option<String>,
    #[serde(
        default,
        rename = "cursor-selected-team-id",
        deserialize_with = "string_slot"
    )]
    team_id: Option<String>,
    #[serde(
        default,
        rename = "cursor-machine-id",
        deserialize_with = "string_slot"
    )]
    machine_id: Option<String>,
    /// The saved accounts, as JSON in a string.
    #[serde(default, rename = "cursor-accounts", deserialize_with = "string_slot")]
    accounts: Option<String>,
}

#[derive(Deserialize)]
struct Accounts {
    #[serde(default)]
    active: Option<String>,
    #[serde(default)]
    accounts: HashMap<String, AccountSlots>,
}

#[derive(Deserialize)]
struct AccountSlots {
    #[serde(
        default,
        rename = "cursor-access-token",
        deserialize_with = "string_slot"
    )]
    access_token: Option<String>,
    #[serde(
        default,
        rename = "cursor-selected-team-id",
        deserialize_with = "string_slot"
    )]
    team_id: Option<String>,
    #[serde(
        default,
        rename = "cursor-account-profile",
        deserialize_with = "string_slot"
    )]
    profile: Option<String>,
}

fn string_slot<'de, D: Deserializer<'de>>(de: D) -> Result<Option<String>, D::Error> {
    Ok(match serde_json::Value::deserialize(de)? {
        serde_json::Value::String(slot) => Some(slot),
        _ => None,
    })
}

/// A slot's account scope and sealed value; `None` for an empty or `plaintext:v1:` slot.
fn slot_parts(slot: &str) -> Option<(Option<&str>, Vec<u8>)> {
    let slot = slot.trim();
    if slot.is_empty() || slot.starts_with("plaintext:v1:") {
        return None;
    }
    let (scope, encoded) = match slot.strip_prefix("scoped:v1:") {
        Some(rest) => {
            let (scope, encoded) = rest.split_once(':')?;
            (Some(scope), encoded)
        }
        None => (None, slot),
    };
    Some((scope, STANDARD.decode(encoded).ok()?))
}

/// The active sign-in in `sand-secrets.json`, still sealed.
pub(crate) struct SealedSignIn {
    path: PathBuf,
    /// The active account's scope, when the file names one.
    scope: Option<String>,
    access_token: Vec<u8>,
    team_id: Option<Vec<u8>>,
    machine_id: Option<Vec<u8>>,
    profile: Option<Profile>,
    /// The app's `machineid` file, when there is one.
    machine_file: Option<String>,
}

enum Profile {
    Plain(String),
    Sealed(Vec<u8>),
}

/// Grok Bot.app's sign-in, opened.
pub(crate) struct DesktopSignIn {
    pub(crate) session: GrokBotAuthSession,
    /// The access token's `exp`, in Unix milliseconds.
    pub(crate) expires_at_ms: Option<u64>,
}

/// Reads the active sign-in in `dir`'s `sand-secrets.json`: the active account's slots, else
/// the top-level ones. Blocking.
pub(crate) fn read_sealed(dir: &Path) -> Result<SealedSignIn, GrokBotAuthError> {
    let path = dir.join(SECRETS_FILE);
    let signed_out = || GrokBotAuthError::DesktopSignedOut { path: path.clone() };
    let file = liftgate_state_file::read_json_bounded::<SecretsFile>(&path, MAX_SECRETS_BYTES)
        .map_err(|source| GrokBotAuthError::DesktopFile {
            source: Arc::new(source),
        })?
        .ok_or_else(signed_out)?;
    if file.version.as_i64() != Some(1) {
        return Err(GrokBotAuthError::DesktopSecretsMalformed {
            path,
            reason: "unsupported `sand-secrets.json` version",
        });
    }
    let active = file
        .accounts
        .as_deref()
        .and_then(|json| serde_json::from_str::<Accounts>(json).ok())
        .and_then(|mut accounts| {
            let scope = accounts.active.filter(|scope| !scope.is_empty())?;
            let slots = accounts.accounts.remove(&scope)?;
            Some((scope, slots))
        });
    let (scope, access_slot, team_slot, profile_slot) = match active {
        Some((scope, slots)) => (
            Some(scope),
            slots.access_token.or(file.access_token),
            slots.team_id.or(file.team_id),
            slots.profile,
        ),
        None => (None, file.access_token, file.team_id, None),
    };
    let (access_scope, access_token) = access_slot
        .as_deref()
        .and_then(slot_parts)
        .ok_or_else(signed_out)?;
    let scope = scope.or_else(|| access_scope.map(str::to_owned));
    // A top-level team slot scoped to another account is not this account's team.
    let team_id = team_slot
        .as_deref()
        .and_then(slot_parts)
        .filter(|(team_scope, _)| team_scope.is_none() || *team_scope == scope.as_deref())
        .map(|(_, sealed)| sealed);
    let profile = profile_slot.and_then(|slot| {
        let slot = slot.trim();
        if slot.starts_with('{') {
            Some(Profile::Plain(slot.to_owned()))
        } else {
            slot_parts(slot).map(|(_, sealed)| Profile::Sealed(sealed))
        }
    });
    Ok(SealedSignIn {
        scope,
        access_token,
        team_id,
        machine_id: file
            .machine_id
            .as_deref()
            .and_then(slot_parts)
            .map(|(_, sealed)| sealed),
        profile,
        machine_file: read_machine_file(dir),
        path,
    })
}

fn read_machine_file(dir: &Path) -> Option<String> {
    let mut id = String::new();
    File::open(dir.join("machineid"))
        .ok()?
        .take(256)
        .read_to_string(&mut id)
        .ok()?;
    let id = id.trim();
    (!id.is_empty() && id.len() <= 128).then(|| id.to_owned())
}

#[derive(Deserialize)]
struct AccountProfile {
    #[serde(default)]
    email: Option<String>,
}

impl SealedSignIn {
    /// Whether opening this sign-in needs the key the OS keeps.
    pub(crate) fn needs_key(&self) -> bool {
        safe_storage::needs_key(&self.access_token)
    }

    /// Opens the sign-in with `key`. Only the access token must open; the team, machine
    /// identifier and email are read when they can be.
    pub(crate) fn open(&self, key: Option<&SafeStorageKey>) -> Result<DesktopSignIn, OpenError> {
        let text = |sealed: &[u8]| {
            safe_storage::open(sealed, key)
                .ok()
                .and_then(|plain| String::from_utf8(plain).ok())
                .map(|text| text.trim().to_owned())
                .filter(|text| !text.is_empty())
        };
        let access_token = String::from_utf8(safe_storage::open(&self.access_token, key)?)
            .map_err(|_| OpenError::Failed)?
            .trim()
            .to_owned();
        if access_token.is_empty()
            || access_token
                .bytes()
                .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
        {
            return Err(OpenError::Failed);
        }
        let claims = claims(&access_token);
        let email = match &self.profile {
            Some(Profile::Plain(json)) => Some(json.clone()),
            Some(Profile::Sealed(sealed)) => text(sealed),
            None => None,
        }
        .and_then(|json| serde_json::from_str::<AccountProfile>(&json).ok())
        .and_then(|profile| profile.email)
        .map(|email| email.trim().to_owned())
        .filter(|email| !email.is_empty())
        .or(claims.email);
        let machine_id = self
            .machine_id
            .as_deref()
            .and_then(text)
            .filter(|id| id.len() <= 128)
            .or_else(|| self.machine_file.clone())
            .unwrap_or_else(|| {
                let scope = self
                    .scope
                    .clone()
                    .or_else(|| account_scope(&access_token))
                    .unwrap_or_else(|| hex_sha256(access_token.as_bytes()));
                machine_id_for_scope(&scope)
            });
        let team_id = self
            .team_id
            .as_deref()
            .and_then(text)
            .and_then(|team| team.parse::<i64>().ok())
            .filter(|team| *team > 0);
        Ok(DesktopSignIn {
            session: GrokBotAuthSession {
                access_token,
                team_id,
                machine_id,
                email,
            },
            expires_at_ms: claims.expires_at_ms,
        })
    }

    /// The error a failure to open this sign-in reports.
    pub(crate) fn open_error(&self, err: OpenError) -> GrokBotAuthError {
        let reason = match err {
            OpenError::Unsupported => "sealed in an unknown format",
            OpenError::NeedsKey => "the OS key is needed",
            OpenError::Failed => "the OS key does not open it",
        };
        GrokBotAuthError::DesktopSecretsMalformed {
            path: self.path.clone(),
            reason,
        }
    }
}

/// Runs blocking file or OS work off the async workers. A panic there resumes here.
pub(crate) async fn off_worker<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, GrokBotAuthError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(crate::cache::joined)
}
