//! Plan-quota readers for Liftgate's stateful providers.
//!
//! Each provider is read only through its own official CLI and that CLI's login. [`check_sign_in`]
//! asks the same CLIs whether they are signed in at all (`codex login status`,
//! `grok whoami --format json`):
//!
//! | driver | source | interface |
//! | --- | --- | --- |
//! | `agy_acp` | [`AgyUsage`] | `agy usage --json` (no model turn; signed out it fails instead of starting a sign-in), under an isolated instance's own `HOME` and without the MCP servers that the user set up |
//! | `codex_app_server` | [`CodexRateLimits`] | `codex app-server` JSON-RPC `account/read` + `account/rateLimits/read` |
//! | `grok_acp` | [`GrokUsage`] | `grok usage --json` (Grok Build 2) |
//! | `codebuddy_acp` | [`observed`] | none: the last quota a refused request reported (CodeBuddy Code cannot read the balance) |
//! | `omp_rpc` | [`OmpUsage`] | `omp usage --json --redact --no-extensions` |
//!
//! [`QuotaSource`] is the shared contract. Each source is a zero-sized type, and the
//! one-byte [`QuotaDriver`] enum dispatches to them with a `match` (no vtables, no boxing);
//! [`read_quota`] drives any source under one deadline. Parsers are pure functions over the
//! CLI output, and [`QuotaCache`] coalesces concurrent dashboard reads per provider.
//!
//! Failures ([`QuotaError`]) never keep text a CLI produced, so neither the API nor the log can
//! repeat a token or account id from it.

mod agy;
mod cache;
mod codex;
mod error;
mod grok;
pub mod observed;
mod omp;
mod probe;
mod rfc3339;
mod transport;

pub use agy::{AGY_USAGE_ARGS, parse_acp_quota, parse_agy_usage};
pub use cache::{LastGood, PendingQuota, QuotaCache, QuotaFailed, QuotaReading};
pub use codex::{parse_codex_account, parse_codex_rate_limits};
pub use error::{JsonFault, QuotaError};
pub use grok::{GROK_USAGE_ARGS, GROK_WHOAMI_ARGS, parse_grok_usage, parse_grok_whoami};
pub use omp::{OMP_MODELS_ARGS, OMP_USAGE_ARGS, parse_omp_signed_in, parse_omp_usage};
pub use probe::{
    AgyUsage, CodexRateLimits, GrokUsage, LoginSeen, OmpUsage, ProbeLogin, QuotaDriver,
    QuotaLimits, QuotaProbe, QuotaSource, check_sign_in, read_quota,
};
