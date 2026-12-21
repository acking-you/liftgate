//! Persist the web/agent selection separately from the operator's TOML.
//! Only the operator file can name environment variables. The public view
//! contains neither their names nor the supplied credentials.
use liftgate_bench_store::{Config, Settings, Store};
use liftgate_state_file::{StateFileError, read_json_bounded, update_json_private_bounded};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use thiserror::Error;
use uuid::Uuid;

pub const MAX_SETTINGS_BYTES: usize = 32 * 1024;

#[derive(Debug, Error)]
pub enum Error {
    #[error("Storage changed. Reload the current settings before saving")]
    Conflict,
    #[error("Do not supply a credential variable name. Pass the password only in the request body")]
    Credentials,
    #[error("The configured ClickHouse password environment variable is unavailable")]
    Environment,
    #[error("Unable to read or update the private Bench storage selection")]
    State(#[from] StateFileError),
    #[error(transparent)]
    Store(#[from] liftgate_bench_store::Error),
}
type Result<T> = std::result::Result<T, Error>;

/// A missing password retains the current credential only for an identical
/// endpoint, database and user. An empty string explicitly clears it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    storage: Config,
    capture_traces: Option<bool>,
    password: Option<String>,
    revision: Option<Uuid>,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Revision {
    pub revision: Option<Uuid>,
}

#[derive(Serialize, Deserialize)]
struct Profile {
    storage: Config,
    capture_traces: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    password: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct Selection {
    revision: Uuid,
    profile: Option<Profile>,
}

#[derive(Serialize, Deserialize)]
pub struct View {
    pub revision: Uuid,
    pub overridden: bool,
    pub storage: Config,
    pub has_password: bool,
    pub capture_traces: bool,
    pub trace_locked: bool,
    pub configured_traces: bool,
}

pub struct Manager {
    root: PathBuf,
    path: PathBuf,
    base: Profile,
    selection: Selection,
    forced_trace: Option<bool>,
}

impl Profile {
    fn password(&self) -> Result<Option<String>> {
        if let Config::Clickhouse {
            password_env: Some(var),
            ..
        } = &self.storage
        {
            return std::env::var(var).map(Some).map_err(|_| Error::Environment);
        }
        Ok(self.password.clone())
    }

    fn target(&self) -> Config {
        let mut target = self.storage.clone();
        if let Config::Clickhouse { password_env, .. } = &mut target {
            *password_env = None;
        }
        target
    }
}

impl Manager {
    pub fn load(
        root: &Path,
        config_path: Option<&Path>,
        storage: Config,
        capture_traces: bool,
        forced_trace: Option<bool>,
    ) -> Result<Self> {
        let path = match config_path {
            Some(p) if p != root.join("config.toml") => {
                let key = Sha256::digest(p.as_os_str().as_encoded_bytes());
                use std::fmt::Write as _;
                let mut hex = String::with_capacity(64);
                for byte in key {
                    write!(hex, "{byte:02x}").expect("writing into String cannot fail");
                }
                root.join(format!("storage-{hex}.json"))
            }
            _ => root.join("storage.json"),
        };
        let selection: Selection =
            read_json_bounded(&path, MAX_SETTINGS_BYTES as u64)?.unwrap_or_default();
        let this = Self {
            root: root.into(),
            path,
            selection,
            forced_trace,
            base: Profile {
                storage,
                capture_traces,
                password: None,
            },
        };
        this.profile().storage.validate()?;
        Ok(this)
    }

    fn profile(&self) -> &Profile {
        self.selection.profile.as_ref().unwrap_or(&self.base)
    }

    pub fn revision(&self) -> Uuid {
        self.selection.revision
    }

    pub fn settings(&self) -> Settings {
        let p = self.profile();
        p.storage
            .settings(self.forced_trace.unwrap_or(p.capture_traces))
    }

    pub fn view(&self) -> View {
        let p = self.profile();
        View {
            revision: self.selection.revision,
            storage: p.target(),
            overridden: self.selection.profile.is_some(),
            has_password: p.password.is_some()
                || matches!(
                    p.storage,
                    Config::Clickhouse {
                        password_env: Some(_),
                        ..
                    }
                ),
            capture_traces: self.settings().capture_traces,
            trace_locked: self.forced_trace.is_some(),
            configured_traces: p.capture_traces,
        }
    }

    fn check(&self, revision: Option<Uuid>) -> Result<()> {
        if revision.is_some_and(|r| r != self.selection.revision) {
            return Err(Error::Conflict);
        }
        Ok(())
    }

    fn prepare(&self, change: Change) -> Result<Profile> {
        self.check(change.revision)?;
        let mut storage = change.storage;
        storage.validate()?;
        if matches!(
            storage,
            Config::Clickhouse {
                password_env: Some(_),
                ..
            }
        ) || (matches!(storage, Config::Local { .. }) && change.password.is_some())
        {
            return Err(Error::Credentials);
        }
        let current = self.profile();
        let same = current.target() == storage;
        let password = match change.password {
            None if same => {
                storage = current.storage.clone();
                current.password.clone()
            }
            other => other.filter(|s| !s.is_empty()),
        };
        let capture_traces = change
            .capture_traces
            .unwrap_or(same && current.capture_traces);
        Ok(Profile {
            storage,
            password,
            capture_traces,
        })
    }

    pub async fn test(&self, change: Option<Change>) -> Result<()> {
        let candidate = change.map(|c| self.prepare(c)).transpose()?;
        let p = candidate.as_ref().unwrap_or_else(|| self.profile());
        p.storage
            .probe(&self.root, p.password()?.as_deref())
            .await?;
        Ok(())
    }

    async fn connect(&self, p: &Profile) -> Result<Arc<Store>> {
        let capture = self.forced_trace.unwrap_or(p.capture_traces);
        Ok(Arc::new(
            Store::open(&p.storage, &self.root, capture, p.password()?.as_deref()).await?,
        ))
    }

    pub async fn open(&self) -> Result<Arc<Store>> {
        self.connect(self.profile()).await
    }

    pub async fn set(&mut self, change: Change) -> Result<Arc<Store>> {
        let profile = self.prepare(change)?;
        self.apply(Some(profile)).await
    }

    pub async fn reset(&mut self, request: Revision) -> Result<Arc<Store>> {
        self.check(request.revision)?;
        self.apply(None).await
    }

    pub async fn reload(&mut self) -> Result<Arc<Store>> {
        let selection: Selection =
            read_json_bounded(&self.path, MAX_SETTINGS_BYTES as u64)?.unwrap_or_default();
        let store = self
            .connect(selection.profile.as_ref().unwrap_or(&self.base))
            .await?;
        store.list(1, 0).await?;
        self.selection = selection;
        Ok(store)
    }

    async fn apply(&mut self, profile: Option<Profile>) -> Result<Arc<Store>> {
        let p = profile.as_ref().unwrap_or(&self.base);
        if matches!(p.storage, Config::Local { .. }) {
            p.storage.probe(&self.root, None).await?;
        }
        let store = self.connect(p).await?;
        // Check schema and read permissions before activating a new backend.
        store.list(1, 0).await?;
        self.selection = update_json_private_bounded(
            &self.path,
            MAX_SETTINGS_BYTES as u64,
            |state: &mut Selection| {
                if state.revision != self.selection.revision {
                    return Err(Error::Conflict);
                }
                *state = Selection {
                    revision: Uuid::new_v4(),
                    profile,
                };
                Ok(())
            },
        )?;
        Ok(store)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_credentials_stay_bound_to_the_original_target_and_out_of_responses() {
        let connection = Config::Clickhouse {
            url: "https://db.example.org".into(),
            database: None,
            user: None,
            password_env: None,
        };
        let manager = Manager {
            root: PathBuf::new(),
            path: PathBuf::new(),
            base: Profile {
                storage: connection.clone(),
                capture_traces: false,
                password: Some("test-only-marker".into()),
            },
            selection: Selection::default(),
            forced_trace: None,
        };
        let view = serde_json::to_string(&manager.view()).unwrap();
        assert!(!view.contains("test-only-marker"));
        let change = |storage| Change {
            storage,
            capture_traces: None,
            password: None,
            revision: None,
        };
        assert!(
            manager
                .prepare(change(connection.clone()))
                .unwrap()
                .password
                .is_some()
        );
        for field in ["url", "user", "database", "password_env"] {
            let mut target = serde_json::to_value(&connection).unwrap();
            target[field] = if field == "url" {
                "https://another.example.org"
            } else {
                "other"
            }
            .into();
            let candidate = manager.prepare(change(serde_json::from_value(target).unwrap()));
            if field == "password_env" {
                assert!(matches!(candidate, Err(Error::Credentials)));
            } else {
                assert!(candidate.unwrap().password.is_none());
            }
        }
    }
}
