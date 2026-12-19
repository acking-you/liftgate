//! Account-scoped history reads through the official App Server.
use std::fs::File;
use std::path::{Path, PathBuf};

use liftgate_codex_history::{Query, Thread, Turn};
use liftgate_home_links::{home_id, is_redirected};
use liftgate_state_file::{create_private_dir_all, read_json_bounded, write_compact_json_private};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{Client, Error, Pair, Side};

const RECENT_AGENTS: usize = 256;

/// Unscoped thread/list can omit spawned threads without a preview, even
/// for an exact ID. Remember just the two IDs from a verified children page
/// across CLI invocations. A hint never authorizes a read.
pub(super) struct View<'a> {
    pub pair: &'a Pair,
    pub side: Side,
}

impl View<'_> {
    fn path(&self) -> PathBuf {
        let key = home_id(&[
            self.pair.native.as_os_str().as_encoded_bytes(),
            self.pair.native_sqlite.as_os_str().as_encoded_bytes(),
            self.pair.liftgate.as_os_str().as_encoded_bytes(),
            self.side.label().as_bytes(),
        ]);
        self.pair.state.join(format!("codex-subagents-{key}.json"))
    }

    fn recent(path: &Path) -> Vec<(Uuid, Uuid)> {
        read_json_bounded(path, 32 * 1024)
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    fn hint(&self, id: Uuid) -> Option<Uuid> {
        let path = self.path();
        if is_redirected(&[&self.pair.state, &path]) {
            return None;
        }
        Self::recent(&path)
            .into_iter()
            .find_map(|(child, parent)| (child == id).then_some(parent))
    }

    // Discovery must still work on a read-only filesystem or a busy profile.
    fn remember(&self, parent: Uuid, children: &[Thread]) {
        if children.is_empty() {
            return;
        }
        let path = self.path();
        let lock = path.with_extension("lock");
        if is_redirected(&[&self.pair.state, &path, &lock])
            || create_private_dir_all(&self.pair.state).is_err()
        {
            return;
        }
        let Ok(owner) = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(lock)
        else {
            return;
        };
        if owner.try_lock().is_err() {
            return;
        }
        let mut rows = Self::recent(&path);
        rows.retain(|(id, _)| !children.iter().any(|child| child.id == *id));
        rows.extend(children.iter().map(|child| (child.id, parent)));
        rows.drain(..rows.len().saturating_sub(RECENT_AGENTS));
        let _ = write_compact_json_private(&path, &rows);
    }
}

pub(super) struct Page {
    pub turns: Vec<Turn>,
    pub next: Option<String>,
}

impl Client {
    async fn threads(
        &mut self,
        query: Query,
        archived: bool,
        search: Option<&str>,
        limit: u32,
        cursor: Option<&str>,
    ) -> Result<(Vec<Thread>, Value), Error> {
        let mut result = self
            .call("thread/list", query.params(archived, search, limit, cursor))
            .await?;
        let rows = result["data"].as_array_mut().ok_or(Error::Protocol)?;
        let threads = rows
            .iter_mut()
            .map(|row| query.project(row.take()))
            .collect::<Result<_, _>>()?;
        Ok((threads, result["nextCursor"].take()))
    }

    async fn one(&mut self, query: Query, archived: bool) -> Result<Option<Thread>, Error> {
        let (mut threads, _) = self.threads(query, archived, None, 1, None).await?;
        Ok(threads.pop())
    }

    async fn parent_hint(&mut self, view: &View<'_>, id: Uuid) -> Result<Option<Uuid>, Error> {
        if let Some(parent) = view.hint(id) {
            return Ok(Some(parent));
        }
        Ok(self
            .find_thread(Query::ParentHint(id))
            .await?
            .and_then(|row| row.parent_thread_id))
    }

    async fn visible_parent(&mut self, view: &View<'_>, id: Uuid) -> Result<bool, Error> {
        if self
            .find_thread(Query::Interactive(Some(id)))
            .await?
            .is_some()
        {
            return Ok(true);
        }
        // A nested parent is itself a spawn. Require its own verified edge.
        let Some(parent) = self.parent_hint(view, id).await? else {
            return Ok(false);
        };
        Ok(self
            .find_thread(Query::Children {
                parent,
                id: Some(id),
            })
            .await?
            .is_some())
    }

    pub(super) async fn list(
        &mut self,
        view: View<'_>,
        parent: Option<Uuid>,
        search: Option<&str>,
        limit: u32,
        cursor: Option<&str>,
        archived: bool,
    ) -> Result<Value, Error> {
        if let Some(id) = parent
            && !self.visible_parent(&view, id).await?
        {
            return Ok(
                json!({"side":view.side.label(),"available":true,"sessions":[],"nextCursor":null}),
            );
        }
        let (sessions, next) = self
            .threads(Query::new(parent, None), archived, search, limit, cursor)
            .await?;
        if let Some(parent) = parent {
            view.remember(parent, &sessions);
        }
        Ok(json!({"side":view.side.label(),"available":true,"sessions":sessions,"nextCursor":next}))
    }

    pub(super) async fn lookup(
        &mut self,
        id: Uuid,
        archived: bool,
    ) -> Result<Option<Thread>, Error> {
        self.one(Query::Interactive(Some(id)), archived).await
    }

    async fn find_thread(&mut self, query: Query) -> Result<Option<Thread>, Error> {
        if let Some(t) = self.one(query, false).await? {
            return Ok(Some(t));
        }
        self.one(query, true).await
    }

    /// Forking is restricted to ordinary chats even if the ID also works for reads.
    pub(super) async fn interactive(&mut self, id: Uuid) -> Result<Thread, Error> {
        self.find_thread(Query::Interactive(Some(id)))
            .await?
            .ok_or(Error::NotFound)
    }

    async fn readable(
        &mut self,
        view: &View<'_>,
        id: Uuid,
        parent: Option<Uuid>,
    ) -> Result<Thread, Error> {
        let parent = match parent {
            Some(parent) => parent,
            None => {
                if let Some(chat) = self.find_thread(Query::Interactive(Some(id))).await? {
                    return Ok(chat);
                }
                self.parent_hint(view, id).await?.ok_or(Error::NotFound)?
            }
        };
        if !self.visible_parent(view, parent).await? {
            return Err(Error::NotFound);
        }
        // Enforce the same parent filter for explicit and discovered IDs.
        self.find_thread(Query::Children {
            parent,
            id: Some(id),
        })
        .await?
        .ok_or(Error::NotFound)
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
            .map(|v| Turn::from_wire(v).ok_or(Error::Protocol))
            .collect::<Result<_, _>>()?;
        let next = serde_json::from_value(data["nextCursor"].take())?;
        Ok(Page { turns, next })
    }

    pub(super) async fn read(
        &mut self,
        view: View<'_>,
        id: Uuid,
        parent: Option<Uuid>,
        limit: u32,
        cursor: Option<&str>,
    ) -> Result<Value, Error> {
        let thread = self.readable(&view, id, parent).await?;
        let mut page = self.page(id, limit, cursor).await?;
        page.turns.reverse();
        Ok(
            json!({"side":view.side.label(),"thread":thread,"turns":page.turns,"nextCursor":page.next}),
        )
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
