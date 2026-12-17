//! Named remote gateways and proxy-independent HTTPS transport.
#![forbid(unsafe_code)]
mod profiles;
mod transport;
pub use profiles::{Profile, ProfileError, Profiles, parse_endpoint};
pub use transport::{Connection, connect};
