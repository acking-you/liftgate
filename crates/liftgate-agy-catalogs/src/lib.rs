//! The models each Antigravity instance last listed (`agy-catalogs.json`).
//!
//! An instance lists its models only once its CLI runs. Until then the gateway knows a handful
//! of built-in ones, so after a restart routing would pass over a healthy account for every
//! other model and leave the request to whichever account started first. The list an instance
//! gave before the restart stands in until it gives a new one.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use liftgate_state_file::{StateFileError, read_json_bounded, write_json_private};
use liftgate_types::acp::AvailableModel;
use liftgate_types::provider::{
    LocalAccountId, ProviderDriverKind, ProviderModelEntry, ProviderProfileConfig,
    context_limits_for_driver, default_max_output_tokens,
};
use serde::{Deserialize, Serialize};

/// The file's name, under the state root.
pub const FILE: &str = "agy-catalogs.json";
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;

/// Every instance's last list.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgyCatalogs {
    #[serde(default)]
    instances: BTreeMap<String, SavedCatalog>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct SavedCatalog {
    launch: Launch,
    models: Vec<AvailableModel>,
}

/// What decides which account and CLI an instance runs: the list holds only while it stays.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Launch {
    #[serde(default)]
    command: Option<PathBuf>,
    #[serde(default)]
    command_args: Vec<String>,
    #[serde(default)]
    data_dir: Option<PathBuf>,
    #[serde(default)]
    local_account: Option<LocalAccountId>,
    #[serde(default)]
    cli_default_state: bool,
}

impl Launch {
    fn of(profile: &ProviderProfileConfig) -> Self {
        Self {
            command: profile.command.clone(),
            command_args: profile.command_args.clone(),
            data_dir: profile.data_dir.clone(),
            local_account: profile.local_account.clone(),
            cli_default_state: profile.cli_default_state,
        }
    }
}

impl AgyCatalogs {
    /// The lists saved at `path`. An unreadable file counts as none: each instance lists its
    /// models again when it starts.
    #[must_use]
    pub fn load(path: &Path) -> Self {
        read_json_bounded(path, MAX_FILE_BYTES)
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    /// Writes the lists atomically, owner-only.
    pub fn save(&self, path: &Path) -> Result<(), StateFileError> {
        write_json_private(path, self)
    }

    /// What `profile` last listed, when it is still launched the same way.
    #[must_use]
    pub fn models(&self, profile: &ProviderProfileConfig) -> Option<Vec<ProviderModelEntry>> {
        let saved = self.instances.get(profile.id.as_str())?;
        (profile.driver == ProviderDriverKind::AgyAcp && saved.launch == Launch::of(profile))
            .then(|| entries(&saved.models))
    }

    /// Keeps `models` as what `profile` last listed.
    pub fn insert(&mut self, profile: &ProviderProfileConfig, models: &[ProviderModelEntry]) {
        let models = models
            .iter()
            .map(|model| AvailableModel {
                model_id: model.id.clone(),
                name: model.display_name.clone(),
            })
            .collect();
        let launch = Launch::of(profile);
        self.instances.insert(
            profile.id.as_str().to_owned(),
            SavedCatalog { launch, models },
        );
    }
}

/// The models a running instance lists, with the limits known for them.
#[must_use]
pub fn entries(models: &[AvailableModel]) -> Vec<ProviderModelEntry> {
    models
        .iter()
        .map(|model| {
            let (window, compact) =
                context_limits_for_driver(&model.model_id, ProviderDriverKind::AgyAcp);
            ProviderModelEntry {
                id: model.model_id.clone(),
                display_name: model.name.clone(),
                context_window_tokens: window,
                auto_compact_token_limit: compact,
                max_output_tokens: default_max_output_tokens(),
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            }
        })
        .collect()
}
