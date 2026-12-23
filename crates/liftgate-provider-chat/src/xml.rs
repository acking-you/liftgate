//! Tool calls in the text of a reply, for a chat that has no other channel for them.

use std::fmt::Write as _;

use liftgate_xml_tools::{IncrementalToolParser, XmlIssue};

use crate::ToolBridge;

/// How the tool calls of one session are marked: in blocks framed with a nonce of its own, so
/// that a block quoted from a file, a page or another session is not a call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XmlFraming {
    nonce: String,
}

impl XmlFraming {
    /// The framing of the session liftgate calls `session_id`. The same id gives the same one.
    #[must_use]
    pub fn of_session(session_id: &str) -> Self {
        let mut nonce: String = session_id
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .map(|c| c.to_ascii_lowercase())
            .take(8)
            .collect();
        if nonce.is_empty() {
            nonce.push_str("lg000001");
        }
        Self { nonce }
    }

    #[must_use]
    pub fn nonce(&self) -> &str {
        &self.nonce
    }

    /// A parser for one reply.
    #[must_use]
    pub fn parser(&self) -> IncrementalToolParser {
        IncrementalToolParser::new(&self.nonce, true)
    }

    /// Lists `tools` and says how to call them. `host_rule` keeps the model off the chat's own
    /// tools. Tools past `max_bytes` keep their names, so none disappears unsaid.
    #[must_use]
    pub fn tool_list(&self, tools: &ToolBridge, host_rule: &str, max_bytes: usize) -> String {
        let mut out = String::from("<client_tools>\n");
        liftgate_xml_tools::append_invocation_rules(&mut out, &self.nonce, |name| {
            tools.has_custom(name)
        });
        let _ = writeln!(
            out,
            "The host answers with <tool_result>. {host_rule}\n\nTools:"
        );
        let mut listed = tools.listed().iter();
        let mut line = String::new();
        for tool in listed.by_ref() {
            line.clear();
            let _ = write!(line, "- {}", tool.name);
            if let Some(desc) = &tool.description {
                let _ = write!(line, ": {desc}");
            }
            let _ = writeln!(line, " | parameters: {}", tool.input_schema_json);
            if out.len().saturating_add(line.len()) > max_bytes {
                let _ = write!(out, "Named only, to save space: {}", tool.name);
                for tool in listed.by_ref() {
                    let _ = write!(out, ", {}", tool.name);
                }
                out.push('\n');
                break;
            }
            out.push_str(&line);
        }
        out.push_str("</client_tools>");
        out
    }

    /// Asks for a rejected batch again. Only for a settled reply none of whose calls ran.
    #[must_use]
    pub fn correction(&self, tools: &ToolBridge, issue: XmlIssue) -> String {
        liftgate_xml_tools::correction_prompt(&self.nonce, issue, !tools.is_empty(), |name| {
            tools.has_custom(name)
        })
    }
}
