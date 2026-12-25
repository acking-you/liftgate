use super::*;

#[derive(Clone, Debug, Serialize)]
pub struct DoctorCheckItem {
    pub name: &'static str,
    pub status: &'static str,
    pub tone: ReportTone,
    pub detail: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct DoctorReport {
    pub ok: bool,
    pub warnings: bool,
    pub agy_missing: bool,
    pub login_needed: bool,
    pub checks: Vec<DoctorCheckItem>,
}

pub async fn inspect_doctor(
    state_paths: &StatePaths,
    args: &DoctorArgs,
    bin_hint: &str,
) -> Result<DoctorReport, CliError> {
    let settings = state_paths.read_settings()?;
    let effective_target = resolve_effective_target_mode(
        args.listen,
        args.remote.as_deref(),
        args.api_key.as_deref(),
        &settings,
    )?;
    let is_remote_target = matches!(effective_target, EffectiveTargetMode::Remote { .. });
    let env_proxy = std::env::var("AGY_PROXY").ok();
    let effective_proxy =
        state_paths.resolve_effective_default_proxy(env_proxy.as_deref(), &settings)?;
    let auto_update_enabled = settings.agy_auto_update;
    let mut checks: Vec<DoctorCheckItem> = Vec::with_capacity(13);
    let mut has_error = false;
    let mut has_warn = false;
    let mut agy_missing = false;
    let mut login_needed = false;

    checks.push(DoctorCheckItem {
        name: "State Directory",
        status: "ready",
        tone: ReportTone::Ok,
        detail: state_paths.root().display().to_string(),
    });

    match &effective_target {
        EffectiveTargetMode::Remote { endpoint, .. } => checks.push(DoctorCheckItem {
            name: "Target Mode",
            status: "remote",
            tone: ReportTone::Info,
            detail: format!(
                "{}/ (`{bin_hint} remote local` to switch back to local daemon)",
                endpoint.base_url()
            ),
        }),
        EffectiveTargetMode::Local { .. } => checks.push(DoctorCheckItem {
            name: "Target Mode",
            status: "local",
            tone: ReportTone::Ok,
            detail: format!("local managed daemon (`{bin_hint} remote add NAME IP` for remote)"),
        }),
    }

    let resolved_agy = resolve_effective_agy_bin(args.agy_bin.clone(), &settings);
    match &resolved_agy {
        Some(agy) => {
            let ver = probe_agy_version(agy, effective_proxy.as_ref()).await;
            let detail = match ver {
                Some(v) => format!("v{v} ({})", agy.display()),
                None => agy.display().to_string(),
            };
            checks.push(DoctorCheckItem {
                name: "Antigravity CLI",
                status: "found",
                tone: ReportTone::Ok,
                detail,
            });
        }
        None if is_remote_target => {
            checks.push(DoctorCheckItem {
                name: "Antigravity CLI",
                status: "remote host",
                tone: ReportTone::Muted,
                detail: "not required locally while targeting a remote Liftgate server".to_owned(),
            });
        }
        None => {
            has_error = true;
            agy_missing = true;
            checks.push(DoctorCheckItem {
                name: "Antigravity CLI",
                status: "missing",
                tone: ReportTone::Err,
                detail: format!(
                    "NOT FOUND — run `{bin_hint} agy install` to download & verify official agy CLI"
                ),
            });
        }
    }

    match &effective_proxy {
        Some(proxy) => checks.push(DoctorCheckItem {
            name: "AGY Proxy",
            status: "forced",
            tone: ReportTone::Info,
            detail: format!(
                "{} (forcibly injected into agy; 127.0.0.1 bypassed via NO_PROXY)",
                proxy.redacted_display()
            ),
        }),
        None => checks.push(DoctorCheckItem {
            name: "AGY Proxy",
            status: "direct",
            tone: ReportTone::Ok,
            detail: format!(
                "none (default: no proxy injected; configure via `{bin_hint} proxy <port|url>`)"
            ),
        }),
    }

    checks.push(DoctorCheckItem {
        name: "LG Auto-Update",
        status: if settings.lg_auto_update {
            "enabled"
        } else {
            "disabled"
        },
        tone: if settings.lg_auto_update {
            ReportTone::Ok
        } else {
            ReportTone::Muted
        },
        detail: if settings.lg_auto_update {
            format!(
                "checks GitHub Releases every {}m when no sessions are active (`{bin_hint} auto-update`)",
                settings.auto_update_interval_mins.get()
            )
        } else {
            format!("disabled (manage via `{bin_hint} auto-update`)")
        },
    });

    checks.push(DoctorCheckItem {
        name: "AGY Auto-Update",
        status: if auto_update_enabled {
            "enabled"
        } else {
            "disabled"
        },
        tone: if auto_update_enabled {
            ReportTone::Ok
        } else {
            ReportTone::Muted
        },
        detail: if auto_update_enabled {
            "checks official manifest & hot-swaps agy when gateway is idle".to_owned()
        } else {
            format!("disabled (enable via `{bin_hint} agy auto-update on`)")
        },
    });

    let (ui_assets, full_ui_embedded) = active_embedded_ui();
    checks.push(DoctorCheckItem {
        name: "Embedded Web UI",
        status: if full_ui_embedded {
            "bundled"
        } else {
            "fallback"
        },
        tone: ReportTone::Ok,
        detail: if full_ui_embedded {
            format!("Production React dashboard ({} assets)", ui_assets.len())
        } else {
            "Lightweight SSE telemetry dashboard".to_owned()
        },
    });

    match resolve_claude_command(None) {
        Ok(cmd) => checks.push(DoctorCheckItem {
            name: "Claude Code CLI",
            status: "found",
            tone: ReportTone::Ok,
            detail: cmd.program.display().to_string(),
        }),
        Err(_) => checks.push(DoctorCheckItem {
            name: "Claude Code CLI",
            status: "optional",
            tone: ReportTone::Muted,
            detail: "not detected in PATH (`npm i -g @anthropic-ai/claude-code`)".to_owned(),
        }),
    }
    match resolve_codex_command(None) {
        Ok(cmd) => checks.push(DoctorCheckItem {
            name: "Codex CLI",
            status: "found",
            tone: ReportTone::Ok,
            detail: cmd.program.display().to_string(),
        }),
        Err(_) => checks.push(DoctorCheckItem {
            name: "Codex CLI",
            status: "optional",
            tone: ReportTone::Muted,
            detail: "not detected in PATH (`npm i -g @openai/codex`)".to_owned(),
        }),
    }
    match resolve_opencode_command(None) {
        Ok(cmd) => checks.push(DoctorCheckItem {
            name: "OpenCode CLI",
            status: "found",
            tone: ReportTone::Ok,
            detail: cmd.program.display().to_string(),
        }),
        Err(_) => checks.push(DoctorCheckItem {
            name: "OpenCode CLI",
            status: "optional",
            tone: ReportTone::Muted,
            detail: "not detected in PATH (`npm i -g opencode-ai`)".to_owned(),
        }),
    }
    match resolve_omp_command(None) {
        Ok(cmd) => checks.push(DoctorCheckItem {
            name: "Oh My Pi (omp)",
            status: "found",
            tone: ReportTone::Ok,
            detail: cmd.program.display().to_string(),
        }),
        Err(_) => checks.push(DoctorCheckItem {
            name: "Oh My Pi (omp)",
            status: "optional",
            tone: ReportTone::Muted,
            detail: "not detected in PATH (`bun i -g @oh-my-pi/pi-coding-agent`)".to_owned(),
        }),
    }
    match resolve_pi_command(None) {
        Ok(cmd) => checks.push(DoctorCheckItem {
            name: "Pi CLI (pi)",
            status: "found",
            tone: ReportTone::Ok,
            detail: cmd.program.display().to_string(),
        }),
        Err(_) => checks.push(DoctorCheckItem {
            name: "Pi CLI (pi)",
            status: "optional",
            tone: ReportTone::Muted,
            detail: "not detected in PATH (`npm i -g @earendil-works/pi-coding-agent`)".to_owned(),
        }),
    }
    match resolve_dsh_command(None) {
        Ok(cmd) => checks.push(DoctorCheckItem {
            name: "DeepSeek Harness (dsh)",
            status: "found",
            tone: ReportTone::Ok,
            detail: cmd.program.display().to_string(),
        }),
        Err(_) => checks.push(DoctorCheckItem {
            name: "DeepSeek Harness (dsh)",
            status: "optional",
            tone: ReportTone::Muted,
            detail: "not detected in PATH (`npm i -g @deepseek-ai/dsh`)".to_owned(),
        }),
    }
    match crate::desktop::resolve_claude_desktop(None) {
        Ok(app) => checks.push(DoctorCheckItem {
            name: "Claude Desktop",
            status: "found",
            tone: ReportTone::Ok,
            detail: app.display_label().to_owned(),
        }),
        Err(_) => checks.push(DoctorCheckItem {
            name: "Claude Desktop",
            status: "optional",
            tone: ReportTone::Muted,
            detail: format!("not detected (`{bin_hint} cd` when installed)"),
        }),
    }
    match crate::desktop::resolve_codex_app(None) {
        Ok(app) => checks.push(DoctorCheckItem {
            name: "Codex App",
            status: "found",
            tone: ReportTone::Ok,
            detail: app.display_label().to_owned(),
        }),
        Err(_) => checks.push(DoctorCheckItem {
            name: "Codex App",
            status: "optional",
            tone: ReportTone::Muted,
            detail: format!("not detected (`{bin_hint} cxa` when installed)"),
        }),
    }

    let (client, probe_timeout) = match effective_target {
        EffectiveTargetMode::Remote { endpoint, api_key } => (
            GatewayClient::from_endpoint(endpoint, api_key),
            Duration::from_secs(3),
        ),
        EffectiveTargetMode::Local { explicit_listen } => {
            let daemon = state_paths.read_daemon()?;
            let listen = explicit_listen
                .or_else(|| daemon.as_ref().map(|d| d.listen))
                .unwrap_or_else(|| ServeArgs::default().listen);
            let api_key = resolve_client_api_key(args.api_key.as_deref(), daemon.as_ref(), listen);
            (
                GatewayClient::new(listen, api_key),
                Duration::from_millis(800),
            )
        }
    };

    if client.check_health(probe_timeout).await {
        checks.push(DoctorCheckItem {
            name: "Gateway Service",
            status: if is_remote_target {
                "online (remote)"
            } else {
                "online"
            },
            tone: ReportTone::Ok,
            detail: format!("{}/", client.base_url()),
        });
        match client.fetch_models().await {
            Ok(models) if models.len() > 1 => {
                checks.push(DoctorCheckItem {
                    name: "ACP Auth/Models",
                    status: "ready",
                    tone: ReportTone::Ok,
                    detail: format!("{} live Antigravity models available", models.len()),
                });
            }
            Ok(_) => {
                has_warn = true;
                login_needed = !is_remote_target;
                checks.push(DoctorCheckItem {
                    name: "ACP Auth/Models",
                    status: "login needed",
                    tone: ReportTone::Warn,
                    detail: if is_remote_target {
                        "remote catalog unavailable. Open `lg web` and check Providers".to_owned()
                    } else {
                        format!("only fallback model returned. Check Providers in `{bin_hint} web`")
                    },
                });
            }
            Err(err) => {
                has_error = true;
                checks.push(DoctorCheckItem {
                    name: "ACP Auth/Models",
                    status: "error",
                    tone: ReportTone::Err,
                    detail: err.display_chain(),
                });
            }
        }
    } else if is_remote_target {
        has_error = true;
        checks.push(DoctorCheckItem {
            name: "Gateway Service",
            status: "unreachable",
            tone: ReportTone::Err,
            detail: format!(
                "remote gateway {}/ did not respond to `/healthz` (`{bin_hint} remote local` to reset)",
                client.base_url()
            ),
        });
    } else {
        has_warn = true;
        checks.push(DoctorCheckItem {
            name: "Gateway Service",
            status: "offline",
            tone: ReportTone::Warn,
            detail: format!(
                "not listening at {}/ (start with `{bin_hint} up`)",
                client.base_url()
            ),
        });
        if let Some(agy) = &resolved_agy {
            match probe_agy_auth(state_paths, agy, effective_proxy.as_ref()).await {
                AgyAuthStatus::SignedIn {
                    model_count,
                    source,
                } => {
                    checks.push(DoctorCheckItem {
                        name: "ACP Auth/Models",
                        status: "ready",
                        tone: ReportTone::Ok,
                        detail: format!(
                            "signed in ({model_count} live Antigravity models via {source})"
                        ),
                    });
                }
                AgyAuthStatus::NotSignedIn { detail } => {
                    has_warn = true;
                    login_needed = true;
                    checks.push(DoctorCheckItem {
                        name: "ACP Auth/Models",
                        status: "login needed",
                        tone: ReportTone::Warn,
                        detail: format!("{detail} (check Providers in `{bin_hint} web`)"),
                    });
                }
                AgyAuthStatus::NetworkError { detail } => {
                    has_warn = true;
                    checks.push(DoctorCheckItem {
                        name: "ACP Auth/Models",
                        status: "check failed",
                        tone: ReportTone::Warn,
                        detail: format!(
                            "{detail} (verify `{bin_hint} proxy` or check Providers in `{bin_hint} web`)"
                        ),
                    });
                }
                AgyAuthStatus::Refused { detail } => {
                    has_warn = true;
                    checks.push(DoctorCheckItem {
                        name: "ACP Auth/Models",
                        status: "not usable",
                        tone: ReportTone::Warn,
                        detail,
                    });
                }
                AgyAuthStatus::NotInstalled | AgyAuthStatus::Skipped => {}
            }
        }
    }

    Ok(DoctorReport {
        ok: !has_error,
        warnings: has_warn,
        agy_missing,
        login_needed,
        checks,
    })
}
