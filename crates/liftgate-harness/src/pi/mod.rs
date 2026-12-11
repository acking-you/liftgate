//! Pi (`pi` / `@earendil-works/pi-coding-agent` / `@mariozechner/pi-coding-agent`) configuration,
//! provider schema, and binary adapter.

pub mod config;
pub mod invocation;
pub mod provider;

use std::path::{Path, PathBuf};

use crate::error::HarnessError;
use crate::fs_util::user_home_dir;
use crate::resolve::{HarnessLookupSpec, ResolvedCommand, resolve_harness_command};

pub use config::{
    PiResolvedPaths, has_liftgate_managed_pi_models_json, inspect_pi_default_model,
    read_existing_pi_json_object, resolve_pi_paths, uninstall_pi_config,
    uninstall_pi_config_with_ledger, write_or_update_pi_config,
    write_or_update_pi_config_with_ledger,
};
pub use invocation::*;
pub use provider::{
    build_pi_provider_extension_ts, build_pi_provider_json, extension_with_mcp_server,
    pi_model_supports_images,
};

/// Provider identifier registered in `models.json` and `pi.registerProvider("agy", ...)`.
pub const PI_PROVIDER_ID: &str = "agy";

/// Ephemeral environment variable carrying the gateway API key for `lg pi`.
pub const PI_EPHEMERAL_API_KEY_ENV: &str = "LIFTGATE_PI_API_KEY";

/// Project-local TypeScript extension relative path auto-discovered by Pi under `.pi/extensions/`.
pub const PI_LOCAL_EXTENSION_REL_PATH: &str = "./.pi/extensions/liftgate-agy-provider.ts";

/// Header sentinel identifying Liftgate-managed `.pi/extensions/liftgate-agy-provider.ts` files.
pub const PI_MANAGED_EXTENSION_SENTINEL: &str = "// Managed by Liftgate (`lg config pi`)";

pub(crate) const PI_DEFAULT_MAX_OUTPUT_TOKENS: u64 = 64_000;
pub(crate) const PI_LOCAL_EXTENSION_FILENAME: &str = "liftgate-agy-provider.ts";
pub(crate) const PI_MODELS_SCHEMA_URL: &str = "https://pi.dev/schemas/models.schema.json";
pub(crate) const PI_SETTINGS_SCHEMA_URL: &str = "https://pi.dev/schemas/settings.schema.json";

/// Resolves the `pi` CLI executable using the shared cross-platform harness resolver.
pub fn resolve_pi_command(explicit: Option<&Path>) -> Result<ResolvedCommand, HarnessError> {
    let spec = HarnessLookupSpec {
        tool: "pi",
        explicit_invalid_hint: "explicit `--pi-bin` path does not exist or is not executable",
        missing_install_hint: "install Pi (`npm install -g @earendil-works/pi-coding-agent`, requires Node.js >= 22.19.0; or use `lg omp` with Oh My Pi) or pass `--pi-bin <path>`",
        unix_bin_name: "pi",
        unix_home_rel_paths: &[
            &[".pi", "agent", "bin", "pi"],
            &[".local", "bin", "pi"],
            &[".bun", "bin", "pi"],
            &[".npm-global", "bin", "pi"],
            &[".local", "share", "pnpm", "pi"],
            &["Library", "pnpm", "pi"],
        ],
        windows_exe_name: "pi.exe",
        windows_extra_exe_candidates: windows_pi_exe_candidates(),
        windows_npm_script_rel: Some(&[
            "node_modules",
            "@earendil-works",
            "pi-coding-agent",
            "dist",
            "bundle",
            "cli.js",
        ]),
        windows_cmd_shims: &["pi.cmd", "pi.bat"],
        windows_ps1_shims: &["pi.ps1"],
    };
    resolve_harness_command(explicit, &spec)
}

fn windows_pi_exe_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(home) = user_home_dir() {
        out.push(home.join(".pi").join("agent").join("bin").join("pi.exe"));
        out.push(home.join(".bun").join("bin").join("pi.exe"));
        out.push(home.join(".local").join("bin").join("pi.exe"));
        out.push(home.join("scoop").join("shims").join("pi.exe"));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let local_path = PathBuf::from(local);
        out.push(
            local_path
                .join("Microsoft")
                .join("WinGet")
                .join("Links")
                .join("pi.exe"),
        );
    }
    out
}
