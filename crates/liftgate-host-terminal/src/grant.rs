//! The machine owner grants shell access out of band. The gateway only reads a verifier.
use std::{
    io::IsTerminal as _,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use constant_time_eq::constant_time_eq_32;
use liftgate_state_file::{read_json_bounded, remove_if_exists, write_json_private};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use super::TerminalError;

const FILE: &str = "terminal-grant.json";
pub const HEADER: &str = "x-liftgate-terminal-key";

#[derive(Serialize, Deserialize)]
struct Grant {
    digest: [u8; 32],
    issued: u64,
    expires: u64,
}

pub(super) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Print a new short-lived key on the operator's own terminal. Rotation closes earlier shells.
pub fn grant(root: &Path, minutes: u64) -> Result<(), TerminalError> {
    let mut out = std::io::stdout().lock();
    if !out.is_terminal() {
        return Err(TerminalError::NeedTerminal);
    }
    issue(root, minutes, &mut out)
}

fn issue(root: &Path, minutes: u64, out: &mut impl std::io::Write) -> Result<(), TerminalError> {
    if !(1..=60).contains(&minutes) {
        return Err(TerminalError::Lifetime);
    }
    let mut random = [0; 32];
    getrandom::fill(&mut random).map_err(|_| TerminalError::Random)?;
    let key = format!("lgt_{}", URL_SAFE_NO_PAD.encode(random));
    let issued = now();
    let grant = Grant {
        digest: Sha256::digest(key.as_bytes()).into(),
        issued,
        expires: issued.saturating_add(minutes * 60),
    };
    write_json_private(&root.join(FILE), &grant)?;
    writeln!(out, "{key}").map_err(TerminalError::Output)
}

pub fn revoke(root: &Path) -> Result<(), TerminalError> {
    remove_if_exists(&root.join(FILE))?;
    Ok(())
}

/// An authenticated device and a separate operator proof. Neither can address another's PTY.
#[derive(Clone, Copy)]
pub struct Proof {
    digest: [u8; 32],
    device: Option<[u8; 32]>,
}

impl Proof {
    pub fn new(key: &[u8], device: Option<[u8; 32]>) -> Result<Self, TerminalError> {
        if key.len() != 47
            || !key.starts_with(b"lgt_")
            || !key
                .iter()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        {
            return Err(TerminalError::Denied);
        }
        Ok(Self {
            digest: Sha256::digest(key).into(),
            device,
        })
    }

    pub(super) fn matches(self, other: Self) -> bool {
        constant_time_eq_32(&self.digest, &other.digest) && self.device == other.device
    }

    /// For operator-tool discovery and periodic revocation checks. Opening a PTY
    /// always checks the file again inside the reserved blocking task.
    pub async fn valid_until(self, root: std::sync::Arc<std::path::PathBuf>) -> Option<u64> {
        tokio::task::spawn_blocking(move || self.expires(&root))
            .await
            .ok()?
            .ok()
    }

    pub(super) fn expires(self, root: &Path) -> Result<u64, TerminalError> {
        self.expires_at(root, now())
    }

    fn expires_at(self, root: &Path, at: u64) -> Result<u64, TerminalError> {
        let grant: Grant =
            read_json_bounded(&root.join(FILE), 1024)?.ok_or(TerminalError::Denied)?;
        if !constant_time_eq_32(&self.digest, &grant.digest)
            || !(grant.issued..grant.expires).contains(&at)
            || grant.expires.saturating_sub(grant.issued) > 3600
        {
            return Err(TerminalError::Denied);
        }
        Ok(grant.expires)
    }
}

#[cfg(test)]
#[tokio::test]
async fn a_shell_requires_an_unexpired_operator_proof_bound_to_the_opening_device()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::{Size, Terminals};
    use std::time::Duration;

    struct Fixture(std::path::PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let root = Fixture(std::env::temp_dir().join(format!("lg-terminal-{}", uuid::Uuid::new_v4())));
    let mut displayed = Vec::new();
    issue(&root.0, 15, &mut displayed)?;
    let key = displayed.trim_ascii();
    let record = std::fs::read(root.0.join(FILE))?;
    assert!(!record.windows(key.len()).any(|w| w == key));
    let owner = Proof::new(key, Some([1; 32]))?;
    let other = Proof::new(key, Some([2; 32]))?;
    let expires = owner.expires(&root.0)?;
    assert!(matches!(
        owner.expires_at(&root.0, expires),
        Err(TerminalError::Denied)
    ));

    let terminals = Terminals::new(root.0.clone(), 1, 16, Duration::from_secs(60));
    let size = Size::new(80, 25)?;
    assert!(matches!(
        terminals.open(owner, size, || false).await,
        Err(TerminalError::Denied)
    ));
    let session = terminals.open(owner, size, || true).await?;
    assert!(matches!(
        terminals.open(owner, size, || true).await,
        Err(TerminalError::Busy)
    ));
    let invalid = Proof::new(format!("lgt_{}", "A".repeat(43)).as_bytes(), Some([1; 32]))?;
    assert!(matches!(
        terminals.open(invalid, size, || true).await,
        Err(TerminalError::Denied)
    ));
    assert!(matches!(
        terminals.input(other, &session.id, String::from("x")).await,
        Err(TerminalError::Missing)
    ));
    assert!(matches!(
        terminals.read(other, &session.id, 0, Duration::ZERO).await,
        Err(TerminalError::Missing)
    ));
    assert!(matches!(
        terminals.close(other, &session.id).await,
        Err(TerminalError::Missing)
    ));
    terminals
        .resize(owner, &session.id, Size::new(40, 10)?)
        .await?;
    terminals.close(owner, &session.id).await?;
    let session = terminals.open(owner, size, || true).await?;
    issue(&root.0, 1, &mut std::io::sink())?;
    assert!(matches!(
        terminals.read(owner, &session.id, 0, Duration::ZERO).await,
        Err(TerminalError::Denied | TerminalError::Missing)
    ));
    assert!(matches!(
        terminals.input(owner, &session.id, String::from("x")).await,
        Err(TerminalError::Denied | TerminalError::Missing)
    ));
    assert!(matches!(
        terminals.open(owner, size, || true).await,
        Err(TerminalError::Denied)
    ));
    revoke(&root.0)?;
    assert!(matches!(owner.expires(&root.0), Err(TerminalError::Denied)));
    Ok(())
}
