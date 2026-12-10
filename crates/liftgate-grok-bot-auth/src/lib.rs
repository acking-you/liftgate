//! Grok Bot sign-in for Liftgate's `grok_bot` driver.
//!
//! An instance signs in one of two ways ([`GrokBotAuthSource`]):
//!
//! - **Grok Bot.app's own sign-in** (only the built-in instance and its forks): read from the
//!   app's `sand-secrets.json`, sealed with Electron `safeStorage` under a key the OS keeps (the
//!   macOS keychain, the Linux Secret Service or Chromium's fixed `v10` key, Windows DPAPI). The
//!   app renews its token; this crate reads the file again and never sends the app's refresh
//!   token. [`has_desktop_sign_in`] checks for it without asking the OS key store.
//! - **A stored sign-in** ([`StoredGrokBotCredentials`] in the `0600` vault, which only the
//!   provider registry reads and writes): Cursor's browser sign-in ([`prepare_pkce_login`],
//!   [`poll_pkce_login`]) or a bearer token. [`GrokBotAuthCache`] renews it with the refresh
//!   grant and hands each new vault value to a [`VaultRefreshHook`] to store.

mod cache;
mod desktop;
mod error;
mod oauth;
mod safe_storage;
mod vault;

pub use cache::{
    GrokBotAuthCache, GrokBotAuthRequest, GrokBotAuthSession, GrokBotAuthSource, VaultRefreshHook,
};
pub use desktop::{client_version, has_desktop_sign_in};
pub use error::GrokBotAuthError;
pub use oauth::{PkceLogin, PkcePollOptions, poll_pkce_login, prepare_pkce_login};
pub use vault::StoredGrokBotCredentials;

#[cfg(test)]
mod testkit;
