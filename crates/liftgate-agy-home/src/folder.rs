//! The Gemini folder of the gateway's own that its `agy` sessions run with.
//!
//! `agy` reads what the user set up for it (MCP servers, plugins, rules, skills, hooks and
//! permission rules) from `config` in its Gemini folder, `~/.gemini`. It keeps its settings,
//! conversations and sign-in file in `antigravity-cli` there. A gateway session works for a client
//! that may run on another machine, so it must not start the user's servers, nor let a model run
//! `agy`'s own tools here. Its folder therefore has a `config` of its own with a main agent that has
//! none of them, rules that deny them to any other agent, and a link to `antigravity-cli`: the
//! sign-in, the settings and the conversations stay the ones of the instance.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use liftgate_home_links::{Shared, home_id, share};
use liftgate_state_file::{
    create_private_dir_all, read_json_lenient, write_json_private, write_private,
};
use serde_json::{Value, json};

use crate::{AgyHome, HomeError};

/// What `agy` may not do by itself in a gateway session. It tells the model so and the turn goes
/// on, whatever the user's own settings and rules allow.
const DENIED: [&str; 4] = [
    "command(*)",
    "read_file(*)",
    "write_file(*)",
    "execute_url(*)",
];
/// The main agent of the gateway's sessions. The one of `agy` can start others, and the rules do not
/// hold all of what those do: one works in the browser of the person at this machine, and several
/// send the model any picture here that a prompt names.
const AGENT: &str = include_str!("liftgate.md");
/// Where `agy` reads the rules of [`DENIED`] in its `config.json`.
const RULES: &str = "/userSettings/globalPermissionGrants/deny";
/// How long `agy --version` may take.
const VERSION_TIMEOUT: Duration = Duration::from_secs(5);

/// The folder that all sessions on the same data run with.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AgySessionFolder {
    dir: PathBuf,
    data: PathBuf,
}

impl AgySessionFolder {
    /// Has `agy acp` run its sessions with the main agent in the folder.
    pub const AGENT_ARG: &str = "--agent=liftgate";

    /// The folder for sessions on `data`, the directory that an instance has as
    /// `antigravity-cli` in its own Gemini folder.
    #[must_use]
    pub fn new(state_root: &Path, data: PathBuf) -> Self {
        // `agy` takes a relative folder as one of the user's home directory.
        let absolute = |path: PathBuf| std::path::absolute(&path).unwrap_or(path);
        let data = absolute(data);
        // Named by what it links to, so the link never changes under a running `agy`.
        let id = home_id(&[data.as_os_str().as_encoded_bytes()]);
        let dir = absolute(state_root.join("agy-sessions").join(id));
        Self { dir, data }
    }

    /// What `agy acp` takes as `--gemini-dir`.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.dir
    }

    /// Makes the folder ready for `agy`. Blocking. Safe to repeat while an `agy` runs with it.
    pub fn prepare(&self) -> Result<(), HomeError> {
        let config = self.dir.join("config");
        create_private_dir_all(&config)?;
        // Without this mark `agy` copies the servers, plugins, rules and hooks that its older
        // versions kept with the data into the `config` of a new folder.
        let migrated = config.join(".migrated");
        if !migrated.exists() {
            write_private(&migrated, b"")?;
        }
        let link = self.dir.join("antigravity-cli");
        share(&self.data, &link, Shared::HistoryDir)?;
        let agents = config.join("agents");
        create_private_dir_all(&agents)?;
        let agent = agents.join("liftgate.md");
        if std::fs::read(&agent).ok().as_deref() != Some(AGENT.as_bytes()) {
            write_private(&agent, AGENT.as_bytes())?;
        }
        // Only the gateway and its `agy` write to this file, and `agy` keeps what it finds.
        let config = config.join("config.json");
        let denied = json!(DENIED);
        let saved = read_json_lenient::<Value>(&config);
        if saved.as_ref().and_then(|saved| saved.pointer(RULES)) != Some(&denied) {
            let rules = json!({"userSettings": {"globalPermissionGrants": {"deny": denied}}});
            write_json_private(&config, &rules)?;
        }
        Ok(())
    }

    /// Whether `agy` takes `flag` before a command. Only the help of `agy acp` lists it, so this
    /// asks each installed `agy` once. An `agy` that gives no answer counts as one that does:
    /// the command then fails instead of starting the user's servers.
    fn is_taken(flag: &OsStr, agy: &Command) -> bool {
        static ASKED: Mutex<Option<(PathBuf, SystemTime, bool)>> = Mutex::new(None);
        let program = Path::new(agy.get_program());
        let Ok(installed) = std::fs::metadata(program).and_then(|meta| meta.modified()) else {
            return true;
        };
        let mut asked = ASKED.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((path, at, taken)) = &*asked
            && path == program
            && *at == installed
        {
            return *taken;
        }
        let mut check = Command::new(program);
        for (key, value) in agy.get_envs() {
            match value {
                Some(value) => check.env(key, value),
                None => check.env_remove(key),
            };
        }
        let Some(taken) = succeeds(check.arg(flag).arg("--version")) else {
            return true;
        };
        *asked = Some((program.to_owned(), installed, taken));
        taken
    }
}

/// Has `agy`, about to run another command than `acp`, use `home` and `folder`, and makes both
/// ready. `agy` holds its program and environment, but no argument yet. Blocking.
pub fn prepare_command(
    agy: &mut Command,
    home: Option<&AgyHome>,
    folder: Option<&AgySessionFolder>,
) -> Result<(), HomeError> {
    if let Some(home) = home {
        home.prepare()?;
        home.apply_env(agy);
    }
    if let Some(folder) = folder {
        folder.prepare()?;
        let mut flag = OsString::from("--gemini_dir=");
        flag.push(&folder.dir);
        if AgySessionFolder::is_taken(&flag, agy) {
            agy.arg(flag);
        }
    }
    Ok(())
}

/// Whether `command` ends well. `None` if it does not start or end within [`VERSION_TIMEOUT`].
fn succeeds(command: &mut Command) -> Option<bool> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + VERSION_TIMEOUT;
    loop {
        match child.try_wait() {
            // No code: something killed it.
            Ok(Some(status)) => return status.code().map(|code| code == 0),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok(None) | Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}
