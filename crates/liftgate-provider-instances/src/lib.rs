//! Shared instance policy for configuration, native login and backend startup.
//! Does not depend on the registry, a runtime, or a terminal implementation.
use liftgate_types::provider::{
    ApiKeySource, ProviderDriverKind, ProviderFamily, ProviderId, ProviderProfileConfig,
};
use std::path::{Path, PathBuf};

pub use liftgate_agy_home::{AgyHome, HomeError, ISOLATES_SIGN_IN, KEYCHAIN as KEYCHAIN_PATH};

/// Returns the isolated per-instance state directory under `state_root` for `id`.
#[must_use]
pub fn provider_instance_dir(state_root: &Path, id: &ProviderId) -> PathBuf {
    state_root.join("providers").join(id.as_str())
}

/// How a new instance signs in: a local CLI logs in again in the instance's own directory, and
/// an API or Cursor RPC account needs a stored credential of its own. Never another instance's
/// key, login or environment variable.
#[must_use]
pub fn own_sign_in(driver: ProviderDriverKind) -> ApiKeySource {
    match driver {
        ProviderDriverKind::AgyAcp
        | ProviderDriverKind::CodexAppServer
        | ProviderDriverKind::GrokAcp => ApiKeySource::None,
        ProviderDriverKind::GrokBot
        | ProviderDriverKind::OpenAiResponses
        | ProviderDriverKind::AnthropicMessages
        | ProviderDriverKind::GoogleGemini => ApiKeySource::Stored,
    }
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
    let pinned = source.explicit_data_dir().is_some()
        || (source.driver == ProviderDriverKind::AgyAcp && has_agy_state_dir_arg(source));
    if source.driver.uses_isolated_state_dir() && !pinned {
        if let Some(dir) = source_dir {
            fork.data_dir = Some(dir);
        } else if !source.uses_default_isolated_dir() {
            fork.cli_default_state = true;
        }
    } else if source.driver == ProviderDriverKind::GrokBot && source.auth == ApiKeySource::None {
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

/// The profile starts the gateway's own executable with default arguments in a state location
/// the gateway manages (its own instance directory, one it shares through a fork, or the CLI's
/// default), so the gateway may launch it without a person choosing the command.
#[must_use]
pub fn uses_installation_launch(p: &ProviderProfileConfig, state_root: Option<&Path>) -> bool {
    p.command.is_none()
        && p.command_args.is_empty()
        && p.explicit_data_dir()
            .is_none_or(|dir| is_managed_dir(state_root, dir))
}

/// Dashboard login starts only the installation's own CLI sign-in (`agy acp --login`,
/// `codex login` / `grok login` for an instance without an API key, or Grok Bot browser PKCE on
/// the official Cursor RPC endpoint unless bound to an environment variable) in the instance's
/// managed state location. Custom launch profiles sign in through the interactive CLI.
#[must_use]
pub fn supports_native_login(p: &ProviderProfileConfig, state_root: Option<&Path>) -> bool {
    match p.driver {
        ProviderDriverKind::GrokBot => {
            p.command.is_none()
                && p.command_args.is_empty()
                && p.explicit_data_dir().is_none()
                && p.proxy.is_none()
                && p.endpoint
                    .as_deref()
                    .is_none_or(|ep| ep.trim().trim_end_matches('/') == "https://api2.cursor.sh")
                && !matches!(p.auth, ApiKeySource::Env { .. })
        }
        // Where no home keeps a sign-in apart, only an instance on agy's own sign-in may sign
        // in: any other would replace that sign-in.
        ProviderDriverKind::AgyAcp => {
            (ISOLATES_SIGN_IN
                || p.is_builtin_default()
                || (p.explicit_data_dir().is_none() && !p.uses_default_isolated_dir()))
                && uses_installation_launch(p, state_root)
                && p.proxy.is_none()
                && p.endpoint.is_none()
        }
        ProviderDriverKind::CodexAppServer | ProviderDriverKind::GrokAcp => {
            p.auth == ApiKeySource::None
                && uses_installation_launch(p, state_root)
                && p.proxy.is_none()
                && p.endpoint.is_none()
        }
        ProviderDriverKind::OpenAiResponses
        | ProviderDriverKind::AnthropicMessages
        | ProviderDriverKind::GoogleGemini => false,
    }
}

enum DirArg<'a> {
    Next,
    Inline(&'a str),
}

fn dir_arg(arg: &str) -> Option<DirArg<'_>> {
    let (flag, value) = arg
        .split_once('=')
        .map_or((arg, None), |(flag, value)| (flag, Some(value)));
    matches!(flag, "--gemini-dir" | "--gemini_dir")
        .then(|| value.map_or(DirArg::Next, DirArg::Inline))
}

/// Whether the CLI arguments override the login directory, including relative paths.
#[must_use]
pub fn has_agy_state_dir_arg(profile: &ProviderProfileConfig) -> bool {
    profile
        .command_args
        .iter()
        .any(|arg| dir_arg(arg).is_some())
}

/// Absolute state directories explicitly selected in AGY arguments. The working directory
/// for a relative argument belongs to the child and cannot be inferred from the registry.
pub fn absolute_agy_state_dirs(profile: &ProviderProfileConfig) -> impl Iterator<Item = &Path> {
    let mut args = profile.command_args.iter();
    std::iter::from_fn(move || {
        if profile.driver != ProviderDriverKind::AgyAcp {
            return None;
        }
        while let Some(arg) = args.next() {
            let dir = match dir_arg(arg) {
                Some(DirArg::Next) => args.next().map(String::as_str),
                Some(DirArg::Inline(path)) => Some(path),
                None => None,
            };
            if let Some(path) = dir.map(Path::new).filter(|p| p.is_absolute()) {
                return Some(path);
            }
        }
        None
    })
}

/// An explicitly cloned profile can inherit model and transport preferences, but never an
/// Antigravity state directory, including legacy spelling in command arguments.
pub fn detach_state_dir(profile: &mut ProviderProfileConfig) {
    profile.data_dir = None;
    if profile.driver == ProviderDriverKind::AgyAcp {
        let mut args = std::mem::take(&mut profile.command_args).into_iter();
        while let Some(arg) = args.next() {
            match dir_arg(&arg) {
                Some(DirArg::Next) => {
                    let _ = args.next();
                }
                Some(DirArg::Inline(_)) => {}
                None => profile.command_args.push(arg),
            }
        }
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

/// The variables that point a CLI at an instance's state directory: `CODEX_HOME` for Codex;
/// `GROK_HOME` for Grok Build, and `XDG_CONFIG_HOME` for the Grok CLIs before it.
#[must_use]
pub const fn state_dir_vars(driver: ProviderDriverKind) -> &'static [&'static str] {
    match driver {
        ProviderDriverKind::CodexAppServer => &["CODEX_HOME"],
        ProviderDriverKind::GrokAcp => &["GROK_HOME", "XDG_CONFIG_HOME"],
        ProviderDriverKind::AgyAcp
        | ProviderDriverKind::GrokBot
        | ProviderDriverKind::OpenAiResponses
        | ProviderDriverKind::AnthropicMessages
        | ProviderDriverKind::GoogleGemini => &[],
    }
}

/// Makes a new instance's state directory (owner-only on Unix), failing with
/// [`std::io::ErrorKind::AlreadyExists`] when it is there already: the sign-in that makes it is
/// the only one that fills or removes it.
pub fn claim_instance_dir(dir: &Path) -> std::io::Result<()> {
    if let Some(parent) = dir.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::create_dir(dir)?;
    ensure_instance_dir(dir)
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
    let apart =
        data_dir.is_some() || has_agy_state_dir_arg(profile) || profile.uses_default_isolated_dir();
    if apart && !profile.is_builtin_default() {
        AgySignIn::Unavailable
    } else {
        AgySignIn::Shared
    }
}

/// Builds `agy acp` extra CLI arguments. An instance with a home of its own ([`agy_home`]) keeps
/// its files in that home's `.gemini`, where every `agy` command finds them, `agy usage` too;
/// otherwise `--gemini-dir <dir>` is prepended when `data_dir` is set and the arguments name no
/// directory.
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
    fn cloning_detaches_old_state_and_preserves_unrelated_flags() {
        let mut p = new_instance(ProviderId::agy(), ProviderDriverKind::AgyAcp);
        p.command_args = ["--a", "--gemini_dir", "old", "--gemini-dir=other", "--b"]
            .map(str::to_owned)
            .into();
        p.data_dir = Some("old".into());
        assert!(!supports_native_login(&p, None));
        detach_state_dir(&mut p);
        assert!(p.data_dir.is_none());
        assert_eq!(p.command_args, ["--a", "--b"]);
    }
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

        let grok_bot_builtin = new_instance(ProviderId::grok_bot(), ProviderDriverKind::GrokBot);
        assert_eq!(grok_bot_builtin.auth, ApiKeySource::None);
        assert!(!grok_bot_builtin.cli_default_state);
        assert!(!grok_bot_builtin.uses_default_isolated_dir());
        let grok_bot_2 = new_instance(id("grok-bot-2"), ProviderDriverKind::GrokBot);
        assert_eq!(grok_bot_2.auth, ApiKeySource::Stored);
        assert!(!grok_bot_2.cli_default_state);
        assert!(!grok_bot_2.uses_default_isolated_dir());
        assert!(state_dir_vars(ProviderDriverKind::GrokBot).is_empty());

        let mut grok_bot_clone = grok_bot_builtin;
        grok_bot_clone.cli_default_state = true;
        detach_sign_in(&mut grok_bot_clone);
        assert_eq!(grok_bot_clone.auth, ApiKeySource::Stored);
        assert!(!grok_bot_clone.cli_default_state);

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

    #[test]
    fn the_dashboard_signs_in_only_installation_cli_logins() {
        let id = |raw: &str| ProviderId::try_new(raw).unwrap();
        let root = Path::new("/state");
        let native = |p: &ProviderProfileConfig| supports_native_login(p, Some(root));
        // An agy instance signs in on its own only where a home keeps a sign-in apart.
        assert_eq!(
            native(&new_instance(id("agy-2"), ProviderDriverKind::AgyAcp)),
            ISOLATES_SIGN_IN
        );
        assert!(native(&new_instance(
            ProviderId::agy(),
            ProviderDriverKind::AgyAcp
        )));
        let codex = new_instance(id("codex-2"), ProviderDriverKind::CodexAppServer);
        assert!(native(&codex));
        let mut keyed = codex.clone();
        keyed.auth = ApiKeySource::Stored;
        assert!(!native(&keyed));
        let mut custom = codex.clone();
        custom.command = Some("/opt/codex".into());
        assert!(!native(&custom));
        // `grok login` signs a Grok instance in too, unless it uses an API key.
        let grok = new_instance(id("grok-2"), ProviderDriverKind::GrokAcp);
        assert!(native(&grok));
        let mut grok_key = grok;
        grok_key.auth = ApiKeySource::Stored;
        assert!(!native(&grok_key));
        assert!(!native(&new_instance(
            id("openai-2"),
            ProviderDriverKind::OpenAiResponses
        )));
        // A fork pinned to another instance's managed directory is still the installation's.
        let shared = fork(
            &codex,
            id("codex-2-fork"),
            Some(root.join("providers/codex-2")),
        );
        assert!(native(&shared) && !supports_native_login(&shared, None));
        let mut elsewhere = codex;
        elsewhere.data_dir = Some("/state/other/codex-2".into());
        assert!(!native(&elsewhere));

        // Grok Bot signs in via browser PKCE for both built-in (`None`) and isolated (`Stored`)
        // instances on the official Cursor endpoint, unless bound to an env var or custom launch.
        let gb_builtin = new_instance(ProviderId::grok_bot(), ProviderDriverKind::GrokBot);
        assert!(native(&gb_builtin));
        let gb_second = new_instance(id("grok-bot-2"), ProviderDriverKind::GrokBot);
        assert_eq!(gb_second.auth, ApiKeySource::Stored);
        assert!(native(&gb_second));
        let mut gb_trailing = gb_second.clone();
        gb_trailing.endpoint = Some("https://api2.cursor.sh/".into());
        assert!(native(&gb_trailing));
        let mut gb_no_ep = gb_second.clone();
        gb_no_ep.endpoint = None;
        assert!(native(&gb_no_ep));
        let mut gb_env = gb_second.clone();
        gb_env.auth = ApiKeySource::Env {
            var: "CURSOR_ACCESS_TOKEN".into(),
        };
        assert!(!native(&gb_env));
        let mut gb_custom_ep = gb_second.clone();
        gb_custom_ep.endpoint = Some("https://relay.example.com".into());
        assert!(!native(&gb_custom_ep));
        let mut gb_cmd = gb_second.clone();
        gb_cmd.command = Some("/opt/sand".into());
        assert!(!native(&gb_cmd));
        let mut gb_args = gb_second.clone();
        gb_args.command_args = vec!["--flag".into()];
        assert!(!native(&gb_args));
        let mut gb_dir = gb_second.clone();
        gb_dir.data_dir = Some("/state/providers/grok-bot-2".into());
        assert!(!native(&gb_dir));
        let mut gb_proxy = gb_second;
        gb_proxy.proxy =
            Some(liftgate_types::config::ProxyUrl::try_new("http://127.0.0.1:7890").unwrap());
        assert!(!native(&gb_proxy));
    }

    #[test]
    fn a_fork_signs_in_where_its_source_does() {
        let id = |raw: &str| ProviderId::try_new(raw).unwrap();
        let builtin = new_instance(ProviderId::agy(), ProviderDriverKind::AgyAcp);
        let of_builtin = fork(&builtin, id("agy-fast"), None);
        assert!(of_builtin.cli_default_state && of_builtin.data_dir.is_none());
        assert!(!of_builtin.uses_default_isolated_dir());
        assert_eq!(
            of_builtin.display_name,
            "Google Antigravity (agy acp) (agy-fast)"
        );

        let isolated = new_instance(id("agy-2"), ProviderDriverKind::AgyAcp);
        let managed = PathBuf::from("/state/providers/agy-2");
        let of_isolated = fork(&isolated, id("agy-2-fork"), Some(managed.clone()));
        assert_eq!(of_isolated.data_dir, Some(managed));
        assert!(!of_isolated.cli_default_state);

        let mut flagged = isolated.clone();
        flagged.command_args = vec!["--gemini-dir=/elsewhere".into()];
        let of_flagged = fork(&flagged, id("agy-3"), Some("/ignored".into()));
        assert_eq!(of_flagged.command_args, flagged.command_args);
        assert!(of_flagged.data_dir.is_none() && !of_flagged.cli_default_state);

        // Without a state root nothing resolves; an isolated source keeps the fork isolated.
        let rootless = fork(&isolated, id("agy-2-copy"), None);
        assert!(!rootless.cli_default_state && rootless.uses_default_isolated_dir());

        let mut keyed = new_instance(id("corp"), ProviderDriverKind::AnthropicMessages);
        keyed.endpoint = Some("https://llm.corp.example".into());
        keyed.enabled = false;
        let of_keyed = fork(&keyed, id("corp-fork"), None);
        assert!(of_keyed.enabled);
        assert_eq!(
            (of_keyed.auth, of_keyed.endpoint),
            (keyed.auth, keyed.endpoint)
        );
        assert!(of_keyed.data_dir.is_none() && !of_keyed.cli_default_state);

        // Forking a Grok Bot profile on desktop sign-in (`None`) marks `cli_default_state = true`
        // so the fork shares desktop sign-in, whereas forking a `Stored` instance keeps `Stored`.
        let gb_desktop = new_instance(ProviderId::grok_bot(), ProviderDriverKind::GrokBot);
        let of_gb_desktop = fork(&gb_desktop, id("grok-bot-fast"), None);
        assert_eq!(of_gb_desktop.auth, ApiKeySource::None);
        assert!(of_gb_desktop.cli_default_state && of_gb_desktop.data_dir.is_none());

        let gb_stored = new_instance(id("grok-bot-2"), ProviderDriverKind::GrokBot);
        let of_gb_stored = fork(&gb_stored, id("grok-bot-2-fork"), None);
        assert_eq!(of_gb_stored.auth, ApiKeySource::Stored);
        assert!(!of_gb_stored.cli_default_state && of_gb_stored.data_dir.is_none());
    }

    #[test]
    fn an_agy_instance_signs_in_in_its_own_home_or_not_at_all() {
        let id = |raw: &str| ProviderId::try_new(raw).unwrap();
        let root = Some(Path::new("/state"));
        let dir = Path::new("/state/providers/agy-2");
        let isolated = new_instance(id("agy-2"), ProviderDriverKind::AgyAcp);
        let own = if ISOLATES_SIGN_IN {
            AgySignIn::Own(AgyHome::new(dir))
        } else {
            AgySignIn::Unavailable
        };
        assert_eq!(agy_sign_in(&isolated, Some(dir), root), own);
        // Without a directory an isolated instance has nowhere to keep a sign-in.
        assert_eq!(agy_sign_in(&isolated, None, root), AgySignIn::Unavailable);
        // A fork pinned to that directory signs in there too.
        let twin = fork(&isolated, id("agy-twin"), Some(dir.to_path_buf()));
        assert_eq!(agy_sign_in(&twin, Some(dir), root), own);

        // A directory the person chose is never taken over as a home: it keeps the
        // `--gemini-dir` layout, and the instance cannot sign in on its own.
        let chosen_dir = Path::new("/home/me/agy-data");
        let mut chosen = isolated.clone();
        chosen.data_dir = Some(chosen_dir.to_path_buf());
        assert_eq!(
            agy_sign_in(&chosen, Some(chosen_dir), root),
            AgySignIn::Unavailable
        );
        assert_eq!(
            build_agy_extra_args(&chosen, Some(chosen_dir), root),
            ["--gemini-dir", "/home/me/agy-data"]
        );

        // The built-in instance and forks of it keep the user's own sign-in.
        let builtin = new_instance(ProviderId::agy(), ProviderDriverKind::AgyAcp);
        assert_eq!(agy_sign_in(&builtin, None, root), AgySignIn::Shared);
        let fast = fork(&builtin, id("agy-fast"), None);
        assert_eq!(agy_sign_in(&fast, None, root), AgySignIn::Shared);

        // A directory chosen by arguments is the user's sign-in for the built-in instance and
        // nobody's for another one.
        let mut flagged = isolated.clone();
        flagged.command_args = vec!["--gemini-dir=/elsewhere".into()];
        assert_eq!(
            agy_sign_in(&flagged, Some(dir), root),
            AgySignIn::Unavailable
        );
        let mut builtin_flagged = builtin;
        builtin_flagged.command_args = flagged.command_args.clone();
        assert_eq!(agy_sign_in(&builtin_flagged, None, root), AgySignIn::Shared);

        let codex = new_instance(id("codex-2"), ProviderDriverKind::CodexAppServer);
        assert_eq!(agy_home(&codex, Some(dir), root), None);
    }

    #[test]
    fn build_agy_extra_args_preserves_explicit_hyphen_and_underscore_gemini_dir_flags() {
        let base_dir = Path::new("/tmp/isolated");
        let mut profile = ProviderProfileConfig::builtin(
            ProviderId::try_new("agy-2").unwrap(),
            ProviderDriverKind::AgyAcp,
        );

        // A home of its own holds the files; elsewhere `--gemini-dir` points at them.
        let expected: Vec<String> = if ISOLATES_SIGN_IN {
            Vec::new()
        } else {
            vec!["--gemini-dir".to_owned(), "/tmp/isolated".to_owned()]
        };
        assert_eq!(
            build_agy_extra_args(&profile, Some(base_dir), None),
            expected
        );

        for explicit in [
            vec!["--gemini-dir".to_owned(), "/custom".to_owned()],
            vec!["--gemini_dir".to_owned(), "/custom".to_owned()],
            vec!["--gemini-dir=/custom".to_owned()],
            vec!["--gemini_dir=/custom".to_owned()],
        ] {
            profile.command_args = explicit.clone();
            assert_eq!(
                build_agy_extra_args(&profile, Some(base_dir), None),
                explicit
            );
        }
    }
}
