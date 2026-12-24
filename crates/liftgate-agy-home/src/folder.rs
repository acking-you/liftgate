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

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{LazyLock, Mutex, PoisonError, mpsc};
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
/// The main agents of the gateway's sessions: the general one, and the one for a client that brings
/// a shell and an editor, which adds nothing to the prompt. The one of `agy` can start others, and
/// the rules do not hold all of what those do: one works in the browser of the person at this
/// machine, and several send the model any picture here that a prompt names.
const AGENTS: [(&str, &str); 2] = [
    ("liftgate", include_str!("liftgate.md")),
    ("liftgate-client", include_str!("liftgate-client.md")),
];
/// Where `agy` reads the rules of [`DENIED`] in its `config.json`.
const RULES: &str = "/userSettings/globalPermissionGrants/deny";
/// How long `agy` may take to say what it supports. It answers in about 0.1 s, but a small host can
/// be busy, and some systems scan a new program when it first runs.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(20);
/// Each `agy` that takes the folder's agents, as it is installed.
static GOOD: LazyLock<Mutex<HashMap<PathBuf, Installed>>> = LazyLock::new(Mutex::default);

/// Size and time of a program file: an updated CLI is another program.
type Installed = (u64, SystemTime);

fn installed(program: &Path) -> Option<Installed> {
    let file = std::fs::metadata(program).ok()?;
    Some((file.len(), file.modified().ok()?))
}

/// The folder that all sessions on the same data run with.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AgySessionFolder {
    dir: PathBuf,
    data: PathBuf,
}

impl AgySessionFolder {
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

    /// The arguments that have `agy acp` run its sessions with one of the folder's agents.
    #[must_use]
    pub fn session_args(&self, client: bool) -> [&OsStr; 3] {
        let agent = if client {
            "--agent=liftgate-client"
        } else {
            "--agent=liftgate"
        };
        ["--gemini-dir".as_ref(), self.dir.as_ref(), agent.as_ref()]
    }

    /// Has `agy`, which holds its program and environment, show that it takes the folder's agents:
    /// it finds them, and `agy acp` knows the arguments for one. Once for each installed `agy`.
    fn check(&self, agy: &Command) -> Result<(), HomeError> {
        let program = Path::new(agy.get_program());
        let good = || GOOD.lock().unwrap_or_else(PoisonError::into_inner);
        // Another one can take its place while this one answers.
        let now = installed(program);
        if now.is_some() && good().get(program) == now.as_ref() {
            return Ok(());
        }
        let mut names = with_env(agy);
        names.arg(self.flag()).arg("agents").current_dir(&self.dir);
        let mut help = with_env(agy);
        help.arg("acp")
            .args(self.session_args(false))
            .arg("--help")
            .current_dir(&self.dir);
        match names_agents(&mut names).and_then(|named| Ok(named && ends_well(&mut help)?)) {
            Ok(true) => {}
            Ok(false) => return Err(HomeError::NoAgents),
            // The command that needs it says so itself.
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(HomeError::NoAnswer(err)),
        }
        if let Some(now) = now {
            good().insert(program.to_owned(), now);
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

/// Refuses an `agy` that is older than `oldest`. It holds its program and environment. Blocking.
pub fn require_version(agy: &Command, oldest: [u64; 3]) -> Result<(), HomeError> {
    let version = find_in_output(with_env(agy).arg("--version"), |line| {
        line.split_whitespace().find_map(|word| {
            let mut parts = word.trim_start_matches('v').split(['.', '-', '+']);
            let mut part = || parts.next()?.parse().ok();
            Some([part()?, part()?, part()?])
        })
    });
    match version.map_err(HomeError::NoAnswer)? {
        Some(version) if version >= oldest => Ok(()),
        Some(_) | None => Err(HomeError::TooOld(oldest)),
    }
}

/// The program of `agy` with its environment, for another command.
fn with_env(agy: &Command) -> Command {
    let mut command = Command::new(agy.get_program());
    for (key, value) in agy.get_envs() {
        match value {
            Some(value) => command.env(key, value),
            None => command.env_remove(key),
        };
    }
    command
}

/// Whether `list` names every one of [`AGENTS`].
fn names_agents(list: &mut Command) -> io::Result<bool> {
    let mut missing = AGENTS.map(|(name, _)| name).to_vec();
    let all = find_in_output(list, move |line| {
        missing.retain(|name| !line.split_whitespace().any(|word| word == *name));
        missing.is_empty().then_some(())
    })?;
    Ok(all.is_some())
}

/// What `look` finds in a line that `command` prints. `None` if it ends without one.
fn find_in_output<T: Send + 'static>(
    command: &mut Command,
    mut look: impl FnMut(&str) -> Option<T> + Send + 'static,
) -> io::Result<Option<T>> {
    const MAX_OUTPUT: u64 = 64 * 1024;
    let deadline = Instant::now() + ANSWER_TIMEOUT;
    let mut child = spawn(command, Stdio::piped())?;
    let (answer, answered) = mpsc::channel();
    if let Some(output) = child.stdout.take() {
        // Something that `agy` started could keep the output open after it ended.
        std::thread::spawn(move || {
            let mut lines = BufReader::new(output.take(MAX_OUTPUT)).lines();
            let _ = answer.send(lines.find_map(|line| look(&line.ok()?)));
        });
    }
    let found = answered.recv_timeout(ANSWER_TIMEOUT).ok().flatten();
    let ended = exit_code(child, deadline);
    if found.is_none() {
        ended?;
    }
    Ok(found)
}

fn ends_well(command: &mut Command) -> io::Result<bool> {
    let deadline = Instant::now() + ANSWER_TIMEOUT;
    let child = spawn(command, Stdio::null())?;
    exit_code(child, deadline).map(|code| code == 0)
}

fn spawn(command: &mut Command, stdout: Stdio) -> io::Result<Child> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(Stdio::null())
        .spawn()
}

/// Waits for `child` until `deadline` and stops it then. A signal that ended it is an error too: it
/// says nothing about this `agy`.
fn exit_code(mut child: Child, deadline: Instant) -> io::Result<i32> {
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return status
                    .code()
                    .ok_or_else(|| io::ErrorKind::Interrupted.into());
            }
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            left => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(left.err().unwrap_or(io::ErrorKind::TimedOut.into()));
            }
        }
    }
}
