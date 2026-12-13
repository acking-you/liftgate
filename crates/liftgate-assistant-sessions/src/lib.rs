//! One dashboard conversation segment binds to one native CLI session. Only the CLI
//! supplies a native id. No transcript, credentials or workspace path comes from the browser.
#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};

use liftgate_state_file::{
    StateFileError, create_private_dir_all, read_json_bounded, write_json_private,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum Harness {
    Codex,
    Pi,
    Omp,
    Opencode,
}

impl Harness {
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Pi => "pi",
            Self::Omp => "omp",
            Self::Opencode => "opencode",
        }
    }

    #[must_use]
    pub const fn launcher(self) -> &'static str {
        match self {
            Self::Codex => "cx",
            Self::Pi => "pi",
            Self::Omp => "omp",
            Self::Opencode => "oc",
        }
    }

    fn accepts(self, native: &str) -> bool {
        match self {
            Self::Codex | Self::Pi | Self::Omp => Uuid::try_parse(native)
                .is_ok_and(|id| !id.is_nil() && id.hyphenated().to_string() == native),
            Self::Opencode => native.strip_prefix("ses_").is_some_and(|tail| {
                !tail.is_empty()
                    && tail.len() <= 128
                    && tail
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            }),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("assistant_storage")]
    Store(#[from] StateFileError),
    #[error("assistant_session_missing")]
    Missing,
    #[error("assistant_session_mismatch")]
    Mismatch,
}

#[derive(Serialize, Deserialize)]
struct Binding {
    harness: Harness,
    native: String,
}

/// The gateway remembers a random segment id across reloads. A model change
/// keeps the segment, while a harness change always creates another one.
pub struct Session {
    file: PathBuf,
    workspace: PathBuf,
    harness: Harness,
    segment: Uuid,
    native: Option<String>,
}

impl Session {
    /// Reads a small owner-only binding off the async runtime. A missing mapping
    /// for an established segment must not silently create an unrelated session.
    pub fn open(
        root: &Path,
        segment: Uuid,
        harness: Harness,
        resume: bool,
    ) -> Result<Self, SessionError> {
        if segment.is_nil() {
            return Err(SessionError::Mismatch);
        }
        let home = root.join("assistant");
        let workspace = home.join("workspace");
        let bindings = home.join("sessions");
        create_private_dir_all(&home)?;
        create_private_dir_all(&workspace)?;
        create_private_dir_all(&bindings)?;
        let file = bindings.join(format!("{segment}.json"));
        let native = match read_json_bounded::<Binding>(&file, 1024)? {
            Some(previous) if previous.harness == harness && harness.accepts(&previous.native) => {
                Some(previous.native)
            }
            Some(_) => return Err(SessionError::Mismatch),
            None if resume => return Err(SessionError::Missing),
            None => None,
        };
        Ok(Self {
            file,
            workspace,
            harness,
            segment,
            native,
        })
    }

    #[must_use]
    pub fn native(&self) -> Option<&str> {
        self.native.as_deref()
    }

    #[must_use]
    pub fn workspace(&self) -> &Path {
        &self.workspace
    }

    #[must_use]
    pub const fn segment(&self) -> Uuid {
        self.segment
    }

    /// Persist the first native id as soon as the CLI announces it. Reconnects,
    /// interrupted turns and restarted gateways must all target this exact session.
    pub fn bind(&self, native: &str) -> Result<(), SessionError> {
        if !self.harness.accepts(native)
            || matches!(self.harness, Harness::Pi | Harness::Omp)
                && native != self.segment.to_string()
        {
            return Err(SessionError::Mismatch);
        }
        if let Some(previous) = self.native() {
            return if native == previous {
                Ok(())
            } else {
                Err(SessionError::Mismatch)
            };
        }
        write_json_private(
            &self.file,
            &Binding {
                harness: self.harness,
                native: native.to_owned(),
            },
        )?;
        Ok(())
    }
}
