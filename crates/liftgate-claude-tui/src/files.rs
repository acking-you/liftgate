//! Claude always runs in the directory trusted during setup. Pasted paths
//! must not identify the directory that holds the callback configuration.

use liftgate_headless_pty::HeadlessPtyConfig;
use serde_json::json;
use std::path::{Path, PathBuf};
use tempfile::TempDir;
use tokio::io::AsyncWriteExt;

use crate::{Error, Launch, Mode, guard, hooks::Registration, input, launch::Version};

pub(crate) enum Source<'a> {
    New,
    Resume,
    Fork(&'a Path),
}

pub(crate) struct Files {
    private: TempDir,
    image_root: Option<PathBuf>,
}

pub(crate) async fn write(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    let mut options = tokio::fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(path).await?;
    file.write_all(bytes).await?;
    file.flush().await?;
    Ok(())
}

async fn scratch(prefix: &'static str, parent: Option<PathBuf>) -> Result<TempDir, Error> {
    tokio::task::spawn_blocking(move || {
        // Command hooks interpolate only absolute paths with an ASCII
        // prefix and a random alphanumeric suffix.
        let mut builder = tempfile::Builder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        builder
            .prefix(prefix)
            .tempdir_in(parent.as_deref().unwrap_or(Path::new("/tmp")))
    })
    .await
    .map_err(std::io::Error::other)?
    .map_err(Error::Io)
}

impl Files {
    pub async fn create(mode: Mode, work: &Path) -> Result<Self, Error> {
        Ok(Self {
            private: scratch("lg-claude-", None).await?,
            // With --restricted, an image outside the trusted folder is
            // pasted as plain text. Never extend the CLI's allowed roots.
            image_root: (!mode.enabled()).then(|| work.to_owned()),
        })
    }

    pub async fn images(&self) -> Result<TempDir, Error> {
        #[cfg(unix)]
        if let Some(work) = &self.image_root {
            // A warm session may outlive a change to the instance folder.
            crate::launch::require_private(work.parent().ok_or(Error::Isolation)?).await?;
            crate::launch::require_private(work).await?;
        }
        scratch(".lg-claude-images-", self.image_root.clone()).await
    }

    pub async fn configure(
        &self,
        launch: &Launch,
        id: &str,
        version: Version,
        mode: Mode,
        registration: &Registration,
        source: Source<'_>,
    ) -> Result<HeadlessPtyConfig, Error> {
        let dir = self.private.path();
        let (guard, helper) = guard::install(dir)?;
        let route = registration.credentials();
        write(&dir.join("route"), &serde_json::to_vec(&route)?).await?;
        let mut hooks = json!({
            "SessionStart":[{"hooks":[{"type":"command","command":format!("{helper} start"),"timeout":5}]}]
        });
        for event in [
            "UserPromptSubmit",
            "MessageDisplay",
            "PreToolUse",
            "Stop",
            "StopFailure",
        ]
        .into_iter()
        .chain(version.interrupt.then_some("Interrupt"))
        {
            let mut hook = json!({
                "type":"http", "url":registration.url(),
                "headers":{"X-Lg-Hook":route.2}, "timeout":5,
            });
            if matches!(event, "PreToolUse" | "UserPromptSubmit") {
                hook["onFailure"] = "block".into();
            }
            hooks[event] = json!([{"hooks":[hook]}]);
        }
        let settings = json!({
            "hooks":hooks,
            "showThinkingSummaries":true,
            "statusLine":{"type":"command","command":format!("{helper} status")}
        });
        let settings_file = dir.join("settings.json");
        write(&settings_file, &serde_json::to_vec(&settings)?).await?;
        let mut system = launch.system.clone();
        system.push_str("\nThe client's workspace and permissions are authoritative. The terminal environment describes the gateway, not the client's files. Use only the supplied client tools.");
        if mode.enabled() {
            system.push_str("\nUse the JavaScript REPL to filter and aggregate tool results. Inspect the result shape (text or structured data) first. Return only what the task needs, without printing entire datasets. Parallelize independent read-only calls only. Keep writes and dependent operations sequential.");
        }
        let system_file = dir.join("system.txt");
        write(&system_file, system.as_bytes()).await?;
        let setup = launch.installation.configuration(mode, &launch.model);
        let mut cfg =
            HeadlessPtyConfig::new(launch.installation.binary.clone(), setup.args, setup.cwd);
        cfg.inherit_env = false;
        cfg.env_set = setup.environment;
        cfg.env_set.push(("CLAUDE_CODE_SHELL_PREFIX".into(), guard));
        cfg.rows = input::ROWS;
        cfg.cols = input::COLS;
        // --resume can redraw the historical transcript before the first
        // prompt. Bound that transient backlog separately from pasted input.
        if matches!(source, Source::Resume | Source::Fork(_)) {
            cfg.max_output_bytes = 2 * 1024 * 1024;
        }
        cfg.args.push("--disable-slash-commands".into());
        if let Source::Fork(path) = source {
            let name = path
                .to_str()
                .filter(|s| !s.chars().any(char::is_control) && path.is_absolute())
                .ok_or(Error::Isolation)?;
            cfg.args
                .extend(["--resume".into(), name.to_owned(), "--fork-session".into()]);
        }
        cfg.args.extend([
            if matches!(source, Source::Resume) {
                "--resume"
            } else {
                "--session-id"
            }
            .into(),
            id.into(),
            "--settings".into(),
            settings_file.display().to_string(),
            "--system-prompt-file".into(),
            system_file.display().to_string(),
        ]);
        if let Some(effort) = &launch.effort {
            if !matches!(effort.as_str(), "low" | "medium" | "high" | "xhigh" | "max") {
                return Err(Error::Invalid);
            }
            cfg.args.extend(["--effort".into(), effort.clone()]);
        }
        if let Some((url, _)) = &launch.mcp {
            let prefix = format!("http://127.0.0.1:{}/mcp/", route.0);
            let token = url
                .strip_prefix(&prefix)
                .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                .ok_or(Error::Isolation)?;
            let (slot, secret) = token.split_at_checked(16).ok_or(Error::Isolation)?;
            let mcp = json!({"mcpServers":{"lg":{"type":"http","url":format!("{prefix}{slot}"),"headers":{"X-Lg-Mcp":secret}}}});
            let mcp_file = dir.join("mcp.json");
            write(&mcp_file, &serde_json::to_vec(&mcp)?).await?;
            cfg.args
                .extend(["--mcp-config".into(), mcp_file.display().to_string()]);
        }
        if launch.mcp.is_some() || mode.enabled() {
            cfg.args.push("--allowedTools".into());
            if launch.mcp.is_some() {
                cfg.args.push("mcp__lg".into());
            }
            if mode.enabled() {
                cfg.args.push("REPL".into());
            }
        }
        Ok(cfg)
    }
}
