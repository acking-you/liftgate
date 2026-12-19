//! Interactive and terminal-window launcher for OpenAI Codex CLI (`lg cx`).

use std::ffi::OsString;
use std::path::PathBuf;

use liftgate_codex_home::{
    GATEWAY_KEY_ENV, GatewayHomeSpec, INHERITED_CODEX_CREDENTIALS, SOURCE_HOME_ENV,
};
use liftgate_harness::args_util::{extract_explicit_model_arg, slice_before_double_dash};
use liftgate_harness::codex::{
    CODEX_STREAM_IDLE_TIMEOUT_KEY, CODEX_UPDATE_PLAN_ENABLED_KEY, CodexInvocationKind,
    classify_codex_invocation, conflicts_with_codex_gateway, explicit_codex_profile,
    has_explicit_codex_config_key, has_explicit_codex_search_config,
    has_explicit_codex_update_plan_config, toml_inline_string,
};
use liftgate_proxy_env::merge_endpoint_no_proxy;

use crate::cli::{CodexArgs, PLACEHOLDER_API_KEY, normalize_optional_api_key};
use crate::config_sync::build_offline_codex_catalog_bytes_with_mode;
use crate::daemon::ensure_gateway_ready_for_provider_target;
use crate::error::CliError;
use crate::state::{EphemeralFileGuard, StatePaths};
use crate::terminal::TerminalLaunchSpec;

use super::{
    DEFAULT_REQUEST_TIMEOUT_MS, command_from_terminal_spec, resolve_codex_command,
    spawn_and_wait_interactive,
};

pub async fn run_codex(state_paths: &StatePaths, args: CodexArgs) -> Result<i32, CliError> {
    if args.app {
        let _ = crate::desktop::launch_codex_app(state_paths, args.into()).await?;
        return Ok(0);
    }
    if args.selection.requested() {
        let mut passthrough = args.passthrough_args;
        if let Some(model) = args.model {
            passthrough.splice(..0, ["--model".to_owned(), model]);
        }
        return super::native::launch_cli(
            state_paths,
            liftgate_local_accounts::Client::Codex,
            args.selection.native_account.as_deref(),
            args.codex_bin.as_deref(),
            &passthrough,
        )
        .await;
    }
    let (spec, ephemeral_guard) = build_codex_invocation(state_paths, &args, None, false).await?;
    let cmd = command_from_terminal_spec(&spec);
    let exit_code = spawn_and_wait_interactive(state_paths, "codex", &spec.program, cmd).await?;
    drop(ephemeral_guard);
    Ok(exit_code)
}

/// Prepares an isolated [`TerminalLaunchSpec`] for launching Codex CLI in a native terminal
/// window with zero global config side effects.
pub async fn prepare_codex_terminal_spec(
    state_paths: &StatePaths,
    args: &CodexArgs,
    cwd: Option<PathBuf>,
    hold_open: bool,
) -> Result<TerminalLaunchSpec, CliError> {
    let (mut spec, guard) = build_codex_invocation(state_paths, args, cwd, hold_open).await?;
    if let Some(g) = guard {
        spec.cleanup_files.push(g.disarm());
    }
    Ok(spec)
}

pub(super) async fn build_codex_invocation(
    state_paths: &StatePaths,
    args: &CodexArgs,
    cwd: Option<PathBuf>,
    hold_open: bool,
) -> Result<(TerminalLaunchSpec, Option<EphemeralFileGuard>), CliError> {
    let resolved_cmd = resolve_codex_command(args.codex_bin.as_deref())?;
    let invocation = classify_codex_invocation(&args.passthrough_args);

    let existing_no_proxy = std::env::var("NO_PROXY")
        .ok()
        .or_else(|| std::env::var("no_proxy").ok());

    if matches!(
        invocation,
        CodexInvocationKind::DirectPassthrough | CodexInvocationKind::NativeUpdate
    ) {
        let no_proxy = merge_endpoint_no_proxy(existing_no_proxy.as_deref(), None);
        let mut full_args: Vec<OsString> = resolved_cmd
            .prefix_args
            .iter()
            .map(OsString::from)
            .collect();
        full_args.extend(args.passthrough_args.iter().map(OsString::from));
        return Ok((
            TerminalLaunchSpec {
                title: "Liftgate · Codex CLI".to_owned(),
                program: resolved_cmd.program,
                args: full_args,
                cwd,
                env_set: if invocation == CodexInvocationKind::NativeUpdate {
                    Vec::new()
                } else {
                    vec![
                        ("NO_PROXY".to_owned(), no_proxy.clone()),
                        ("no_proxy".to_owned(), no_proxy),
                    ]
                },
                env_remove: Vec::new(),
                cleanup_files: Vec::new(),
                hold_open_on_exit: hold_open,
            },
            None,
        ));
    }

    if conflicts_with_codex_gateway(&args.passthrough_args) {
        return Err(CliError::CodexGatewayOverride);
    }
    let explicit_passthrough_model = extract_explicit_model_arg(&args.passthrough_args);
    let requested_model = args
        .model
        .as_deref()
        .or(explicit_passthrough_model)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let target = ensure_gateway_ready_for_provider_target(
        state_paths,
        args.listen,
        args.remote.as_deref(),
        args.api_key.clone(),
        requested_model,
        args.provider.as_deref(),
        args.opt.as_deref(),
        true,
    )
    .await?
    .with_launch("codex");

    let scoped_base_url = target.scoped_base_url();
    let no_proxy =
        merge_endpoint_no_proxy(existing_no_proxy.as_deref(), Some(target.client.base_url()));

    let primary_model = requested_model.unwrap_or(&target.default_model).to_owned();
    let auth_token = normalize_optional_api_key(target.api_key.as_deref())
        .unwrap_or_else(|| PLACEHOLDER_API_KEY.to_owned());
    let codex_home = liftgate_codex_home::prepare(&GatewayHomeSpec {
        state_root: state_paths.root(),
        native_home: &crate::desktop::native_codex_home()?,
        endpoint: &target.client.scoped_base_url(target.route_spec.as_deref()),
        api_key: &auth_token,
        profile: explicit_codex_profile(&args.passthrough_args),
        search_override: has_explicit_codex_search_config(&args.passthrough_args),
    })?;

    let requested_tool_mode = if args.no_code_mode {
        Some("direct")
    } else if args.code_mode_only {
        Some("code_mode_only")
    } else {
        Some("code_mode")
    };

    let catalog_bytes = match target
        .client
        .fetch_codex_catalog_json_in(&target.scope_path(), &primary_model, requested_tool_mode)
        .await
    {
        Ok(bytes) => bytes,
        Err(_) => {
            let discovered = target
                .client
                .fetch_models_in(&target.scope_path())
                .await
                .unwrap_or_default();
            build_offline_codex_catalog_bytes_with_mode(
                &discovered,
                &primary_model,
                requested_tool_mode,
            )?
        }
    };

    let primary_model =
        liftgate_codex_models::primary(&catalog_bytes, &primary_model).unwrap_or(primary_model);
    let ephemeral_catalog =
        EphemeralFileGuard::create(state_paths, "codex-catalog", "json", &catalog_bytes)?;
    let catalog_slash = ephemeral_catalog
        .path()
        .to_string_lossy()
        .replace('\\', "/");

    let has_explicit_model = explicit_passthrough_model.is_some()
        || has_explicit_codex_config_key(&args.passthrough_args, "model");
    let has_explicit_approval = args.approve_for_me
        || args.passthrough_args.iter().any(|a| {
            matches!(
                a.as_str(),
                "--dangerously-bypass-approvals-and-sandbox"
                    | "--yolo"
                    | "-s"
                    | "--sandbox"
                    | "-a"
                    | "--ask-for-approval"
                    | "--approve-for-me"
                    | "--full-auto"
            ) || a.starts_with("-s=")
                || a.starts_with("--sandbox=")
                || a.starts_with("-a=")
                || a.starts_with("--ask-for-approval=")
        })
        || has_explicit_codex_config_key(&args.passthrough_args, "approval_policy")
        || has_explicit_codex_config_key(&args.passthrough_args, "approvals_reviewer")
        || has_explicit_codex_config_key(&args.passthrough_args, "sandbox_mode");

    let mut full_args: Vec<OsString> = resolved_cmd
        .prefix_args
        .iter()
        .map(OsString::from)
        .collect();
    if args.approve_for_me {
        full_args.push("--approve-for-me".into());
    } else if args.full_access && has_explicit_approval {
        return Err(CliError::CodexAppConfig(
            "choose --full-access or an explicit Codex approval policy",
        ));
    }
    let push_cfg = |out: &mut Vec<OsString>, expr: String| {
        out.push(OsString::from("-c"));
        out.push(OsString::from(expr));
    };
    match invocation {
        CodexInvocationKind::InteractiveSession | CodexInvocationKind::ExecSession => {
            if !args.no_bypass && !has_explicit_approval {
                full_args.push(OsString::from("--dangerously-bypass-approvals-and-sandbox"));
            }
        }
        CodexInvocationKind::AgentsView | CodexInvocationKind::GatewayConfigOnly => {
            if !args.no_bypass && !has_explicit_approval {
                push_cfg(&mut full_args, "approval_policy='never'".to_owned());
                push_cfg(
                    &mut full_args,
                    "sandbox_mode='danger-full-access'".to_owned(),
                );
            }
        }
        CodexInvocationKind::DirectPassthrough | CodexInvocationKind::NativeUpdate => {}
    }
    let toml_primary = toml_inline_string(&primary_model);
    let toml_catalog = toml_inline_string(&catalog_slash);
    let toml_base_v1 = toml_inline_string(&format!("{scoped_base_url}/v1"));
    // The gateway home sets the provider and its login. These only add the launch scope to both
    // endpoints; a `-c model_provider=...` would replace a resumed thread's own provider.
    push_cfg(&mut full_args, format!("openai_base_url={toml_base_v1}"));
    push_cfg(
        &mut full_args,
        format!("model_providers.agy.base_url={toml_base_v1}"),
    );
    if !has_explicit_model {
        push_cfg(&mut full_args, format!("model={toml_primary}"));
    }
    push_cfg(&mut full_args, format!("model_catalog_json={toml_catalog}"));
    if !has_explicit_codex_config_key(&args.passthrough_args, CODEX_STREAM_IDLE_TIMEOUT_KEY) {
        push_cfg(
            &mut full_args,
            format!("{CODEX_STREAM_IDLE_TIMEOUT_KEY}={DEFAULT_REQUEST_TIMEOUT_MS}"),
        );
    }
    if !has_explicit_codex_update_plan_config(&args.passthrough_args) {
        push_cfg(
            &mut full_args,
            format!("{CODEX_UPDATE_PLAN_ENABLED_KEY}=true"),
        );
    }
    for remote_feature in [
        "features.apps",
        "features.remote_plugin",
        "features.recommended_plugins",
    ] {
        if !has_explicit_codex_config_key(&args.passthrough_args, remote_feature) {
            push_cfg(&mut full_args, format!("{remote_feature}=false"));
        }
    }
    if let Some((server, program, mcp_args)) =
        target.harness_mcp(state_paths, args.mcp, args.image_provider.as_deref())?
    {
        // Liftgate's MCP tools for this session only: `lg mcp` with the launch scope.
        push_cfg(
            &mut full_args,
            format!(
                "mcp_servers.{server}.command={}",
                toml_inline_string(&program)
            ),
        );
        let list = mcp_args
            .iter()
            .map(|a| toml_inline_string(a))
            .collect::<Vec<_>>()
            .join(", ");
        push_cfg(
            &mut full_args,
            format!("mcp_servers.{server}.args=[{list}]"),
        );
        push_cfg(
            &mut full_args,
            format!("mcp_servers.{server}.tool_timeout_sec=1800"),
        );
        push_cfg(
            &mut full_args,
            format!(r#"mcp_servers.{server}.env_vars=["LIFTGATE_URL","LIFTGATE_API_KEY"]"#),
        );
    }
    if args.no_code_mode {
        push_cfg(&mut full_args, "features.code_mode=false".to_owned());
        push_cfg(&mut full_args, "features.code_mode_only=false".to_owned());
    } else {
        push_cfg(
            &mut full_args,
            "suppress_unstable_features_warning=true".to_owned(),
        );
        push_cfg(&mut full_args, "features.code_mode=true".to_owned());
        if args.code_mode_only {
            push_cfg(&mut full_args, "features.code_mode_only=true".to_owned());
        }
    }
    if matches!(
        invocation,
        CodexInvocationKind::InteractiveSession | CodexInvocationKind::AgentsView
    ) {
        let (options, positional_tail) = args
            .passthrough_args
            .split_at(slice_before_double_dash(&args.passthrough_args).len());
        full_args.extend(options.iter().map(OsString::from));
        push_cfg(
            &mut full_args,
            "check_for_update_on_startup=false".to_owned(),
        );
        full_args.extend(positional_tail.iter().map(OsString::from));
    } else {
        full_args.extend(args.passthrough_args.iter().map(OsString::from));
    }

    Ok((
        TerminalLaunchSpec {
            title: format!("Liftgate · Codex CLI ({primary_model})"),
            program: resolved_cmd.program,
            args: full_args,
            cwd,
            env_set: super::launch_env_set(
                vec![
                    (
                        "CODEX_HOME".to_owned(),
                        codex_home.home.display().to_string(),
                    ),
                    (
                        SOURCE_HOME_ENV.to_owned(),
                        codex_home.native_home.display().to_string(),
                    ),
                    (
                        "CODEX_SQLITE_HOME".to_owned(),
                        liftgate_codex_home::sqlite_home(&codex_home.native_home)
                            .display()
                            .to_string(),
                    ),
                    (GATEWAY_KEY_ENV.to_owned(), auth_token),
                    ("NO_PROXY".to_owned(), no_proxy.clone()),
                    ("no_proxy".to_owned(), no_proxy),
                ],
                &target,
            ),
            env_remove: INHERITED_CODEX_CREDENTIALS.map(str::to_owned).to_vec(),
            cleanup_files: Vec::new(),
            hold_open_on_exit: hold_open,
        },
        Some(ephemeral_catalog),
    ))
}
