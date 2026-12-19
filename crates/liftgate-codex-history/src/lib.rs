//! Keep the App Server's account filter on every read, including direct UUID lookups.
//! Results are a projection. Tool calls, credentials, input files, developer
//! messages and internal reasoning never enter the exported item types.
#![forbid(unsafe_code)]
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Thread {
    pub id: Uuid,
    pub name: Option<String>,
    pub cwd: PathBuf,
    pub created_at: i64,
    pub updated_at: i64,
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_thread_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_nickname: Option<String>,
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub agent_path: Option<String>,
    #[serde(skip_serializing)]
    pub can_accept_direct_input: Option<bool>,
}

/// The standard listing and every write keep Codex's interactive-source filter.
/// A spawned agent is discoverable only by its direct parent or an exact ID.
#[derive(Clone, Copy)]
pub enum Query {
    Interactive(Option<Uuid>),
    Children {
        parent: Uuid,
        id: Option<Uuid>,
    },
    /// Candidate parent ID only. Use Children to validate the indexed
    /// relationship before returning metadata or fetching any text.
    ParentHint(Uuid),
}

impl Query {
    #[must_use]
    pub fn new(parent: Option<Uuid>, id: Option<Uuid>) -> Self {
        match parent {
            Some(parent) => Self::Children { parent, id },
            None => Self::Interactive(id),
        }
    }

    fn id(self) -> Option<Uuid> {
        match self {
            Self::Interactive(id) | Self::Children { id, .. } => id,
            Self::ParentHint(id) => Some(id),
        }
    }

    #[must_use]
    pub fn params(
        self,
        archived: bool,
        search: Option<&str>,
        limit: u32,
        cursor: Option<&str>,
    ) -> Value {
        let mut params = json!({
            "modelProviders":[], "currentAccountOnly":true, "includedThreadIds":self.id().map(|id|[id]),
            "searchTerm":search,"archived":archived,"limit":limit,"cursor":cursor
        });
        if !matches!(self, Self::Interactive(_)) {
            params["sourceKinds"] = json!(["subAgentThreadSpawn"]);
        }
        if let Self::Children { parent, .. } = self {
            params["parentThreadId"] = json!(parent);
        }
        params
    }

    /// Some older servers ignore experimental filters. Check the relation on
    /// the returned metadata before a caller can request any conversation text.
    pub fn project(self, row: Value) -> Result<Thread, serde_json::Error> {
        use serde::de::Error as _;
        let invalid = || serde_json::Error::custom("unexpected Codex thread relationship");
        let source = &row["source"]["subAgent"];
        let spawn = &source["thread_spawn"];
        let agent_path = spawn["agent_path"].as_str().map(visible_text);
        let parent = spawn["parent_thread_id"]
            .as_str()
            .and_then(|id| id.parse::<Uuid>().ok());
        let interactive = source.is_null();
        let mut thread: Thread = serde_json::from_value(row)?;
        if self.id().is_some_and(|id| thread.id != id) {
            return Err(invalid());
        }
        let scoped = match self {
            Self::Interactive(_) => interactive && thread.parent_thread_id.is_none(),
            Self::Children {
                parent: expected, ..
            } => {
                parent == Some(expected)
                    && thread.parent_thread_id == parent
                    && thread.id != expected
            }
            Self::ParentHint(_) => {
                // A list without a parent filter can omit the indexed edge.
                // Never accept a conflict with a parent that was returned.
                let Some(candidate) = parent else {
                    return Err(invalid());
                };
                *thread.parent_thread_id.get_or_insert(candidate) == candidate
                    && candidate != thread.id
            }
        };
        if !scoped {
            return Err(invalid());
        }
        thread.agent_path = agent_path;
        for field in [
            &mut thread.name,
            &mut thread.model,
            &mut thread.reasoning_effort,
            &mut thread.agent_nickname,
        ] {
            *field = field.take().map(|text| visible_text(&text));
        }
        Ok(thread)
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Turn {
    pub id: String,
    pub status: String,
    pub messages: Vec<Message>,
    pub skipped_attachments: usize,
}

#[derive(Serialize)]
pub struct Message {
    pub role: &'static str,
    pub text: String,
    #[serde(skip)]
    pub client: Option<Uuid>,
    #[serde(skip)]
    pub phase: Option<&'static str>,
}

// Best effort for pasted credentials. Never copy a raw tool transcript.
fn visible_text(value: &str) -> String {
    let mut pem = false;
    let mut result = String::with_capacity(value.len());
    for line in value.split_inclusive('\n') {
        let lower = line.to_ascii_lowercase();
        if lower.contains("-----begin ") && lower.contains("private key-----") {
            pem = true;
        }
        let sensitive = pem
            || [
                "authorization: ",
                "authorization=",
                "private_token=",
                "access-key=",
                "set-cookie:",
                "x-api-key:",
                "bearer sk-",
                "access_token=",
                "refresh_token=",
                "client_secret=",
                "github_pat_",
                "sk-proj-",
                "sk-ant-",
            ]
            .iter()
            .any(|marker| lower.contains(marker))
            || ([
                "api_key",
                "api-key",
                "apikey",
                "access_token",
                "refresh_token",
                "client_secret",
                "auth_token",
                "aws_secret_access_key",
                "private_key",
                "password",
                "id_token",
                "session_token",
            ]
            .iter()
            .any(|name| lower.contains(name))
                && (line.contains('=') || line.contains(':')))
            || line
                .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_'))
                .any(|s| {
                    s.len() > 18
                        && ["sk-", "ghp_", "gho_", "ghu_", "xoxb-", "AKIA", "ASIA"]
                            .iter()
                            .any(|prefix| s.starts_with(prefix))
                });
        if sensitive {
            result.push_str("[redacted]");
            if line.ends_with('\n') {
                result.push('\n');
            }
        } else {
            result.push_str(line);
        }
        if lower.contains("-----end ") && lower.contains("private key-----") {
            pem = false;
        }
    }
    result
}

impl Turn {
    /// Only user and visible assistant text. A missing required field rejects the turn.
    #[must_use]
    pub fn from_wire(value: &Value) -> Option<Self> {
        let mut messages = Vec::new();
        let mut skipped_attachments = 0;
        for item in value["items"].as_array()? {
            match item["type"].as_str() {
                Some("userMessage") => {
                    let mut text = String::new();
                    for content in item["content"].as_array()? {
                        if content["type"] == "text"
                            && let Some(piece) = content["text"].as_str()
                        {
                            if !text.is_empty() {
                                text.push('\n');
                            }
                            text.push_str(piece);
                        } else {
                            skipped_attachments += 1;
                        }
                    }
                    let client = item["clientId"].as_str().and_then(|s| s.parse().ok());
                    messages.push(Message {
                        role: "user",
                        text: visible_text(&text),
                        client,
                        phase: None,
                    });
                }
                Some("agentMessage") => {
                    if let Some(text) = item["text"].as_str() {
                        let phase = match item["phase"].as_str() {
                            Some("commentary") => Some("commentary"),
                            Some("final_answer") => Some("final_answer"),
                            _ => None,
                        };
                        messages.push(Message {
                            role: "assistant",
                            text: visible_text(text),
                            client: None,
                            phase,
                        });
                    }
                }
                _ => {}
            }
        }
        Some(Self {
            id: value["id"].as_str()?.to_owned(),
            // The other App Server replays an unfinished turn as interrupted
            // until it sees the owner's completion event. It has no end time yet.
            status: match value["status"].as_str()? {
                "interrupted" if value["completedAt"].is_null() => "delivered",
                status => status,
            }
            .to_owned(),
            messages,
            skipped_attachments,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_subagent_read_requires_the_exact_account_scoped_relationship() {
        let parent = Uuid::new_v4();
        let child = Uuid::new_v4();
        let other = Uuid::new_v4();
        let query = Query::new(Some(parent), Some(child));
        let params = query.params(false, None, 1, None);
        assert_eq!(params["currentAccountOnly"], true);
        assert_eq!(params["sourceKinds"], json!(["subAgentThreadSpawn"]));
        assert_eq!(params["parentThreadId"], json!(parent));
        assert_eq!(params["includedThreadIds"], json!([child]));
        let mut row = json!({
            "id":child,"parentThreadId":parent,"model":"grok-4.5","reasoningEffort":"high",
            "cwd":"work","createdAt":1,"updatedAt":2,"agentNickname":"API_KEY=private-sentinel",
            "preview":"private-sentinel","path":"private-sentinel",
            "source":{"subAgent":{"thread_spawn":{"parent_thread_id":parent,"agent_path":"/root/sample"}}}
        });
        let exact = Query::ParentHint(child);
        let lookup = exact.params(false, None, 1, None);
        assert_eq!(lookup["currentAccountOnly"], true);
        assert_eq!(lookup["sourceKinds"], json!(["subAgentThreadSpawn"]));
        assert_eq!(lookup["includedThreadIds"], json!([child]));
        assert_eq!(
            exact.project(row.clone()).unwrap().parent_thread_id,
            Some(parent)
        );
        let mut unscoped = row.clone();
        unscoped["parentThreadId"] = Value::Null;
        assert_eq!(
            exact.project(unscoped.clone()).unwrap().parent_thread_id,
            Some(parent)
        );
        assert!(query.project(unscoped).is_err());
        let thread = query.project(row.clone()).unwrap();
        assert_eq!(thread.agent_path.as_deref(), Some("/root/sample"));
        assert_eq!(thread.reasoning_effort.as_deref(), Some("high"));
        assert!(
            !serde_json::to_string(&thread)
                .unwrap()
                .contains("private-sentinel")
        );

        // A server can ignore experimental fields or return conflicting metadata.
        for rejected in [
            Query::Interactive(Some(child)),
            Query::ParentHint(other),
            Query::new(Some(other), None),
            Query::new(Some(parent), Some(other)),
        ] {
            assert!(rejected.project(row.clone()).is_err());
        }
        row["source"]["subAgent"]["thread_spawn"]["parent_thread_id"] = json!(other);
        assert!(exact.project(row.clone()).is_err());
        assert!(query.project(row).is_err());
    }
}
