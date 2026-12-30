//! In-process framing only. Claude itself sees a PTY and official callbacks,
//! never JSONL. The peer owns the pump and the process admission lease.

use liftgate_claude_tui::{Command, Error, Event, Image, Prepared, Session};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncWriteExt, DuplexStream};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;
use tokio_stream::StreamExt;
use tokio_util::codec::{FramedRead, LinesCodec};

use crate::adapters::{
    DialectSessionHandle, DialectTurnOutcome, StatefulInputImage, StatefulStreamEvent,
};
use crate::stdio_rpc::{RpcFraming, StatefulRpcError, StdioRpcPeer, UpstreamFailure};

#[derive(Serialize, Deserialize)]
enum Notice {
    Submitted,
    Summary(String),
    FinalSummary(String),
    Text(String, liftgate_claude_tui::BodySource),
    Usage(liftgate_claude_tui::Usage),
    Complete,
    Failed(UpstreamFailure, String),
}

pub fn classify(error: &Error) -> UpstreamFailure {
    match error {
        Error::Auth => UpstreamFailure::AuthRequired,
        Error::RateLimit => UpstreamFailure::RateLimited,
        Error::Context | Error::InputLimit { .. } => UpstreamFailure::ContextOverflow,
        Error::Model => UpstreamFailure::ModelUnavailable,
        Error::Invalid
        | Error::Input
        | Error::Isolation
        | Error::Version
        | Error::Setup
        | Error::Mode
        | Error::ToolInterrupted
        | Error::SignInChanged => UpstreamFailure::InvalidRequest,
        Error::Service => UpstreamFailure::Unavailable,
        Error::BufferLimit { .. }
        | Error::Closed
        | Error::Resume
        | Error::Delivery
        | Error::PrepareTimeout
        | Error::AckTimeout
        | Error::Image
        | Error::Incomplete
        | Error::Timeout
        | Error::Interrupted
        | Error::Unexpected
        | Error::Group(_)
        | Error::Terminal(_)
        | Error::Io(_)
        | Error::Random
        | Error::Config(_) => UpstreamFailure::Connection,
    }
}

pub fn failure(error: Error) -> StatefulRpcError {
    StatefulRpcError::Upstream {
        kind: classify(&error),
        message: error.to_string(),
        refusal: None,
    }
}

pub(crate) fn requires_pty() -> StatefulRpcError {
    failure(Error::Isolation)
}

pub async fn open(
    prepared: Prepared,
    max_line_bytes: usize,
    lease: impl Send + 'static,
    mut observe: impl FnMut(liftgate_claude_tui::Observation) + Send + 'static,
) -> Result<(StdioRpcPeer, DialectSessionHandle), Error> {
    let launch = prepared.launch();
    let active_model = launch.model.clone();
    let stop = launch.stop.clone();
    let mut updates = launch.observation.subscribe();
    let session = Session::start(prepared).await?;
    let handle = DialectSessionHandle::ClaudeCode {
        session_id: session.id().to_owned(),
        mode: session.mode(),
        version: session.version(),
        active_model,
        stop,
        queued: FollowUp::default(),
        checkpoint: session.checkpoint(),
        monitor: session.monitor(),
        usage_tap: session.usage_tap(),
    };
    let (rpc, bridge) = tokio::io::duplex(64 * 1024);
    let (reader, writer) = tokio::io::split(rpc);
    let mut tasks = JoinSet::new();
    tasks.spawn(async move {
        let _lease = lease;
        let pump = bridge_session(session, bridge);
        tokio::pin!(pump);
        loop {
            tokio::select! {
                () = &mut pump => return,
                updated = updates.changed() => {
                    if updated.is_err() { pump.await; return; }
                    let observation = *updates.borrow_and_update();
                    if let Some(sample) = observation { observe(sample); }
                }
            }
        }
    });
    let peer = StdioRpcPeer::connect(
        tasks,
        reader,
        writer,
        max_line_bytes,
        None,
        RpcFraming::JsonRpc,
    );
    Ok((peer, handle))
}

async fn bridge_session(session: Session, stream: DuplexStream) {
    #[derive(Deserialize)]
    struct Request {
        method: String,
        params: serde_json::Value,
    }
    let (reader, mut writer) = tokio::io::split(stream);
    let mut lines = FramedRead::new(reader, LinesCodec::new_with_max_length(32 * 1024 * 1024));
    let (tx, rx) = mpsc::channel(2);
    let (event_tx, mut events) = mpsc::channel(64);
    let driver = session.drive(rx, event_tx);
    tokio::pin!(driver);
    loop {
        let notice = tokio::select! {
            result = &mut driver => {
                let error = result.err().unwrap_or(Error::Closed);
                Notice::Failed(classify(&error),error.to_string())
            }
            line = lines.next() => {
                let Some(Ok(line)) = line else { return; };
                let Ok(request) = serde_json::from_str::<Request>(&line) else {return;};
                let command = match request.method.as_str() {
                    "claude/cancel" => Command::Cancel,
                    "claude/submit" => {
                        let Ok(cmd) = serde_json::from_value(request.params) else {return;};
                        cmd
                    }
                    _ => return,
                };
                if tx.try_send(command).is_err() { return; }
                continue;
            }
            event = events.recv() => match event {
                Some(Event::Submitted) => Notice::Submitted,
                Some(Event::Text(s,source)) => Notice::Text(s,source),
                Some(Event::Summary(s)) => Notice::Summary(s),
                Some(Event::FinalSummary(s)) => Notice::FinalSummary(s),
                Some(Event::Usage(u)) => Notice::Usage(u),
                Some(Event::Complete) => Notice::Complete,
                None => return,
            }
        };
        let failed = matches!(notice, Notice::Failed(..));
        let frame = serde_json::json!({"jsonrpc":"2.0","method":"claude/event","params":notice});
        let Ok(mut bytes) = serde_json::to_vec(&frame) else {
            return;
        };
        bytes.push(b'\n');
        if writer.write_all(&bytes).await.is_err() || failed {
            return;
        }
    }
}

pub(crate) async fn submit(
    peer: &StdioRpcPeer,
    text: &str,
    images: &[StatefulInputImage],
) -> Result<(), StatefulRpcError> {
    let images = images
        .iter()
        .map(|image| Image {
            media_type: image.media_type.clone(),
            data: image.data.clone(),
        })
        .collect();
    peer.notify(
        "claude/submit",
        &Command::Submit {
            text: text.to_owned(),
            images,
        },
    )
    .await
}

/// Do not put a new user message inside a tool response. A turn can
/// pause for multiple batches before the CLI is ready for another prompt.
#[derive(Clone, Default)]
pub struct FollowUp {
    text: String,
    images: Vec<StatefulInputImage>,
}

impl std::fmt::Debug for FollowUp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FollowUp")
            .field("images", &self.images.len())
            .finish_non_exhaustive()
    }
}

impl FollowUp {
    pub fn push_image(&mut self, image: StatefulInputImage) -> Result<(), StatefulRpcError> {
        let bytes: usize = self.images.iter().map(|i| i.data.len()).sum();
        if self.images.len() >= liftgate_claude_tui::MAX_IMAGES {
            return Err(failure(Error::InputLimit {
                field: "follow-up image count",
                actual: self.images.len() + 1,
                limit: liftgate_claude_tui::MAX_IMAGES,
            }));
        }
        if image.data.len() > liftgate_claude_tui::MAX_IMAGE_BYTES.saturating_sub(bytes) {
            return Err(failure(Error::InputLimit {
                field: "follow-up image bytes",
                actual: bytes.saturating_add(image.data.len()),
                limit: liftgate_claude_tui::MAX_IMAGE_BYTES,
            }));
        }
        self.images.push(image);
        Ok(())
    }

    pub(crate) fn push_note(&mut self, note: &str) -> Result<(), StatefulRpcError> {
        if !self.text.is_empty() {
            self.text.push('\n');
        }
        if note.len() > liftgate_claude_tui::MAX_INPUT.saturating_sub(self.text.len()) {
            return Err(failure(Error::InputLimit {
                field: "follow-up prompt bytes",
                actual: self.text.len().saturating_add(note.len()),
                limit: liftgate_claude_tui::MAX_INPUT,
            }));
        }
        self.text.push_str(note);
        Ok(())
    }
}

pub(crate) async fn pump(
    peer: &StdioRpcPeer,
    queued: &mut FollowUp,
    events: &mpsc::Sender<Result<StatefulStreamEvent, StatefulRpcError>>,
    suspend: &mut watch::Receiver<bool>,
) -> Result<DialectTurnOutcome, StatefulRpcError> {
    loop {
        let inbound = tokio::select! {
            biased;
            item = peer.next_inbound() => item.ok_or(StatefulRpcError::ChannelClosed)?,
            changed = suspend.wait_for(|&s|s) => {
                changed.map_err(|_|StatefulRpcError::ChannelClosed)?;
                peer.ensure_nothing_lost()?;
                return Ok(DialectTurnOutcome::SuspendedClaude);
            }
        };
        if inbound.method != "claude/event" {
            return Err(failure(Error::Unexpected));
        }
        let event = match serde_json::from_value(inbound.params)? {
            Notice::Failed(kind, message) => {
                return Err(StatefulRpcError::Upstream {
                    kind,
                    message,
                    refusal: None,
                });
            }
            Notice::Submitted => StatefulStreamEvent::ClaudeSubmitted,
            Notice::Text(text, source) => StatefulStreamEvent::ClaudeText(text, source),
            Notice::Summary(summary) => StatefulStreamEvent::ReasoningDelta(summary),
            Notice::FinalSummary(summary) => StatefulStreamEvent::ClaudeFinalSummary(summary),
            Notice::Usage(u) => {
                let mut usage = liftgate_types::acp::AcpUsage {
                    input_tokens: u.input_tokens,
                    output_tokens: u.output_tokens,
                    cached_read_tokens: u.cache_read_input_tokens,
                    cached_write_tokens: u.cache_creation_input_tokens,
                    cache_creation: u.cache_creation,
                    ..Default::default()
                };
                usage.total_tokens = usage
                    .total_prompt_tokens()
                    .saturating_add(usage.output_tokens);
                StatefulStreamEvent::Usage(usage)
            }
            Notice::Complete => {
                if !queued.text.is_empty() || !queued.images.is_empty() {
                    let follow_up = std::mem::take(queued);
                    submit(peer, &follow_up.text, &follow_up.images).await?;
                    continue;
                }
                return Ok(DialectTurnOutcome::CompletedIdle);
            }
        };
        events
            .send(Ok(event))
            .await
            .map_err(|_| StatefulRpcError::ChannelClosed)?;
    }
}
