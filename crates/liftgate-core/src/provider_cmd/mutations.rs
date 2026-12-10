use super::*;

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
        ProviderId::GROK_BOT => Ok(ProviderDriverKind::GrokBot),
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

pub(super) fn normalize_grok_bot_secret(id: &ProviderId, raw: &str) -> Result<String, CliError> {
    let parsed = liftgate_grok_bot_auth::StoredGrokBotCredentials::parse_vault_value(raw).map_err(
        |source| CliError::GrokBotAuth {
            id: id.as_str().to_owned(),
            source,
        },
    )?;
    parsed
        .to_vault_json()
        .map_err(|source| CliError::GrokBotAuth {
            id: id.as_str().to_owned(),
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
            if let Some(p) = profile {
                match p.driver {
                    ProviderDriverKind::GrokBot => {
                        if matches!(p.auth, ApiKeySource::None) {
                            Some(format!(
                                "`{id}` has no Grok Bot sign-in yet: sign in to Grok Bot.app or run `lg provider login {id}`."
                            ))
                        } else {
                            Some(format!(
                                "`{id}` has no Cursor sign-in yet: run `lg provider login {id}`."
                            ))
                        }
                    }
                    ProviderDriverKind::CodexAppServer
                        if p.uses_default_isolated_dir() || p.explicit_data_dir().is_some() =>
                    {
                        Some(format!(
                            "`{id}` has no credentials yet: run `lg provider login {id} --cli` or `lg provider login {id}`."
                        ))
                    }
                    ProviderDriverKind::GrokAcp
                        if p.uses_default_isolated_dir() || p.explicit_data_dir().is_some() =>
                    {
                        Some(format!(
                            "`{id}` has no credentials yet: run `lg provider login {id} --cli` or `lg provider login {id}`."
                        ))
                    }
                    ProviderDriverKind::AgyAcp
                    | ProviderDriverKind::CodexAppServer
                    | ProviderDriverKind::GrokAcp
                    | ProviderDriverKind::OpenAiResponses
                    | ProviderDriverKind::AnthropicMessages
                    | ProviderDriverKind::GoogleGemini => Some(format!(
                        "`{id}` has no API key yet: run `lg provider login {id}`."
                    )),
                }
            } else {
                Some(format!(
                    "`{id}` has no credentials yet: run `lg provider login {id}`."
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
        Some(mut profile) => {
            if let Some(driver) = explicit_driver {
                profile.driver = driver;
            }
            profile
        }
        None => match cloned_from {
            Some(mut src) => {
                src.id = id.clone();
                if let Some(driver) = explicit_driver {
                    src.driver = driver;
                }
                src.display_name = src.driver.default_instance_display_name(&id);
                src
            }
            None => {
                let driver = driver_for(&id, args.driver.as_deref())?;
                liftgate_provider_instances::new_instance(id.clone(), driver)
            }
        },
    };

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
        let raw_secret = read_secret(secret)?;
        let validated = if profile.driver == ProviderDriverKind::GrokBot {
            normalize_grok_bot_secret(&id, &raw_secret)?
        } else {
            raw_secret
        };
        Some(validated)
    } else if let Some(var) = args
        .api_key_env
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        profile.auth = ApiKeySource::Env {
            var: var.to_owned(),
        };
        None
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
        headline: if driver == ProviderDriverKind::GrokBot {
            format!("Forgot the stored sign-in credentials of `{id}`")
        } else {
            format!("Forgot the stored API key of `{id}`")
        },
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

    #[tokio::test]
    async fn remove_without_purge_leaves_managed_dir_and_does_not_suggest_rerunning_purge() {
        let root = unique_temp_dir("remove-hint");
        let state_paths = StatePaths::resolve(Some(root.clone())).unwrap();
        let reg = load_local_registry(&state_paths).unwrap();

        let id_keep = ProviderId::try_new("agy-keep").unwrap();
        let prof_keep = ProviderProfileConfig::builtin(id_keep.clone(), ProviderDriverKind::AgyAcp);
        let managed_keep = reg
            .default_instance_data_dir(ProviderDriverKind::AgyAcp, &id_keep)
            .unwrap();
        std::fs::create_dir_all(&managed_keep).unwrap();
        reg.upsert_provider(prof_keep, None).unwrap();

        let id_purge = ProviderId::try_new("agy-purge").unwrap();
        let prof_purge =
            ProviderProfileConfig::builtin(id_purge.clone(), ProviderDriverKind::AgyAcp);
        let managed_purge = reg
            .default_instance_data_dir(ProviderDriverKind::AgyAcp, &id_purge)
            .unwrap();
        std::fs::create_dir_all(&managed_purge).unwrap();
        reg.upsert_provider(prof_purge, None).unwrap();

        let report_keep = remove_provider(
            &state_paths,
            &GatewayLink::Offline,
            ProviderRemoveArgs {
                id: "agy-keep".to_owned(),
                purge: false,
            },
        )
        .await
        .unwrap();
        assert!(managed_keep.exists());
        let hint = report_keep
            .hint
            .expect("should inform user where data remains");
        assert!(hint.contains(&managed_keep.display().to_string()));
        assert!(
            !hint.contains("--purge"),
            "hint must not instruct re-running --purge after profile removal: {hint}"
        );

        // Re-running remove with --purge on an already removed provider errors cleanly.
        let retry = remove_provider(
            &state_paths,
            &GatewayLink::Offline,
            ProviderRemoveArgs {
                id: "agy-keep".to_owned(),
                purge: true,
            },
        )
        .await;
        assert!(retry.is_err());

        // Removing with --purge deletes the managed directory and emits no leftover hint.
        let report_purge = remove_provider(
            &state_paths,
            &GatewayLink::Offline,
            ProviderRemoveArgs {
                id: "agy-purge".to_owned(),
                purge: true,
            },
        )
        .await
        .unwrap();
        assert!(!managed_purge.exists());
        assert!(report_purge.hint.is_none());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn purging_an_instance_preserves_another_profiles_nested_state() {
        let root = unique_temp_dir("purge-shared");
        let paths = StatePaths::resolve(Some(root.clone())).unwrap();
        let reg = load_local_registry(&paths).unwrap();
        let owner = ProviderProfileConfig::builtin(
            ProviderId::try_new("agy-owner").unwrap(),
            ProviderDriverKind::AgyAcp,
        );
        let shared = reg
            .resolved_data_dir(&owner)
            .unwrap()
            .join("second-account");
        std::fs::create_dir_all(&shared).unwrap();
        std::fs::write(shared.join("marker"), b"peer state").unwrap();
        reg.upsert_provider(owner, None).unwrap();
        let mut peer = ProviderProfileConfig::builtin(
            ProviderId::try_new("agy-peer").unwrap(),
            ProviderDriverKind::AgyAcp,
        );
        peer.data_dir = Some(shared.clone());
        reg.upsert_provider(peer, None).unwrap();
        let report = remove_provider(
            &paths,
            &GatewayLink::Offline,
            ProviderRemoveArgs {
                id: "agy-owner".into(),
                purge: true,
            },
        )
        .await
        .unwrap();
        assert_eq!(std::fs::read(shared.join("marker")).unwrap(), b"peer state");
        assert!(report.hint.unwrap().contains("agy-peer"));
        let _ = std::fs::remove_dir_all(root);
    }

    fn add_args(id: &str, driver: &str) -> ProviderAddArgs {
        ProviderAddArgs {
            id: Some(id.to_owned()),
            driver: Some(driver.to_owned()),
            from: None,
            name: None,
            endpoint: None,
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
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn a_cli_fork_shares_the_sign_in_and_refuses_a_taken_id() {
        let root = unique_temp_dir("fork");
        let paths = StatePaths::resolve(Some(root.clone())).unwrap();
        let args = |id: Option<&str>| ProviderForkArgs {
            source: "agy".to_owned(),
            id: id.map(str::to_owned),
            name: None,
            make_active: true,
        };
        let report = fork_provider(&paths, &GatewayLink::Offline, args(None))
            .await
            .unwrap();
        assert_eq!(report.provider_id, "agy-fork");
        assert_eq!(report.active_provider, "agy-fork");
        let err = fork_provider(&paths, &GatewayLink::Offline, args(Some("agy-fork")))
            .await
            .unwrap_err();
        assert!(matches!(err, CliError::ProviderExists { .. }));
        let reg = load_local_registry(&paths).unwrap();
        assert!(
            reg.profile(&ProviderId::try_new("agy-fork").unwrap())
                .is_some_and(|p| p.cli_default_state)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn codex_cli_login_switches_stored_and_env_auth_to_none_and_clears_vault() {
        let temp = unique_temp_dir("codex-cli-auth");
        let reg = liftgate_server::provider_runtime::ProviderRuntimeRegistry::load_from_dir(
            &temp,
            &ModelId::fallback_primary(),
            None,
        )
        .unwrap();

        // Case 1: Codex profile with ApiKeySource::Stored and a vaulted key.
        let stored_id = ProviderId::try_new("codex-stored").unwrap();
        let mut stored_prof =
            ProviderProfileConfig::builtin(stored_id.clone(), ProviderDriverKind::CodexAppServer);
        stored_prof.auth = ApiKeySource::Stored;
        reg.upsert_provider(stored_prof.clone(), Some("sk-old-secret".to_owned()))
            .unwrap();
        assert!(reg.has_stored_key(&stored_id));

        select_cli_auth(&reg, stored_prof).unwrap();
        let after_stored = reg.profile(&stored_id).unwrap();
        assert_eq!(after_stored.auth, ApiKeySource::None);
        assert!(!reg.has_stored_key(&stored_id));
        let resolved_stored = reg
            .resolve_instance(
                &stored_id,
                liftgate_types::provider::ProviderRouteSource::Path,
                None,
                None,
            )
            .unwrap();
        assert!(resolved_stored.api_key.is_none());

        // Case 2: Codex profile with ApiKeySource::Env.
        let env_id = ProviderId::try_new("codex-env").unwrap();
        let mut env_prof =
            ProviderProfileConfig::builtin(env_id.clone(), ProviderDriverKind::CodexAppServer);
        env_prof.auth = ApiKeySource::Env {
            var: "OPENAI_API_KEY".to_owned(),
        };
        reg.upsert_provider(env_prof.clone(), None).unwrap();

        select_cli_auth(&reg, env_prof).unwrap();
        let after_env = reg.profile(&env_id).unwrap();
        assert_eq!(after_env.auth, ApiKeySource::None);
        let resolved_env = reg
            .resolve_instance(
                &env_id,
                liftgate_types::provider::ProviderRouteSource::Path,
                None,
                None,
            )
            .unwrap();
        assert!(resolved_env.api_key.is_none());

        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn normalize_cli_data_dir_resolves_relative_override_against_base() {
        let base = std::env::temp_dir().join("liftgate-cli-cwd-base");
        let resolved =
            normalize_cli_data_dir_with_base(std::path::Path::new("./codex-work"), Some(&base))
                .unwrap();
        assert_eq!(resolved, base.join("codex-work"));
        assert!(resolved.is_absolute());
        assert_eq!(
            normalize_cli_data_dir_with_base(std::path::Path::new("   "), Some(&base)),
            None
        );
    }
}
