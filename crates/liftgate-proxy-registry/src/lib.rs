//! Multi-proxy configuration model, credential-preserving mutations, legacy `agy_proxy`
//! migration, and owner-only (`0600`) persistence (`proxies.json`).
//!
//! This crate takes no async runtime, HTTP client, or subprocess dependency.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use liftgate_state_file::{
    StateFileError, read_json_lenient, read_json_strict, write_json_private,
};
use liftgate_types::config::{ProxyId, ProxyUrl};
use liftgate_types::error::ValidationError;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// File name inside the Liftgate state directory (`~/.liftgate/proxies.json`).
pub const PROXIES_FILE: &str = "proxies.json";

/// Maximum number of named proxy entries stored in [`ProxyRegistryConfig`].
pub const MAX_PROXIES: usize = 64;

/// Maximum display-name length in characters for a [`ProxyEntry`].
pub const MAX_PROXY_NAME_CHARS: usize = 128;

/// Maximum optional note length in characters for a [`ProxyEntry`].
pub const MAX_PROXY_NOTE_CHARS: usize = 512;

/// Typed failures of proxy registry validation and persistence.
#[derive(Debug, Error)]
pub enum ProxyRegistryError {
    #[error("proxy list limit of {max} entries reached")]
    ProxyLimit { max: usize },

    #[error("unknown proxy `{proxy_id}`")]
    UnknownProxy { proxy_id: String },

    #[error("proxy `{proxy_id}` requires a valid proxy URL")]
    MissingUrl { proxy_id: String },

    #[error("invalid proxy URL `{value}`")]
    InvalidUrl {
        value: String,
        #[source]
        source: ValidationError,
    },

    #[error(transparent)]
    StateFile(#[from] StateFileError),
}

/// Persisted definition of a single named outbound proxy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyEntry {
    pub id: ProxyId,
    #[serde(default)]
    pub name: String,
    pub url: ProxyUrl,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl ProxyEntry {
    /// Display label falling back to the entry's ID when `name` is empty.
    #[must_use]
    pub fn display_name(&self) -> &str {
        let trimmed = self.name.trim();
        if trimmed.is_empty() {
            self.id.as_str()
        } else {
            trimmed
        }
    }

    fn normalized(mut self) -> Self {
        self.name = truncate_trimmed(&self.name, MAX_PROXY_NAME_CHARS);
        if self.name.is_empty() {
            self.name = self.id.as_str().to_owned();
        }
        self.note = self
            .note
            .as_deref()
            .map(|n| truncate_trimmed(n, MAX_PROXY_NOTE_CHARS))
            .filter(|n| !n.is_empty());
        self
    }
}

/// Redacted wire representation of a [`ProxyEntry`] safe to return over HTTP and logs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyEntryView {
    pub id: String,
    pub name: String,
    pub url: String,
    pub has_credentials: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub is_default: bool,
}

/// Input payload for creating or updating a [`ProxyEntry`].
#[derive(Clone, Debug)]
pub struct ProxyUpsertInput {
    pub id: ProxyId,
    pub name: Option<String>,
    /// Raw proxy URL specification (`7890`, `127.0.0.1:7890`, `http://...`, `socks5://...`).
    /// When updating an existing entry, `None`, empty, or the existing entry's redacted URL
    /// preserves the stored [`ProxyUrl`] (including any embedded credentials).
    pub url: Option<String>,
    pub note: Option<String>,
}

/// Persisted multi-proxy registry configuration (`~/.liftgate/proxies.json`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyRegistryConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_proxy_id: Option<ProxyId>,
    #[serde(default)]
    pub proxies: Vec<ProxyEntry>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl ProxyRegistryConfig {
    /// Seeds a registry from an existing single `agy_proxy` setting when `proxies.json` does not exist yet.
    #[must_use]
    pub fn from_legacy_default(legacy: Option<ProxyUrl>) -> Self {
        let Some(url) = legacy else {
            return Self::default();
        };
        let id = ProxyId::default_id();
        Self {
            default_proxy_id: Some(id.clone()),
            proxies: vec![ProxyEntry {
                id,
                name: "Default".to_owned(),
                url,
                note: None,
                extra: BTreeMap::new(),
            }],
            extra: BTreeMap::new(),
        }
    }

    ///Strictly reads `proxies.json` at `path`, seeding from `legacy` when the file is absent.
    /// A present but unparsable file returns an error and is never overwritten.
    pub fn load_from_path_or_legacy(
        path: &Path,
        legacy: Option<ProxyUrl>,
    ) -> Result<Self, ProxyRegistryError> {
        match read_json_strict::<Self>(path)? {
            Some(cfg) => Ok(cfg.normalized()),
            None => Ok(Self::from_legacy_default(legacy)),
        }
    }

    /// Leniently reads `proxies.json` at `path` for read-only CLI helpers, falling back to `legacy`.
    #[must_use]
    pub fn load_lenient_or_legacy(path: &Path, legacy: Option<ProxyUrl>) -> Self {
        match read_json_lenient::<Self>(path) {
            Some(cfg) => cfg.normalized(),
            None if path.exists() => Self::from_legacy_default(legacy),
            None => Self::from_legacy_default(legacy),
        }
    }

    /// Atomically persists this configuration to `path` with owner-only (`0600`) permissions.
    pub fn save_to_path(&self, path: &Path) -> Result<(), ProxyRegistryError> {
        write_json_private(path, self)?;
        Ok(())
    }

    /// Deduplicates IDs, trims fields, bounds list length, and clears any dangling `default_proxy_id`.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        let mut seen = HashSet::with_capacity(self.proxies.len());
        let mut clean = Vec::with_capacity(self.proxies.len().min(MAX_PROXIES));
        for entry in self.proxies {
            if clean.len() >= MAX_PROXIES {
                break;
            }
            if seen.insert(entry.id.clone()) {
                clean.push(entry.normalized());
            }
        }
        self.proxies = clean;
        if let Some(ref def_id) = self.default_proxy_id
            && !self.proxies.iter().any(|p| &p.id == def_id)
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
    pub fn default_entry(&self) -> Option<&ProxyEntry> {
        self.default_proxy_id.as_ref().and_then(|id| self.get(id))
    }

    #[must_use]
    pub fn default_url(&self) -> Option<ProxyUrl> {
        self.default_entry().map(|e| e.url.clone())
    }

    /// Redacted views of every configured proxy in list order.
    #[must_use]
    pub fn views(&self) -> Vec<ProxyEntryView> {
        self.proxies
            .iter()
            .map(|entry| ProxyEntryView {
                id: entry.id.as_str().to_owned(),
                name: entry.display_name().to_owned(),
                url: entry.url.redacted_display().into_owned(),
                has_credentials: entry.url.has_credentials(),
                note: entry.note.clone(),
                is_default: self.default_proxy_id.as_ref() == Some(&entry.id),
            })
            .collect()
    }

    /// Inserts or updates a [`ProxyEntry`].
    ///
    /// Returns `Ok(false)` when `create_only` is `true` and `input.id` already exists.
    pub fn upsert(
        &mut self,
        input: ProxyUpsertInput,
        create_only: bool,
        set_default: Option<bool>,
    ) -> Result<bool, ProxyRegistryError> {
        let existing_idx = self.proxies.iter().position(|p| p.id == input.id);
        if create_only && existing_idx.is_some() {
            return Ok(false);
        }
        if existing_idx.is_none() && self.proxies.len() >= MAX_PROXIES {
            return Err(ProxyRegistryError::ProxyLimit { max: MAX_PROXIES });
        }

        let raw_url = input
            .url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        if let Some(idx) = existing_idx
            && let Some(existing) = self.proxies.get_mut(idx)
        {
            if let Some(raw) = raw_url {
                // Preserve stored credentials when the caller echoes back the redacted display URL.
                if !(existing.url.has_credentials() && existing.url.redacted_display() == raw) {
                    existing.url = ProxyUrl::try_new(raw).map_err(|source| {
                        ProxyRegistryError::InvalidUrl {
                            value: raw.to_owned(),
                            source,
                        }
                    })?;
                }
            }
            if let Some(name) = input.name {
                existing.name = truncate_trimmed(&name, MAX_PROXY_NAME_CHARS);
                if existing.name.is_empty() {
                    existing.name = existing.id.as_str().to_owned();
                }
            }
            if let Some(note) = input.note {
                let trimmed = truncate_trimmed(&note, MAX_PROXY_NOTE_CHARS);
                existing.note = (!trimmed.is_empty()).then_some(trimmed);
            }
        } else {
            let Some(raw) = raw_url else {
                return Err(ProxyRegistryError::MissingUrl {
                    proxy_id: input.id.as_str().to_owned(),
                });
            };
            let url = ProxyUrl::try_new(raw).map_err(|source| ProxyRegistryError::InvalidUrl {
                value: raw.to_owned(),
                source,
            })?;
            let name = input
                .name
                .as_deref()
                .map(|n| truncate_trimmed(n, MAX_PROXY_NAME_CHARS))
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| input.id.as_str().to_owned());
            let note = input
                .note
                .as_deref()
                .map(|n| truncate_trimmed(n, MAX_PROXY_NOTE_CHARS))
                .filter(|n| !n.is_empty());
            self.proxies.push(ProxyEntry {
                id: input.id.clone(),
                name,
                url,
                note,
                extra: BTreeMap::new(),
            });
        }

        match set_default {
            Some(true) => self.default_proxy_id = Some(input.id),
            Some(false) if self.default_proxy_id.as_ref() == Some(&input.id) => {
                self.default_proxy_id = None;
            }
            Some(false) | None => {}
        }
        Ok(true)
    }

    /// Removes `id` from `proxies` and clears `default_proxy_id` if it pointed to `id`.
    pub fn remove(&mut self, id: &ProxyId) -> bool {
        let before = self.proxies.len();
        self.proxies.retain(|p| &p.id != id);
        if self.default_proxy_id.as_ref() == Some(id) {
            self.default_proxy_id = None;
        }
        self.proxies.len() != before
    }

    /// Selects `id` as the default proxy, or clears the default proxy when `None`.
    pub fn set_default_id(&mut self, id: Option<&ProxyId>) -> Result<(), ProxyRegistryError> {
        match id {
            None => {
                self.default_proxy_id = None;
                Ok(())
            }
            Some(target) => {
                if self.get(target).is_none() {
                    return Err(ProxyRegistryError::UnknownProxy {
                        proxy_id: target.as_str().to_owned(),
                    });
                }
                self.default_proxy_id = Some(target.clone());
                Ok(())
            }
        }
    }

    /// Backwards-compatible single-URL default setter (`PUT /api/settings/proxy`, `lg proxy <url|off>`).
    ///
    /// - `None`: clears `default_proxy_id` while preserving all saved proxy entries.
    /// - `Some(url)`: selects an existing entry with the same `url`, or allocates a new entry
    ///   (`"default"`, `"proxy-2"`, …) and makes it the default.
    pub fn set_default_url(
        &mut self,
        url: Option<ProxyUrl>,
    ) -> Result<Option<ProxyId>, ProxyRegistryError> {
        let Some(url) = url else {
            self.default_proxy_id = None;
            return Ok(None);
        };
        if let Some(existing) = self.proxies.iter().find(|p| p.url == url) {
            let id = existing.id.clone();
            self.default_proxy_id = Some(id.clone());
            return Ok(Some(id));
        }
        if self.proxies.len() >= MAX_PROXIES {
            return Err(ProxyRegistryError::ProxyLimit { max: MAX_PROXIES });
        }
        let id = self.fresh_proxy_id()?;
        let name = if id.as_str() == ProxyId::DEFAULT_SLUG {
            "Default".to_owned()
        } else {
            id.as_str().to_owned()
        };
        self.proxies.push(ProxyEntry {
            id: id.clone(),
            name,
            url,
            note: None,
            extra: BTreeMap::new(),
        });
        self.default_proxy_id = Some(id.clone());
        Ok(Some(id))
    }

    fn fresh_proxy_id(&self) -> Result<ProxyId, ProxyRegistryError> {
        let default_cand = ProxyId::default_id();
        if self.get(&default_cand).is_none() {
            return Ok(default_cand);
        }
        for n in 2..=65_535_u32 {
            if let Ok(cand) = ProxyId::try_new(format!("proxy-{n}"))
                && self.get(&cand).is_none()
            {
                return Ok(cand);
            }
        }
        Err(ProxyRegistryError::ProxyLimit { max: MAX_PROXIES })
    }
}

fn truncate_trimmed(raw: &str, max_chars: usize) -> String {
    raw.trim().chars().take(max_chars).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_seed_upsert_redaction_and_default_selection() {
        let legacy = ProxyUrl::try_new("http://user:secret@127.0.0.1:7890").unwrap();
        let mut cfg = ProxyRegistryConfig::from_legacy_default(Some(legacy.clone()));
        assert_eq!(cfg.default_url(), Some(legacy.clone()));
        let views = cfg.views();
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].id, "default");
        assert_eq!(views[0].url, "http://user:***@127.0.0.1:7890");
        assert!(views[0].has_credentials);
        assert!(views[0].is_default);

        // Updating metadata with the redacted URL echoed back preserves embedded credentials.
        let updated = cfg
            .upsert(
                ProxyUpsertInput {
                    id: ProxyId::default_id(),
                    name: Some("Main Clash".to_owned()),
                    url: Some("http://user:***@127.0.0.1:7890".to_owned()),
                    note: Some("HK".to_owned()),
                },
                false,
                None,
            )
            .unwrap();
        assert!(updated);
        assert_eq!(cfg.default_url(), Some(legacy));
        assert_eq!(cfg.get(&ProxyId::default_id()).unwrap().name, "Main Clash");

        // Adding a second proxy and switching default.
        let socks_id = ProxyId::try_new("hk-socks").unwrap();
        assert!(
            cfg.upsert(
                ProxyUpsertInput {
                    id: socks_id.clone(),
                    name: Some("HK SOCKS5".to_owned()),
                    url: Some("socks5://127.0.0.1:1080".to_owned()),
                    note: None,
                },
                true,
                Some(true),
            )
            .unwrap()
        );
        assert_eq!(cfg.default_proxy_id.as_ref(), Some(&socks_id));
        assert_eq!(
            cfg.default_url(),
            Some(ProxyUrl::try_new("socks5://127.0.0.1:1080").unwrap())
        );

        // Clearing default via `set_default_url(None)` keeps both entries intact.
        assert_eq!(cfg.set_default_url(None).unwrap(), None);
        assert_eq!(cfg.default_url(), None);
        assert_eq!(cfg.proxies.len(), 2);
    }

    #[test]
    fn persistence_is_owner_only_and_rejects_corrupt_files() {
        let dir = std::env::temp_dir().join(format!("lg-proxies-{}", uuid::Uuid::new_v4()));
        let path = dir.join(PROXIES_FILE);
        let mut cfg = ProxyRegistryConfig::default();
        let id = ProxyId::try_new("local-10801").unwrap();
        cfg.upsert(
            ProxyUpsertInput {
                id: id.clone(),
                name: Some("Local".to_owned()),
                url: Some("10801".to_owned()),
                note: None,
            },
            true,
            Some(true),
        )
        .unwrap();
        cfg.save_to_path(&path).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let loaded = ProxyRegistryConfig::load_from_path_or_legacy(&path, None).unwrap();
        assert_eq!(
            loaded.default_url(),
            Some(ProxyUrl::try_new("http://127.0.0.1:10801").unwrap())
        );
        std::fs::write(&path, b"{ corrupt").unwrap();
        assert!(ProxyRegistryConfig::load_from_path_or_legacy(&path, None).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
