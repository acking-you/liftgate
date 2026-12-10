//! Saved outbound proxies (`proxies.json`): which one is the default, edits that keep stored
//! credentials, and the seed from the single `agy_proxy` setting of earlier versions. Changes are
//! saved by `liftgate-provider-registry`, under the lock it shares with other processes.
//!
//! No async runtime, HTTP client or subprocess.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use liftgate_state_file::{StateFileError, read_json_strict};
use liftgate_types::config::{ProxyId, ProxyUrl};
use liftgate_types::error::MaskedPassword;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// File name inside the Liftgate state directory (`~/.liftgate/proxies.json`).
pub const PROXIES_FILE: &str = "proxies.json";

/// Most proxies `proxies.json` keeps.
pub const MAX_PROXIES: usize = 64;

/// Longest proxy name kept, in characters.
pub const MAX_PROXY_NAME_CHARS: usize = 64;

/// Longest ID made from a name, so that a `-N` suffix still fits the ID limit.
const MAX_ID_STEM_BYTES: usize = 48;

#[derive(Debug, Error)]
pub enum ProxyRegistryError {
    #[error("at most {MAX_PROXIES} proxies can be saved")]
    Full,

    #[error("no saved proxy `{id}`")]
    Unknown { id: ProxyId },

    #[error("a saved proxy is already called `{id}`")]
    Exists { id: ProxyId },

    #[error("proxy `{id}` is used by {}", instances.join(", "))]
    InUse { id: ProxyId, instances: Vec<String> },

    #[error(transparent)]
    MaskedPassword(#[from] MaskedPassword),

    #[error(transparent)]
    StateFile(#[from] StateFileError),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyEntry {
    pub id: ProxyId,
    #[serde(default)]
    pub name: String,
    pub url: ProxyUrl,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// A saved proxy as the API shows it: the password in its address is masked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ProxyView {
    pub id: ProxyId,
    pub name: String,
    pub url: String,
    pub has_credentials: bool,
    pub is_default: bool,
}

/// `~/.liftgate/proxies.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyRegistryConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    default_proxy_id: Option<ProxyId>,
    #[serde(default)]
    proxies: Vec<ProxyEntry>,
    #[serde(flatten)]
    extra: BTreeMap<String, serde_json::Value>,
}

impl ProxyRegistryConfig {
    /// The registry before `proxies.json` exists: the `agy_proxy` setting of earlier versions, if
    /// any, saved and made the default.
    pub fn from_legacy(legacy: Option<ProxyUrl>) -> Result<Self, ProxyRegistryError> {
        let mut cfg = Self::default();
        cfg.set_default_url(legacy)?;
        Ok(cfg)
    }

    /// Reads `path`, or seeds from `legacy` when it does not exist. A file that does not parse
    /// is an error and is never replaced.
    pub fn load(path: &Path, legacy: Option<ProxyUrl>) -> Result<Self, ProxyRegistryError> {
        match read_json_strict::<Self>(path)? {
            Some(cfg) => Ok(cfg.normalized()),
            None => Self::from_legacy(legacy),
        }
    }

    /// Drops repeated IDs and entries past [`MAX_PROXIES`], and a default that names no entry.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        let mut seen = HashSet::with_capacity(self.proxies.len());
        self.proxies.retain(|p| seen.insert(p.id.clone()));
        self.proxies.truncate(MAX_PROXIES);
        for entry in &mut self.proxies {
            entry.name = clean_name(&entry.name, &entry.url);
        }
        if self
            .default_proxy_id
            .as_ref()
            .is_some_and(|id| self.get(id).is_none())
        {
            self.default_proxy_id = None;
        }
        self
    }

    #[must_use]
    pub fn get(&self, id: &ProxyId) -> Option<&ProxyEntry> {
        self.proxies.iter().find(|p| &p.id == id)
    }

    #[must_use]
    pub fn default_id(&self) -> Option<&ProxyId> {
        self.default_proxy_id.as_ref()
    }

    #[must_use]
    pub fn default_url(&self) -> Option<&ProxyUrl> {
        self.default_id()
            .and_then(|id| self.get(id))
            .map(|e| &e.url)
    }

    #[must_use]
    pub fn views(&self) -> Vec<ProxyView> {
        self.proxies
            .iter()
            .map(|entry| ProxyView {
                id: entry.id.clone(),
                name: entry.name.clone(),
                url: entry.url.redacted_display().into_owned(),
                has_credentials: entry.url.has_credentials(),
                is_default: self.default_proxy_id.as_ref() == Some(&entry.id),
            })
            .collect()
    }

    /// Saves a new proxy under `id`, or under an ID made from `name` when `id` is `None`.
    pub fn create(
        &mut self,
        id: Option<ProxyId>,
        name: &str,
        url: ProxyUrl,
    ) -> Result<ProxyId, ProxyRegistryError> {
        if self.proxies.len() >= MAX_PROXIES {
            return Err(ProxyRegistryError::Full);
        }
        let id = match id {
            Some(id) if self.get(&id).is_some() => return Err(ProxyRegistryError::Exists { id }),
            Some(id) => id,
            None => self.free_id(name).ok_or(ProxyRegistryError::Full)?,
        };
        self.proxies.push(ProxyEntry {
            id: id.clone(),
            name: clean_name(name, &url),
            url,
            extra: BTreeMap::new(),
        });
        Ok(id)
    }

    /// Renames proxy `id` and/or changes its address ([`ProxyUrl::edited_to`]: a password left
    /// masked stays for the same endpoint only).
    pub fn update(
        &mut self,
        id: &ProxyId,
        name: Option<&str>,
        url: Option<ProxyUrl>,
    ) -> Result<(), ProxyRegistryError> {
        let entry = self
            .proxies
            .iter_mut()
            .find(|p| &p.id == id)
            .ok_or_else(|| ProxyRegistryError::Unknown { id: id.clone() })?;
        if let Some(url) = url {
            entry.url = entry.url.edited_to(url)?;
        }
        if let Some(name) = name {
            entry.name = clean_name(name, &entry.url);
        }
        Ok(())
    }

    /// Deletes proxy `id`; when it was the default, there is none afterwards.
    pub fn remove(&mut self, id: &ProxyId) -> Result<(), ProxyRegistryError> {
        let before = self.proxies.len();
        self.proxies.retain(|p| &p.id != id);
        if self.proxies.len() == before {
            return Err(ProxyRegistryError::Unknown { id: id.clone() });
        }
        if self.default_proxy_id.as_ref() == Some(id) {
            self.default_proxy_id = None;
        }
        Ok(())
    }

    /// Makes proxy `id` the default, or leaves no default (`None`: instances that follow it
    /// connect directly).
    pub fn set_default(&mut self, id: Option<&ProxyId>) -> Result<(), ProxyRegistryError> {
        if let Some(id) = id
            && self.get(id).is_none()
        {
            return Err(ProxyRegistryError::Unknown { id: id.clone() });
        }
        self.default_proxy_id = id.cloned();
        Ok(())
    }

    /// Makes the saved proxy with address `url` (or its masked address) the default, saving one
    /// first when none has it (`lg proxy <url>`, `PUT /api/settings/proxy`). `None` leaves no
    /// default and keeps every saved proxy.
    pub fn set_default_url(&mut self, url: Option<ProxyUrl>) -> Result<(), ProxyRegistryError> {
        let id = match url {
            None => None,
            Some(url) => Some(
                match self
                    .proxies
                    .iter()
                    .find(|p| p.url.edited_to(url.clone()).is_ok_and(|same| same == p.url))
                {
                    Some(entry) => entry.id.clone(),
                    None => self.create(None, "", url)?,
                },
            ),
        };
        self.default_proxy_id = id;
        Ok(())
    }

    /// The first free ID of `stem`, `stem-2`, `stem-3`, … where `stem` is `name` as a slug
    /// (`proxy` when that is empty or not a valid ID).
    fn free_id(&self, name: &str) -> Option<ProxyId> {
        let stem = Some(slug(name))
            .filter(|s| ProxyId::try_new(s).is_ok())
            .unwrap_or_else(|| "proxy".to_owned());
        (1..=MAX_PROXIES + 1)
            .map(|n| match n {
                1 => stem.clone(),
                n => format!("{stem}-{n}"),
            })
            .filter_map(|candidate| ProxyId::try_new(candidate).ok())
            .find(|id| self.get(id).is_none())
    }
}

/// `raw` trimmed to [`MAX_PROXY_NAME_CHARS`], or the proxy's `host:port` when that is empty.
fn clean_name(raw: &str, url: &ProxyUrl) -> String {
    let name: String = raw.trim().chars().take(MAX_PROXY_NAME_CHARS).collect();
    if !name.is_empty() {
        return name;
    }
    let after_scheme = url
        .as_str()
        .split_once("://")
        .map_or(url.as_str(), |(_, rest)| rest);
    let host = after_scheme
        .rsplit_once('@')
        .map_or(after_scheme, |(_, host)| host);
    host.trim_end_matches('/').to_owned()
}

/// Lowercase ASCII letters and digits of `name`, other runs joined by `-`.
fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if out.len() >= MAX_ID_STEM_BYTES {
            break;
        }
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_end_matches('-').to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(raw: &str) -> ProxyUrl {
        ProxyUrl::try_new(raw).expect("test URLs parse")
    }

    #[test]
    fn saved_proxies_keep_credentials_and_one_default() {
        let legacy = url("http://user:secret@127.0.0.1:7890");
        let mut cfg = ProxyRegistryConfig::from_legacy(Some(legacy.clone())).expect("empty list");
        let seeded = cfg
            .default_id()
            .cloned()
            .expect("legacy proxy is the default");
        assert_eq!(seeded.as_str(), "proxy");
        let view = &cfg.views()[0];
        assert_eq!(view.url, "http://user:***@127.0.0.1:7890");
        assert_eq!(view.name, "127.0.0.1:7890");
        assert!(view.has_credentials && view.is_default);

        // A form sends the masked address back with a new name: the password stays.
        cfg.update(
            &seeded,
            Some("Clash"),
            Some(url("http://user:***@127.0.0.1:7890")),
        )
        .expect("known id");
        assert_eq!(cfg.default_url(), Some(&legacy));
        // Another endpoint needs the password typed again; until then nothing changes.
        assert!(matches!(
            cfg.update(&seeded, None, Some(url("http://user:***@127.0.0.1:7891"))),
            Err(ProxyRegistryError::MaskedPassword(_))
        ));
        assert_eq!(cfg.default_url(), Some(&legacy));
        // The masked address picks the saved proxy, without saving `***` as a password.
        cfg.set_default_url(Some(url("http://user:***@127.0.0.1:7890")))
            .expect("saved already");
        assert_eq!(cfg.views().len(), 1);

        // IDs come from names; an ID in use is refused.
        let hk = cfg
            .create(None, "HK Edge", url("socks5://10.0.0.2:1080"))
            .expect("room left");
        assert_eq!(hk.as_str(), "hk-edge");
        assert!(matches!(
            cfg.create(Some(hk.clone()), "again", url("7891")),
            Err(ProxyRegistryError::Exists { .. })
        ));
        assert_eq!(
            cfg.create(None, "HK Edge", url("7892"))
                .expect("room left")
                .as_str(),
            "hk-edge-2"
        );

        // `lg proxy <url>` picks the saved proxy with that address.
        cfg.set_default_url(Some(url("socks5://10.0.0.2:1080")))
            .expect("saved already");
        assert_eq!(cfg.default_id(), Some(&hk));
        cfg.remove(&hk).expect("known id");
        assert_eq!(cfg.default_id(), None);
        assert_eq!(cfg.views().len(), 2);
    }

    #[test]
    fn unreadable_file_is_reported_and_kept() {
        let dir = std::env::temp_dir().join(format!("lg-proxies-{}", uuid::Uuid::new_v4()));
        let path = dir.join(PROXIES_FILE);
        std::fs::create_dir_all(&dir).expect("writable temp dir");
        let mut cfg = ProxyRegistryConfig::default();
        let id = cfg.create(None, "Local", url("10801")).expect("room left");
        cfg.set_default(Some(&id)).expect("known id");
        std::fs::write(&path, serde_json::to_vec(&cfg).expect("serializable")).expect("writable");
        let loaded = ProxyRegistryConfig::load(&path, None).expect("valid file");
        assert_eq!(loaded.default_url(), Some(&url("http://127.0.0.1:10801")));

        std::fs::write(&path, b"{ corrupt").expect("writable temp dir");
        assert!(ProxyRegistryConfig::load(&path, Some(url("7890"))).is_err());
        assert_eq!(
            std::fs::read(&path).expect("still there"),
            b"{ corrupt".to_vec()
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
