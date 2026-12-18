//! One owner of the PTY. Key revocation or a lost dashboard must not leave
//! a shell waiting indefinitely for its next command.
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};

use liftgate_headless_pty::{
    HeadlessPtyConfig, HeadlessPtyError, HeadlessPtySession, StreamedOutput,
};
use tokio::{
    sync::{OwnedSemaphorePermit, mpsc, watch},
    time::{self, Instant, MissedTickBehavior},
};
use uuid::Uuid;

use super::{Action, Command, End, Output, Proof, Registry, Session, Size, TerminalError, grant};

type Shell = HeadlessPtySession<StreamedOutput>;

pub(super) fn spawn(size: Size, output: watch::Sender<Output>) -> Result<Shell, TerminalError> {
    #[cfg(unix)]
    let (home, program, args) = {
        let bash = PathBuf::from("/bin/bash");
        if bash.is_file() {
            (
                "HOME",
                bash,
                vec!["--noprofile".into(), "--norc".into(), "-i".into()],
            )
        } else {
            ("HOME", PathBuf::from("/bin/sh"), vec!["-i".into()])
        }
    };
    #[cfg(windows)]
    let (home, program, args) = (
        "USERPROFILE",
        PathBuf::from(std::env::var_os("SystemRoot").ok_or(TerminalError::Denied)?)
            .join("System32")
            .join("cmd.exe"),
        vec!["/D".into(), "/Q".into()],
    );
    let cwd = std::env::var_os(home)
        .map(PathBuf::from)
        .filter(|v| v.is_dir())
        .unwrap_or_else(|| PathBuf::from("."));
    let mut config = HeadlessPtyConfig::new(program, args, cwd);
    config.cols = size.cols;
    config.rows = size.rows;
    config.inherit_env = false;
    config.job_control = true;
    for name in [
        "HOME",
        "USER",
        "LOGNAME",
        "PATH",
        "LANG",
        "LC_CTYPE",
        "TZ",
        "TMPDIR",
        // Paths used by the CLI setup commands in the clean service shell.
        "NVM_DIR",
        "XDG_CONFIG_HOME",
        "FNM_DIR",
        "VOLTA_HOME",
        #[cfg(windows)]
        "NVM_HOME",
        #[cfg(windows)]
        "NVM_SYMLINK",
        #[cfg(windows)]
        "SystemRoot",
        #[cfg(windows)]
        "USERPROFILE",
        #[cfg(windows)]
        "COMSPEC",
        #[cfg(windows)]
        "PATHEXT",
        #[cfg(windows)]
        "TEMP",
        #[cfg(windows)]
        "TMP",
    ] {
        if let Ok(value) = std::env::var(name) {
            config.env_set.push((name.to_owned(), value));
        }
    }
    config
        .env_set
        .push(("TERM".into(), "xterm-256color".into()));
    #[cfg(unix)]
    config.env_set.push(("HISTFILE".into(), "/dev/null".into()));
    #[cfg(target_os = "macos")]
    config
        .env_set
        .push(("BASH_SILENCE_DEPRECATION_WARNING".into(), "1".into()));
    // A slow or disconnected dashboard skips old bytes, never a running command.
    Ok(HeadlessPtySession::spawn_streaming(&config, move |text| {
        output.send_if_modified(|out| {
            if out.end.is_some() {
                return false;
            }
            out.push(text);
            true
        });
    })?)
}

pub(super) struct Worker {
    pub root: Arc<PathBuf>,
    pub registry: Weak<Mutex<Registry>>,
    pub session: Weak<Session>,
    pub id: Uuid,
    pub proof: Proof,
    pub expires: u64,
    pub idle: Duration,
    pub output: watch::Sender<Output>,
    pub commands: mpsc::Receiver<Command>,
}

impl Worker {
    fn forget(&self) {
        if let Some(registry) = self.registry.upgrade() {
            registry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .sessions
                .remove(&self.id);
        }
    }

    pub async fn run(
        mut self,
        mut child: Shell,
        permit: OwnedSemaphorePermit,
        active: impl Fn() -> bool + Send,
    ) {
        let mut exit = child.take_exit();
        let period = Duration::from_secs(1);
        let mut check = time::interval_at(Instant::now() + period, period);
        check.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let deadline = Instant::now()
            + Duration::from_secs(self.expires.saturating_sub(grant::now()).min(3600));
        let mut close_ack = None;
        let end = loop {
            tokio::select! {
                biased;
                () = time::sleep_until(deadline) => break End::Closed,
                _ = check.tick() => {
                    if !active() || self.session.upgrade().is_none_or(|s| s.inactive() >= self.idle) {
                        break End::Closed;
                    }
                    if self.proof.valid_until(Arc::clone(&self.root)).await != Some(self.expires) {
                        break End::Closed;
                    }
                }
                code = exit.code() => {
                    // A foreground process can exit before its last bytes are read. A
                    // descendant may also keep the slave open, so bound the final drain.
                    let _ = time::timeout(Duration::from_millis(200), child.output_closed()).await;
                    break End::Exit { code: code.ok() };
                }
                command = self.commands.recv() => {
                    let Some(Command { action, ack }) = command else { break End::Closed };
                    // A queued write may outlive its grant. Check at dispatch,
                    // independently of the timer that cleans up idle shells.
                    if self.proof.valid_until(Arc::clone(&self.root)).await != Some(self.expires)
                        || !active() || Instant::now() >= deadline
                    {
                        let _ = ack.send(Err(TerminalError::Denied));
                        break End::Closed;
                    }
                    let result = match action {
                        Action::Input(text) => child.write_bytes(text.as_bytes()),
                        Action::Resize(size) => child.resize(size.cols, size.rows),
                        Action::Close => {
                            close_ack = Some(ack);
                            break End::Closed;
                        }
                    };
                    let _ = ack.send(result.map_err(|err| match err {
                        HeadlessPtyError::WriteInput(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => TerminalError::Backpressure,
                        other => TerminalError::Pty(other),
                    }));
                }
                () = child.output_closed() => {
                    let code = time::timeout(Duration::from_millis(200), exit.code()).await.ok().and_then(Result::ok);
                    break End::Exit { code };
                },
            }
        };
        self.commands.close();
        while self.commands.try_recv().is_ok() {}
        if matches!(end, End::Closed) {
            child.terminate();
            // Let the OS waiter finish session cleanup before acknowledging
            // DELETE or releasing this terminal's slot.
            let _ = time::timeout(Duration::from_millis(500), exit.code()).await;
        }
        drop(child);
        if matches!(end, End::Closed) {
            self.forget();
        }
        self.output.send_modify(|out| out.end = Some(end));
        drop(permit);
        if let Some(ack) = close_ack {
            let _ = ack.send(Ok(()));
        }
        tracing::info!("operator terminal closed");
        if !matches!(end, End::Closed) {
            // Let the caller retrieve the exit status. New sessions can evict this immediately.
            let until = deadline.min(Instant::now() + Duration::from_secs(15));
            loop {
                tokio::select! {
                    () = time::sleep_until(until) => break,
                    () = self.output.closed() => break,
                    _ = check.tick() => {
                        if !active() || self.proof.valid_until(Arc::clone(&self.root)).await != Some(self.expires) {
                            break;
                        }
                    }
                }
            }
            self.forget();
        }
    }
}
