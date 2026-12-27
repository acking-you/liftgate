//! What the link service reports failing to its callers.
//!
//! One enum for the crate's public operations, each variant naming what the
//! caller acts on (a device id, a path). Failures inside a connection are
//! [`crate::wire::WireError`] and end up as a transfer's or a pairing's
//! failure kind in the status, never as an error of an operation.
//!
//! The crates below have their own errors. Each is converted here, one
//! variant at a time, so the callers above keep this one enum and a new
//! variant below does not compile until it has a place in it.

use std::path::PathBuf;

use snafu::Snafu;

/// What went wrong, by the step that failed.
#[derive(Debug, Snafu)]
#[snafu(visibility(pub(crate)))]
pub enum Error {
    /// A state file (`link.json`, `peers.json`, the identity) could not be
    /// read, understood or replaced.
    #[snafu(transparent)]
    State { source: isthmus_state_file::Error },

    /// The identity key could not be made.
    #[snafu(display("could not create this device's key"))]
    Key {
        source: isthmus_link_identity::KeyError,
    },

    /// The link's own lock file could not be opened.
    #[snafu(display("could not take the file sharing lock"))]
    Lock { source: isthmus_core::Error },

    /// Another process on this computer (another build of the app, say)
    /// already announces this device and listens for it.
    #[snafu(display("another Isthmus on this computer is already sharing files"))]
    AnotherInstance,

    /// The async runtime could not start.
    #[snafu(display("could not start the network runtime"))]
    Runtime { source: std::io::Error },

    /// No port could be listened on.
    #[snafu(display("could not listen for other devices"))]
    Listen { source: std::io::Error },

    /// mDNS could not start.
    #[snafu(display("could not start looking for other devices"))]
    Discovery {
        source: isthmus_link_discovery::MdnsError,
    },

    /// The device id is neither paired nor seen on the network.
    #[snafu(display("no device {id} is known"))]
    UnknownPeer { id: String },

    /// Files go only to paired devices.
    #[snafu(display("{id} is not paired"))]
    NotPaired { id: String },

    /// The device is known but has no address to try.
    #[snafu(display("{id} cannot be reached right now"))]
    PeerOffline { id: String },

    /// One pairing at a time, in either direction.
    #[snafu(display("another pairing is in progress"))]
    PairingBusy,

    /// A code was entered with no pairing waiting for one.
    #[snafu(display("no pairing is waiting for a code"))]
    NoPairing,

    /// Not an address a device on the network can have.
    #[snafu(display("enter an IPv4 address such as 192.168.1.20"))]
    InvalidAddress,

    /// A pairing code is six digits.
    #[snafu(display("the code must be six digits"))]
    InvalidCode,

    /// The list of files was empty, or held only things that are skipped.
    #[snafu(display("there is nothing to send"))]
    NothingToSend,

    /// A file or folder to send could not be read.
    #[snafu(display("could not read {}", path.display()))]
    Source {
        path: PathBuf,
        source: std::io::Error,
    },

    /// A send is capped so the offer stays a bounded message.
    #[snafu(display("too many files to send at once (at most {limit})"))]
    TooManyFiles { limit: usize },

    /// No transfer has that id.
    #[snafu(display("no transfer {id}"))]
    UnknownTransfer { id: String },

    /// A device name is one line of text.
    #[snafu(display("the device name must be 1 to {max} characters on one line"))]
    InvalidName { max: usize },

    /// The folder chosen for received files cannot take them.
    #[snafu(display("could not receive files in {}", path.display()))]
    ReceiveDir {
        path: PathBuf,
        source: std::io::Error,
    },

    /// The file manager could not be opened at a path.
    #[snafu(display("could not show {}", path.display()))]
    Reveal {
        path: PathBuf,
        source: std::io::Error,
    },

    /// The service has shut down in this process.
    #[snafu(display("file sharing has shut down"))]
    ShutDown,
}

impl From<isthmus_link_identity::Error> for Error {
    fn from(error: isthmus_link_identity::Error) -> Self {
        use isthmus_link_identity::Error as Identity;
        match error {
            Identity::State { source } => Error::State { source },
            Identity::Key { source } => Error::Key { source },
        }
    }
}

impl From<isthmus_link_store::Error> for Error {
    fn from(error: isthmus_link_store::Error) -> Self {
        match error {
            isthmus_link_store::Error::State { source } => Error::State { source },
        }
    }
}

impl From<isthmus_link_files::Error> for Error {
    fn from(error: isthmus_link_files::Error) -> Self {
        use isthmus_link_files::Error as Files;
        match error {
            Files::NothingToSend => Error::NothingToSend,
            Files::Source { path, source } => Error::Source { path, source },
            Files::TooManyFiles { limit } => Error::TooManyFiles { limit },
            Files::ReceiveDir { path, source } | Files::Stage { path, source } => {
                Error::ReceiveDir { path, source }
            }
            // No operation fails on this alone; it is kept as the failure to
            // start that it was reported as before the crates were split.
            Files::Random { source } => Error::Runtime {
                source: std::io::Error::other(source),
            },
        }
    }
}

impl From<isthmus_link_discovery::Error> for Error {
    fn from(error: isthmus_link_discovery::Error) -> Self {
        use isthmus_link_discovery::Error as Discovery;
        match error {
            Discovery::Mdns { source } => Error::Discovery { source },
            Discovery::Thread { source } => Error::Runtime { source },
        }
    }
}

impl From<isthmus_link_platform::Error> for Error {
    fn from(error: isthmus_link_platform::Error) -> Self {
        use isthmus_link_platform::Error as Platform;
        match error {
            Platform::Show { path, source } => Error::Reveal { path, source },
            // Pinning is best effort and never an operation's failure.
            Platform::Pin { source, .. } => Error::Runtime { source },
        }
    }
}
