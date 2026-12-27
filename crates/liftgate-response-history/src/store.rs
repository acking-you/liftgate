//! The stored answers and what of them goes into the file.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;

use liftgate_state_file::read_json_lenient;
use liftgate_types::canonical::HistoryScope;
use liftgate_types::canonical::{
    CanonicalMessage, CanonicalPart, CanonicalRole, CanonicalToolSpec, ProtocolDeveloperSlot,
};
use liftgate_types::harness_prompt::DetectedHarness;
use liftgate_types::openai::HOSTED_IMAGE_TOOL;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use crate::exchange::{calls, exchanges, is_question};
use crate::items::Items;

/// Answers kept in memory.
const MAX_ANSWERS: usize = 4096;
/// Of the answers that a later one goes on from, the last so many stay as long as the others.
const MAX_EARLIER_ANSWERS: usize = 256;
/// Byte budget in memory. The gateway sets a smaller one on a small machine.
const MAX_BYTES: usize = 192 * 1024 * 1024;
/// The output items get this part of it.
const ITEMS_SHARE: usize = 8;
/// Answers in the file, which every start reads.
const MAX_FILE_ANSWERS: usize = 1024;
/// Byte budget in the file. The newest answer is always in it, and leaves half to the others.
const MAX_FILE_BYTES: usize = 8 * 1024 * 1024;
/// Pictures with more base64 than this are left out of the file.
const MAX_FILE_PICTURE_BYTES: usize = 256 * 1024;
/// What the model gets for a picture that the gateway drew for it.
pub(crate) const HOSTED_IMAGE_RESULT: &str = "The user has the picture.";

/// A conversation up to an answer.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Conversation {
    pub messages: Vec<CanonicalMessage>,
    #[serde(default)]
    pub developer_slots: Vec<ProtocolDeveloperSlot>,
    #[serde(default)]
    pub client_tools: Vec<CanonicalToolSpec>,
    #[serde(default)]
    pub detected_harness: Option<DetectedHarness>,
}

impl Conversation {
    /// The gateway draws a hosted picture itself, after the answer that asks for it. Without a
    /// result for that call, some providers refuse the conversation. The client has no such tool.
    pub(crate) fn answer_hosted_image(&mut self) {
        self.client_tools
            .retain(|tool| tool.name != HOSTED_IMAGE_TOOL);
        let results: Vec<_> = self
            .messages
            .last()
            .into_iter()
            .flat_map(|msg| &msg.parts)
            .filter_map(|part| match part {
                CanonicalPart::ToolCall { call_id, name, .. } if name == HOSTED_IMAGE_TOOL => {
                    Some(CanonicalPart::ToolResult {
                        call_id: call_id.clone(),
                        output: HOSTED_IMAGE_RESULT.to_owned(),
                        is_error: false,
                    })
                }
                _ => None,
            })
            .collect();
        if !results.is_empty() {
            self.messages.push(CanonicalMessage {
                role: CanonicalRole::User,
                parts: results,
            });
        }
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct File {
    entries: Vec<Record>,
    items: Vec<crate::items::FileItem>,
}

/// What an earlier run left. An entry that this version cannot read does not take the others with
/// it.
#[derive(Default, Deserialize)]
struct Left {
    #[serde(default)]
    entries: Vec<Box<RawValue>>,
    #[serde(default)]
    items: Vec<Arc<RawValue>>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Record {
    response_id: StoredId,
    entry: Conversation,
}

// Older gateways only accept a plain string ID. A scoped answer must be
// unreadable to them, even if they ignore new fields on the record.
#[derive(Debug, Serialize, Deserialize)]
#[serde(untagged)]
enum StoredId {
    Shared(String),
    Scoped { id: String, scope: HistoryScope },
}

/// Upper bound for both scoped JSON wrappers, including decimal byte arrays.
pub(crate) fn scope_bytes(scope: &HistoryScope) -> usize {
    match scope {
        HistoryScope::Account { instance, owner } => 80 + instance.as_str().len() + 4 * owner.len(),
        HistoryScope::Shared | HistoryScope::Unverified => 0,
    }
}

/// Every tool call ends an answer. So that a long conversation is not kept again for each of them,
/// the answers share the messages that they have in common.
#[derive(Debug)]
struct Answer {
    id: String,
    scope: HistoryScope,
    messages: Box<[Arc<CanonicalMessage>]>,
    developer_slots: Vec<ProtocolDeveloperSlot>,
    client_tools: Arc<Vec<CanonicalToolSpec>>,
    detected_harness: Option<DetectedHarness>,
    /// A later answer goes on from this one. A client can still name it to retry, to branch off,
    /// or at each step of a tool loop.
    is_earlier: bool,
    bytes_in_file: usize,
}

impl Answer {
    fn messages(&self) -> impl DoubleEndedIterator<Item = &CanonicalMessage> {
        self.messages.iter().map(AsRef::as_ref)
    }

    /// By this question a conversation is told from others.
    fn first_question(&self) -> Option<&CanonicalMessage> {
        self.messages().find(|msg| is_question(msg))
    }

    /// Whether the client had this answer when it sent `given`.
    fn is_in(&self, given: &[CanonicalMessage]) -> bool {
        let question = self.messages.iter().rposition(|msg| is_question(msg));
        let turn = self.messages().skip(question.unwrap_or(0));
        exchanges(turn)
            .last()
            .is_some_and(|last| exchanges(given).any(|exchange| exchange.is(last)))
    }

    /// What no other answer holds.
    fn own_bytes(&self) -> usize {
        let messages = self
            .messages
            .iter()
            .filter(|msg| Arc::strong_count(msg) == 1)
            .map(|msg| msg.estimated_heap_bytes());
        let tools = Some(&self.client_tools)
            .filter(|tools| Arc::strong_count(tools) == 1)
            .map_or(0, |tools| tool_bytes(tools));
        std::mem::size_of::<Self>()
            + self.id.len()
            + std::mem::size_of_val(&self.messages[..])
            + slot_bytes(&self.developer_slots)
            + tools
            + messages.sum::<usize>()
    }

    fn conversation(
        &self,
        message: impl Fn(&CanonicalMessage) -> CanonicalMessage,
    ) -> Conversation {
        Conversation {
            messages: self.messages().map(message).collect(),
            developer_slots: self.developer_slots.clone(),
            client_tools: self.client_tools.to_vec(),
            detected_harness: self.detected_harness,
        }
    }
}

fn tool_bytes(tools: &[CanonicalToolSpec]) -> usize {
    tools
        .iter()
        .map(CanonicalToolSpec::estimated_heap_bytes)
        .sum()
}

fn slot_bytes(slots: &[ProtocolDeveloperSlot]) -> usize {
    slots
        .iter()
        .map(ProtocolDeveloperSlot::estimated_heap_bytes)
        .sum()
}

#[derive(Debug)]
pub(crate) struct Store {
    /// In the order of their last use, the longest ago first.
    answers: VecDeque<Answer>,
    /// What all of them hold together.
    bytes: usize,
    pub(crate) items: Items,
    max_bytes: usize,
    path: Option<PathBuf>,
    /// A thread writes the file, or is about to.
    writing: bool,
    /// Something was stored since that thread copied it.
    unsaved: bool,
}

impl Default for Store {
    fn default() -> Self {
        Self {
            answers: VecDeque::new(),
            bytes: 0,
            items: Items::default(),
            max_bytes: MAX_BYTES,
            path: None,
            writing: false,
            unsaved: false,
        }
    }
}

impl Store {
    pub(crate) fn open(path: PathBuf) -> Self {
        let mut store = Self::default();
        let Left { entries, items } = read_json_lenient(&path).unwrap_or_default();
        store.items.restore(items);
        for entry in entries {
            if let Ok(Record { response_id, entry }) = serde_json::from_str(entry.get()) {
                let (id, scope) = match response_id {
                    StoredId::Shared(id) => (id, HistoryScope::Shared),
                    StoredId::Scoped { id, scope } if !scope.shared() => (id, scope),
                    StoredId::Scoped { .. } => continue,
                };
                store.put(id, None, entry, scope);
            }
        }
        store.trim();
        store.path = Some(path);
        store
    }

    /// Returns whether the caller has to see to it that the file is written.
    pub(crate) fn change(&mut self, edit: impl FnOnce(&mut Self)) -> bool {
        edit(self);
        self.trim();
        self.unsaved = true;
        self.path.is_some() && !std::mem::replace(&mut self.writing, true)
    }

    /// The next state to write (outside any lock), until the file is up to date.
    pub(crate) fn next_write(&mut self) -> Option<(PathBuf, File)> {
        self.writing = std::mem::take(&mut self.unsaved);
        let path = self.path.clone().filter(|_| self.writing)?;
        Some((path, self.file()))
    }

    /// Finds the conversation of a named answer, and keeps it as one that is in use.
    pub(crate) fn get(
        &mut self,
        id: &str,
        scope: &HistoryScope,
    ) -> Result<Option<Conversation>, super::UnknownResponse> {
        let Some((at, answer)) = self
            .answers
            .iter()
            .enumerate()
            .rev()
            .find(|(_, answer)| answer.id == id)
        else {
            return Ok(None);
        };
        if &answer.scope != scope {
            return Err(super::UnknownResponse {
                response_id: id.to_owned(),
            });
        }
        let conversation = answer.conversation(Clone::clone);
        if let Some(answer) = self.answers.remove(at) {
            self.answers.push_back(answer);
        }
        Ok(Some(conversation))
    }

    pub(crate) fn limit_bytes(&mut self, max_bytes: usize) {
        self.max_bytes = max_bytes;
        self.trim();
    }

    pub(crate) const fn retained_bytes(&self) -> usize {
        self.bytes + self.items.bytes()
    }

    fn remove(&mut self, at: usize) -> Option<Answer> {
        let answer = self.answers.remove(at)?;
        self.bytes = self.bytes.saturating_sub(answer.own_bytes());
        Some(answer)
    }

    pub(crate) fn put(
        &mut self,
        id: String,
        named: Option<&str>,
        conversation: Conversation,
        scope: HistoryScope,
    ) {
        if let Some(at) = self.answers.iter().position(|answer| answer.id == id) {
            self.remove(at);
        }
        let Conversation {
            messages,
            developer_slots,
            client_tools,
            detected_harness,
        } = conversation;
        let question = messages.iter().find(|msg| is_question(msg));
        let given = messages.split_last().map_or(&[][..], |(_, given)| given);
        let mut alike = None;
        for (at, answer) in self.answers.iter_mut().enumerate() {
            if answer.scope == scope && answer.first_question() == question {
                answer.is_earlier = answer.is_earlier || answer.is_in(given);
                alike = Some(at);
            }
        }
        let bytes_in_file =
            std::iter::once(id.len() + tool_bytes(&client_tools) + scope_bytes(&scope))
                .chain([slot_bytes(&developer_slots)])
                .chain(messages.iter().map(bytes_in_file))
                .sum();
        // The named answer has the beginning of this conversation. In a tool loop that names the
        // same answer again, the last step has more of it.
        let named = named.and_then(|id| {
            self.answers
                .iter()
                .rposition(|answer| answer.id == id && answer.scope == scope)
        });
        let others = [named, alike].map(|at| self.answers.get(at?));
        let messages = messages
            .into_iter()
            .enumerate()
            .map(|(at, msg)| {
                let mut same = others.iter().flatten().filter_map(|a| a.messages.get(at));
                let same = same.find(|other| ***other == msg).cloned();
                same.unwrap_or_else(|| Arc::new(msg))
            })
            .collect();
        let mut same = others.iter().flatten().map(|a| &a.client_tools);
        let same = same.find(|other| ***other == client_tools).cloned();
        let client_tools = same.unwrap_or_else(|| Arc::new(client_tools));
        let answer = Answer {
            id,
            scope,
            messages,
            developer_slots,
            client_tools,
            detected_harness,
            is_earlier: false,
            bytes_in_file,
        };
        self.bytes += answer.own_bytes();
        self.answers.push_back(answer);
    }

    /// Drops the answers that were used the longest ago. The earlier ones hold little of their own,
    /// but there are many, so they go first.
    fn trim(&mut self) {
        self.items.trim(self.max_bytes / ITEMS_SHARE);
        let mut earlier = self
            .answers
            .iter()
            .filter(|answer| answer.is_earlier)
            .count();
        while self.answers.len() > 1
            && (self.answers.len() > MAX_ANSWERS || self.retained_bytes() > self.max_bytes)
        {
            let at = if earlier > MAX_EARLIER_ANSWERS {
                self.answers.iter().position(|answer| answer.is_earlier)
            } else {
                Some(0)
            };
            let Some(gone) = at.and_then(|at| self.remove(at)) else {
                break;
            };
            earlier -= usize::from(gone.is_earlier);
        }
    }

    /// The last answer of each conversation goes first, then the ones that a client can go on from,
    /// then those that ended with a call. The earlier ones get a quarter of the space if they need
    /// it. In the file the order is the other way round, so that reading it restores it.
    fn file(&self) -> File {
        let mut answers: Vec<_> = self.answers.iter().rev().collect();
        answers.sort_by_key(|answer| {
            let waited = answer
                .messages()
                .next_back()
                .is_some_and(|msg| calls(msg).next().is_some());
            (answer.is_earlier, answer.is_earlier && waited)
        });
        let earlier = answers.iter().filter(|answer| answer.is_earlier);
        let bytes: usize = earlier.clone().map(|answer| answer.bytes_in_file).sum();
        let reserved = (
            earlier.count().min(MAX_FILE_ANSWERS / 4),
            bytes.min(MAX_FILE_BYTES / 4),
        );
        let mut entries = Vec::new();
        let mut total = 0;
        for answer in answers {
            let (count, bytes) = if answer.is_earlier { (0, 0) } else { reserved };
            // One long conversation must not hide those that still fit.
            if !entries.is_empty()
                && (entries.len() >= MAX_FILE_ANSWERS - count
                    || total + answer.bytes_in_file > MAX_FILE_BYTES - bytes)
            {
                continue;
            }
            total += if entries.is_empty() {
                answer.bytes_in_file.min(MAX_FILE_BYTES / 2)
            } else {
                answer.bytes_in_file
            };
            entries.push(Record {
                response_id: if answer.scope.shared() {
                    StoredId::Shared(answer.id.clone())
                } else {
                    StoredId::Scoped {
                        id: answer.id.clone(),
                        scope: answer.scope.clone(),
                    }
                },
                entry: answer.conversation(without_large_pictures),
            });
        }
        entries.reverse();
        File {
            entries,
            items: self.items.file(),
        }
    }
}

pub(crate) fn is_large_picture(part: &CanonicalPart) -> bool {
    matches!(part, CanonicalPart::ImageBase64 { data, .. } if data.len() > MAX_FILE_PICTURE_BYTES)
}

fn bytes_in_file(msg: &CanonicalMessage) -> usize {
    let pictures = msg.parts.iter().filter(|part| is_large_picture(part));
    msg.estimated_heap_bytes()
        - pictures
            .map(CanonicalPart::estimated_heap_bytes)
            .sum::<usize>()
}

pub(crate) fn without_large_pictures(msg: &CanonicalMessage) -> CanonicalMessage {
    CanonicalMessage {
        role: msg.role,
        parts: msg
            .parts
            .iter()
            .map(|part| match part {
                CanonicalPart::ImageBase64 {
                    media_type, data, ..
                } if is_large_picture(part) => CanonicalPart::Text(format!(
                    "[omitted persisted image ({media_type}, {} bytes)]",
                    data.len()
                )),
                part => part.clone(),
            })
            .collect(),
    }
}
