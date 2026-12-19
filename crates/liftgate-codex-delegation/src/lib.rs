//! Typed handshake for independent Codex tasks. The target is resolved
//! before task text crosses the pipe. No tokens or raw RPCs belong here.
#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use uuid::Uuid;

mod menu;
pub use menu::{Menu, MenuItem, Selection, SelectionError};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Task {
    pub model: String,
    pub provider: Option<String>,
    pub effort: Option<String>,
    pub cwd: PathBuf,
    pub caller: Option<Uuid>,
}

impl Task {
    pub fn new(
        model: String,
        provider: Option<String>,
        effort: Option<String>,
        cwd: PathBuf,
        caller: Option<Uuid>,
    ) -> Self {
        Self {
            model,
            provider,
            effort,
            cwd,
            caller,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Prepared {
    Ready {
        thread: Uuid,
        message: Uuid,
        selected: Selection,
    },
    Selection(SelectionError),
    Offline,
    Catalog,
}

/// Once a message has been handed to the worker, a missing acknowledgement
/// is ambiguous. Only an explicit refusal rules out delivery.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Submitted {
    Accepted { turn: String },
    Revoked,
}

pub struct Receipt {
    pub thread: Uuid,
    pub message: Uuid,
    pub turn: String,
    pub selected: Selection,
}
