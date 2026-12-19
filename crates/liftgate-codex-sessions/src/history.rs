//! Keep the App Server's account filter on every read, including direct UUID lookups.
//! Results are a projection. Tool calls, credentials, input files, developer
//! messages and internal reasoning never enter the exported item types.
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{Client, Error, Side};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Thread {
    pub id: Uuid,
    pub name: Option<String>,
    pub cwd: PathBuf,
    pub created_at: i64,
    pub updated_at: i64,
    pub model: Option<String>,
    #[serde(skip_serializing)]
    pub can_accept_direct_input: Option<bool>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Turn {
    pub id: String,
    pub status: String,
    pub messages: Vec<Message>,
    pub skipped_attachments: usize,
}

#[derive(Serialize)]
pub(super) struct Message {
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
    pub(super) fn from_wire(value: &Value) -> Result<Self, Error> {
        let mut messages = Vec::new();
        let mut skipped_attachments = 0;
        for item in value["items"].as_array().ok_or(Error::Protocol)? {
            match item["type"].as_str() {
                Some("userMessage") => {
                    let mut text = String::new();
                    for content in item["content"].as_array().ok_or(Error::Protocol)? {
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
        Ok(Self {
            id: value["id"].as_str().ok_or(Error::Protocol)?.to_owned(),
            // The other App Server replays an unfinished turn as interrupted
            // until it sees the owner's completion event. It has no end time yet.
            status: match value["status"].as_str().ok_or(Error::Protocol)? {
                "interrupted" if value["completedAt"].is_null() => "delivered",
                status => status,
            }
            .to_owned(),
            messages,
            skipped_attachments,
        })
    }
}

pub(super) struct Page {
    pub turns: Vec<Turn>,
    pub next: Option<String>,
}

impl Client {
    async fn threads(
        &mut self,
        id: Option<Uuid>,
        archived: bool,
        search: Option<&str>,
        limit: u32,
        cursor: Option<&str>,
    ) -> Result<(Vec<Thread>, Value), Error> {
        let mut result=self.call("thread/list",json!({
            "modelProviders":[],"currentAccountOnly":true,"includedThreadIds":id.map(|id|[id]),
            "searchTerm":search,"archived":archived,"limit":limit,"cursor":cursor
        })).await?;
        let mut threads: Vec<Thread> = serde_json::from_value(result["data"].take())?;
        for t in &mut threads {
            t.name = t.name.take().map(|s| visible_text(&s));
        }
        Ok((threads, result["nextCursor"].take()))
    }

    pub(super) async fn list(
        &mut self,
        side: Side,
        search: Option<&str>,
        limit: u32,
        cursor: Option<&str>,
        archived: bool,
    ) -> Result<Value, Error> {
        let (sessions, next) = self.threads(None, archived, search, limit, cursor).await?;
        Ok(json!({"side":side.label(),"available":true,"sessions":sessions,"nextCursor":next}))
    }

    pub(super) async fn lookup(
        &mut self,
        id: Uuid,
        archived: bool,
    ) -> Result<Option<Thread>, Error> {
        let (rows, _) = self.threads(Some(id), archived, None, 1, None).await?;
        Ok(rows.into_iter().find(|t| t.id == id))
    }

    pub(super) async fn selected(&mut self, id: Uuid) -> Result<Thread, Error> {
        if let Some(t) = self.lookup(id, false).await? {
            return Ok(t);
        }
        self.lookup(id, true).await?.ok_or(Error::NotFound)
    }

    pub(super) async fn require_active(&mut self, id: Uuid) -> Result<(), Error> {
        let thread = self.lookup(id, false).await?.ok_or(Error::NotFound)?;
        if thread.can_accept_direct_input == Some(false) {
            return Err(Error::ReadOnly);
        }
        Ok(())
    }

    pub(super) async fn page(
        &mut self,
        id: Uuid,
        limit: u32,
        cursor: Option<&str>,
    ) -> Result<Page, Error> {
        let mut data = self
            .call(
                "thread/turns/list",
                json!({
                    "threadId":id,"itemsView":"full","deferImages":true,"limit":limit,
                    "cursor":cursor,"sortDirection":"desc"
                }),
            )
            .await?;
        let turns = data["data"]
            .as_array()
            .ok_or(Error::Protocol)?
            .iter()
            .map(Turn::from_wire)
            .collect::<Result<_, _>>()?;
        let next = serde_json::from_value(data["nextCursor"].take())?;
        Ok(Page { turns, next })
    }

    pub(super) async fn read(
        &mut self,
        side: Side,
        id: Uuid,
        limit: u32,
        cursor: Option<&str>,
    ) -> Result<Value, Error> {
        let thread = self.selected(id).await?;
        let mut page = self.page(id, limit, cursor).await?;
        page.turns.reverse();
        Ok(json!({"side":side.label(),"thread":thread,"turns":page.turns,"nextCursor":page.next}))
    }

    pub(super) async fn status(
        &mut self,
        side: Side,
        id: Uuid,
        message: Uuid,
    ) -> Result<Value, Error> {
        let mut receipt =
            json!({"side":side.label(),"threadId":id,"messageId":message,"status":"unknown"});
        let queue = self
            .call("thread/queue/list", json!({"threadId":id,"limit":100}))
            .await?;
        let expected = message.to_string();
        if queue["data"]
            .as_array()
            .ok_or(Error::Protocol)?
            .iter()
            .any(|v| v["clientUserMessageId"] == expected)
        {
            receipt["status"] = json!("queued");
            return Ok(receipt);
        }
        if let Some(turn) = self.find_turn(id, message).await? {
            receipt["status"] = json!(turn.status);
            receipt["turnId"] = json!(turn.id);
        }
        Ok(receipt)
    }

    pub(super) async fn find_turn(
        &mut self,
        id: Uuid,
        message: Uuid,
    ) -> Result<Option<Turn>, Error> {
        let mut cursor = None;
        for _ in 0..5 {
            let page = self.page(id, 10, cursor.as_deref()).await?;
            if let Some(turn) = page
                .turns
                .into_iter()
                .find(|t| t.messages.iter().any(|m| m.client == Some(message)))
            {
                return Ok(Some(turn));
            }
            cursor = page.next;
            if cursor.is_none() {
                break;
            }
        }
        Ok(None)
    }
}
