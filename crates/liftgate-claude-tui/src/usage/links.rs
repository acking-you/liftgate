//! Late tool receipts are read-only projections of already metered messages.
//! This index is owned by one confirmed prompt in one Claude process. It is
//! not a session cache, and contains no tool names, text or arguments.
use super::{AcpUsage, HashMap, RawValue, Sample};
use crate::hooks::MAX_TOOL_IDS;
use serde::Deserialize;
use tokio::sync::oneshot;

#[derive(Default)]
pub(super) struct Links {
    messages: HashMap<String, Option<String>>,
    pending: Vec<(Vec<String>, oneshot::Sender<AcpUsage>)>,
}

#[derive(Deserialize)]
struct Block<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    id: Option<&'a str>,
}

impl Links {
    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }

    pub fn observe(&mut self, message: &str, content: Option<&RawValue>) {
        let Some(blocks) =
            content.and_then(|v| serde_json::from_str::<Vec<Block<'_>>>(v.get()).ok())
        else {
            return;
        };
        for id in blocks
            .iter()
            .filter(|b| b.kind == "tool_use")
            .filter_map(|b| b.id)
        {
            if id.is_empty() || id.len() > 256 {
                continue;
            }
            if let Some(previous) = self.messages.get_mut(id) {
                if previous.as_deref() != Some(message) {
                    // Conflicting identities are never resolved by ordering.
                    *previous = None;
                }
            } else if self.messages.len() < MAX_TOOL_IDS {
                self.messages
                    .insert(id.to_owned(), Some(message.to_owned()));
            }
        }
    }

    fn matched(
        messages: &HashMap<String, Option<String>>,
        ids: &[String],
        charged: &HashMap<String, AcpUsage>,
    ) -> Option<AcpUsage> {
        let key = messages.get(ids.first()?)?.as_ref()?;
        if !ids
            .iter()
            .all(|id| messages.get(id).and_then(Option::as_ref) == Some(key))
        {
            return None;
        }
        charged.get(key).copied().filter(|u| u.total_tokens > 0)
    }

    pub fn subscribe(
        &mut self,
        ids: Vec<String>,
        charged: &HashMap<String, AcpUsage>,
    ) -> Option<Sample> {
        if ids.is_empty() || ids.len() > 32 || ids.iter().any(|id| id.is_empty() || id.len() > 256)
        {
            return None;
        }
        if let Some(usage) = Self::matched(&self.messages, &ids, charged) {
            return Some(Sample::Shared(usage));
        }
        if self.pending.len() >= 128 {
            return None;
        }
        let (tx, rx) = oneshot::channel();
        self.pending.push((ids, tx));
        Some(Sample::Pending(rx))
    }

    pub fn notify(&mut self, charged: &HashMap<String, AcpUsage>) {
        let mut index = 0;
        while index < self.pending.len() {
            let (ids, tx) = &self.pending[index];
            if tx.is_closed() {
                self.pending.swap_remove(index);
            } else if let Some(usage) = Self::matched(&self.messages, ids, charged) {
                let _ = self.pending.swap_remove(index).1.send(usage);
            } else {
                index += 1;
            }
        }
    }
}
