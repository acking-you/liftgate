//! One owner per PTY. Its pump runs even while the caller is between HTTP turns.

use base64::{Engine, engine::general_purpose::STANDARD};
use liftgate_headless_pty::{HeadlessPtyError, HeadlessPtySession, PtyEvent};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep_until, timeout};
use tokio_util::sync::CancellationToken;

use crate::display::Display;
use crate::files::{self, Files};
use crate::hooks::{Callback, Hook, Registration};
use crate::input::{self, Screen};
use crate::{Error, HookRegistry, Installation, Mode, Observation, ToolObservations};

const START: Duration = Duration::from_secs(20);
// Once an input prompt, session and model are all confirmed, allow a
// final screen redraw without consuming the entire turn deadline.
const BANNER: Duration = Duration::from_secs(1);
const PASTE: Duration = Duration::from_secs(45);
const DELIVERY: Duration = Duration::from_secs(10);
const DRAIN: Duration = Duration::from_millis(100);

pub struct Launch {
    pub resume: Option<crate::ResumeKey>,
    pub installation: Installation,
    pub sign_in: crate::SignIn,
    pub hooks: HookRegistry,
    pub stop: CancellationToken,
    pub model: String,
    pub effort: Option<String>,
    pub system: String,
    pub code_mode: bool,
    pub mcp: Option<(String, ToolObservations)>,
    pub observation: std::sync::Arc<dyn Fn(Observation) + Send + Sync>,
}

#[derive(serde::Deserialize, serde::Serialize)]
pub struct Image {
    pub media_type: String,
    pub data: String,
}

#[derive(serde::Deserialize, serde::Serialize)]
pub enum Command {
    Submit { text: String, images: Vec<Image> },
    Cancel,
}

pub enum Event {
    Submitted,
    Summary(String),
    FinalSummary(String),
    Text(String, crate::BodySource),
    Usage(crate::PromptUsage),
    Complete,
}

/// The lease and login are checked before exporting any caller history.
/// Only a fresh UUID can be paired with an external transcript.
pub struct Prepared {
    launch: Launch,
    version: crate::launch::Version,
    checkpoint: Option<crate::Checkpoint>,
    replay: Option<liftgate_recovery::Replay>,
}

impl Prepared {
    pub fn launch(&self) -> &Launch {
        &self.launch
    }

    pub fn prior_turns(&self) -> u64 {
        self.checkpoint
            .as_ref()
            .map_or(0, crate::Checkpoint::prior_turns)
    }

    pub fn workspace(&self) -> &std::path::Path {
        self.launch.installation.work_root()
    }

    pub fn fork(&mut self, replay: liftgate_recovery::Replay) -> Result<(), Error> {
        if self.checkpoint.is_none() || self.prior_turns() > 0 || self.replay.is_some() {
            return Err(Error::Resume);
        }
        self.replay = Some(replay);
        Ok(())
    }
}

pub struct Session {
    forked: bool,
    pty: HeadlessPtySession,
    // Release the native UUID only after the PTY has shut down.
    checkpoint: Option<crate::Checkpoint>,
    registration: Registration,
    sign_in: crate::SignIn,
    stop: CancellationToken,
    files: Files,
    screen: Screen,
    id: String,
    model: String,
    mode: Mode,
    version: crate::launch::Version,
    observed_model: bool,
    mode_confirmed: bool,
    started: bool,
    transcript: crate::usage::Transcript,
    usage_tap: crate::UsageTap,
    usage_rx: mpsc::Receiver<crate::usage::Reply>,
    last_turn: Option<String>,
}

impl Session {
    pub async fn start(prepared: Prepared) -> Result<Self, Error> {
        let stop = prepared.launch.stop.clone();
        let login = prepared.launch.sign_in.clone();
        tokio::select! {
            biased;
            () = stop.cancelled() => Err(Error::Interrupted),
            () = login.exhausted() => Err(Error::RateLimit),
            result = Self::open(prepared) => result,
        }
    }

    pub async fn prepare(launch: Launch) -> Result<Prepared, Error> {
        let stop = launch.stop.clone();
        tokio::select! {
            biased;
            () = stop.cancelled()=>Err(Error::Interrupted),
            result=Self::claim(launch)=>result,
        }
    }

    async fn claim(launch: Launch) -> Result<Prepared, Error> {
        if !launch.model.starts_with("claude-")
            || launch.model.len() > 128
            || !launch
                .model
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.' | b'[' | b']'))
        {
            return Err(Error::Model);
        }
        if !launch.sign_in.includes_fable()
            && liftgate_types::provider::is_claude_fable(&launch.model)
        {
            return Err(Error::Model);
        }
        let version = launch.installation.version().await?;
        if version.patch < crate::launch::PAIR_56_PATCH
            && matches!(
                launch.model.as_str(),
                "claude-opus-5-6" | "claude-sonnet-5-6"
            )
        {
            return Err(Error::Model);
        }
        let checkpoint =
            crate::Checkpoint::open(&launch, launch.sign_in.owner(), version.patch).await?;
        Ok(Prepared {
            launch,
            version,
            checkpoint,
            replay: None,
        })
    }

    async fn open(prepared: Prepared) -> Result<Self, Error> {
        let Prepared {
            launch,
            version,
            checkpoint,
            replay,
        } = prepared;
        let native = checkpoint
            .as_ref()
            .map_or_else(uuid::Uuid::new_v4, crate::Checkpoint::id);
        let resuming = checkpoint.as_ref().is_some_and(|c| c.prior_turns() > 0);
        let id = native.to_string();
        let mode = Mode::resolve(launch.code_mode, &launch.model);
        let registration = launch.hooks.register(
            id.clone(),
            mode.enabled(),
            launch.stop.clone(),
            launch.mcp.as_ref().map(|(_, obs)| obs.clone()),
            launch.observation.clone(),
        )?;
        let files = Files::create(mode, launch.installation.work_root()).await?;
        let config = files
            .configure(
                &launch,
                &id,
                version,
                mode,
                &registration,
                if resuming {
                    files::Source::Resume
                } else if let Some(seed) = &replay {
                    files::Source::Fork(seed.file())
                } else {
                    files::Source::New
                },
            )
            .await?;
        // A cancelled launch cannot abort spawn_blocking. Keep the lease
        // with the PTY until the returned pair is adopted or dropped.
        let (pty, checkpoint) = tokio::task::spawn_blocking(move || {
            HeadlessPtySession::spawn(&config).map(|pty| (pty, checkpoint))
        })
        .await
        .map_err(std::io::Error::other)??;
        // The transcript can be much larger than the per-turn read budget.
        // Only skip history whose tail was checked while claiming this UUID.
        let offset = checkpoint
            .as_ref()
            .map_or(0, crate::Checkpoint::prior_offset);
        let (usage_tx, usage_rx) = mpsc::channel(1);
        let mut session = Self {
            usage_tap: crate::UsageTap(usage_tx),
            usage_rx,
            forked: replay.is_some(),
            checkpoint,
            transcript: crate::usage::Transcript::new(
                &launch.installation.home,
                &id,
                offset,
                replay,
            ),
            pty,
            files,
            id,
            registration,
            stop: launch.stop,
            sign_in: launch.sign_in,
            screen: Screen::new(),
            model: launch.model,
            mode,
            version,
            observed_model: false,
            mode_confirmed: false,
            started: false,
            last_turn: None,
        };
        timeout(START, session.ready())
            .await
            .map_err(|_| Error::Setup)??;
        Ok(session)
    }

    pub fn usage_tap(&self) -> crate::UsageTap {
        self.usage_tap.clone()
    }

    pub fn monitor(&self) -> crate::Monitor {
        self.registration.monitor()
    }

    pub fn checkpoint(&self) -> Option<crate::Checkpoint> {
        self.checkpoint.clone()
    }

    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn version(&self) -> String {
        format!("2.1.{}", self.version.patch)
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    fn observe(&mut self, event: Callback) -> Result<Option<Hook>, Error> {
        let model = match event {
            Callback::Status { model, .. } => Some(model.id),
            Callback::Hook(Hook::SessionStart {
                model,
                transcript_path,
                source,
            }) => {
                if self
                    .checkpoint
                    .as_ref()
                    .is_some_and(|c| c.prior_turns() > 0)
                    && source.as_deref() != Some("resume")
                {
                    return Err(Error::Resume);
                }
                if self.forked
                    && (source.as_deref() != Some("fork")
                        || !transcript_path
                            .as_deref()
                            .is_some_and(|p| self.transcript.accepts(p)))
                {
                    return Err(Error::Resume);
                }
                self.transcript.set_path(transcript_path);
                self.started = true;
                model
            }
            Callback::Hook(hook) => return Ok(Some(hook)),
        };
        if let Some(id) = model {
            if id != self.model {
                return Err(Error::Model);
            }
            self.observed_model = true;
        }
        Ok(None)
    }

    fn output(&mut self, event: Option<PtyEvent>) -> Result<(), Error> {
        match event {
            Some(PtyEvent::Output(bytes)) => {
                let reply = self.screen.process(bytes.as_bytes());
                if !reply.is_empty() {
                    self.pty.write_bytes(reply.as_bytes())?;
                }
                Ok(())
            }
            Some(PtyEvent::OutputOverflow { limit }) => Err(Error::BufferLimit {
                field: "unread terminal bytes or frames",
                limit,
            }),
            None => Err(Error::Closed),
        }
    }

    async fn ready(&mut self) -> Result<(), Error> {
        let mut banner = None;
        loop {
            if self.screen.dialog() {
                return Err(Error::Setup);
            }
            if self.started && self.observed_model && self.screen.ready() {
                if self.mode_confirmed {
                    return Ok(());
                }
                // Ordinary sessions enforce --restricted and don't always
                // display a label. A REPL must announce itself explicitly.
                match self.screen.mode() {
                    Some(actual) if actual != self.mode.enabled() => return Err(Error::Mode),
                    None if self.mode.enabled() => {
                        banner.get_or_insert_with(|| Instant::now() + BANNER);
                    }
                    _ => {
                        self.mode_confirmed = true;
                        return Ok(());
                    }
                }
            }
            tokio::select! {
                () = async { if let Some(at) = banner { sleep_until(at).await; } },
                    if banner.is_some() => return Err(Error::Mode),
                output = self.pty.next_event() => self.output(output)?,
                event = self.registration.rx.recv() => {
                    if self.observe(event.ok_or(Error::Closed)?)?.is_some() {
                        return Err(Error::Unexpected);
                    }
                }
            }
        }
    }

    /// A full input queue means nothing was admitted. A successful write only
    /// enqueues the bytes; it is never evidence that the CLI submitted them.
    async fn paste(&mut self, text: &str) -> Result<(), Error> {
        let bytes = format!("\x1b[200~{text}\x1b[201~");
        self.write_paste(&bytes).await
    }

    async fn write_paste(&mut self, bytes: &str) -> Result<(), Error> {
        loop {
            match self
                .sign_in
                .deliver(|| self.pty.write_bytes(bytes.as_bytes()))?
            {
                Ok(()) => break,
                Err(HeadlessPtyError::WriteInput(e))
                    if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e.into()),
            }
            self.drain(Duration::from_millis(3)).await?;
        }
        self.drain(Duration::from_millis(2)).await
    }

    async fn drain(&mut self, duration: Duration) -> Result<(), Error> {
        let deadline = Instant::now() + duration;
        loop {
            tokio::select! {
                biased;
                () = sleep_until(deadline) => return Ok(()),
                output = self.pty.next_event() => self.output(output)?,
            }
        }
    }

    async fn prepare_input(
        &mut self,
        text: &str,
        images: Vec<Image>,
    ) -> Result<input::Expected, Error> {
        self.ready().await?;
        let normalized = if !images.is_empty() && text.trim().is_empty() {
            "[User attached images]".to_owned()
        } else {
            input::normalize(text)?
        };
        let (labels, paths) = self.paste_images(images).await?;
        let monitor = self.monitor();
        monitor.paste();
        let marker = input::repeated_end(&normalized);
        let mut remaining = marker.unwrap_or(&normalized);
        let large = normalized.len() > 64 * 1024;
        let mut batch = String::new();
        while !remaining.is_empty() {
            let before = remaining.len();
            remaining = input::paste_batch(remaining, &mut batch, large);
            self.write_paste(&batch).await?;
            monitor.wrote(
                before - remaining.len(),
                remaining.is_empty() && marker.is_none(),
            );
        }
        if let Some(pending) = marker {
            self.wait_for_suffix(pending, None).await?;
            self.paste(">").await?;
            monitor.wrote(1, true);
        }
        if normalized.ends_with('\\') {
            self.paste(" ").await?;
        }
        self.drain(DRAIN).await?;
        self.wait_for_suffix(&normalized, marker).await?;
        monitor.visible();
        Ok(input::Expected {
            text: normalized,
            labels,
            paths,
        })
    }

    async fn wait_for_suffix(&mut self, expected: &str, stale: Option<&str>) -> Result<(), Error> {
        while !self.screen.has_suffix(expected, stale) {
            if self.screen.dialog() {
                return Err(Error::Unexpected);
            }
            let output = self.pty.next_event().await;
            self.output(output)?;
        }
        Ok(())
    }

    async fn paste_images(&mut self, images: Vec<Image>) -> Result<(String, String), Error> {
        if images.is_empty() {
            return Ok(Default::default());
        }
        if images.len() > input::MAX_IMAGES {
            return Err(Error::InputLimit {
                field: "image count",
                actual: images.len(),
                limit: input::MAX_IMAGES,
            });
        }
        let bytes = images
            .iter()
            .fold(0usize, |n, img| n.saturating_add(img.data.len()));
        if bytes > input::MAX_IMAGE_BYTES {
            return Err(Error::InputLimit {
                field: "encoded image bytes",
                actual: bytes,
                limit: input::MAX_IMAGE_BYTES,
            });
        }
        let mut labels = String::new();
        let mut paths = String::new();
        let scratch = self.files.images().await?;
        for image in images {
            let ext = match image.media_type.as_str() {
                "image/png" => "png",
                "image/jpeg" => "jpg",
                "image/webp" => "webp",
                "image/gif" => "gif",
                _ => return Err(Error::Input),
            };
            let path = scratch
                .path()
                .join(format!("{}.{}", uuid::Uuid::new_v4(), ext));
            let raw = STANDARD.decode(image.data).map_err(|_| Error::Input)?;
            files::write(&path, &raw).await?;
            let count = self.screen.images();
            let name = path.to_str().ok_or(Error::Input)?;
            if name.chars().any(char::is_control) {
                return Err(Error::Input);
            }
            self.paste(name).await?;
            let deadline = Instant::now() + DELIVERY;
            loop {
                if self.screen.dialog() {
                    return Err(Error::Unexpected);
                }
                let current = self.screen.images();
                if current != count
                    && let (_, Some(id)) = current
                {
                    labels.push_str(&format!("[Image #{id}] "));
                    break;
                }
                let output = tokio::time::timeout_at(deadline, self.pty.next_event())
                    .await
                    .map_err(|_| Error::Image)?;
                self.output(output)?;
            }
            tokio::fs::remove_file(&path).await?;
            paths.push_str(name);
            paths.push('\n');
        }
        Ok((labels, paths))
    }

    async fn interrupt(&mut self) {
        if self.pty.write_bytes(b"\x1b").is_ok() {
            let _ = timeout(Duration::from_secs(1), async {
                while let Some(event) = self.registration.rx.recv().await {
                    if matches!(event, Callback::Hook(Hook::Interrupt)) {
                        break;
                    }
                }
            })
            .await;
        }
        // Discard even a confirmed cancellation. A later HTTP request cannot
        // accidentally consume delayed callbacks from this process.
        self.pty.terminate();
    }

    pub async fn drive(
        mut self,
        mut commands: mpsc::Receiver<Command>,
        events: mpsc::Sender<Event>,
    ) -> Result<(), Error> {
        let mut active = false;
        let mut submitted = false;
        let mut display = Display::default();
        let mut output = crate::public_output::PublicOutput::default();
        let mut poll = tokio::time::interval(Duration::from_millis(30));
        poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut deadline = Instant::now() + crate::RESPONSE_TIMEOUT;
        let cancel = self.stop.clone();
        let monitor = self.monitor();
        loop {
            let stop = display.deadline();
            tokio::select! {
                biased;
                () = cancel.cancelled() => {
                    if let Some(error) = self.registration.tool_refusal() {
                        return Err(error);
                    }
                    if self.registration.failed() {
                        return Err(if submitted { Error::Unexpected } else { Error::Delivery });
                    }
                    if active { self.interrupt().await; }
                    return Err(Error::Interrupted);
                }
                Some(reply) = self.usage_rx.recv() => {
                    let sample = if submitted && !reply.tx.is_closed()
                        && let Some(prompt) = self.registration.output_prompt() {
                        self.transcript.tool_sample(&prompt, reply.ids).await
                    } else {
                        None
                    };
                    self.transcript.deliver(reply.tx, sample);
                }
                cmd = commands.recv() => match cmd {
                    Some(Command::Submit {text,images}) if !active => {
                        monitor.start();
                        let login = self.sign_in.clone();
                        let prepared = tokio::select! {
                            biased;
                            () = cancel.cancelled() => {
                                monitor.prepared(false);
                                return Err(if self.registration.failed(){ Error::Delivery } else { Error::Interrupted });
                            },
                            () = login.exhausted() => {
                                monitor.prepared(false);
                                return Err(Error::RateLimit);
                            },
                            result = timeout(PASTE, self.prepare_input(&text, images)) => result,
                        };
                        monitor.prepared(prepared.is_err());
                        let expected=prepared.map_err(|_| Error::PrepareTimeout)??;
                        if cancel.is_cancelled() || commands.is_closed() || !commands.is_empty() || events.is_closed() {
                            return Err(Error::Closed);
                        }
                        if self.screen.dialog() { return Err(Error::Unexpected); }
                        let guard = self.checkpoint.as_ref().and_then(crate::Checkpoint::tool_guard);
                        output=self.transcript.output(self.registration.pending_reader()).await;
                        if cancel.is_cancelled() || commands.is_closed() || !commands.is_empty() || events.is_closed(){return Err(Error::Closed);}
                        self.registration.expect(expected, guard);
                        // One attempt. Never send a second Enter on a missing acknowledgement.
                        self.sign_in.deliver(|| self.pty.write_bytes(b"\r"))??;
                        monitor.entered();
                        active = true;
                        deadline = Instant::now()+DELIVERY;
                    }
                    Some(Command::Submit {..}) => return Err(Error::Unexpected),
                    Some(Command::Cancel) | None => {
                        if active { self.interrupt().await; }
                        return Err(Error::Interrupted);
                    }
                },
                event = self.registration.rx.recv() => {
                    let Some(hook) = self.observe(event.ok_or(Error::Closed)?)? else { continue };
                    match hook {
                        Hook::UserPromptSubmit { .. } if active && !submitted => {
                            monitor.acknowledged();
                            submitted = true;
                            output.confirm(self.registration.output_prompt());
                            poll.reset();
                            deadline = Instant::now()+crate::RESPONSE_TIMEOUT;
                            send(&events, Event::Submitted)?;
                        }
                        Hook::MessageDisplay {turn_id, message_id,index,delta,done} if submitted => {
                            if self.last_turn.as_ref() == Some(&turn_id) { continue; }
                            let text = display.append(turn_id,message_id,index,delta,done)?;
                            if !text.is_empty() {
                                if output.before_text() {
                                    let summary=tokio::select!{
                                        biased;
                                        ()=cancel.cancelled()=>continue,
                                        cmd = commands.recv() => {
                                            if matches!(cmd,Some(Command::Submit {..})){return Err(Error::Unexpected);}
                                            self.interrupt().await;
                                            return Err(Error::Interrupted);
                                        }
                                        summary=output.before_display()=>summary,
                                    };
                                    if let Some(summary)=summary && !cancel.is_cancelled(){
                                        send(&events,Event::Summary(summary))?;
                                    }
                                    output.displayed();
                                }
                                if !cancel.is_cancelled(){send(&events, Event::Text(text,crate::BodySource::Display))?;}
                            }
                        }
                        Hook::PreToolUse {tool_name, ..} if submitted => {
                            if tool_name.strip_prefix("mcp__lg__") != Some(liftgate_recovery::READ_TOOL) {
                                // Check once before opening a tool boundary. A short
                                // tool-only reply can beat the next transcript poll.
                                // Never wait for a future write to release the tool.
                                if let Some(summary) = output.next().await && !cancel.is_cancelled() {
                                    send(&events, Event::Summary(summary))?;
                                }
                                output.tool();
                            }
                        }
                        Hook::Stop {last_assistant_message} if submitted => display.stop(last_assistant_message),
                        Hook::StopFailure {error,error_details} => return Err(failure(&error, error_details.as_deref())),
                        Hook::Interrupt => return Err(Error::Interrupted),
                        _ => return Err(Error::Unexpected),
                    }
                }
                () = sleep_until(stop.unwrap_or(deadline)), if active => {
                    if stop.is_none() {
                        // One CLI prompt can span many client tool exchanges.
                        // Neither terminal output nor an unacknowledged prompt renews it.
                        if submitted && let Some(next) = self.registration.response_extension(Instant::now()) {
                            deadline = next;
                            continue;
                        }
                        self.interrupt().await;
                        if submitted {return Err(Error::Timeout);}
                        monitor.refused(liftgate_recovery::DeliveryIssue::AckTimeout);
                        return Err(Error::AckTimeout);
                    }
                    if let Some(summary)=output.next().await && !cancel.is_cancelled(){send(&events,Event::Summary(summary))?;}
                    let finished = std::mem::take(&mut display);
                    let (turn, suffix, source) = finished.finish(output.completion())?;
                    self.last_turn = turn;
                    let prompt = self.registration.finish();
                    active = false;
                    submitted = false;
                    if !suffix.is_empty() { send(&events, Event::Text(suffix,source))?; }
                    if let Some(prompt) = prompt
                        && let Some(crate::UsageSample::New(u)) = self.transcript.sample(&prompt, true).await {
                        send(&events, Event::Usage(u))?;
                    }
                    if !cancel.is_cancelled()
                        && let Some(summary) = std::mem::take(&mut output).final_summary(&finished).await
                        && !cancel.is_cancelled() && commands.is_empty() && !commands.is_closed()
                    {
                        send(&events, Event::FinalSummary(summary))?;
                    }
                    if let Some(checkpoint) = &self.checkpoint {
                        checkpoint.completed(self.transcript.take_seal());
                    }
                    send(&events, Event::Complete)?;
                }
                _ = poll.tick(), if submitted && output.active() => {
                    if let Some(summary)=output.next().await && !cancel.is_cancelled(){send(&events,Event::Summary(summary))?;}
                }
                incoming = self.pty.next_event() => self.output(incoming)?,
            }
        }
    }
}

fn send(events: &mpsc::Sender<Event>, event: Event) -> Result<(), Error> {
    events.try_send(event).map_err(|err| match err {
        mpsc::error::TrySendError::Full(_) => Error::BufferLimit {
            field: "pending driver events",
            limit: events.max_capacity(),
        },
        mpsc::error::TrySendError::Closed(_) => Error::Closed,
    })
}

fn failure(kind: &str, details: Option<&str>) -> Error {
    match kind {
        "rate_limit" => Error::RateLimit,
        "authentication_failed" | "permission_error" | "billing_error" => Error::Auth,
        "invalid_request"
            if details.is_some_and(|s| s.contains("context") || s.contains("too long")) =>
        {
            Error::Context
        }
        "invalid_request" => Error::Invalid,
        _ => Error::Service,
    }
}
