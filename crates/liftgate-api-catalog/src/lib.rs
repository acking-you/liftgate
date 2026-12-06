//! Liftgate's operation registry. Every HTTP operation the gateway serves is declared here once
//! (method, path, parameters, body schema, what it changes); the agent guide (`/api/guide`), the
//! OpenAPI document (`/api/openapi.json`), `/llms.txt` and the MCP tools are generated from it.
//! No async runtime, HTTP or I/O.

mod guide;
mod openapi;
mod registry;
mod schema;

pub use guide::{Topic, guide_index, llms_txt, topic, topics};
pub use openapi::openapi;
pub use registry::{Body, Kind, Location, Method, Operation, Param, ParamType, Tag, operations};

/// The prefix of every MCP tool: `liftgate_<operation id>`.
pub const TOOL_PREFIX: &str = "liftgate_";

/// The operation an MCP tool calls.
#[must_use]
pub fn by_tool(name: &str) -> Option<&'static Operation> {
    let id = name.strip_prefix(TOOL_PREFIX)?;
    operations().iter().find(|op| op.tool && op.id == id)
}

#[cfg(test)]
mod tests;
