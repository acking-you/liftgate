//! What a person signs in to Gemini App with, and the one place it may go. No I/O.
//!
//! Google issues no key for its web chat, so the credential is the person's own browser session.
//! It opens their whole Google account: nothing here prints it, and there is one origin for it.

#![forbid(unsafe_code)]

mod cookie;

pub use cookie::{CookieError, SessionCookie, holds_session};

/// The only origin a session may be sent to.
pub const ORIGIN: &str = "https://gemini.google.com";

/// Whether `endpoint` is [`ORIGIN`] itself. Another scheme, port, path or user-info part names
/// another place.
#[must_use]
pub fn is_origin(endpoint: &str) -> bool {
    endpoint
        .trim()
        .trim_end_matches('/')
        .eq_ignore_ascii_case(ORIGIN)
}
