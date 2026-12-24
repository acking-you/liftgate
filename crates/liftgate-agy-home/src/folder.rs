//! The Gemini folder of the gateway's own that its `agy` sessions run with.
//!
//! `agy` reads what the user set up for it (MCP servers, plugins, rules, skills, hooks and
//! permission rules) from `config` in its Gemini folder, `~/.gemini`. It keeps its settings,
//! conversations and sign-in file in `antigravity-cli` there. A gateway session works for a client
//! that may run on another machine, so it must not start the user's servers, nor let a model run
//! `agy`'s own tools here. Its folder therefore has a `config` of its own with main agents that have
//! none of them, rules that deny them to any other agent, and a link to `antigravity-cli`: the
//! sign-in, the settings and the conversations stay the ones of the instance.
//!
//! An `agy` that does not find the agent it is told to run takes its own instead and says nothing.
//! So each installed `agy` first has to name the agents of the folder, and is refused otherwise.

use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, PoisonError, mpsc};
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
/// The main agents of the gateway's sessions. The one of `agy` can start others, and the rules do
/// not hold all of what those do: one works in the browser of the person at this machine, and
/// several send the model any picture here that a prompt names.
const AGENTS: [(&str, &str); 2] = [
    ("liftgate", include_str!("liftgate.md")),
    ("liftgate-client", include_str!("liftgate-client.md")),
];
/// Where `agy` reads the rules of [`DENIED`] in its `config.json`.
const RULES: &str = "/userSettings/globalPermissionGrants/deny";
/// How long `agy agents` may take. It answers in about 0.1 s, but a small host can be busy, and some
/// systems scan a new program when it first runs.
const AGENTS_TIMEOUT: Duration = Duration::from_secs(20);

/// The folder that all sessions on the same data run with.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AgySessionFolder {
    dir: PathBuf,
    data: PathBuf,
}

impl AgySessionFolder {
    /// Has `agy acp` run its sessions with the general agent of the folder.
    pub const AGENT_ARG: &str = "--agent=liftgate";
    /// The agent for a client that brings a shell and an editor. It adds nothing to the prompt.
    pub const CLIENT_AGENT_ARG: &str = "--agent=liftgate-client";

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
        for (name, text) in AGENTS {
            let agent = agents.join(name).with_extension("md");
            if std::fs::read(&agent).ok().as_deref() != Some(text.as_bytes()) {
                write_private(&agent, text.as_bytes())?;
            }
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

    /// Has `agy` name the agents of the folder, once for each installed one. `agy` holds its
    /// program and environment.
    fn check(&self, agy: &Command) -> Result<(), HomeError> {
        static GOOD: Mutex<Vec<(PathBuf, SystemTime)>> = Mutex::new(Vec::new());
        let program = Path::new(agy.get_program());
        let installed = std::fs::metadata(program).and_then(|meta| meta.modified());
        let good = || GOOD.lock().unwrap_or_else(PoisonError::into_inner);
        if let Ok(installed) = installed
            && good()
                .iter()
                .any(|(path, at)| path == program && *at == installed)
        {
            return Ok(());
        }
        let mut list = Command::new(program);
        for (key, value) in agy.get_envs() {
            match value {
                Some(value) => list.env(key, value),
                None => list.env_remove(key),
            };
        }
        list.arg(self.flag()).arg("agents").current_dir(&self.dir);
        match names_agents(&mut list) {
            Ok(true) => {}
            Ok(false) => return Err(HomeError::NoAgents),
            // The command that needs it says so itself.
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(HomeError::ListAgents(err)),
        }
        if let Ok(installed) = installed {
            let mut good = good();
            good.retain(|(path, _)| path != program);
            good.push((program.to_owned(), installed));
        }
        Ok(())
    }

    /// Points a command of `agy` at the folder. It goes before the command's name.
    fn flag(&self) -> OsString {
        let mut flag = OsString::from("--gemini_dir=");
        flag.push(&self.dir);
        flag
    }
}

/// Makes `home` and `folder` ready for `agy`, which holds its program and environment but no
/// argument yet, and has it use `home`. Refuses an `agy` that does not take the folder's agents.
/// Blocking.
pub fn prepare(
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
        folder.check(agy)?;
    }
    Ok(())
}

/// Like [`prepare`], and has `agy` run another command than `acp` with `folder`. Blocking.
pub fn prepare_command(
    agy: &mut Command,
    home: Option<&AgyHome>,
    folder: Option<&AgySessionFolder>,
) -> Result<(), HomeError> {
    prepare(agy, home, folder)?;
    agy.args(folder.map(AgySessionFolder::flag));
    Ok(())
}

/// Whether `list` names every one of [`AGENTS`].
fn names_agents(list: &mut Command) -> io::Result<bool> {
    const MAX_OUTPUT: u64 = 64 * 1024;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        list.creation_flags(CREATE_NO_WINDOW);
    }
    let deadline = Instant::now() + AGENTS_TIMEOUT;
    let mut child = list
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let (answer, answered) = mpsc::channel();
    if let Some(output) = child.stdout.take() {
        // Something that `agy` started could keep the output open after it ended.
        std::thread::spawn(move || {
            let mut missing = AGENTS.map(|(name, _)| name).to_vec();
            for line in BufReader::new(output.take(MAX_OUTPUT))
                .lines()
                .map_while(Result::ok)
            {
                missing.retain(|name| !line.split_whitespace().any(|word| word == *name));
                if missing.is_empty() {
                    break;
                }
            }
            let _ = answer.send(missing.is_empty());
        });
    }
    let named = answered.recv_timeout(AGENTS_TIMEOUT);
    // It has a store to close.
    while named.is_ok() && Instant::now() < deadline && matches!(child.try_wait(), Ok(None)) {
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = child.kill();
    let _ = child.wait();
    named.map_err(|_| io::ErrorKind::TimedOut.into())
}
