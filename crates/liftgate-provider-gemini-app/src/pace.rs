//! How often the chat is used. It is made for a person, who sends one message at a time, and a
//! coding agent sends many. Google asks whether a person is there when too many come, and may
//! limit the account. So all sessions share one modest pace.

use std::time::Duration;

use liftgate_browser_bridge::{BridgeError, Failure};
use tokio::sync::{Mutex, MutexGuard};
use tokio::time::{Instant, sleep};

use crate::error::GeminiAppError;

/// The pause after a message, in which the page also tidies up.
const REST: Duration = Duration::from_secs(5);
/// Each failure in a row makes the pause three times as long, up to this.
const LONGEST_REST: Duration = Duration::from_secs(5 * 60);
/// Messages that may follow each other with no more than a pause in between.
const ALLOWANCE: u32 = 30;
/// How long one of them takes to come back.
const REFILL: Duration = Duration::from_secs(90);
/// How much of it is kept from messages a harness can do without.
const KEPT: u32 = 15;

pub(crate) struct Pace {
    /// Messages wait here in the order they came, so that no session is passed over.
    line: Mutex<()>,
    /// Held by whoever uses the page.
    page: Mutex<Page>,
}

struct Page {
    rested_at: Instant,
    /// When the whole allowance is back.
    full_at: Instant,
    /// Since the last answer.
    failures: u32,
    /// Google's check, until a test shows that the person has answered it.
    check: Option<Failure>,
}

impl Pace {
    pub(crate) fn new() -> Self {
        let now = Instant::now();
        Self {
            line: Mutex::new(()),
            page: Mutex::new(Page {
                rested_at: now,
                full_at: now,
                failures: 0,
                check: None,
            }),
        }
    }

    /// Waits until a message may be sent. A `dispensable` one is refused when few are left.
    pub(crate) async fn message(&self, dispensable: bool) -> Result<Message<'_>, GeminiAppError> {
        let _line = self.line.lock().await;
        loop {
            let mut page = self.page.lock().await;
            page.unchecked()?;
            let now = Instant::now();
            let spent = page.full_at.saturating_duration_since(now);
            if dispensable && spent > REFILL * (ALLOWANCE - KEPT) {
                return Err(GeminiAppError::Spared);
            }
            let wait = spent
                .saturating_sub(REFILL * (ALLOWANCE - 1))
                .max(page.rested_at.saturating_duration_since(now));
            if wait.is_zero() {
                page.full_at = now + spent + REFILL;
                return Ok(Message(page));
            }
            // Others may use the page meanwhile.
            drop(page);
            if wait > REST {
                tracing::info!(
                    seconds = wait.as_secs(),
                    "waiting before the next message to Gemini"
                );
            }
            sleep(wait).await;
        }
    }

    /// Reads something on the page between two messages.
    pub(crate) async fn read<T>(
        &self,
        work: impl Future<Output = Result<T, GeminiAppError>>,
    ) -> Result<T, GeminiAppError> {
        let mut page = self.page.lock().await;
        page.unchecked()?;
        let result = work.await;
        page.note(result.as_ref().err());
        result
    }

    /// Runs the person's test of the page, also after a check. When it passes, messages go on, at
    /// first at the pace of a spent allowance.
    pub(crate) async fn test<T>(
        &self,
        work: impl Future<Output = Result<T, GeminiAppError>>,
    ) -> Result<T, GeminiAppError> {
        let mut page = self.page.lock().await;
        let result = work.await;
        if result.is_ok() && page.check.take().is_some() {
            page.full_at = Instant::now() + REFILL * (ALLOWANCE - 1);
        }
        page.note(result.as_ref().err());
        result
    }
}

impl Page {
    fn unchecked(&self) -> Result<(), GeminiAppError> {
        match &self.check {
            Some(check) => Err(BridgeError::Failed(check.clone()).into()),
            None => Ok(()),
        }
    }

    fn note(&mut self, failed: Option<&GeminiAppError>) {
        match failed {
            None => self.failures = 0,
            Some(err) => {
                if let Some(check) = err.check() {
                    self.check = Some(check.clone());
                }
                if err.is_trouble() {
                    self.failures = self.failures.saturating_add(1);
                }
            }
        }
    }
}

/// The right to send one message. The pause begins when it is dropped.
pub(crate) struct Message<'a>(MutexGuard<'a, Page>);

impl Message<'_> {
    /// Says how it went: answered, or why not. One that did not go out is not counted.
    pub(crate) fn note(&mut self, failed: Option<&GeminiAppError>) {
        self.0.note(failed);
        if failed.is_some_and(GeminiAppError::is_unsent) {
            self.0.full_at = self.0.full_at.checked_sub(REFILL).unwrap_or(self.0.full_at);
        }
    }
}

impl Drop for Message<'_> {
    fn drop(&mut self) {
        let rest = REST.saturating_mul(3u32.saturating_pow(self.0.failures));
        self.0.rested_at = Instant::now() + rest.min(LONGEST_REST);
    }
}
