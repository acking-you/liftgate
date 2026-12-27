use super::*;
use liftgate_types::provider::extract_endpoint_host;

fn driver_for(id: &ProviderId, explicit: Option<&str>) -> Result<ProviderDriverKind, CliError> {
    if let Some(raw) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return ProviderDriverKind::from_slug(raw).ok_or_else(|| CliError::UnknownProviderDriver {
            raw: raw.to_owned(),
        });
    }
    match id.as_str() {
        ProviderId::AGY => Ok(ProviderDriverKind::AgyAcp),
        ProviderId::OPENAI => Ok(ProviderDriverKind::OpenAiResponses),
        ProviderId::ANTHROPIC => Ok(ProviderDriverKind::AnthropicMessages),
        ProviderId::GEMINI => Ok(ProviderDriverKind::GoogleGemini),
        ProviderId::CODEX_APP_SERVER => Ok(ProviderDriverKind::CodexAppServer),
        ProviderId::GROK_ACP => Ok(ProviderDriverKind::GrokAcp),
        ProviderId::CLAUDE_CODE => Ok(ProviderDriverKind::ClaudeCode),
        ProviderId::CODEBUDDY => Ok(ProviderDriverKind::CodeBuddyAcp),
        ProviderId::GROK_BOT => Ok(ProviderDriverKind::GrokBot),
        ProviderId::GEMINI_APP => Ok(ProviderDriverKind::GeminiApp),
        ProviderId::PI => Ok(ProviderDriverKind::PiRpc),
        ProviderId::OMP => Ok(ProviderDriverKind::OmpRpc),
        other => Err(CliError::CustomProviderNeedsDriver {
            id: other.to_owned(),
        }),
    }
}

pub(super) fn read_secret(input: SecretInput) -> Result<String, CliError> {
    let raw = match input {
        SecretInput::Provided(secret) => secret,
        SecretInput::Stdin => {
            let mut buf = String::new();
            std::io::stdin()
                .take(MAX_STDIN_SECRET_BYTES)
                .read_to_string(&mut buf)
                .map_err(|source| CliError::ReadApiKey { source })?;
            buf
        }
    };
    let secret = raw.trim().to_owned();
    if secret.is_empty() {
        return Err(CliError::EmptyApiKey);
    }
    Ok(secret)
}

/// The secret to store for `profile`: a Grok Bot token or credential bundle is checked and
/// stored as its vault JSON; any other key as given.
pub(super) fn stored_secret(
    profile: &ProviderProfileConfig,
    raw: String,
) -> Result<String, CliError> {
    if profile.driver != ProviderDriverKind::GrokBot {
        return Ok(raw);
    }
    liftgate_grok_bot_auth::StoredGrokBotCredentials::parse_vault_value(&raw)
        .map(|creds| creds.to_vault_json())
        .map_err(|source| CliError::GrokBotAuth {
            id: profile.id.to_string(),
            source,
        })
}

fn readiness_hint(
    id: &ProviderId,
    readiness: Option<ProviderReadiness>,
    profile: Option<&ProviderProfileConfig>,
    is_new: bool,
) -> Option<String> {
    if is_new
        && let Some(p) = profile
        && p.driver == ProviderDriverKind::AgyAcp
        && (p.uses_default_isolated_dir() || p.explicit_data_dir().is_some())
    {
        return Some(format!(
            "Sign in to this instance with `lg provider login {id}`."
        ));
    }
    match readiness? {
        ProviderReadiness::MissingCredentials => {
            if let Some(p) = profile
                && p.driver == ProviderDriverKind::CodexAppServer
                && p.codex_base_url().is_none()
                && (p.uses_default_isolated_dir() || p.explicit_data_dir().is_some())
            {
                Some(format!(
                    "`{id}` has no credentials yet: run `lg provider login {id} --cli` or `lg provider login {id}`."
                ))
            } else {
                let missing = profile.map_or("API key", |p| p.driver.credential_name());
                Some(format!(
                    "`{id}` has no {missing} yet: run `lg provider login {id}`."
                ))
            }
        }
        ProviderReadiness::Disabled => Some(format!(
            "`{id}` is disabled: run `lg provider enable {id}`."
        )),
        ProviderReadiness::Ready | ProviderReadiness::Unknown => None,
    }
}

/// `--proxy`: `off` (or `none`, `direct`), `inherit` (or `default`), a saved proxy's ID, or a
/// URL of the instance's own.
fn apply_proxy_flag(
    reg: &ProviderRuntimeRegistry,
    profile: &mut ProviderProfileConfig,
    raw: &str,
) -> Result<(), CliError> {
    let choice = if is_proxy_disable_keyword(raw) {
        ProxyChoice::Direct
    } else if raw.eq_ignore_ascii_case("inherit") || raw.eq_ignore_ascii_case("default") {
        ProxyChoice::Default
    } else {
        match parse_proxy_arg(raw, |id| Ok(reg.proxy_url(id).map(|_| id.clone())))? {
            ProxyArg::Saved(id) => ProxyChoice::Saved(id),
            ProxyArg::Address(url) => ProxyChoice::Url(url),
        }
    };
    profile.set_proxy_choice(choice);
    Ok(())
}

fn optional_model(raw: &str) -> Result<Option<ModelId>, CliError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        Ok(None)
    } else {
        Ok(Some(ModelId::try_new(trimmed)?))
    }
}

pub(super) async fn add_provider(
    state_paths: &StatePaths,
    link: &GatewayLink,
    args: ProviderAddArgs,
    secret: SecretInput,
) -> Result<ProviderMutationReport, CliError> {
    link.require_local()?;
    let reg = load_local_registry(state_paths)?;
    let cloned_from = match args
        .from
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw_from) => {
            let from_id = parse_provider_id(raw_from)?;
            let mut src = reg
                .config_snapshot()
                .get(&from_id)
                .cloned()
                .ok_or_else(|| unknown_provider(&from_id))?;
            liftgate_provider_instances::detach_sign_in(&mut src);
            Some(src)
        }
        None => None,
    };

    let explicit_driver = args
        .driver
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|raw| {
            ProviderDriverKind::from_slug(raw).ok_or_else(|| CliError::UnknownProviderDriver {
                raw: raw.to_owned(),
            })
        })
        .transpose()?;

    let explicit_id = args.id.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let id = match explicit_id {
        Some(raw) => parse_provider_id(raw)?,
        None => {
            let driver = explicit_driver
                .or_else(|| cloned_from.as_ref().map(|p| p.driver))
                .ok_or(CliError::ProviderAddNeedsIdOrDriver)?;
            reg.fresh_instance_id(driver).map_err(registry_error)?
        }
    };

    let existing = reg.config_snapshot().get(&id).cloned();
    let is_new = existing.is_none();
    let mut profile = match existing {
        Some(profile) => profile,
        None => match cloned_from {
            Some(mut src) => {
                let driver = explicit_driver.unwrap_or(src.driver);
                src.id = id.clone();
                src.display_name = driver.default_instance_display_name(&id);
                src
            }
            None => {
                let driver = driver_for(&id, args.driver.as_deref())?;
                liftgate_provider_instances::new_instance(id.clone(), driver)
            }
        },
    };

    let before = profile.clone();
    profile.driver = explicit_driver.unwrap_or(before.driver);
    if let Some(enabled) = args.code_mode {
        if profile.driver != ProviderDriverKind::ClaudeCode {
            return Err(CliError::NativeLaunch(
                "--code-mode is only available for Claude Code instances",
            ));
        }
        profile.code_mode = Some(enabled);
    }
    if profile.driver == ProviderDriverKind::ClaudeCode
        && (args.api_key_env.is_some() || args.api_key_stdin)
    {
        return Err(registry_error(ProviderRegistryError::ClaudeCodeIsolation));
    }
    let of_vendor = |ep: &str| {
        let vendor = before.driver.default_endpoint();
        extract_endpoint_host(ep) == vendor.and_then(extract_endpoint_host)
    };
    if profile.driver != before.driver && before.endpoint.as_deref().is_none_or(of_vendor) {
        // The vendor of the old driver is no server for the new one.
        profile.endpoint = profile.driver.default_endpoint().map(str::to_owned);
    }
    profile.drop_idle_endpoint();
    if let Some(name) = args
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        name.clone_into(&mut profile.display_name);
    }
    if let Some(ep) = args.endpoint.as_deref().map(str::trim) {
        profile.endpoint = (!ep.is_empty()).then(|| ep.to_owned());
        if !profile.endpoint_fits() {
            return Err(registry_error(ProviderRegistryError::EndpointUnsupported {
                driver: profile.driver.display_name(),
            }));
        }
    }
    let keeps_key = profile.keeps_key_of(&before);
    if !keeps_key {
        // The registry forgets a stored one.
        profile.auth = liftgate_provider_instances::own_sign_in(profile.driver);
    }
    if let Some(model) = args
        .default_model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        profile.default_model = ModelId::try_new(model)?;
    }
    if let Some(raw) = args.fast_model.as_deref() {
        profile.fast_model = optional_model(raw)?;
    }
    if let Some(raw) = args.title_model.as_deref() {
        profile.title_model = optional_model(raw)?;
    }
    if let Some(bin) = args.bin {
        profile.command = Some(bin);
    }
    if let Some(dir) = args.data_dir {
        profile.data_dir = normalize_cli_data_dir(&dir);
    }
    if let Some(raw) = args
        .proxy
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        apply_proxy_flag(&reg, &mut profile, raw)?;
    }
    if let Some(raw) = args.opt.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        profile.optimization = if matches!(raw.to_ascii_lowercase().as_str(), "inherit" | "clear") {
            None
        } else {
            Some(OptimizationPolicy::from_slug(raw).ok_or_else(|| {
                CliError::InvalidOptimizationMode {
                    raw: raw.to_owned(),
                }
            })?)
        };
    }

    let secret_to_store = if args.api_key_stdin {
        profile.auth = ApiKeySource::Stored;
        Some(stored_secret(&profile, read_secret(secret)?)?)
    } else if let Some(var) = args
        .api_key_env
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        profile.auth = ApiKeySource::Env {
            var: var.to_owned(),
        };
        // It is meant for this server, even if the old one had the same.
        (!keeps_key).then(String::new)
    } else if args.clear_auth {
        profile.auth = ApiKeySource::None;
        Some(String::new())
    } else {
        None
    };

    let saved_profile = profile.clone();
    if is_new {
        // Never overwrite an instance created meanwhile (say, from the dashboard) or adopt a
        // removed instance's retained login; `--data-dir` reuses a directory on purpose.
        if !reg
            .create_provider(profile, secret_to_store)
            .map_err(registry_error)?
        {
            return Err(if explicit_id.is_none() {
                CliError::ProviderIdTaken { id: id.to_string() }
            } else {
                CliError::ProviderExists { id: id.to_string() }
            });
        }
    } else {
        reg.upsert_provider(profile, secret_to_store)
            .map_err(registry_error)?;
    }
    if args.make_active {
        reg.set_active_provider(&id).map_err(registry_error)?;
    }
    let sync = link.sync_local_change().await;
    Ok(ProviderMutationReport {
        headline: if is_new {
            format!("Added provider `{id}`")
        } else {
            format!("Updated provider `{id}`")
        },
        provider_id: id.as_str().to_owned(),
        active_provider: reg.active_provider().as_str().to_owned(),
        sync,
        hint: readiness_hint(&id, reg.readiness(&id), Some(&saved_profile), is_new),
    })
}

pub(super) async fn fork_provider(
    state_paths: &StatePaths,
    link: &GatewayLink,
    args: ProviderForkArgs,
) -> Result<ProviderMutationReport, CliError> {
    link.require_local()?;
    let source = parse_provider_id(&args.source)?;
    let id = args
        .id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(parse_provider_id)
        .transpose()?;
    let reg = load_local_registry(state_paths)?;
    let forked = reg
        .fork_provider(&source, id.clone(), args.name.as_deref())
        .map_err(registry_error)?;
    let Some(forked) = forked else {
        return Err(CliError::ProviderExists {
            id: id.map_or_else(|| format!("{source}-fork"), |id| id.to_string()),
        });
    };
    if args.make_active {
        reg.set_active_provider(&forked).map_err(registry_error)?;
    }
    let sync = link.sync_local_change().await;
    Ok(ProviderMutationReport {
        headline: format!("Forked `{source}` as `{forked}`; both sign in to the same account"),
        provider_id: forked.as_str().to_owned(),
        active_provider: reg.active_provider().as_str().to_owned(),
        sync,
        hint: None,
    })
}

pub(super) async fn logout_provider(
    state_paths: &StatePaths,
    link: &GatewayLink,
    raw_id: &str,
) -> Result<ProviderMutationReport, CliError> {
    link.require_local()?;
    let id = parse_provider_id(raw_id)?;
    let reg = load_local_registry(state_paths)?;
    let mut profile = reg
        .config_snapshot()
        .get(&id)
        .cloned()
        .ok_or_else(|| unknown_provider(&id))?;
    let driver = profile.driver;
    if driver == ProviderDriverKind::GeminiApp {
        return Err(CliError::ConnectsInDashboard {
            id: id.as_str().to_owned(),
        });
    }
    if matches!(profile.auth, ApiKeySource::Stored) {
        // Back to how a new instance signs in: a built-in reads its variable again, any other
        // instance waits for a key (or login) of its own, never the built-in's variable.
        profile.auth = liftgate_provider_instances::new_instance(id.clone(), profile.driver).auth;
    }
    reg.upsert_provider(profile, Some(String::new()))
        .map_err(registry_error)?;
    let readiness = reg.readiness(&id);
    let profile_after = reg.config_snapshot().get(&id).cloned();
    let sync = link.sync_local_change().await;
    Ok(ProviderMutationReport {
        headline: format!("Forgot the stored {} of `{id}`", driver.credential_name()),
        provider_id: id.as_str().to_owned(),
        active_provider: reg.active_provider().as_str().to_owned(),
        sync,
        hint: readiness_hint(&id, readiness, profile_after.as_ref(), false),
    })
}

pub(super) async fn use_provider(
    state_paths: &StatePaths,
    link: &GatewayLink,
    raw_id: &str,
) -> Result<ProviderMutationReport, CliError> {
    let id = parse_provider_id(raw_id)?;
    let headline = format!("New sessions now use `{id}`; running sessions keep their provider");
    if let GatewayLink::Remote(client) = link {
        client.set_active_provider(id.as_str()).await?;
        let snap = snapshot_from_telemetry(client.fetch_telemetry().await?);
        let readiness = snap
            .providers
            .iter()
            .find(|p| p.id == id.as_str())
            .map(|p| p.status);
        return Ok(ProviderMutationReport {
            headline,
            provider_id: id.as_str().to_owned(),
            active_provider: snap.active_provider,
            sync: GatewaySync::Remote,
            hint: readiness_hint(&id, readiness, None, false),
        });
    }
    let reg = load_local_registry(state_paths)?;
    reg.set_active_provider(&id).map_err(registry_error)?;
    let profile_after = reg.config_snapshot().get(&id).cloned();
    let sync = link.sync_local_change().await;
    Ok(ProviderMutationReport {
        headline,
        provider_id: id.as_str().to_owned(),
        active_provider: id.as_str().to_owned(),
        sync,
        hint: readiness_hint(&id, reg.readiness(&id), profile_after.as_ref(), false),
    })
}

pub(super) async fn set_enabled(
    state_paths: &StatePaths,
    link: &GatewayLink,
    raw_id: &str,
    enabled: bool,
) -> Result<ProviderMutationReport, CliError> {
    link.require_local()?;
    let id = parse_provider_id(raw_id)?;
    let reg = load_local_registry(state_paths)?;
    reg.set_provider_enabled(&id, enabled)
        .map_err(registry_error)?;
    let profile_after = reg.config_snapshot().get(&id).cloned();
    let sync = link.sync_local_change().await;
    Ok(ProviderMutationReport {
        headline: if enabled {
            format!("Enabled provider `{id}`")
        } else {
            format!("Disabled provider `{id}`; requests routed to it are rejected")
        },
        provider_id: id.as_str().to_owned(),
        active_provider: reg.active_provider().as_str().to_owned(),
        sync,
        hint: if enabled {
            readiness_hint(&id, reg.readiness(&id), profile_after.as_ref(), false)
        } else {
            None
        },
    })
}

fn normalize_cli_data_dir_with_base(
    dir: &std::path::Path,
    base: Option<&std::path::Path>,
) -> Option<std::path::PathBuf> {
    if dir.to_string_lossy().trim().is_empty() {
        return None;
    }
    if let Some(cwd) = base {
        Some(liftgate_server::provider_runtime::resolve_data_dir_against(
            cwd, dir,
        ))
    } else {
        Some(dir.to_path_buf())
    }
}

fn normalize_cli_data_dir(dir: &std::path::Path) -> Option<std::path::PathBuf> {
    let cwd = std::env::current_dir().ok();
    normalize_cli_data_dir_with_base(dir, cwd.as_deref())
}

/// After a CLI sign-in, a Codex or Grok profile signs in with that login: a key it had, stored
/// or named, is dropped.
pub(super) fn select_cli_auth(
    reg: &liftgate_server::provider_runtime::ProviderRuntimeRegistry,
    mut profile: ProviderProfileConfig,
) -> Result<(), CliError> {
    let id = profile.id.clone();
    if !matches!(profile.auth, ApiKeySource::None) || reg.has_stored_key(&id) {
        profile.auth = ApiKeySource::None;
        reg.upsert_provider(profile, Some(String::new()))
            .map_err(registry_error)?;
    }
    Ok(())
}

pub(super) async fn remove_provider(
    state_paths: &StatePaths,
    link: &GatewayLink,
    args: ProviderRemoveArgs,
) -> Result<ProviderMutationReport, CliError> {
    link.require_local()?;
    let id = parse_provider_id(&args.id)?;
    let reg = load_local_registry(state_paths)?;
    let is_builtin = ProviderId::is_builtin_id_or_alias(id.as_str());
    let profile = reg.profile(&id);
    if !reg.remove_provider(&id).map_err(registry_error)? {
        return Err(unknown_provider(&id));
    }
    let settled = match profile {
        Some(profile) => {
            reg.settle_removed_state_dir(&profile, args.purge)
                .map_err(|err| match err {
                    ProviderRegistryError::DeleteStateDir { path, source } => {
                        CliError::StateIo { path, source }
                    }
                    other => registry_error(other),
                })?
        }
        None => None,
    };
    let hint = settled.and_then(|settled| match settled {
        RemovedStateDir::Deleted(_) => None,
        RemovedStateDir::Kept(dir) => Some(format!(
            "Isolated profile data was left at `{}`; delete it manually if no longer needed.",
            dir.display()
        )),
        RemovedStateDir::Shared { dir, by } => Some(format!(
            "Preserved `{}` because provider `{by}` uses this directory tree.",
            dir.display()
        )),
        RemovedStateDir::Custom(dir) => Some(format!(
            "Custom data directory `{}` was preserved.",
            dir.display()
        )),
    });
    let _ = liftgate_resumable_sessions::forget_provider_in_file(
        &state_paths.resumable_sessions_file(),
        id.as_str(),
    );
    let sync = link.sync_local_change().await;
    Ok(ProviderMutationReport {
        headline: if is_builtin {
            format!("Reset built-in provider `{id}` to defaults and forgot its stored key")
        } else {
            format!("Removed provider `{id}`")
        },
        provider_id: id.as_str().to_owned(),
        active_provider: reg.active_provider().as_str().to_owned(),
        sync,
        hint,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_temp_dir(label: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "liftgate-provider-mutations-{label}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn add_args(id: &str, driver: &str) -> ProviderAddArgs {
        ProviderAddArgs {
            id: Some(id.to_owned()),
            driver: Some(driver.to_owned()),
            from: None,
            name: None,
            endpoint: None,
            code_mode: None,
            default_model: None,
            fast_model: None,
            title_model: None,
            api_key_env: None,
            api_key_stdin: false,
            clear_auth: false,
            proxy: None,
            bin: None,
            data_dir: None,
            opt: None,
            make_active: false,
        }
    }

    #[tokio::test]
    async fn signing_out_and_adding_keep_each_instance_on_its_own_sign_in() {
        let root = unique_temp_dir("own-sign-in");
        let paths = StatePaths::resolve(Some(root.clone())).unwrap();
        let reg = load_local_registry(&paths).unwrap();
        let id = ProviderId::try_new("openai-2").unwrap();
        let keyed = liftgate_provider_instances::new_instance(
            id.clone(),
            ProviderDriverKind::OpenAiResponses,
        );
        reg.upsert_provider(keyed, Some("test-only".into()))
            .unwrap();
        logout_provider(&paths, &GatewayLink::Offline, "openai-2")
            .await
            .unwrap();
        let after = load_local_registry(&paths).unwrap();
        // Signed out, it waits for a key of its own instead of reading OPENAI_API_KEY.
        assert_eq!(after.profile(&id).unwrap().auth, ApiKeySource::Stored);
        assert!(!after.has_stored_key(&id));

        // A new explicit ID never adopts a removed instance's retained login directory, unless
        // the directory is passed on purpose.
        let retained = after
            .default_instance_data_dir(
                ProviderDriverKind::AgyAcp,
                &ProviderId::try_new("agy-9").unwrap(),
            )
            .unwrap();
        std::fs::create_dir_all(&retained).unwrap();
        let err = add_provider(
            &paths,
            &GatewayLink::Offline,
            add_args("agy-9", "agy-acp"),
            SecretInput::Stdin,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, CliError::ProviderExists { .. }));
        let mut on_purpose = add_args("agy-9", "agy-acp");
        on_purpose.data_dir = Some(retained);
        add_provider(
            &paths,
            &GatewayLink::Offline,
            on_purpose,
            SecretInput::Stdin,
        )
        .await
        .unwrap();

        // A key stays with the server it is for. It follows an instance neither to the vendor of
        // another driver, nor to an address that is new to a Codex instance. The same goes for the
        // variable that holds it, unless it is named again. Without them it signs in like a new one.
        const VAR: &str = "KEY_FOR_THE_OLD_VENDOR";
        const CORP: &str = "https://llm.example.test/v1";
        const OTHER: &str = "https://other.example.test/v1";
        const CLAUDE: &str = "https://api.anthropic.com";
        const OPENAI: &str = "https://api.openai.com/v1/";
        let old_key = ApiKeySource::Env {
            var: VAR.to_owned(),
        };
        let keyed = |id: &str, driver, endpoint: Option<&str>| {
            let id = ProviderId::try_new(id).unwrap();
            let mut keyed = liftgate_provider_instances::new_instance(id, driver);
            keyed.auth = old_key.clone();
            keyed.endpoint = endpoint.map(str::to_owned);
            let reg = load_local_registry(&paths).unwrap();
            reg.upsert_provider(keyed, Some("test-only".into()))
                .unwrap();
        };
        let http = ProviderDriverKind::OpenAiResponses;
        let codex = "codex-app-server";
        keyed("moved", http, Some(OPENAI));
        keyed("corp", http, Some(CORP));
        keyed("corp-2", http, Some(CORP));
        keyed("mine", ProviderDriverKind::CodexAppServer, None);
        let at = |endpoint: &str, args| ProviderAddArgs {
            endpoint: Some(endpoint.to_owned()),
            ..args
        };
        let from_claude = ProviderAddArgs {
            from: Some("anthropic".to_owned()),
            ..add_args("codex-2", codex)
        };
        let named_again = ProviderAddArgs {
            api_key_env: Some(VAR.to_owned()),
            ..at(OTHER, add_args("corp", codex))
        };
        for (args, endpoint, [keeps_key, keeps_var]) in [
            (from_claude, None, [false, false]),
            (add_args("moved", "anthropic"), Some(CLAUDE), [false, false]),
            (add_args("corp", codex), Some(CORP), [true, true]),
            (named_again, Some(OTHER), [false, true]),
            (add_args("corp", "grok-acp"), None, [false, false]),
            (
                at(CLAUDE, add_args("corp-2", "anthropic")),
                Some(CLAUDE),
                [false, false],
            ),
            (at(OPENAI, add_args("mine", codex)), None, [true, true]),
            (
                at(CORP, add_args("mine", codex)),
                Some(CORP),
                [false, false],
            ),
        ] {
            let id = ProviderId::try_new(args.id.as_deref().unwrap()).unwrap();
            add_provider(&paths, &GatewayLink::Offline, args, SecretInput::Stdin)
                .await
                .unwrap();
            let after = load_local_registry(&paths).unwrap();
            let made = after.profile(&id).unwrap();
            assert_eq!(made.endpoint.as_deref(), endpoint);
            assert_eq!(after.has_stored_key(&id), keeps_key, "{id:?} {endpoint:?}");
            let auth = match keeps_var {
                true => old_key.clone(),
                false => liftgate_provider_instances::own_sign_in(made.driver),
            };
            assert_eq!(made.auth, auth, "{id:?} {endpoint:?}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
