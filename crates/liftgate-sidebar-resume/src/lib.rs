//! Durable service choices belong to the desktop owner, not a gateway or
//! a window. Never store drafts, clipboard contents or in-flight operations.
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::Path;

const FILE: &str = "services.json";

#[derive(Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Services {
    pub network: bool,
    pub input: bool,
    pub awake: bool,
    pub paused: bool,
    pub excluded: Vec<String>,
    #[serde(flatten)]
    other: Map<String, Value>,
}

impl Services {
    pub fn load(root: &Path) -> Result<Self, isthmus_state_file::Error> {
        Ok(isthmus_state_file::read(&root.join(FILE))?.unwrap_or_default())
    }

    /// Only the instance holding desktop.lock may update this file.
    pub fn update(
        &mut self,
        root: &Path,
        edit: impl FnOnce(&mut Self),
    ) -> Result<(), isthmus_state_file::Error> {
        let mut next = self.clone();
        edit(&mut next);
        if next != *self {
            isthmus_state_file::write(&root.join(FILE), &next)?;
            *self = next;
        }
        Ok(())
    }

    /// A failed write must still prevent an unlock from resuming services.
    /// Always retry the write, even if already paused in this process.
    pub fn pause(&mut self, root: &Path) -> Result<(), isthmus_state_file::Error> {
        self.paused = true;
        isthmus_state_file::write(&root.join(FILE), self)
    }

    pub fn reset(&mut self, root: &Path) -> Result<(), isthmus_state_file::Error> {
        self.update(root, |s| {
            s.network = false;
            s.awake = false;
            s.input = false;
            s.paused = false;
            s.excluded.clear();
        })
    }
}
