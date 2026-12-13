use std::sync::Arc;

use liftgate_assistant_sessions::Harness;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{Error, images::Image};

#[derive(Clone, Deserialize, Serialize)]
pub struct Selection {
    pub harness: Harness,
    pub model: String,
    pub segment: Uuid,
}

pub(super) fn valid_model(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-@:/+".contains(&b))
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    pub(super) label: String,
    text: String,
}

#[derive(Clone, Deserialize, Serialize)]
struct Action {
    tool: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    status: Option<u16>,
    #[serde(default)]
    awaiting: bool,
}

#[derive(Clone, Deserialize, Serialize)]
struct Github {
    issue: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    artifact: Option<u64>,
    #[serde(default)]
    duplicate: bool,
    #[serde(default)]
    verified: bool,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Entry {
    pub id: Uuid,
    pub at: u64,
    pub harness: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub segment: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resumed: Option<bool>,
    pub user: String,
    #[serde(default)]
    pub evidence: Vec<Evidence>,
    #[serde(default)]
    pub memories: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) images: Vec<Image>,
    #[serde(default)]
    pub answer: String,
    #[serde(default)]
    actions: Vec<Action>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<Issue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) source_turn: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) continuation_of: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    github: Option<Github>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    failed_tasks: Vec<String>,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Issue {
    Draft,
    Publish,
    #[serde(other)]
    Unknown,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub topic: Uuid,
    pub after: Option<Uuid>,
    pub harness: Harness,
    pub model: String,
    pub user: String,
    pub memories: Vec<String>,
    pub preferences: Vec<String>,
    pub evidence: Vec<Evidence>,
    #[serde(default)]
    pub images: Vec<String>,
    pub issue: Option<Issue>,
    #[serde(default)]
    pub interrupt: bool,
    #[serde(default)]
    pub continue_previous: bool,
    pub source_turn: Option<Uuid>,
}

impl Entry {
    pub(super) fn new(input: Input, selection: &Selection, images: Vec<Image>) -> Self {
        Self {
            id: Uuid::new_v4(),
            at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX)),
            harness: selection.harness.id().to_owned(),
            model: selection.model.clone(),
            segment: Some(selection.segment),
            resumed: None,
            user: input.user,
            answer: String::new(),
            memories: input.memories,
            evidence: input.evidence,
            images,
            actions: Vec::new(),
            error: None,
            issue: input.issue,
            source_turn: input.source_turn,
            continuation_of: None,
            github: None,
            failed_tasks: Vec::new(),
        }
    }

    pub(super) fn submission_started(&self) -> bool {
        self.github.is_some() || self.actions.iter().any(|a| a.tool == "issue_submit")
    }

    /// A legacy browser cannot assign gateway-owned image handles, trace
    /// correlations, continuation targets or publication receipts.
    pub(super) fn legacy(&self) -> bool {
        self.images.is_empty()
            && self.failed_tasks.is_empty()
            && self.issue.is_none()
            && self.source_turn.is_none()
            && self.continuation_of.is_none()
            && self.github.is_none()
            && self
                .actions
                .iter()
                .all(|a| a.task_id.is_none() && !a.tool.starts_with("issue_"))
    }

    /// The relay emits only sanitized tool identifiers and statuses. Keep
    /// argument strings, credentials, file contents and command lines out.
    pub(super) fn event(&mut self, event: &Value) {
        match event.get("kind").and_then(Value::as_str) {
            Some("failed_request") => {
                if let Some(id) = event.get("task_id").and_then(Value::as_str)
                    && self.failed_tasks.len() < 8
                {
                    self.failed_tasks.push(id.to_owned());
                }
            }
            Some("session") => self.resumed = event.get("resumed").and_then(Value::as_bool),
            Some("text") => {
                if let Some(text) = event.get("text").and_then(Value::as_str) {
                    if !self.answer.is_empty() {
                        self.answer.push_str("\n\n");
                    }
                    self.answer.push_str(text);
                }
            }
            Some("tool" | "outcome") => {
                let Some(tool) = event.get("tool").and_then(Value::as_str) else {
                    return;
                };
                if let Some(issue) = event.get("issue").and_then(Value::as_u64) {
                    self.github = Some(Github {
                        issue,
                        artifact: event.get("artifact").and_then(Value::as_u64),
                        duplicate: tool == "issue_duplicate",
                        verified: tool == "issue_verified",
                    });
                }
                let status = event
                    .get("status")
                    .and_then(Value::as_u64)
                    .and_then(|v| u16::try_from(v).ok());
                let action = Action {
                    tool: tool.to_owned(),
                    task_id: event
                        .get("task_id")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    status,
                    awaiting: event
                        .get("awaiting")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                };
                if status.is_some()
                    && let Some(prev) = self.actions.iter_mut().rev().find(|prev| {
                        prev.tool == tool
                            && prev.status.is_none()
                            && (action.task_id.is_none() || prev.task_id == action.task_id)
                    })
                {
                    prev.status = action.status;
                    prev.awaiting = action.awaiting;
                } else if self.actions.len() < 512 {
                    self.actions.push(action);
                } else if event.get("issue").is_some()
                    && let Some(index) = self.actions.iter().position(|a| a.tool != "issue_submit")
                {
                    // Never lose the no-replay marker to a long investigation.
                    self.actions.remove(index);
                    self.actions.push(action);
                }
            }
            _ => {}
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Topic {
    pub id: Uuid,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<Selection>,
    pub turns: Vec<Arc<Entry>>,
}

impl Topic {
    /// Follow an explicit Continue action back to the original request, even
    /// after multiple stops. Attachments remain owned by just that one entry.
    pub(super) fn continuation(&self, input: &mut Input) -> Result<Option<usize>, Error> {
        if !input.continue_previous {
            return Ok(None);
        }
        if input.interrupt
            || !input.images.is_empty()
            || !input.evidence.is_empty()
            || input.source_turn.is_some()
            || input.issue.is_some()
        {
            return Err(Error::Invalid);
        }
        let latest = self
            .turns
            .last()
            .filter(|t| t.error.is_some())
            .ok_or(Error::Changed)?;
        let original = latest.continuation_of.unwrap_or(latest.id);
        let (index, turn) = self
            .turns
            .iter()
            .enumerate()
            .find(|(_, t)| t.id == original)
            .ok_or(Error::Changed)?;
        // Continue restores context, never a previous turn's permission to
        // publish. A new Create action can publish the resulting draft.
        input.issue = turn.issue.map(|_| Issue::Draft);
        input.source_turn = turn.source_turn;
        Ok(Some(index))
    }

    pub(super) fn empty(id: Uuid) -> Self {
        Self {
            id,
            title: String::new(),
            selection: None,
            turns: Vec::new(),
        }
    }

    pub(super) fn select(&mut self, harness: Harness, model: String) -> Result<Selection, Error> {
        if !valid_model(&model) {
            return Err(Error::Invalid);
        }
        let segment = self
            .selection
            .as_ref()
            .filter(|s| s.harness == harness)
            .map_or_else(Uuid::new_v4, |s| s.segment);
        let selection = Selection {
            harness,
            model,
            segment,
        };
        self.selection = Some(selection.clone());
        Ok(selection)
    }
}

/// Immutable scope of one MCP relay, frozen before its own user message.
/// No caller-supplied topic, native session, memories or attachments.
#[derive(Clone, Default)]
pub struct History {
    turns: Vec<Arc<Entry>>,
    target: Option<usize>,
    can_publish: bool,
}

impl History {
    pub fn before(
        topic: &Topic,
        source: Option<Uuid>,
        issue: Option<Issue>,
    ) -> Result<Self, Error> {
        let target = source
            .map(|id| {
                topic
                    .turns
                    .iter()
                    .position(|t| t.id == id)
                    .ok_or(Error::Changed)
            })
            .transpose()?;
        Ok(Self {
            turns: topic.turns.clone(),
            target,
            // Only the dashboard's explicit Create action grants authority.
            // Missing flags, history, tool arguments and evidence cannot.
            can_publish: matches!(issue, Some(Issue::Publish))
                && !target
                    .and_then(|i| topic.turns.get(i))
                    .is_some_and(|t| t.submission_started()),
        })
    }

    #[must_use]
    pub const fn can_publish(&self) -> bool {
        self.can_publish
    }

    pub(super) fn continuing(&mut self, from: usize) -> bool {
        let posted = self
            .turns
            .iter()
            .skip(from)
            .any(|entry| entry.submission_started());
        self.can_publish &= !posted;
        posted
    }

    /// Only metadata from the specific message the user clicked. Never include
    /// conversation text, memory, tool arguments, native identifiers or images.
    #[must_use]
    pub fn target(&self) -> Option<Value> {
        let index = self.target?;
        let item = self.turns.get(index)?;
        // A task inspected during this turn may have been unrelated. Only
        // failures of this native invocation are safe defaults. Other task
        // IDs are available through history for explicit selection.
        let failed_actions = item
            .actions
            .iter()
            .filter(|action| action.status.is_some_and(|status| status >= 400))
            .take(32)
            .map(|action| json!({"tool":action.tool,"status":action.status}))
            .collect::<Vec<_>>();
        Some(
            json!({"turn":index+1,"failed_actions":failed_actions,"at_ms":item.at,"harness":item.harness,"model":item.model,
            "error":item.error,"task_ids":item.failed_tasks,"image_count":item.images.len()}),
        )
    }

    pub fn page(&self, turn: Option<usize>, offset: usize) -> Result<Value, &'static str> {
        let total = self.turns.len();
        if let Some(number) = turn {
            let item = number
                .checked_sub(1)
                .and_then(|i| self.turns.get(i))
                .ok_or("Unknown turn")?;
            let text = json!({"user":item.user,"answer":item.answer,"actions":item.actions,"error":item.error,"failed_tasks":item.failed_tasks,"github":item.github}).to_string();
            let rest = text.get(offset..).ok_or("Invalid history offset")?;
            let end = rest.floor_char_boundary(12_000);
            return Ok(
                json!({"turn":number,"at":item.at,"harness":item.harness,"model":item.model,
                "text":rest.get(..end),"next_offset":(end < rest.len()).then(|| offset + end)}),
            );
        }
        if offset > total {
            return Err("Invalid history offset");
        }
        let turns: Vec<_> = self
            .turns
            .iter()
            .enumerate()
            .rev()
            .skip(offset)
            .take(12)
            .map(|(i, item)| {
                json!({"turn":i+1,"at":item.at,"harness":item.harness,"model":item.model,
                "user":item.user.chars().take(220).collect::<String>(),
                "answer":item.answer.chars().take(360).collect::<String>(),"error":item.error,"failed_tasks":item.failed_tasks,"github":item.github})
            })
            .collect();
        let end = offset + turns.len();
        Ok(json!({"total":total,"turns":turns,"next_offset":(end < total).then_some(end)}))
    }
}
