//! MessageDisplay and Stop travel on independent HTTP requests.

use crate::{BodySource, Error};
use std::collections::{BTreeMap, HashSet};
use tokio::time::{Duration, Instant};

const MAX_DISPLAY_BYTES: usize = 8 * 1024 * 1024;
const MAX_BATCHES: usize = 65_536;
const STOP_GRACE: Duration = Duration::from_millis(180);

#[derive(Default)]
struct Message {
    id: String,
    pending: BTreeMap<u32, (String, bool)>,
    next: u32,
    text: String,
    complete: bool,
}

#[derive(Default)]
pub(crate) struct Display {
    turn: Option<String>,
    seen: HashSet<String>,
    current: Message,
    bytes: usize,
    batches: usize,
    stop: Option<(Instant, Option<String>)>,
}

impl Display {
    pub fn append(
        &mut self,
        turn: String,
        id: String,
        index: u32,
        delta: String,
        done: bool,
    ) -> Result<String, Error> {
        if id.is_empty()
            || id.len() > 256
            || turn.is_empty()
            || turn.len() > 256
            || self.turn.as_ref().is_some_and(|t| t != &turn)
        {
            return Err(Error::Unexpected);
        }
        self.turn.get_or_insert(turn);
        if self.current.id != id {
            if self.seen.contains(&id) {
                return Ok(String::new());
            }
            if !self.current.id.is_empty() && !self.current.complete {
                return Err(Error::Incomplete);
            }
            self.seen.insert(id.clone());
            self.current = Message {
                id,
                ..Message::default()
            };
        }
        let msg = &mut self.current;
        if index < msg.next || msg.pending.contains_key(&index) {
            return Ok(String::new());
        }
        self.bytes += delta.len();
        self.batches += 1;
        if self.bytes > MAX_DISPLAY_BYTES {
            return Err(Error::BufferLimit {
                field: "display bytes",
                limit: MAX_DISPLAY_BYTES,
            });
        }
        if self.batches > MAX_BATCHES {
            return Err(Error::BufferLimit {
                field: "display batches",
                limit: MAX_BATCHES,
            });
        }
        if msg.pending.len() >= 64 && index != msg.next {
            return Err(Error::BufferLimit {
                field: "out-of-order display batches",
                limit: 64,
            });
        }
        msg.pending.insert(index, (delta, done));
        let mut emit = String::new();
        while let Some((text, last)) = msg.pending.remove(&msg.next) {
            if msg.complete {
                return Err(Error::Incomplete);
            }
            msg.text.push_str(&text);
            emit.push_str(&text);
            msg.next += 1;
            msg.complete = last;
        }
        Ok(emit)
    }

    pub fn stop(&mut self, text: Option<String>) {
        self.stop.get_or_insert((Instant::now() + STOP_GRACE, text));
    }

    pub fn deadline(&self) -> Option<Instant> {
        let (deadline, text) = self.stop.as_ref()?;
        if self.current.complete && text.as_ref().is_some_and(|s| s == &self.current.text) {
            Some(Instant::now())
        } else {
            Some(*deadline)
        }
    }

    pub fn confirms(&self, text: &str) -> bool {
        match &self.stop {
            Some((_, Some(full))) => full == text,
            Some((_, None)) => self.current.complete && self.current.text == text,
            None => false,
        }
    }

    /// Only a verified suffix may be added to text that already left the gateway.
    pub fn finish(
        &self,
        backup: Option<(&str, &str)>,
    ) -> Result<(Option<String>, String, BodySource), Error> {
        let (_, stop) = self.stop.as_ref().ok_or(Error::Incomplete)?;
        let mut text = stop.as_deref();
        let mut source = BodySource::Stop;
        if text.is_none()
            && !self.current.complete
            && let Some((id, complete)) = backup
            && (self.current.id.is_empty() || self.current.id == id)
            && complete.starts_with(&self.current.text)
        {
            source = BodySource::Transcript;
            text = Some(complete);
        }
        let suffix = match text {
            Some(full) => full
                .strip_prefix(&self.current.text)
                .ok_or(Error::Incomplete)?
                .to_owned(),
            None if self.current.complete => String::new(),
            None => return Err(Error::Incomplete),
        };
        Ok((self.turn.clone(), suffix, source))
    }
}
