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
        other => Err(CliError::CustomProviderNeedsDriver {
            id: other.to_owned(),
        }),
    }
}

fn read_secret(input: SecretInput) -> Result<String, CliError> {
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

fn readiness_hint(id: &ProviderId, readiness: Option<ProviderReadiness>) -> Option<String> {
    match readiness? {
        ProviderReadiness::MissingCredentials => Some(format!(
            "`{id}` has no API key yet: run `lg provider login {id}`."
        )),
        ProviderReadiness::Disabled => Some(format!(
            "`{id}` is disabled: run `lg provider enable {id}`."
        )),
        ProviderReadiness::Ready | ProviderReadiness::Unknown => None,
    }
}

fn apply_proxy_flag(profile: &mut ProviderProfileConfig, raw: &str) -> Result<(), CliError> {
    match raw.to_ascii_lowercase().as_str() {
        "off" | "none" | "direct" => {
            profile.proxy = None;
            profile.force_direct_proxy = true;
        }
        "inherit" => {
            profile.proxy = None;
            profile.force_direct_proxy = false;
        }
        _ => {
            profile.proxy = Some(ProxyUrl::try_new(raw)?);
            profile.force_direct_proxy = false;
        }
    }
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
    let id = parse_provider_id(&args.id)?;
    let reg = load_local_registry(state_paths)?;
    let existing = reg.config_snapshot().get(&id).cloned();
    let is_new = existing.is_none();
    let mut profile = match existing {
        Some(mut profile) => {
            if args.driver.is_some() {
                profile.driver = driver_for(&id, args.driver.as_deref())?;
            }
            profile
        }
        None => {
            ProviderProfileConfig::builtin(id.clone(), driver_for(&id, args.driver.as_deref())?)
        }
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
    if let Some(raw) = args
        .proxy
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        apply_proxy_flag(&mut profile, raw)?;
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
        Some(read_secret(secret)?)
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

    reg.upsert_provider(profile, secret_to_store)
        .map_err(registry_error)?;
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
        hint: readiness_hint(&id, reg.readiness(&id)),
    })
}

pub(super) async fn login_provider(
    state_paths: &StatePaths,
    link: &GatewayLink,
    args: ProviderLoginArgs,
    secret: SecretInput,
) -> Result<ProviderLoginReport, CliError> {
    link.require_local()?;
    let id = parse_provider_id(&args.id)?;
    let reg = load_local_registry(state_paths)?;
    let mut profile = reg
        .config_snapshot()
        .get(&id)
        .cloned()
        .ok_or_else(|| unknown_provider(&id))?;
    if profile.driver == ProviderDriverKind::AgyAcp {
        return Err(CliError::ProviderUsesCliLogin {
            id: id.as_str().to_owned(),
            command: "lg agy login",
        });
    }
    let secret_to_store = match args.env.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(var) => {
            profile.auth = ApiKeySource::Env {
                var: var.to_owned(),
            };
            None
        }
        None => {
            profile.auth = ApiKeySource::Stored;
            Some(read_secret(secret)?)
        }
    };
    let auth_source = profile.auth.summary_label();
    reg.upsert_provider(profile, secret_to_store)
        .map_err(registry_error)?;
    let sync = link.sync_local_change().await;
    let test = if args.no_test {
        None
    } else {
        Some(probe_one(link, Some(&reg), state_paths, &id).await)
    };
    Ok(ProviderLoginReport {
        provider_id: id.as_str().to_owned(),
        auth_source,
        sync,
        test,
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
    if matches!(profile.auth, ApiKeySource::Stored) {
        profile.auth = ProviderProfileConfig::builtin(id.clone(), profile.driver).auth;
    }
    reg.upsert_provider(profile, Some(String::new()))
        .map_err(registry_error)?;
    let sync = link.sync_local_change().await;
    Ok(ProviderMutationReport {
        headline: format!("Forgot the stored API key of `{id}`"),
        provider_id: id.as_str().to_owned(),
        active_provider: reg.active_provider().as_str().to_owned(),
        sync,
        hint: readiness_hint(&id, reg.readiness(&id)),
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
            hint: readiness_hint(&id, readiness),
        });
    }
    let reg = load_local_registry(state_paths)?;
    reg.set_active_provider(&id).map_err(registry_error)?;
    let sync = link.sync_local_change().await;
    Ok(ProviderMutationReport {
        headline,
        provider_id: id.as_str().to_owned(),
        active_provider: id.as_str().to_owned(),
        sync,
        hint: readiness_hint(&id, reg.readiness(&id)),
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
            readiness_hint(&id, reg.readiness(&id))
        } else {
            None
        },
    })
}

pub(super) async fn remove_provider(
    state_paths: &StatePaths,
    link: &GatewayLink,
    raw_id: &str,
) -> Result<ProviderMutationReport, CliError> {
    link.require_local()?;
    let id = parse_provider_id(raw_id)?;
    let reg = load_local_registry(state_paths)?;
    let is_builtin = ProviderId::is_builtin_id_or_alias(id.as_str());
    if !reg.remove_provider(&id).map_err(registry_error)? {
        return Err(unknown_provider(&id));
    }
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
        hint: None,
    })
}
