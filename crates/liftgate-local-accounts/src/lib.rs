//! Sign-ins for native launches. The index contains labels and opaque IDs only.
//! Neither changing a selection nor signing in creates or edits a provider.
//! The only conversion to a provider is an explicit, fixed binding to one home.
#![forbid(unsafe_code)]

use liftgate_provider_instances as instances;
use liftgate_state_file::{StateFileError, read_json_bounded, update_json_private_bounded};
use liftgate_types::provider::{ProviderDriverKind as Driver, ProviderId, ProviderProfileConfig};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
    str::FromStr,
};
use thiserror::Error;
use uuid::Uuid;

/// Outside the grammar of both saved labels and opaque account IDs.
pub const LOCAL: &str = "@local";

const INDEX: &str = "accounts.json";
const MAX_INDEX: u64 = 1024 * 1024;
const MAX_ACCOUNTS: usize = 1024;

#[derive(Debug, Error)]
pub enum Error {
    #[error("choose a native client (codex, codex-app, agy, agy-app, grok, codebuddy, pi or omp)")]
    Unsupported,
    #[error("this platform cannot isolate this client's sign-in")]
    Unavailable,
    #[error("use 1–32 letters or digits, with optional dashes or underscores")]
    InvalidName,
    #[error("that account name is already in use for this client")]
    Duplicate,
    #[error("no matching local account. Run 'lg account list' or 'lg account add <client> <name>'")]
    Missing,
    #[error("the selection has changed. Refresh and choose an account again")]
    Changed,
    #[error("sign-in was cancelled")]
    Cancelled,
    #[error("the local account index is invalid or too large")]
    InvalidIndex,
    #[error("the selected account directory is missing or unsafe. Sign in under a new name")]
    BadHome,
    #[error("choose an unused, non-built-in provider ID")]
    InvalidProvider,
    #[error("could not secure the local account directory or lock")]
    Io(#[from] io::Error),
    #[error("could not read or update the local account index")]
    State(#[from] StateFileError),
}

impl Error {
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidName => "invalid_account_name",
            Self::Unsupported | Self::Unavailable => "unsupported_client",
            Self::Duplicate => "account_exists",
            Self::Missing => "account_not_found",
            Self::Changed => "account_changed",
            Self::Cancelled => "account_cancelled",
            Self::BadHome => "account_unavailable",
            Self::InvalidProvider => "invalid_provider_id",
            Self::InvalidIndex | Self::Io(_) | Self::State(_) => "account_state_error",
        }
    }
}

/// Only drivers with an isolated CLI login and an interactive client qualify.
/// Each CLI and its desktop app select independently over the same sign-ins.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Client {
    Codex,
    #[serde(rename = "codex-app")]
    CodexApp,
    Agy,
    #[serde(rename = "agy-app")]
    AgyApp,
    Grok,
    CodeBuddy,
    Pi,
    Omp,
}

impl Client {
    pub const ALL: [Self; 8] = [
        Self::Codex,
        Self::CodexApp,
        Self::Agy,
        Self::AgyApp,
        Self::Grok,
        Self::CodeBuddy,
        Self::Pi,
        Self::Omp,
    ];

    #[must_use]
    pub const fn driver(self) -> Driver {
        match self {
            Self::Codex | Self::CodexApp => Driver::CodexAppServer,
            Self::Agy | Self::AgyApp => Driver::AgyAcp,
            Self::Grok => Driver::GrokAcp,
            Self::CodeBuddy => Driver::CodeBuddyAcp,
            Self::Pi => Driver::PiRpc,
            Self::Omp => Driver::OmpRpc,
        }
    }

    #[must_use]
    pub fn slug(self) -> &'static str {
        match self {
            Self::CodexApp => "codex-app",
            Self::AgyApp => "agy-app",
            _ => self
                .driver()
                .default_binary_name()
                .expect("native client has an executable"),
        }
    }

    #[must_use]
    pub const fn is_desktop(self) -> bool {
        matches!(self, Self::CodexApp | Self::AgyApp)
    }

    pub fn check(self) -> Result<(), Error> {
        if self.driver() == Driver::AgyAcp && !instances::ISOLATES_SIGN_IN {
            return Err(Error::Unavailable);
        }
        Ok(())
    }
}

impl FromStr for Client {
    type Err = Error;
    fn from_str(raw: &str) -> Result<Self, Error> {
        Self::ALL
            .into_iter()
            .find(|c| c.slug() == raw)
            .ok_or(Error::Unsupported)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct Name(String);

impl TryFrom<String> for Name {
    type Error = Error;
    fn try_from(value: String) -> Result<Self, Error> {
        let s = value.trim();
        if !s.starts_with(char::is_alphanumeric)
            || s.chars().count() > 32
            || !s
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
        {
            return Err(Error::InvalidName);
        }
        Ok(Self(s.to_owned()))
    }
}
impl Name {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

pub use liftgate_types::provider::LocalAccountId as AccountId;

/// A nested launch may inherit a login from another state root, even
/// after that login has been forgotten. Match the complete storage layout
/// without opening any files or treating arbitrary custom homes as managed.
#[must_use]
pub fn is_account_home(path: &Path) -> bool {
    let Some(namespace) = path.parent() else {
        return false;
    };
    namespace
        .parent()
        .is_some_and(|dir| dir.ends_with("accounts"))
        && namespace.file_name().is_some_and(|name| {
            Client::ALL
                .into_iter()
                .any(|c| !c.is_desktop() && name == c.slug())
        })
        && path
            .file_name()
            .and_then(|id| id.to_str())
            .is_some_and(|id| AccountId::try_from(id.to_owned()).is_ok())
}

type Extra = BTreeMap<String, serde_json::Value>;

/// Local-only alternative to publishing a provider at the end of a login.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Login {
    pub client: Client,
    pub name: Name,
}

impl Login {
    /// For the existing, redacted sign-in progress channel only. An opaque
    /// correlation ID cannot address an existing provider or contain a label.
    #[must_use]
    pub fn session_profile(&self) -> ProviderProfileConfig {
        let id = ProviderId::try_new(format!("native-{}", Uuid::new_v4().simple()))
            .expect("a fixed prefix plus 32 lowercase hex digits is a provider slug");
        instances::new_instance(id, self.client.driver())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Account {
    id: AccountId,
    client: Client,
    name: Name,
    #[serde(flatten)]
    extra: Extra,
}

impl Account {
    #[must_use]
    pub fn id(&self) -> &AccountId {
        &self.id
    }
    #[must_use]
    pub fn name(&self) -> &str {
        self.name.as_str()
    }
    #[must_use]
    pub fn client(&self) -> Client {
        self.client
    }
    #[must_use]
    pub fn supports(&self, client: Client) -> bool {
        self.client.driver() == client.driver()
    }
    fn home_path(&self, root: &Path) -> Result<PathBuf, Error> {
        instances::local_account_dir(root, self.client.driver(), &self.id).ok_or(Error::Unsupported)
    }

    pub fn home(&self, root: &Path) -> Result<PathBuf, Error> {
        self.client.check()?;
        let dir = self.home_path(root)?;
        if !instances::account_dir_available(&dir) {
            return Err(Error::BadHome);
        }
        Ok(std::path::absolute(dir)?)
    }

    pub fn desktop_dir(&self, root: &Path) -> Result<PathBuf, Error> {
        if !self.supports(Client::CodexApp) && !self.supports(Client::AgyApp) {
            return Err(Error::Unsupported);
        }
        self.home(root)?;
        let base = root.join("accounts").join("desktop");
        private_dir(&base)?;
        let data = base.join(self.id.as_str());
        private_dir(&data)?;
        Ok(std::path::absolute(data)?)
    }

    /// Only a trusted, same-driver profile can be created. No endpoint, CLI
    /// arguments, path, token or API key comes from the caller.
    pub fn instance(&self, root: &Path, id: ProviderId) -> Result<ProviderProfileConfig, Error> {
        if ProviderId::is_builtin_id_or_alias(id.as_str()) {
            return Err(Error::InvalidProvider);
        }
        let mut profile = instances::new_instance(id, self.client.driver());
        self.home(root)?;
        profile.local_account = Some(self.id.clone());
        Ok(profile)
    }
}

#[derive(Default, Debug, Serialize, Deserialize)]
pub struct Accounts {
    revision: u64,
    accounts: Vec<Account>,
    selections: BTreeMap<Client, AccountId>,
    // Distinguish an explicit return to the official profile from a forgotten
    // login. Forgetting must never silently switch the next invocation.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    unselected: BTreeSet<Client>,
    #[serde(flatten)]
    extra: Extra,
}

fn private_dir(path: &Path) -> Result<(), Error> {
    match fs::symlink_metadata(path) {
        Ok(meta) if !instances::plain_directory(&meta) => return Err(Error::BadHome),
        Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err.into()),
        Ok(_) | Err(_) => {}
    }
    instances::ensure_instance_dir(path)?;
    Ok(())
}

impl Accounts {
    pub fn read(root: &Path) -> Result<Self, Error> {
        let index: Self = read_json_bounded(&root.join(INDEX), MAX_INDEX)?.unwrap_or_default();
        index.validate()?;
        Ok(index)
    }

    fn validate(&self) -> Result<(), Error> {
        if self.accounts.len() > MAX_ACCOUNTS {
            return Err(Error::InvalidIndex);
        }
        let mut ids = BTreeMap::new();
        let mut names = BTreeSet::new();
        for row in &self.accounts {
            if ids.insert(&row.id, row).is_some()
                || !names.insert((row.client.driver().default_binary_name(), row.name()))
            {
                return Err(Error::InvalidIndex);
            }
        }
        for (client, id) in &self.selections {
            if !ids.get(id).is_some_and(|row| row.supports(*client)) {
                return Err(Error::InvalidIndex);
            }
        }
        Ok(())
    }

    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn iter(&self) -> impl Iterator<Item = &Account> {
        self.accounts.iter()
    }

    #[must_use]
    pub fn selected(&self, client: Client) -> Option<&AccountId> {
        self.selections.get(&client)
    }

    #[must_use]
    pub fn uses_local(&self, client: Client) -> bool {
        self.selected(client).is_none() && !self.unselected.contains(&client)
    }

    /// None means the official client's own profile. Errors resolving a
    /// named or saved selection must never fall back to that profile.
    pub fn launch_account(
        &self,
        client: Client,
        name: Option<&str>,
    ) -> Result<Option<&Account>, Error> {
        if name == Some(LOCAL) || (name.is_none() && self.uses_local(client)) {
            return Ok(None);
        }
        self.find(client, name).map(Some)
    }

    pub fn select_local(root: &Path, client: Client, expected: u64) -> Result<(), Error> {
        Self::edit(root, Some(expected), |index| {
            index.selections.remove(&client);
            index.unselected.remove(&client);
            Ok(())
        })
    }

    pub fn find(&self, client: Client, name: Option<&str>) -> Result<&Account, Error> {
        match name {
            Some(n) => self
                .iter()
                .find(|a| a.supports(client) && a.name() == n)
                .ok_or(Error::Missing),
            None => self.get(self.selected(client).ok_or(Error::Missing)?),
        }
    }

    pub fn get(&self, id: &AccountId) -> Result<&Account, Error> {
        self.iter().find(|a| &a.id == id).ok_or(Error::Missing)
    }

    /// A single lock covers CLI processes and dashboard tabs. Never hold the
    /// lock across a login, a child process or a network operation.
    fn edit(
        root: &Path,
        expected: Option<u64>,
        change: impl FnOnce(&mut Self) -> Result<(), Error>,
    ) -> Result<(), Error> {
        update_json_private_bounded(&root.join(INDEX), MAX_INDEX, |index: &mut Self| {
            index.validate()?;
            if expected.is_some_and(|r| r != index.revision) {
                return Err(Error::Changed);
            }
            change(index)?;
            index.revision = index.revision.checked_add(1).ok_or(Error::InvalidIndex)?;
            Ok::<_, Error>(())
        })?;
        Ok(())
    }

    pub fn select(
        root: &Path,
        client: Client,
        id: &AccountId,
        expected: Option<u64>,
    ) -> Result<(), Error> {
        Self::edit(root, expected, |index| {
            let target = index.get(id)?;
            if !target.supports(client) {
                return Err(Error::Unsupported);
            }
            target.home(root)?;
            index.unselected.remove(&client);
            index.selections.insert(client, id.clone());
            Ok(())
        })
    }

    /// Forget only the launch selection. No process, user files or provider
    /// using the same login is touched. Never silently select a different user.
    pub fn forget(root: &Path, id: &AccountId, expected: Option<u64>) -> Result<(), Error> {
        Self::edit(root, expected, |index| {
            index.get(id)?;
            index.selections.retain(|client, current| {
                if current == id {
                    index.unselected.insert(*client);
                    return false;
                }
                true
            });
            index.accounts.retain(|a| a.id != *id);
            Ok(())
        })
    }

    fn available(&self, client: Client, name: &Name) -> Result<(), Error> {
        if self.accounts.len() >= MAX_ACCOUNTS {
            return Err(Error::InvalidIndex);
        }
        if self.find(client, Some(name.as_str())).is_ok() {
            return Err(Error::Duplicate);
        }
        Ok(())
    }
}

/// Unique staging home. The CLI signs in directly in its final directory so
/// credential managers that key on the path also work after publication.
pub struct Pending {
    account: Account,
    root: PathBuf,
    dir: PathBuf,
    claim: Option<String>,
}

impl Pending {
    pub fn begin(root: &Path, client: Client, name: Name) -> Result<Self, Error> {
        client.check()?;
        Accounts::read(root)?.available(client, &name)?;
        let account = Account {
            id: AccountId::try_from(Uuid::new_v4().simple().to_string())
                .map_err(|_| Error::InvalidIndex)?,
            name,
            client,
            extra: Extra::new(),
        };
        let dir = std::path::absolute(account.home_path(root)?)?;
        private_dir(&root.join("accounts"))?;
        private_dir(dir.parent().ok_or(Error::BadHome)?)?;
        let claim = Uuid::new_v4().simple().to_string();
        instances::claim_instance_dir(&dir, Some(&claim))?;
        Ok(Self {
            account,
            dir,
            root: root.to_owned(),
            claim: Some(claim),
        })
    }
    #[must_use]
    pub fn home(&self) -> &Path {
        &self.dir
    }

    /// Called only after the official CLI verified its own login. Saving a
    /// login never changes the profile the user will open next.
    pub fn publish(mut self, cancelled: impl FnOnce() -> bool) -> Result<Account, Error> {
        Accounts::edit(&self.root, None, |index| {
            // Cancellation may have arrived while waiting for another writer.
            if cancelled() {
                return Err(Error::Cancelled);
            }
            index.available(self.account.client, &self.account.name)?;
            self.account.home(&self.root)?;
            index.accounts.push(self.account.clone());
            Ok(())
        })?;
        self.claim = None;
        instances::release_instance_dir(&self.dir);
        Ok(self.account.clone())
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if let Some(claim) = self.claim.take() {
            instances::remove_claimed_instance_dir(&self.dir, &claim);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_verified_winner_can_publish_a_home_and_stale_switches_fail_closed() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let begin = |client, name: &str| {
            Pending::begin(root, client, Name::try_from(name.to_owned()).unwrap()).unwrap()
        };
        let stopped = begin(Client::Codex, "work");
        let abandoned = stopped.home().to_owned();
        assert!(matches!(stopped.publish(|| true), Err(Error::Cancelled)));
        assert!(!abandoned.exists());
        let first = begin(Client::CodexApp, "work");
        let other = begin(Client::Codex, "work");
        let loser = other.home().to_owned();
        assert!(Accounts::read(root).unwrap().iter().next().is_none());
        let work = first.publish(|| false).unwrap();
        assert!(matches!(other.publish(|| false), Err(Error::Duplicate)));
        assert!(!loser.exists());
        let index = Accounts::read(root).unwrap();
        assert!(index.uses_local(Client::CodexApp));
        assert_eq!(index.selected(Client::Codex), None);
        let stale = index.revision();
        let personal = begin(Client::Codex, "personal").publish(|| false).unwrap();
        assert!(matches!(
            Accounts::select(root, Client::Codex, work.id(), Some(stale)),
            Err(Error::Changed)
        ));
        assert!(matches!(
            Accounts::forget(root, work.id(), Some(stale)),
            Err(Error::Changed)
        ));
        assert!(Accounts::select(root, Client::Grok, personal.id(), None).is_err());
        assert!(Accounts::read(root).unwrap().uses_local(Client::Codex));
        Accounts::select(root, Client::Codex, personal.id(), None).unwrap();
        assert_eq!(
            Accounts::read(root).unwrap().selected(Client::Codex),
            Some(personal.id())
        );
        Accounts::forget(root, personal.id(), None).unwrap();
        let index = Accounts::read(root).unwrap();
        assert!(matches!(
            index.launch_account(Client::Codex, None),
            Err(Error::Missing)
        ));
        Accounts::select_local(root, Client::Codex, index.revision()).unwrap();
        assert!(Accounts::read(root).unwrap().uses_local(Client::Codex));
        let home = work.home(root).unwrap();
        fs::remove_dir(&home).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(personal.home(root).unwrap(), &home).unwrap();
        assert!(matches!(work.home(root), Err(Error::BadHome)));
        assert!(Accounts::select(root, Client::Codex, work.id(), None).is_err());
    }
}
