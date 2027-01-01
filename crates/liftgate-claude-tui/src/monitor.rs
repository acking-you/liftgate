//! One content-free receipt for the initial physical submission of a turn.
//! This capability never participates in admission or retries.
use liftgate_recovery::{DeliveryIssue, Reporter, Terminal};
use std::sync::{Arc, Mutex};
use tokio::time::Instant;

#[derive(Clone, Default)]
pub struct Monitor(Arc<Mutex<Option<Sample>>>);

impl std::fmt::Debug for Monitor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Monitor")
    }
}

#[derive(Default)]
pub(crate) struct Timing {
    start: Option<Instant>,
    paste: Option<Instant>,
    entered: Option<Instant>,
    finished_paste: bool,
}

struct Sample {
    writer: Reporter,
    timing: Timing,
    value: Terminal,
}

fn elapsed(start: Option<Instant>) -> u64 {
    start.map_or(0, |at| {
        at.elapsed().as_millis().min(u128::from(u64::MAX)) as u64
    })
}

impl Monitor {
    pub fn attach(&self, turn: &liftgate_recovery::Session) {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Sample {
            writer: turn.reporter(),
            value: Terminal::default(),
            timing: Timing::default(),
        });
    }

    fn change(&self, persist: bool, f: impl FnOnce(&mut Terminal, &mut Timing)) {
        let mut guard = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(sample) = guard.as_mut() {
            f(&mut sample.value, &mut sample.timing);
            if persist {
                sample.writer.terminal(sample.value);
            }
        }
    }

    pub(crate) fn start(&self) {
        self.change(true, |_, t| t.start = Some(Instant::now()));
    }
    pub(crate) fn paste(&self) {
        self.change(false, |_, t| t.paste = Some(Instant::now()));
    }
    pub(crate) fn wrote(&self, bytes: usize, complete: bool) {
        self.change(complete, |v, t| {
            v.pasted_bytes += bytes;
            v.paste_ms = elapsed(t.paste);
            t.finished_paste = complete;
        });
    }
    pub(crate) fn prepared(&self, timeout: bool) {
        self.change(true, |v, t| {
            v.prepare_ms = elapsed(t.start);
            if !t.finished_paste {
                v.paste_ms = elapsed(t.paste);
            }
            if timeout {
                v.issue.get_or_insert(if t.paste.is_none() {
                    DeliveryIssue::PrepareTimeout
                } else if t.finished_paste {
                    DeliveryIssue::SuffixTimeout
                } else {
                    DeliveryIssue::PasteTimeout
                });
            }
        });
    }

    pub(crate) fn visible(&self) {
        self.change(false, |v, _| v.suffix_visible = true);
    }
    pub(crate) fn entered(&self) {
        self.change(true, |v, t| {
            v.enter_sent = true;
            t.entered = Some(Instant::now());
        });
    }
    pub(crate) fn received(&self) {
        self.change(false, |v, _| v.hook_received = true);
    }
    pub(crate) fn mismatch(&self, received: &str, expected: &str) {
        let equal_prefix = received
            .bytes()
            .zip(expected.bytes())
            .take_while(|(a, b)| a == b)
            .count();
        self.change(false, |v, _| {
            v.hook_text_bytes = Some(received.len());
            v.first_difference_byte = Some(equal_prefix);
        });
    }
    pub(crate) fn refused(&self, issue: DeliveryIssue) {
        self.change(true, |v, _| {
            v.issue.get_or_insert(issue);
        });
    }
    pub(crate) fn acknowledged(&self) {
        let mut guard = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(mut sample) = guard.take() {
            sample.value.hook_received = true;
            sample.value.ack_ms = Some(elapsed(sample.timing.entered));
            sample.writer.terminal(sample.value);
        }
    }
}
