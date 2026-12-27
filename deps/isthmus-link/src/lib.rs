//! Isthmus between computers: other Isthmus computers on the local network,
//! paired once with a short code and trusted on sight after that, and files
//! sent to them over the best path there is.
//!
//! The decisions that shape the crate:
//!
//! - **Discovery finds; it never trusts.** mDNS (`_isthmus._tcp`) on every
//!   interface says where a device id answers. Only a key pinned by pairing
//!   makes that device a peer, and every connection must prove that key.
//! - **One handshake for everything.** Every connection is TCP with a Noise
//!   XX handshake (X25519, ChaChaPoly, BLAKE2s). A device's static key is its
//!   identity and its id is a hash of that key. Noise over TLS because it
//!   needs no certificates and its crates are pure Rust, so the Windows build
//!   compiles anywhere.
//! - **Pairing is a PAKE on a six-digit code** shown on the device being
//!   added (SPAKE2, bound to the Noise handshake hash): a man in the middle
//!   gets one guess per attempt and an eavesdropper none.
//! - **Paths are ranked.** A direct cable (an interface with only
//!   self-assigned addresses, such as a USB Ethernet adapter on a KVM's hub
//!   cabled straight to the other computer) comes before the shared network.
//!   Connects race the candidates in that order, staggered, so the cable wins
//!   whenever it works; a session on the network moves to the cable when it
//!   appears, and a transfer that loses its path resumes on the next one.
//! - **Plain data above the platform crate.** The OS shows up only in
//!   `isthmus-link-platform`: the computer's name, the Downloads folder, the
//!   interfaces, revealing a file, binding a socket to an interface.
//!
//! This crate is the service: it owns the runtime, the sockets, the state
//! and the order of every exchange, and builds the status the window shows.
//! It leaves each decision that needs none of that to a crate below, which
//! it re-exports at the path the code had as a module here:
//!
//! - `isthmus-link-protocol`: the messages, versions and limits, as data.
//! - `isthmus-link-identity` ([`identity`]): the device key and its id.
//! - `isthmus-link-wire` ([`wire`]): the handshake and the frames.
//! - `isthmus-link-pairing` ([`pairing`]): codes, nonces and proofs.
//! - `isthmus-link-path` ([`path`]): candidates, classified and ranked.
//! - `isthmus-link-store` ([`store`]): `link.json` and `peers.json`.
//! - `isthmus-link-files` ([`files`]): collecting, safe names and staging.
//! - `isthmus-link-discovery` ([`discovery`]): mDNS.
//! - `isthmus-link-platform`: the calls into the operating system.

pub mod error;
pub mod service;
pub mod status;

pub use isthmus_link_discovery as discovery;
pub use isthmus_link_files as files;
pub use isthmus_link_identity as identity;
pub use isthmus_link_pairing as pairing;
use isthmus_link_platform as platform;
use isthmus_link_protocol::hex;
pub use isthmus_link_store as store;
pub use isthmus_link_wire as wire;

/// Which way to reach a peer: [`isthmus_link_path`], with the reading of
/// this computer's interfaces beside it as before the two were split.
pub mod path {
    pub use isthmus_link_path::*;
    pub use isthmus_link_platform::local_interfaces;
}

pub use error::Error;
pub use identity::DeviceId;
pub use service::{ChangeSink, ClipboardSink, LinkOptions, LinkService};
pub use status::LinkStatus;
