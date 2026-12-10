//! Grok Bot (`com.anysphere.sand`) authentication, desktop `safeStorage` credential reader,
//! official Cursor PKCE browser login, and single-flight `/oauth/token` session manager.
//!
//! Supports two isolated credential sources matching Liftgate's multi-instance invariants:
//!
//! 1. **Desktop sign-in (`GrokBotAuthSource::Desktop`)**: Reads `Grok Bot.app`'s atomic
//!    `sand-secrets.json` across macOS, Linux, and Windows. [`has_desktop_sign_in_configured`]
//!    performs a fast file-only check without invoking OS keyring utilities so daemon startup and
//!    `lg provider list` never trigger keychain prompts; actual `safeStorage` decryption runs on
//!    demand and caches the derived key in memory.
//! 2. **Vault sign-in (`GrokBotAuthSource::Vault`)**: Stores independent browser PKCE credentials
//!    ([`prepare_pkce_login`] + [`poll_pkce_login`]) or raw Bearer/JWT tokens in `ProviderRegistry`'s
//!    owner-only `0600` `credentials.json` vault via [`StoredGrokBotCredentials`].

pub mod crypto;
pub mod desktop;
pub mod error;
pub mod manager;
pub mod pkce;
pub mod refresh;
pub mod vault;
mod shim;
pub use shim::{VaultRefreshHook, client_version};
pub use desktop::has_desktop_sign_in_configured as has_desktop_sign_in;

pub use crypto::{
    AES_BLOCK_BYTES, AES_GCM_NONCE_BYTES, AES_GCM_TAG_BYTES, Aes128, Aes256, CryptoError,
    OSCRYPT_CBC_IV, OSCRYPT_LINUX_ITERATIONS, OSCRYPT_LINUX_PEANUTS_PASSWORD,
    OSCRYPT_MACOS_ITERATIONS, OSCRYPT_PBKDF2_SALT, Sha1, aes_128_cbc_pkcs7_decrypt,
    aes_256_gcm_decrypt, decrypt_oscrypt_aes128_cbc, decrypt_oscrypt_aes256_gcm, hmac_sha1,
    pbkdf2_hmac_sha1, pbkdf2_hmac_sha1_array, sha1,
};
pub use desktop::{
    DEFAULT_GROK_BOT_VERSION, DEFAULT_SAFE_STORAGE_TIMEOUT, DesktopAccountProfile,
    DesktopGrokBotCredentials, DesktopSafeStorageKey, GROKBOT_USER_DATA_MARKER, ParsedRefreshToken,
    SAND_SECRETS_FILE_NAME, SAND_USER_DATA_DIR_ENV, ScopedCiphertext,
    detect_installed_grok_bot_version, has_desktop_sign_in_configured, load_desktop_credentials,
    load_platform_safestorage_key, parse_refresh_token, parse_scoped_ciphertext,
    read_desktop_credentials_with_key, resolve_desktop_user_data_dir, resolve_linux_user_data_dir,
    resolve_macos_user_data_dir, resolve_windows_user_data_dir,
};
pub use error::GrokBotAuthError;
pub use manager::{
    GrokBotAuthCache, GrokBotAuthRequest, GrokBotAuthSession, GrokBotAuthSource,
    NEAR_EXPIRY_REFRESH_WINDOW_MS,
};
pub use pkce::{
    CURSOR_CLIENT_APP_HEADER, CURSOR_CLIENT_TYPE_HEADER, DEFAULT_CURSOR_API_URL,
    DEFAULT_CURSOR_WEBSITE_URL, PkceLoginSession, PkceLoginTokens, PkcePollOptions,
    poll_pkce_login, prepare_pkce_login, try_prepare_pkce_login,
};
pub use refresh::{RefreshOptions, RefreshedTokens, refresh_access_token};
pub use vault::{
    JwtClaims, STORED_GROK_BOT_CREDENTIALS_VERSION, StoredGrokBotCredentials,
    account_scope_of_token, jwt_claims,
};
