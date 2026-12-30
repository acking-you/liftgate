//! A capability lasts for one process, even when resuming the same native UUID.
//! Authenticate before reading the body. Authorize input and tools synchronously
//! so a failed consumer can never grant permission by accident.

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::{Error, resume::ToolGuard};

pub const MAX_BODY: usize = 2 * 1024 * 1024;
const HOOK_QUEUE: usize = 32;
pub(crate) const MAX_TOOL_IDS: usize = 4096;

#[derive(Clone, Copy, Debug, Deserialize)]
pub struct Window {
    pub used_percentage: f64,
    pub resets_at: u64,
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
pub struct Observation {
    pub five_hour: Option<Window>,
    pub seven_day: Option<Window>,
}

#[derive(Deserialize)]
pub(crate) struct Model {
    pub id: String,
}

#[derive(Deserialize)]
#[serde(tag = "hook_event_name")]
pub(crate) enum Hook {
    SessionStart {
        source: Option<String>,
        model: Option<String>,
        transcript_path: Option<std::path::PathBuf>,
    },
    UserPromptSubmit {
        prompt: String,
    },
    MessageDisplay {
        turn_id: String,
        message_id: String,
        index: u32,
        delta: String,
        #[serde(rename = "final")]
        done: bool,
    },
    PreToolUse {
        tool_name: String,
        tool_use_id: Option<String>,
    },
    Stop {
        last_assistant_message: Option<String>,
    },
    StopFailure {
        error: String,
        error_details: Option<String>,
    },
    Interrupt,
}

pub(crate) enum Callback {
    Hook(Hook),
    Status {
        model: Model,
        limits: Option<Observation>,
    },
}

#[derive(Deserialize)]
struct Envelope {
    session_id: String,
    prompt_id: Option<String>,
    #[serde(flatten)]
    hook: Hook,
}

#[derive(Deserialize)]
struct Status {
    session_id: String,
    model: Model,
    rate_limits: Option<Observation>,
}

#[derive(Default)]
struct Gate {
    expected: Option<crate::input::Expected>,
    prompt_id: Option<String>,
    active: bool,
    tool_guard: Option<Arc<ToolGuard>>,
    started: bool,
    failed: bool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[derive(Default)]
struct Correlation {
    // Each optional upstream id can appear at most once on each side. It never
    // replaces a client call id or identifies a reply channel.
    ids: HashMap<String, (bool, bool)>,
    pending: usize,
    displaying: bool,
    client_progress: Option<Instant>,
    active: bool,
    tool_guard: Option<Arc<ToolGuard>>,
}

impl Correlation {
    fn record(&mut self, id: Option<&str>, hook: bool) -> Result<(), Error> {
        let Some(id) = id else { return Ok(()) };
        if id.is_empty() || id.len() > 256 {
            return Err(Error::Unexpected);
        }
        if self.ids.len() >= MAX_TOOL_IDS && !self.ids.contains_key(id) {
            return Err(Error::BufferLimit {
                field: "tool call identifiers",
                limit: MAX_TOOL_IDS,
            });
        }
        let flags = self.ids.entry(id.to_owned()).or_default();
        let flag = if hook { &mut flags.0 } else { &mut flags.1 };
        if std::mem::replace(flag, true) {
            return Err(Error::Unexpected);
        }
        if flags.0 {
            if flags.1 {
                if !hook {
                    self.pending = self.pending.saturating_sub(1);
                }
            } else {
                self.pending += 1;
            }
        }
        Ok(())
    }
}

#[derive(Clone)]
pub struct ToolObservations {
    history: Option<liftgate_recovery::Reader>,
    state: Arc<Mutex<Correlation>>,
    tools: Arc<HashSet<String>>,
    stop: CancellationToken,
}

impl ToolObservations {
    pub fn new(stop: CancellationToken, names: impl Iterator<Item = String>) -> Self {
        Self {
            tools: Arc::new(names.collect()),
            history: None,
            state: Arc::default(),
            stop,
        }
    }

    pub fn with_history(mut self, reader: liftgate_recovery::Reader) -> Self {
        self.history = Some(reader);
        self
    }
    pub fn history(&self) -> Option<&liftgate_recovery::Reader> {
        self.history.as_ref()
    }

    fn allows(&self, name: &str) -> bool {
        if let Some(history) = &self.history {
            if !history.allows(name) {
                return false;
            }
            if name == liftgate_recovery::READ_TOOL {
                return true;
            }
        }
        self.tools.contains(name)
    }

    /// Only a forwarded batch or delivery of all its matched results advances
    /// the response timer. Raw hooks and private reader calls do not count.
    pub fn client_progress(&self, now: Instant) {
        let mut state = lock(&self.state);
        if state.active && !self.closed() {
            state.client_progress = Some(now);
        }
    }

    /// Each pending MCP call has its own fixed limit, independent of later calls.
    pub async fn expired(&self) {
        if tokio::time::timeout(crate::BRIDGE_TIMEOUT, self.stop.cancelled())
            .await
            .is_err()
        {
            self.stop.cancel();
        }
    }

    pub fn closed(&self) -> bool {
        self.stop.is_cancelled()
    }

    pub async fn received(&self, name: &str, id: Option<&str>) -> Result<(), Error> {
        let guard = {
            let mut state = lock(&self.state);
            if self.closed() || !state.active || !self.allows(name) {
                return Err(Error::Closed);
            }
            if self.history.is_some() && name == liftgate_recovery::READ_TOOL {
                return state.record(id, false);
            }
            let Some(guard) = &state.tool_guard else {
                return state.record(id, false);
            };
            Arc::clone(guard)
        };
        // MCP and PreToolUse have independent transports. Neither arrival
        // order nor the presence of a tool_use_id is guaranteed.
        guard.authorize(&self.stop).await?;
        let mut state = lock(&self.state);
        if self.closed()
            || !state.active
            || !state
                .tool_guard
                .as_ref()
                .is_some_and(|g| Arc::ptr_eq(g, &guard))
        {
            return Err(Error::Closed);
        }
        state.record(id, false)
    }

    pub fn pending(&self) -> bool {
        let state = lock(&self.state);
        state.pending > 0 || state.displaying
    }
}

struct Endpoint {
    monitor: crate::Monitor,
    session: String,
    secret: String,
    gate: Mutex<Gate>,
    stop: CancellationToken,
    tx: mpsc::Sender<Callback>,
    mode: bool,
    tools: Option<ToolObservations>,
    observe: Arc<dyn Fn(Observation) + Send + Sync>,
}

#[derive(Clone)]
pub struct HookRegistry {
    port: u16,
    slots: Arc<Mutex<HashMap<String, Arc<Endpoint>>>>,
}

impl HookRegistry {
    pub fn new(port: u16) -> Self {
        Self {
            port,
            slots: Arc::default(),
        }
    }

    pub fn authorize(&self, slot: &str, header: &[u8]) -> Option<Ingress> {
        let endpoint = lock(&self.slots).get(slot)?.clone();
        constant_time_eq::constant_time_eq(header, endpoint.secret.as_bytes())
            .then_some(Ingress(endpoint))
    }

    pub(crate) fn register(
        &self,
        session: String,
        mode: bool,
        stop: CancellationToken,
        tools: Option<ToolObservations>,
        observe: Arc<dyn Fn(Observation) + Send + Sync>,
    ) -> Result<Registration, Error> {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(|_| Error::Random)?;
        let (tx, rx) = mpsc::channel(HOOK_QUEUE);
        let slot = uuid::Uuid::new_v4().simple().to_string();
        let endpoint = Arc::new(Endpoint {
            monitor: crate::Monitor::default(),
            session,
            mode,
            stop,
            tools,
            observe,
            tx,
            secret: URL_SAFE_NO_PAD.encode(bytes),
            gate: Mutex::default(),
        });
        lock(&self.slots).insert(slot.clone(), endpoint.clone());
        Ok(Registration {
            registry: self.clone(),
            slot,
            endpoint,
            rx,
        })
    }
}

/// A request with valid headers. Invalid bodies and queue overflow revoke the
/// gate, including requests racing a failed or cancelled turn.
pub struct Ingress(Arc<Endpoint>);

impl Ingress {
    pub fn reject_body(&self, oversized: bool) {
        let mut gate = lock(&self.0.gate);
        self.reject(
            &mut gate,
            if oversized {
                liftgate_recovery::DeliveryIssue::HookSize
            } else {
                liftgate_recovery::DeliveryIssue::InvalidCallback
            },
        );
    }
    fn reject(&self, gate: &mut Gate, reason: liftgate_recovery::DeliveryIssue) -> Error {
        self.0.monitor.refused(reason);
        gate.failed = true;
        self.0.stop.cancel();
        Error::Unexpected
    }
    /// Allow a large echo only for an authenticated session with an outstanding
    /// prompt. JSON quoting can double the length of normalized input. Leave
    /// the ordinary hook cap in place for status, tools and output events.
    pub fn body_limit(&self, status: bool) -> usize {
        if status {
            return MAX_BODY;
        }
        lock(&self.0.gate)
            .expected
            .as_ref()
            .map_or(MAX_BODY, |expected| {
                MAX_BODY.max(expected.text.len().min(crate::MAX_INPUT) * 2 + 128 * 1024)
            })
    }
    pub async fn deliver(&self, body: &[u8], status: bool) -> Result<(), Error> {
        if let Some(guard) = self.admit(body, status)? {
            // The CLI blocks on this HTTP response. Do not acknowledge a
            // tool until the record is durable and still belongs to this turn.
            guard.authorize(&self.0.stop).await?;
            let gate = lock(&self.0.gate);
            if gate.failed
                || !gate.active
                || !gate
                    .tool_guard
                    .as_ref()
                    .is_some_and(|g| Arc::ptr_eq(g, &guard))
            {
                return Err(Error::Closed);
            }
        }
        Ok(())
    }

    fn admit(&self, body: &[u8], status: bool) -> Result<Option<Arc<ToolGuard>>, Error> {
        let parsed = if status {
            serde_json::from_slice::<Status>(body).map(|s| {
                (
                    s.session_id,
                    None,
                    Callback::Status {
                        model: s.model,
                        limits: s.rate_limits,
                    },
                )
            })
        } else {
            serde_json::from_slice::<Envelope>(body)
                .map(|e| (e.session_id, e.prompt_id, Callback::Hook(e.hook)))
        };
        use liftgate_recovery::DeliveryIssue;
        let mut gate = lock(&self.0.gate);
        let (sid, prompt_id, event) =
            parsed.map_err(|_| self.reject(&mut gate, DeliveryIssue::InvalidCallback))?;
        let submitting = matches!(event, Callback::Hook(Hook::UserPromptSubmit { .. }));
        if sid != self.0.session {
            // An unrelated callback cannot revoke a valid live turn.
            if submitting && gate.expected.is_some() {
                self.0.monitor.refused(DeliveryIssue::SessionMismatch);
            }
            return Err(Error::Unexpected);
        }
        if submitting {
            self.0.monitor.received();
        }
        if gate.failed
            || (self.0.stop.is_cancelled() && !matches!(event, Callback::Hook(Hook::Interrupt)))
        {
            return Err(Error::Closed);
        }
        if prompt_id
            .as_ref()
            .is_some_and(|id| id.is_empty() || id.len() > 256)
            || (gate.active
                && gate
                    .prompt_id
                    .as_ref()
                    .zip(prompt_id.as_ref())
                    .is_some_and(|(a, b)| a != b))
        {
            return Err(self.reject(&mut gate, DeliveryIssue::PromptMismatch));
        }
        let valid = match &event {
            Callback::Status { .. } => true,
            Callback::Hook(Hook::SessionStart { .. }) => {
                !std::mem::replace(&mut gate.started, true)
            }
            Callback::Hook(Hook::UserPromptSubmit { prompt }) => {
                let Some(expected) = gate.expected.take() else {
                    return Err(self.reject(&mut gate, DeliveryIssue::MissingExpectation));
                };
                if !expected.matches(prompt) {
                    let issue = if !expected.labels.is_empty()
                        && !prompt.starts_with(&expected.labels)
                        && (expected.paths.is_empty() || !prompt.starts_with(&expected.paths))
                    {
                        DeliveryIssue::ImagePrefix
                    } else {
                        DeliveryIssue::TextMismatch
                    };
                    return Err(self.reject(&mut gate, issue));
                }
                gate.active = true;
                gate.prompt_id = prompt_id;
                if let Some(tools) = &self.0.tools {
                    lock(&tools.state).active = true;
                }
                true
            }
            Callback::Hook(Hook::PreToolUse {
                tool_name,
                tool_use_id,
            }) => {
                gate.active
                    && if tool_name == "REPL" {
                        self.0.mode
                            && self
                                .0
                                .tools
                                .as_ref()
                                .and_then(ToolObservations::history)
                                .is_none_or(|h| !h.required())
                    } else if let Some(tools) = &self.0.tools {
                        tool_name
                            .strip_prefix("mcp__lg__")
                            .is_some_and(|name| tools.allows(name))
                            && lock(&tools.state)
                                .record(tool_use_id.as_deref(), true)
                                .is_ok()
                    } else {
                        false
                    }
            }
            Callback::Hook(Hook::MessageDisplay { done, .. }) => {
                if let Some(tools) = &self.0.tools {
                    lock(&tools.state).displaying = !done;
                }
                gate.active
            }
            Callback::Hook(Hook::Stop { .. } | Hook::StopFailure { .. } | Hook::Interrupt) => {
                gate.active
            }
        };
        let guard = match &event {
            Callback::Hook(Hook::PreToolUse { tool_name, .. })
                if tool_name.strip_prefix("mcp__lg__") == Some(liftgate_recovery::READ_TOOL)
                    && self
                        .0
                        .tools
                        .as_ref()
                        .and_then(ToolObservations::history)
                        .is_some() =>
            {
                None
            }
            Callback::Hook(Hook::PreToolUse { .. }) => gate.tool_guard.clone(),
            _ => None,
        };
        if !valid {
            return Err(self.reject(&mut gate, DeliveryIssue::UnexpectedCallback));
        }
        // The terminal pump may be pasting or waiting for a redraw. Publish
        // a validated window before waking it, even during native resume.
        if let Callback::Status {
            limits: Some(sample),
            ..
        } = &event
        {
            (self.0.observe)(*sample);
        }
        if self.0.tx.try_send(event).is_err() {
            return Err(self.reject(&mut gate, DeliveryIssue::HookQueue));
        }
        Ok(guard)
    }
}

pub(crate) struct Registration {
    registry: HookRegistry,
    slot: String,
    endpoint: Arc<Endpoint>,
    pub rx: mpsc::Receiver<Callback>,
}

impl Registration {
    pub fn monitor(&self) -> crate::Monitor {
        self.endpoint.monitor.clone()
    }
    pub fn url(&self) -> String {
        format!(
            "http://127.0.0.1:{}/claude/{}",
            self.registry.port, self.slot
        )
    }

    pub fn credentials(&self) -> (u16, &str, &str) {
        (self.registry.port, &self.slot, &self.endpoint.secret)
    }

    pub fn expect(&self, input: crate::input::Expected, guard: Option<Arc<ToolGuard>>) {
        let mut gate = lock(&self.endpoint.gate);
        gate.expected = Some(input);
        gate.tool_guard = guard.clone();
        if let Some(tools) = &self.endpoint.tools {
            *lock(&tools.state) = Correlation {
                tool_guard: guard,
                ..Correlation::default()
            };
        }
    }

    /// Consume progress at the old deadline. Use the time of the exchange,
    /// never the time at which the driver observed it.
    pub fn response_extension(&self, now: Instant) -> Option<Instant> {
        let tools = self.endpoint.tools.as_ref()?;
        let mut state = lock(&tools.state);
        if !state.active || tools.closed() {
            return None;
        }
        let until = state.client_progress.take()? + crate::RESPONSE_TIMEOUT;
        (until > now).then_some(until)
    }

    // Capture this before Enter. Even if the reader finishes while the
    // driver drains callbacks, none of the private steps may be forwarded.
    pub fn pending_reader(&self) -> Option<liftgate_recovery::Reader> {
        self.endpoint
            .tools
            .as_ref()?
            .history()
            .filter(|reader| reader.required())
            .cloned()
    }

    pub fn output_prompt(&self) -> Option<String> {
        lock(&self.endpoint.gate).prompt_id.clone()
    }

    pub fn finish(&self) -> Option<String> {
        let mut gate = lock(&self.endpoint.gate);
        gate.active = false;
        gate.tool_guard = None;
        if let Some(tools) = &self.endpoint.tools {
            let mut state = lock(&tools.state);
            state.active = false;
            state.client_progress = None;
            state.tool_guard = None;
        }
        gate.prompt_id.take()
    }

    pub fn tool_refusal(&self) -> Option<Error> {
        lock(&self.endpoint.gate).tool_guard.as_ref()?.refusal()
    }

    pub fn failed(&self) -> bool {
        lock(&self.endpoint.gate).failed
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        lock(&self.endpoint.gate).failed = true;
        self.endpoint.stop.cancel();
        self.finish();
        lock(&self.registry.slots).remove(&self.slot);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn only_active_client_exchanges_renew_the_authenticated_mcp_turn() {
        let stop = CancellationToken::new();
        let tools = ToolObservations::new(stop.clone(), std::iter::once("lookup".into()));
        let hooks = HookRegistry::new(0);
        let registration = hooks
            .register(
                "test".into(),
                false,
                stop.clone(),
                Some(tools.clone()),
                Arc::new(|_| {}),
            )
            .unwrap();
        let (_, slot, secret) = registration.credentials();
        let peer = hooks.authorize(slot, secret.as_bytes()).unwrap();
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let submit = || {
            registration.expect(
                crate::input::Expected {
                    text: "look up".into(),
                    labels: String::new(),
                    paths: String::new(),
                },
                None,
            )
        };
        let prompt =
            br#"{"session_id":"test","hook_event_name":"UserPromptSubmit","prompt":"look up"}"#;
        submit();
        tools.client_progress(start);
        peer.deliver(prompt, false).await.unwrap();
        peer.deliver(br#"{"session_id":"test","hook_event_name":"PreToolUse","tool_name":"mcp__lg__lookup","tool_use_id":"one"}"#,false).await.unwrap();
        tools.received("lookup", Some("one")).await.unwrap();
        assert_eq!(registration.response_extension(start), None);

        // The last call is 361s into a chain. Its result comes back 347s
        // later, past the original prompt deadline but within this batch.
        tools.client_progress(at(120));
        tools.client_progress(at(361));
        assert_eq!(registration.response_extension(at(600)), Some(at(961)));
        assert!(at(708) < at(361) + crate::CLIENT_TOOL_TTL);
        assert_eq!(at(361) + crate::CLIENT_TOOL_TTL, at(946));
        assert_eq!(at(361) + crate::BRIDGE_TIMEOUT, at(951));
        tools.client_progress(at(708));
        assert_eq!(registration.response_extension(at(961)), Some(at(1308)));
        assert_eq!(registration.response_extension(at(1308)), None);
        tools.client_progress(at(1310));
        assert_eq!(registration.response_extension(at(1910)), None);

        tools.client_progress(at(2000));
        registration.finish();
        assert_eq!(registration.response_extension(at(2001)), None);
        submit();
        peer.deliver(prompt, false).await.unwrap();
        assert_eq!(registration.response_extension(at(2010)), None);
        tools.client_progress(at(2020));
        stop.cancel();
        assert_eq!(registration.response_extension(at(2021)), None);
    }
}
