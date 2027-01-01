//! Scoped Claude Code handoffs. Raw history belongs to one verified turn.
//! Only bounded metadata crosses the local administration boundary.
mod disk;
mod history;
mod model;
mod reader;
mod replay;
pub use reader::{READ_TOOL, Reader};
pub use replay::{ForkPlan, Replay, reply_boundary};
mod store;

pub use history::{Delivery, History, Image};
pub use model::*;
pub use store::{Admission, Reporter, Session, Store, Waiting};

#[cfg(test)]
mod tests;
