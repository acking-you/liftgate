//! What changed in routing, for live views; each session's timeline of changes to its own
//! routing; the routing settings and the fragment library.

use std::sync::Arc;

use liftgate_route_graph::{Fragment, Node, NodeId, RouteId};
use liftgate_routing_store::{
    Author, CommitRecord, RoutingSettings, SavedFragment, check_fragment,
};
use liftgate_session_registry::SessionId;
use serde::{Deserialize, Serialize};

use crate::changeset::{Apply, ManageError, Scope};
use crate::{Routing, lock};

/// Notes kept per session, the newest.
pub const MAX_SESSION_NOTES: usize = 16;

/// Something that changed the routing rules, a draft, the settings or the fragment library.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RoutingEvent {
    /// The routing configuration changed.
    Committed {
        changeset: String,
        record: CommitRecord,
    },
    /// One session's own routing changed.
    SessionCommitted {
        changeset: String,
        session: SessionId,
        note: SessionNote,
    },
    /// A draft was opened, edited, put up for review, committed or dropped.
    Changeset {
        changeset: String,
        scope: Scope,
        change: ChangesetChange,
        author: Author,
        at_ms: u64,
    },
    /// The routing settings changed.
    Settings {
        settings: RoutingSettings,
        at_ms: u64,
    },
    /// A fragment was saved or deleted.
    Fragments { name: String, at_ms: u64 },
}

/// What happened to a draft.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangesetChange {
    Opened,
    Edited,
    /// An agent committed it and it waits for a person.
    Submitted,
    Committed,
    Discarded,
}

/// Called with every routing event.
pub type EventListener = Arc<dyn Fn(&RoutingEvent) + Send + Sync>;

#[derive(Default)]
pub(crate) struct EventSink(pub(crate) Option<EventListener>);

impl std::fmt::Debug for EventSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "EventSink(set)"
        } else {
            "EventSink(none)"
        })
    }
}

/// A change committed to one session's own routing, for its timeline. Memory only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionNote {
    pub at_ms: u64,
    /// Turns the session had taken when it was committed.
    pub turn: u64,
    pub author: Author,
    pub changes: Vec<NoteKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    pub apply: Apply,
    /// The agent whose commit a person approved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposed_by: Option<Author>,
}

/// What a session note changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteKind {
    /// A tuned graph of its own.
    Tuned,
    /// Its tuned graph dropped.
    Reset,
    /// Fixed to an instance, or let the graph choose again.
    Rebound,
    /// Moved to another graph.
    MovedGraph,
    /// Its tuned graph saved as a graph of its own.
    SavedAs,
}

impl Routing {
    /// Calls `listener` with every routing event from now on.
    pub fn set_event_listener(&self, listener: EventListener) {
        lock(&self.events).0 = Some(listener);
    }

    pub(crate) fn emit(&self, event: &RoutingEvent) {
        let listener = lock(&self.events).0.clone();
        if let Some(listener) = listener {
            listener(event);
        }
    }

    pub(crate) fn emit_changeset(
        &self,
        id: &str,
        scope: &Scope,
        change: ChangesetChange,
        author: &Author,
        now_ms: u64,
    ) {
        self.emit(&RoutingEvent::Changeset {
            changeset: id.to_owned(),
            scope: scope.clone(),
            change,
            author: author.clone(),
            at_ms: now_ms,
        });
    }

    pub(crate) fn add_note(&self, session: &SessionId, note: SessionNote, changeset: &str) {
        {
            let mut notes = lock(&self.notes);
            let list = notes.entry(session.clone()).or_default();
            if list.len() >= MAX_SESSION_NOTES {
                list.pop_front();
            }
            list.push_back(note.clone());
        }
        self.emit(&RoutingEvent::SessionCommitted {
            changeset: changeset.to_owned(),
            session: session.clone(),
            note,
        });
    }

    /// Changes committed to a session's own routing, oldest first.
    #[must_use]
    pub fn session_notes(&self, session: &SessionId) -> Vec<SessionNote> {
        lock(&self.notes)
            .get(session)
            .map(|list| list.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub(crate) fn forget_notes(&self, keep: impl Fn(&SessionId) -> bool) {
        lock(&self.notes).retain(|id, _| keep(id));
    }

    /// The routing settings.
    #[must_use]
    pub fn settings(&self) -> RoutingSettings {
        crate::read(&self.settings).clone()
    }

    /// Changes the routing settings. Only a person may: an agent cannot turn its own review off.
    pub fn set_settings(
        &self,
        settings: RoutingSettings,
        author: &Author,
        now_ms: u64,
    ) -> Result<RoutingSettings, ManageError> {
        if !author.kind.is_person() {
            return Err(ManageError::PersonOnly);
        }
        if let Some(err) = &self.settings_error {
            return Err(ManageError::StoreUnavailable(err.clone()));
        }
        self.store.save_settings(&settings)?;
        *crate::write(&self.settings) = settings.clone();
        self.emit(&RoutingEvent::Settings {
            settings: settings.clone(),
            at_ms: now_ms,
        });
        Ok(settings)
    }

    /// The fragment library, by name.
    #[must_use]
    pub fn fragments(&self) -> Vec<SavedFragment> {
        let mut list = lock(&self.fragments).clone();
        list.sort_by(|a, b| a.name.cmp(&b.name));
        list
    }

    #[must_use]
    pub fn fragment(&self, name: &str) -> Option<SavedFragment> {
        lock(&self.fragments)
            .iter()
            .find(|f| f.name == name)
            .cloned()
    }

    /// Saves `saved` in the library, replacing the fragment of the same name.
    pub fn save_fragment(
        &self,
        mut saved: SavedFragment,
        now_ms: u64,
    ) -> Result<SavedFragment, ManageError> {
        if let Some(err) = &self.fragments_error {
            return Err(ManageError::StoreUnavailable(err.clone()));
        }
        saved.saved_ms = now_ms;
        for node in &mut saved.fragment.nodes {
            // Saved nodes carry no ids: a paste gives them new ones anyway.
            node.visit_mut(&mut |n| n.id = NodeId::default());
        }
        check_fragment(&saved)?;
        let mut list = lock(&self.fragments).clone();
        match list.iter_mut().find(|f| f.name == saved.name) {
            Some(slot) => *slot = saved.clone(),
            None => {
                if list.len() >= liftgate_routing_store::MAX_FRAGMENTS {
                    return Err(liftgate_routing_store::FragmentError::LibraryFull.into());
                }
                list.push(saved.clone());
            }
        }
        self.store.save_fragments(&list)?;
        *lock(&self.fragments) = list;
        self.emit(&RoutingEvent::Fragments {
            name: saved.name.clone(),
            at_ms: now_ms,
        });
        Ok(saved)
    }

    /// Deletes a fragment; `false` when none had that name.
    pub fn delete_fragment(&self, name: &str, now_ms: u64) -> Result<bool, ManageError> {
        if let Some(err) = &self.fragments_error {
            return Err(ManageError::StoreUnavailable(err.clone()));
        }
        let mut list = lock(&self.fragments).clone();
        let before = list.len();
        list.retain(|f| f.name != name);
        if list.len() == before {
            return Ok(false);
        }
        self.store.save_fragments(&list)?;
        *lock(&self.fragments) = list;
        self.emit(&RoutingEvent::Fragments {
            name: name.to_owned(),
            at_ms: now_ms,
        });
        Ok(true)
    }

    /// Copies of the nodes `nodes` of the graph `route` in effect, with their subtrees.
    pub fn fragment_from(
        &self,
        route: &RouteId,
        nodes: &[NodeId],
    ) -> Result<Fragment, ManageError> {
        let graph = self
            .graph(route)
            .ok_or_else(|| ManageError::UnknownRoute(route.clone()))?;
        let copied: Vec<Node> = nodes
            .iter()
            .map(|id| {
                graph
                    .find(id)
                    .cloned()
                    .ok_or_else(|| ManageError::UnknownNode(id.clone()))
            })
            .collect::<Result<_, _>>()?;
        Ok(Fragment::of(copied))
    }
}
