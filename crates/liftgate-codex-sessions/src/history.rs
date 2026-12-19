//! Account-scoped history reads through the official App Server.
use liftgate_codex_history::{Query, Thread, Turn};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{Client, Error, Side};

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

    async fn visible_parent(&mut self, parent: Uuid) -> Result<bool, Error> {
        for archived in [false, true] {
            if self.lookup(parent, archived).await?.is_some()
                || self.one(Query::Agent(parent), archived).await?.is_some()
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(super) async fn list(
        &mut self,
        side: Side,
        parent: Option<Uuid>,
        search: Option<&str>,
        limit: u32,
        cursor: Option<&str>,
        archived: bool,
    ) -> Result<Value, Error> {
        if let Some(id) = parent
            && !self.visible_parent(id).await?
        {
            return Ok(
                json!({"side":side.label(),"available":true,"sessions":[],"nextCursor":null}),
            );
        }
        let (sessions, next) = self
            .threads(Query::new(parent, None), archived, search, limit, cursor)
            .await?;
        Ok(json!({"side":side.label(),"available":true,"sessions":sessions,"nextCursor":next}))
    }

    pub(super) async fn lookup(
        &mut self,
        id: Uuid,
        archived: bool,
    ) -> Result<Option<Thread>, Error> {
        self.one(Query::Interactive(Some(id)), archived).await
    }

    pub(super) async fn selected(&mut self, id: Uuid) -> Result<Thread, Error> {
        self.readable(id, None).await?.ok_or(Error::NotFound)
    }

    async fn readable(&mut self, id: Uuid, parent: Option<Uuid>) -> Result<Option<Thread>, Error> {
        if let Some(p) = parent
            && !self.visible_parent(p).await?
        {
            return Ok(None);
        }
        let query = Query::new(parent, Some(id));
        if let Some(t) = self.one(query, false).await? {
            return Ok(Some(t));
        }
        self.one(query, true).await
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
        side: Side,
        id: Uuid,
        parent: Option<Uuid>,
        limit: u32,
        cursor: Option<&str>,
    ) -> Result<Value, Error> {
        let thread = self.readable(id, parent).await?.ok_or(Error::NotFound)?;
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
