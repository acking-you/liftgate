//! The output items that a client can refer to by their IDs, instead of sending them again.

use std::collections::{BTreeMap, HashMap};
use std::mem::size_of;
use std::sync::Arc;

use serde::Deserialize;
use serde_json::value::RawValue;

/// Byte budget in the file.
const MAX_FILE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug)]
struct Item {
    /// As the client got it. It could send it back like this.
    wire: Arc<RawValue>,
    last_use: u64,
}

#[derive(Debug, Default)]
pub(crate) struct Items {
    by_id: HashMap<Arc<str>, Item>,
    /// The longest ago first.
    by_last_use: BTreeMap<u64, Arc<str>>,
    uses: u64,
    bytes: usize,
}

/// With about what the two maps need for it. They always have free slots.
fn item_bytes(id: &str, wire: &RawValue) -> usize {
    3 * size_of::<(Arc<str>, Item, u64, Arc<str>)>() + id.len() + wire.get().len()
}

impl Items {
    pub(crate) fn put(&mut self, id: Arc<str>, wire: Arc<RawValue>) {
        self.uses += 1;
        self.bytes += item_bytes(&id, &wire);
        self.by_last_use.insert(self.uses, Arc::clone(&id));
        let last_use = self.uses;
        if let Some(old) = self.by_id.insert(Arc::clone(&id), Item { wire, last_use }) {
            self.by_last_use.remove(&old.last_use);
            self.bytes -= item_bytes(&id, &old.wire);
        }
    }

    /// Finds an item, and keeps it as one that is in use.
    pub(crate) fn get(&mut self, id: &str) -> Option<Arc<RawValue>> {
        let item = self.by_id.get_mut(id)?;
        let id = self.by_last_use.remove(&item.last_use)?;
        self.uses += 1;
        item.last_use = self.uses;
        self.by_last_use.insert(self.uses, id);
        Some(Arc::clone(&item.wire))
    }

    pub(crate) const fn bytes(&self) -> usize {
        self.bytes
    }

    /// Drops the items that were used the longest ago, but never the last one.
    pub(crate) fn trim(&mut self, max_bytes: usize) {
        while self.bytes > max_bytes
            && self.by_last_use.len() > 1
            && let Some((_, id)) = self.by_last_use.pop_first()
            && let Some(item) = self.by_id.remove(&id)
        {
            self.bytes -= item_bytes(&id, &item.wire);
        }
    }

    pub(crate) fn restore(&mut self, file: Vec<Arc<RawValue>>) {
        #[derive(Deserialize)]
        struct Named {
            id: Arc<str>,
        }
        for wire in file {
            if let Ok(Named { id }) = serde_json::from_str(wire.get()) {
                self.put(id, wire);
            }
        }
    }

    /// The ones that were used last, in the order in which reading them restores it.
    pub(crate) fn file(&self) -> Vec<Arc<RawValue>> {
        let mut left = MAX_FILE_BYTES;
        let mut items: Vec<_> = self
            .by_last_use
            .values()
            .rev()
            .filter_map(|id| {
                let wire = &self.by_id.get(id)?.wire;
                left = left.checked_sub(wire.get().len())?;
                Some(Arc::clone(wire))
            })
            .collect();
        items.reverse();
        items
    }
}
