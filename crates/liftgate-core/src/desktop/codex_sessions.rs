//! Desktop operations kept outside the App Server wire client.
use super::*;
use crate::cli::{CodexSessionAction, CodexSessionsArgs, CodexSide};
use liftgate_codex_sessions::{Desktop, Error, Pair};

struct Profiles<'a> {
    state: &'a StatePaths,
    native: &'a Path,
}

impl Desktop for Profiles<'_> {
    async fn open(&self, side: CodexSide, thread: Option<Uuid>) -> Result<(), Error> {
        match side {
            CodexSide::Native => {
                let thread = thread.ok_or(Error::Arguments)?;
                let bin = resolve_codex_app(None).map_err(|_| Error::Open)?;
                // Address the original Electron singleton. A global URL handler
                // may have been claimed by a different running desktop.
                let home = self.native.display().to_string();
                let args = [format!("codex://threads/{thread}")];
                let env = [
                    ("CODEX_HOME".into(), home.clone()),
                    ("CODEX_SQLITE_HOME".into(), home),
                ];
                spawn_desktop_application(
                    self.state,
                    DesktopKind::CodexApp,
                    &bin,
                    None,
                    &args,
                    &env,
                )
                .await
                .map_err(|_| Error::Open)?;
            }
            CodexSide::Liftgate => {
                let mut args = CodexAppArgs::default_interactive();
                args.resume = thread;
                launch_from_home(self.state, args, Some(self.native))
                    .await
                    .map_err(|_| Error::Open)?;
            }
        }
        Ok(())
    }
}

/// Run session operations without starting the gateway for local reads.
pub async fn codex_sessions(paths: &StatePaths, args: CodexSessionsArgs) -> Result<i32, CliError> {
    let state = canonicalize_clean(paths.root());
    let liftgate = liftgate_launcher_history::default_codex_home(&state);
    let native = match &args.action {
        CodexSessionAction::Mcp { native_home, .. } => native_home.clone(),
        _ => native_codex_home()?,
    };
    let native = canonicalize_clean(&native);
    let native = if native == liftgate {
        user_home_dir()?.join(".codex")
    } else {
        native
    };
    let bundled = args
        .codex_bin
        .is_none()
        .then(|| resolve_codex_app(None).ok())
        .flatten()
        .as_ref()
        .and_then(bundled_codex_cli);
    let resolved = resolve_codex_command(args.codex_bin.as_deref().or(bundled.as_deref()))?;
    let hosts = Profiles {
        state: paths,
        native: &native,
    };
    Pair {
        cli: resolved.program,
        cli_args: resolved.prefix_args,
        native: native.clone(),
        liftgate,
        state,
    }
    .run(&hosts, args.action)
    .await?;
    Ok(0)
}
