//! Shared instance policy for configuration, native login and backend startup.
//! Does not depend on the registry, a runtime, or a terminal implementation.
use liftgate_types::provider::{
    ApiKeySource, LocalAccountId, ProviderDriverKind, ProviderFamily, ProviderId,
    ProviderProfileConfig,
};
use std::path::{Path, PathBuf};

pub use liftgate_agy_home::{
    AgyHome, AgySessionFolder, HomeError, ISOLATES_SIGN_IN, KEYCHAIN as KEYCHAIN_PATH,
    prepare_command,
};

/// Returns the isolated per-instance state directory under `state_root` for `id`.
#[must_use]
pub fn provider_instance_dir(state_root: &Path, id: &ProviderId) -> PathBuf {
    state_root.join("providers").join(id.as_str())
}

/// How a new instance signs in: a local CLI logs in again in the instance's own directory, an
/// API needs a key of its own, and Grok Bot (no CLI) a Cursor sign-in of its own in the vault.
/// Never another instance's key, login or environment variable.
#[must_use]
pub fn own_sign_in(driver: ProviderDriverKind) -> ApiKeySource {
    match driver {
        ProviderDriverKind::AgyAcp
        | ProviderDriverKind::CodexAppServer
        | ProviderDriverKind::GrokAcp
        | ProviderDriverKind::CodeBuddyAcp
        | ProviderDriverKind::PiRpc
        | ProviderDriverKind::OmpRpc => ApiKeySource::None,
        ProviderDriverKind::GrokBot
        | ProviderDriverKind::GeminiApp
        | ProviderDriverKind::OpenAiResponses
        | ProviderDriverKind::AnthropicMessages
        | ProviderDriverKind::GoogleGemini => ApiKeySource::Stored,
    }
}

/// Whether a Grok Bot `profile` signs in with Grok Bot.app's own sign-in. Only the built-in
/// instance and forks of an instance that does may; any other signs in through the browser or
/// an environment token, since it never takes another instance's login. No I/O.
#[must_use]
pub fn grok_bot_uses_desktop_sign_in(profile: &ProviderProfileConfig) -> bool {
    profile.driver == ProviderDriverKind::GrokBot
        && profile.auth == ApiKeySource::None
        && (profile.is_builtin_default() || profile.cli_default_state)
}

/// A fresh instance of `driver` named `id`: the driver's defaults and a sign-in of its own,
/// without another instance's key, login or CLI arguments.
#[must_use]
pub fn new_instance(id: ProviderId, driver: ProviderDriverKind) -> ProviderProfileConfig {
    let label = driver.default_instance_display_name(&id);
    let mut profile = ProviderProfileConfig::builtin(id, driver);
    profile.display_name = label;
    if !profile.is_builtin_default() {
        profile.auth = own_sign_in(driver);
    }
    profile
}

/// A copy of `source` named `id` that signs in exactly as `source` does, and starts enabled.
/// A local CLI keeps `source`'s login: its explicit directory (for agy, the home it runs in) or
/// `--gemini-dir`, else `source_dir` (where `source`'s isolated state resolves), else, for a
/// source on the CLI's default state, that state. Key sources are copied as they are; a stored key is the caller's
/// to copy.
#[must_use]
pub fn fork(
    source: &ProviderProfileConfig,
    id: ProviderId,
    source_dir: Option<PathBuf>,
) -> ProviderProfileConfig {
    let mut fork = source.clone();
    fork.display_name = source.driver.default_instance_display_name(&id);
    fork.id = id;
    fork.enabled = true;
    let pinned = source.local_account.is_some()
        || source.explicit_data_dir().is_some()
        || (source.driver == ProviderDriverKind::AgyAcp && has_agy_state_dir_arg(source));
    if source.driver.uses_isolated_state_dir() && !pinned {
        if let Some(dir) = source_dir {
            fork.data_dir = Some(dir);
        } else if !source.uses_default_isolated_dir() {
            fork.cli_default_state = true;
        }
    } else if grok_bot_uses_desktop_sign_in(source) {
        fork.cli_default_state = true;
    }
    fork
}

/// Whether `dir` is an instance directory the gateway manages, `<state_root>/providers/<id>`.
#[must_use]
pub fn is_managed_dir(state_root: Option<&Path>, dir: &Path) -> bool {
    state_root.is_some_and(|root| {
        dir.parent() == Some(root.join("providers").as_path())
            && dir
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| ProviderId::try_new(name).is_ok())
    })
}

/// An account's login lives under the official CLI's name. Codex CLI and
/// Codex App have separate selections and share the Codex login namespace.
#[must_use]
pub fn local_account_dir(
    root: &Path,
    driver: ProviderDriverKind,
    id: &LocalAccountId,
) -> Option<PathBuf> {
    let client = driver
        .default_binary_name()
        .filter(|_| driver.uses_isolated_state_dir())?;
    Some(root.join("accounts").join(client).join(id.as_str()))
}

/// Only plain directories are safe for a login. On Windows a directory
/// junction can be a reparse point without being a symbolic link.
#[must_use]
pub fn plain_directory(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return false;
        }
    }
    meta.is_dir()
}

/// Fail closed if a home or any of its parents below the state root was
/// removed or replaced by a link. Never recreate a missing sign-in at launch.
#[must_use]
pub fn account_dir_available(dir: &Path) -> bool {
    dir.ancestors()
        .take(3)
        .all(|path| std::fs::symlink_metadata(path).is_ok_and(|meta| plain_directory(&meta)))
}

/// The profile starts the gateway's own executable with default arguments in a state location
/// the gateway manages (its own instance directory, one it shares through a fork, or the CLI's
/// default), so the gateway may launch it without a person choosing the command.
#[must_use]
pub fn uses_installation_launch(p: &ProviderProfileConfig, state_root: Option<&Path>) -> bool {
    p.local_account.is_none()
        && p.command.is_none()
        && p.command_args.is_empty()
        && p.explicit_data_dir()
            .is_none_or(|dir| is_managed_dir(state_root, dir))
}

/// Dashboard login starts only the installation's own sign-in (`agy acp --login`, `codex login`,
/// `grok login`, `codebuddy --acp` `authenticate` or `pi auth login` for an instance without an
/// API key, or Grok Bot's browser sign-in for one without an environment token) in the instance's
/// managed state location, on the driver's own endpoint. Custom launch profiles sign in through
/// the interactive CLI.
#[must_use]
pub fn supports_native_login(p: &ProviderProfileConfig, state_root: Option<&Path>) -> bool {
    let cli_login = match p.driver {
        // Where no home keeps a sign-in apart, only an instance on agy's own sign-in may sign
        // in: any other would replace that sign-in.
        ProviderDriverKind::AgyAcp => {
            ISOLATES_SIGN_IN
                || p.is_builtin_default()
                || (p.explicit_data_dir().is_none() && !p.uses_default_isolated_dir())
        }
        ProviderDriverKind::CodexAppServer
        | ProviderDriverKind::GrokAcp
        | ProviderDriverKind::CodeBuddyAcp
        | ProviderDriverKind::PiRpc
        | ProviderDriverKind::OmpRpc => p.auth == ApiKeySource::None,
        ProviderDriverKind::GrokBot => !matches!(p.auth, ApiKeySource::Env { .. }),
        // It starts no command: it works in a browser.
        ProviderDriverKind::GeminiApp => return true,
        ProviderDriverKind::OpenAiResponses
        | ProviderDriverKind::AnthropicMessages
        | ProviderDriverKind::GoogleGemini => false,
    };
    cli_login
        && uses_installation_launch(p, state_root)
        && p.proxy.is_none()
        && p.endpoint.as_deref().is_none_or(|endpoint| {
            Some(endpoint.trim().trim_end_matches('/')) == p.driver.default_endpoint()
        })
}

/// Whether the Web UI can sign `p` in interactively without opening any host terminal: either
/// through [`supports_native_login`] (a managed headless CLI login) or by storing/verifying an
/// API key in the gateway's owner-only vault.
#[must_use]
pub fn supports_web_login(p: &ProviderProfileConfig, state_root: Option<&Path>) -> bool {
    match p.driver.family() {
        ProviderFamily::StatelessHttp => true,
        ProviderFamily::StatefulSession if p.driver == ProviderDriverKind::GeminiApp => true,
        ProviderFamily::StatefulSession => {
            if matches!(
                p.driver,
                ProviderDriverKind::AgyAcp | ProviderDriverKind::GrokBot
            ) {
                supports_native_login(p, state_root)
            } else {
                // Headless CLI sign-in or vault API-key sign-in for installation-launched CLIs.
                // Codex takes a key for another server.
                uses_installation_launch(p, state_root)
                    && (p.endpoint.is_none() || p.driver.takes_endpoint())
            }
        }
    }
}

fn flag_name(flag: &str) -> Option<&str> {
    flag.strip_prefix("--").or_else(|| flag.strip_prefix('-'))
}

fn is_gemini_dir(flag: &str) -> bool {
    matches!(flag_name(flag), Some("gemini-dir" | "gemini_dir"))
}

fn is_app_data_dir(flag: &str) -> bool {
    matches!(flag_name(flag), Some("app-data-dir" | "app_data_dir"))
}

/// Recognize directory overrides in both legacy and current CLI spellings.
#[must_use]
pub fn agy_state_dir_flag(flag: &str) -> bool {
    is_gemini_dir(flag)
        || is_app_data_dir(flag)
        || matches!(flag_name(flag), Some("cli_dir_name" | "cli-dir-name"))
}

/// The values of the arguments whose flag `takes`, and the other arguments.
fn split_args(args: &[String], takes: fn(&str) -> bool) -> (Vec<&str>, Vec<&str>) {
    let (mut values, mut rest) = (Vec::new(), Vec::new());
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        let (flag, value) = match arg.split_once('=') {
            Some((flag, value)) => (flag, Some(value)),
            None => (arg, None),
        };
        if takes(flag) {
            values.extend(value.or_else(|| args.next()));
        } else {
            rest.push(arg);
        }
    }
    (values, rest)
}

/// Whether the CLI arguments override the login directory, including relative paths.
#[must_use]
pub fn has_agy_state_dir_arg(profile: &ProviderProfileConfig) -> bool {
    profile
        .command_args
        .iter()
        .any(|arg| agy_state_dir_flag(arg.split_once('=').map_or(arg, |(flag, _)| flag)))
}

/// Absolute state directories explicitly selected in AGY arguments. The working directory
/// for a relative argument belongs to the child and cannot be inferred from the registry.
pub fn absolute_agy_state_dirs(profile: &ProviderProfileConfig) -> impl Iterator<Item = &Path> {
    (profile.driver == ProviderDriverKind::AgyAcp)
        .then(|| split_args(&profile.command_args, agy_state_dir_flag).0)
        .into_iter()
        .flatten()
        .map(Path::new)
        .filter(|dir| dir.is_absolute())
}

/// An explicitly cloned profile can inherit model and transport preferences, but never an
/// Antigravity state directory, including legacy spelling in command arguments.
pub fn detach_state_dir(profile: &mut ProviderProfileConfig) {
    profile.data_dir = None;
    profile.local_account = None;
    if profile.driver == ProviderDriverKind::AgyAcp {
        profile.command_args = split_args(&profile.command_args, agy_state_dir_flag)
            .1
            .into_iter()
            .map(str::to_owned)
            .collect();
    }
}
/// Keeps a cloned profile's model and transport settings but not its sign-in: the clone gets its
/// own state directory, and an instance that used a key needs one of its own. A keyless
/// endpoint stays keyless.
pub fn detach_sign_in(profile: &mut ProviderProfileConfig) {
    detach_state_dir(profile);
    profile.cli_default_state = false;
    let keyless_endpoint = matches!(profile.driver.family(), ProviderFamily::StatelessHttp)
        && profile.auth == ApiKeySource::None;
    if !keyless_endpoint {
        profile.auth = own_sign_in(profile.driver);
    }
}

/// The variables that point a CLI at its own state: `CODEX_HOME` and `CODEX_SQLITE_HOME` for Codex;
/// `GROK_HOME` for Grok Build, and `XDG_CONFIG_HOME` for the Grok CLIs before it;
/// `CODEBUDDY_CONFIG_DIR` and `HOME` (plus `USERPROFILE` on Windows, since CodeBuddy keeps its
/// auth file under `os.homedir()`) for CodeBuddy Code; `PI_CODING_AGENT_DIR` for Pi and Oh My Pi.
#[must_use]
pub const fn state_dir_vars(driver: ProviderDriverKind) -> &'static [&'static str] {
    match driver {
        ProviderDriverKind::CodexAppServer => &["CODEX_HOME", "CODEX_SQLITE_HOME"],
        ProviderDriverKind::GrokAcp => &["GROK_HOME", "XDG_CONFIG_HOME"],
        #[cfg(windows)]
        ProviderDriverKind::CodeBuddyAcp => &["CODEBUDDY_CONFIG_DIR", "HOME", "USERPROFILE"],
        #[cfg(not(windows))]
        ProviderDriverKind::CodeBuddyAcp => &["CODEBUDDY_CONFIG_DIR", "HOME"],
        ProviderDriverKind::PiRpc | ProviderDriverKind::OmpRpc => &["PI_CODING_AGENT_DIR"],
        ProviderDriverKind::AgyAcp
        | ProviderDriverKind::GrokBot
        | ProviderDriverKind::GeminiApp
        | ProviderDriverKind::OpenAiResponses
        | ProviderDriverKind::AnthropicMessages
        | ProviderDriverKind::GoogleGemini => &[],
    }
}

/// A new local process must not attach to the caller's gateway or desktop tool session.
/// The launcher's own settings, if any, are applied after these names are removed.
pub const PARENT_SESSION_VARS: &[&str] = &[
    // A CLI can also start other clients or tools. Do not pass a sibling
    // client's ambient login through an isolated launch.
    "OPENAI_API_KEY",
    "XAI_API_KEY",
    "GROK_API_KEY",
    "CODEBUDDY_API_KEY",
    "CODEBUDDY_AUTH_TOKEN",
    "AGY_API_KEY",
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "OMP_AUTH_BROKER_TOKEN",
    "PI_GATEWAY_API_KEY",
    "LIFTGATE_SHUTDOWN_TOKEN",
    "LIFTGATE_PI_API_KEY",
    "LIFTGATE_DSH_API_KEY",
    "LG_ASSISTANT_SEGMENT",
    "AGY_REMOTE",
    "CODEX_HOME",
    "CODEX_SQLITE_HOME",
    "CODEX_ACCESS_TOKEN",
    "CODEX_API_KEY",
    "AGY_GATEWAY_API_KEY",
    "LIFTGATE_IMAGE_PROVIDER",
    "LIFTGATE_LAUNCH_ID",
    "CODEX_APP_SERVER_URL",
    "LIFTGATE_API_KEY",
    "LIFTGATE_REMOTE",
    "LIFTGATE_URL",
    "LIFTGATE_CODEX_SOURCE_HOME",
    "CODEX_ELECTRON_USER_DATA_PATH",
    "LIFTGATE_APP_CLI",
    "LIFTGATE_APP_HOST",
    "LIFTGATE_APP_SYNC",
    "LIFTGATE_APP_PIPE",
    "CODEX_APP_TOOLS_PIPE_PATH",
    "CODEX_APP_TOOLS_TOKEN",
    "CODEX_APP_TOOLS_CALLER_HOST_ID",
    "CODEX_MCP_PARENT_PID",
    "CODEX_MCP_PARENT_BINDING",
    "CODEX_MCP_PARENT_BINDING_ID",
    "CODEX_THREAD_ID",
    "CODEX_SESSION_ID",
    "CODEX_TOOL_CALL_ID",
    "CODEX_CLI_PATH",
    "CODEX_APP_RUNTIME_CLI_PATH",
    "CODEX_INTERNAL_ORIGINATOR_OVERRIDE",
];

/// The variables an instance in a state directory of its own runs without, because they would
/// point its CLI back at the user's own state. A Codex child must not attach to the
/// launching thread's App Server, tool pipe or MCP parent. Apply explicit instance settings
/// such as the upstream URL after clearing the inherited environment.
#[must_use]
pub const fn state_dir_remove_vars(driver: ProviderDriverKind) -> &'static [&'static str] {
    match driver {
        ProviderDriverKind::CodeBuddyAcp => &[
            "WORKBUDDY_CONFIG_DIR",
            "CODEBUDDY_BASE_URL",
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "CFFIXED_USER_HOME",
            "HOMEDRIVE",
            "HOMEPATH",
        ],
        ProviderDriverKind::PiRpc | ProviderDriverKind::OmpRpc => &[
            "PI_CODING_AGENT_SESSION_DIR",
            "PI_CONFIG_DIR",
            "OPENAI_BASE_URL",
            "ANTHROPIC_BASE_URL",
            "OMP_PROFILE",
            "OMP_AUTH_BROKER_URL",
            "OMP_AUTH_BROKER_ACCOUNT_POOL_FILE",
            "PI_CONFIG_FILES",
        ],
        ProviderDriverKind::CodexAppServer => &[
            "OPENAI_IDENTITY_TOKEN_FILE",
            "OPENAI_IDENTITY_TOKEN_SOURCE",
            "OPENAI_FEDERATION_RULE_ID",
            "OPENAI_ORGANIZATION",
            "OPENAI_PROJECT",
            "OPENAI_BASE_URL",
        ],
        ProviderDriverKind::GrokAcp => &["XAI_BASE_URL"],
        ProviderDriverKind::AgyAcp
        | ProviderDriverKind::GrokBot
        | ProviderDriverKind::GeminiApp
        | ProviderDriverKind::OpenAiResponses
        | ProviderDriverKind::AnthropicMessages
        | ProviderDriverKind::GoogleGemini => &[],
    }
}

/// An isolated sign-in also discards any shell key that could take precedence over it.
pub fn isolated_login_remove_vars(
    driver: ProviderDriverKind,
) -> impl Iterator<Item = &'static str> {
    PARENT_SESSION_VARS
        .iter()
        .chain(state_dir_remove_vars(driver))
        .chain(driver.credential_envs())
        .copied()
}

/// The file in a new instance's directory naming the sign-in that made it, until that sign-in
/// saves the instance.
const SIGN_IN_CLAIM: &str = ".liftgate-sign-in";
/// The lock, beside the instances' directories, that every claim and every removal of a claimed
/// directory holds, across processes: a removal never interleaves with a claim of the same path.
const CLAIMS_LOCK: &str = ".sign-in-claims.lock";

fn lock_claims(dir: &Path) -> std::io::Result<std::fs::File> {
    let parent = dir
        .parent()
        .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    std::fs::create_dir_all(parent)?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(parent.join(CLAIMS_LOCK))?;
    file.lock()?;
    Ok(file)
}

/// Makes a new instance's state directory (owner-only on Unix), failing with
/// [`std::io::ErrorKind::AlreadyExists`] when it is there already: the sign-in that makes it is
/// the only one that fills or removes it. With `claim`, the directory is marked as that
/// sign-in's until it saves the instance ([`release_instance_dir`]), so that only it removes it
/// ([`remove_claimed_instance_dir`]).
pub fn claim_instance_dir(dir: &Path, claim: Option<&str>) -> std::io::Result<()> {
    let _claims = lock_claims(dir)?;
    std::fs::create_dir(dir)?;
    let marked = ensure_instance_dir(dir).and_then(|()| match claim {
        Some(claim) => std::fs::write(dir.join(SIGN_IN_CLAIM), claim),
        None => Ok(()),
    });
    if marked.is_err() {
        // Made just now, under the lock: nothing else is in it.
        let _ = std::fs::remove_dir_all(dir);
    }
    marked
}

/// The sign-in saved its instance: the directory is the instance's, no sign-in's.
pub fn release_instance_dir(dir: &Path) {
    let _ = std::fs::remove_file(dir.join(SIGN_IN_CLAIM));
}

/// Removes `dir` while the sign-in `claim` still holds it, never a directory another sign-in of
/// the same ID made since: the claim is checked and the directory removed under the lock every
/// claim takes. Whether it did.
pub fn remove_claimed_instance_dir(dir: &Path, claim: &str) -> bool {
    let Ok(_claims) = lock_claims(dir) else {
        return false;
    };
    let held = std::fs::read_to_string(dir.join(SIGN_IN_CLAIM)).is_ok_and(|held| held == claim);
    held && std::fs::remove_dir_all(dir).is_ok()
}

/// Ensures `dir` exists (and sets `0700` permissions on Unix).
pub fn ensure_instance_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// How an Antigravity profile signs in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgySignIn {
    /// With the user's own sign-in, in `agy`'s default state: the built-in instance and forks of
    /// it.
    Shared,
    /// With a sign-in of its own, kept in the home it runs in.
    Own(AgyHome),
    /// Its state cannot keep a sign-in apart from the user's here (no home isolates a sign-in on
    /// this platform, its arguments choose the directory, or it has no directory), so signing
    /// it in would replace the user's own.
    Unavailable,
}

/// The home an Antigravity instance runs in: the state directory the gateway made under
/// `<state root>/providers` (its own, or its source's for a fork), where this platform keeps a
/// sign-in per home and the instance's arguments choose no directory themselves. A directory
/// the person chose is never taken over: it keeps the `--gemini-dir` layout.
#[must_use]
pub fn agy_home(
    profile: &ProviderProfileConfig,
    data_dir: Option<&Path>,
    state_root: Option<&Path>,
) -> Option<AgyHome> {
    let dir = data_dir?;
    // Without an explicit directory, the state resolved to `<state root>/providers/<id>`.
    let managed = profile.explicit_data_dir().is_none() || is_managed_dir(state_root, dir);
    (profile.driver == ProviderDriverKind::AgyAcp
        && ISOLATES_SIGN_IN
        && managed
        && !has_agy_state_dir_arg(profile))
    .then(|| AgyHome::new(dir))
}

/// The Gemini folder of the gateway's own that the sessions of an Antigravity `profile` run with.
/// It links to the data in the Gemini folder of the instance's home, or in the one that the person
/// chose. `None` for other drivers, and without a home directory.
#[must_use]
pub fn agy_session_folder(
    profile: &ProviderProfileConfig,
    data_dir: Option<&Path>,
    state_root: Option<&Path>,
) -> Option<AgySessionFolder> {
    if profile.driver != ProviderDriverKind::AgyAcp {
        return None;
    }
    // The same choice as in `build_agy_extra_args`.
    let gemini = match (agy_home(profile, data_dir, state_root), data_dir) {
        (Some(home), _) => home.dir().join(".gemini"),
        (None, Some(dir)) if !has_agy_state_dir_arg(profile) => dir.to_owned(),
        (None, _) => {
            let (chosen, _) = split_args(&profile.command_args, is_gemini_dir);
            std::env::home_dir()?.join(chosen.last().unwrap_or(&".gemini"))
        }
    };
    // `agy` takes any value as a path below its Gemini folder.
    let (data, _) = split_args(&profile.command_args, is_app_data_dir);
    let data = data
        .last()
        .map_or("antigravity-cli", |dir| dir.trim_start_matches('/'));
    Some(AgySessionFolder::new(state_root?, gemini.join(data)))
}

/// The arguments of an Antigravity `profile` for its sessions, which find their data through
/// [`agy_session_folder`].
#[must_use]
pub fn agy_session_args(profile: &ProviderProfileConfig) -> Vec<String> {
    let found = |flag: &str| is_gemini_dir(flag) || is_app_data_dir(flag);
    let (_, args) = split_args(&profile.command_args, found);
    args.into_iter().map(str::to_owned).collect()
}

/// How `profile`, whose state resolves to `data_dir`, signs in.
#[must_use]
pub fn agy_sign_in(
    profile: &ProviderProfileConfig,
    data_dir: Option<&Path>,
    state_root: Option<&Path>,
) -> AgySignIn {
    if let Some(home) = agy_home(profile, data_dir, state_root) {
        return AgySignIn::Own(home);
    }
    if profile.local_account.is_some() {
        return AgySignIn::Unavailable;
    }
    let apart =
        data_dir.is_some() || has_agy_state_dir_arg(profile) || profile.uses_default_isolated_dir();
    if apart && !profile.is_builtin_default() {
        AgySignIn::Unavailable
    } else {
        AgySignIn::Shared
    }
}

/// A workspace-local main agent for the official CLI. The directory belongs to
/// the supervised client so the profile survives worker recycling. Never write
/// customizations into a caller's project or global Antigravity home.
pub struct AgyClientWorkspace(tempfile::TempDir);

impl AgyClientWorkspace {
    pub const AGENT_ARG: &str = "--agent=liftgate-client";
    /// How the name of every workspace starts.
    pub const PREFIX: &str = "liftgate-client-";

    pub fn create_in(parent: &Path) -> std::io::Result<Self> {
        let mut builder = tempfile::Builder::new();
        builder.prefix(Self::PREFIX);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        let root = builder.tempdir_in(parent)?;
        let agents = root.path().join(".agents/agents");
        std::fs::create_dir_all(&agents)?;
        std::fs::write(
            agents.join("liftgate-client.md"),
            include_str!("liftgate-client.md"),
        )?;
        Ok(Self(root))
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        self.0.path()
    }
}

/// Builds the `agy acp` extra CLI arguments of a sign-in. An instance with a home of its own
/// ([`agy_home`]) keeps its files in that home's `.gemini`, where every `agy` command finds them,
/// `agy usage` too; otherwise `--gemini-dir <dir>` is prepended when `data_dir` is set and the
/// arguments name no directory.
#[must_use]
pub fn build_agy_extra_args(
    profile: &ProviderProfileConfig,
    data_dir: Option<&Path>,
    state_root: Option<&Path>,
) -> Vec<String> {
    let mut args = profile.command_args.clone();
    let has_gemini_dir = has_agy_state_dir_arg(profile);
    if let Some(dir) = data_dir
        && !has_gemini_dir
        && agy_home(profile, data_dir, state_root).is_none()
    {
        let mut prefixed = Vec::with_capacity(args.len() + 2);
        prefixed.push("--gemini-dir".to_owned());
        prefixed.push(dir.to_string_lossy().into_owned());
        prefixed.extend(args);
        args = prefixed;
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn new_instances_and_clones_sign_in_on_their_own() {
        let id = |raw: &str| ProviderId::try_new(raw).unwrap();
        let openai = new_instance(id("openai-2"), ProviderDriverKind::OpenAiResponses);
        assert_eq!(openai.auth, ApiKeySource::Stored);
        assert_eq!(
            new_instance(ProviderId::openai(), ProviderDriverKind::OpenAiResponses).auth,
            ApiKeySource::Env {
                var: "OPENAI_API_KEY".into()
            }
        );
        let grok = new_instance(id("grok-acp-2"), ProviderDriverKind::GrokAcp);
        assert_eq!(grok.auth, ApiKeySource::None);
        assert!(grok.uses_default_isolated_dir());

        let mut clone =
            ProviderProfileConfig::builtin(id("corp"), ProviderDriverKind::AnthropicMessages);
        detach_sign_in(&mut clone);
        assert_eq!(clone.auth, ApiKeySource::Stored);
        let mut keyless =
            ProviderProfileConfig::builtin(id("vllm"), ProviderDriverKind::OpenAiResponses);
        keyless.auth = ApiKeySource::None;
        detach_sign_in(&mut keyless);
        assert_eq!(keyless.auth, ApiKeySource::None);
        let mut codex =
            ProviderProfileConfig::builtin(id("codex-2"), ProviderDriverKind::CodexAppServer);
        codex.auth = ApiKeySource::Stored;
        codex.cli_default_state = true;
        detach_sign_in(&mut codex);
        assert_eq!(codex.auth, ApiKeySource::None);
        assert!(codex.uses_default_isolated_dir());
    }
}
