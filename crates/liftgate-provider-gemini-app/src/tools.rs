//! Client tool catalog and XML tool-kind lookup for a Gemini App turn.

use std::collections::HashSet;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash as _, Hasher as _};

use liftgate_types::canonical::{CanonicalToolKind, CanonicalToolSpec};
use liftgate_xml_tools::ToolKind;

use crate::prompt::xml_catalog;

pub(crate) struct ToolCatalog {
    pub(crate) names: Vec<String>,
    pub(crate) custom: HashSet<String>,
    pub(crate) catalog: Option<String>,
    fingerprint: u64,
}

impl ToolCatalog {
    pub(crate) fn new(tools: &[CanonicalToolSpec], nonce: &str) -> Self {
        let mut names = Vec::with_capacity(tools.len());
        let mut custom = HashSet::new();
        let mut hasher = DefaultHasher::new();
        for tool in tools {
            names.push(tool.name.clone());
            let is_custom = matches!(tool.kind, CanonicalToolKind::Custom { .. });
            if is_custom {
                custom.insert(tool.name.clone());
            }
            tool.name.hash(&mut hasher);
            is_custom.hash(&mut hasher);
            if let CanonicalToolKind::Function { parameters_json } = &tool.kind {
                parameters_json.hash(&mut hasher);
            }
        }
        let catalog = if tools.is_empty() {
            None
        } else {
            Some(xml_catalog(tools, nonce))
        };
        Self {
            names,
            custom,
            catalog,
            fingerprint: hasher.finish(),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    pub(crate) fn has_custom(&self, name: &str) -> bool {
        self.custom.contains(name)
    }

    pub(crate) fn kind(&self, name: &str) -> ToolKind {
        if self.has_custom(name) {
            ToolKind::Custom
        } else if self.names.iter().any(|n| n == name) {
            ToolKind::Function
        } else {
            ToolKind::Unavailable
        }
    }

    pub(crate) fn fingerprint(&self) -> u64 {
        self.fingerprint
    }
}
