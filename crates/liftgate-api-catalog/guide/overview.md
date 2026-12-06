# Liftgate: overview

Liftgate is a gateway on the person's machine. Coding-agent harnesses (Codex, Claude Code, OpenCode, Oh My Pi, Pi, DeepSeek Harness, Claude Desktop) send their model requests to it, and it forwards each request to a **provider instance**: an Antigravity (`agy`) instance, a Codex or Grok CLI, or a provider API with the person's key.

Which instance takes a request is decided by a **route graph** (topic `routing`):

- A **pool** puts instances side by side. Together they offer every model any of them serves; for a model several of them serve, the pool picks one by weight (or priority, load, quota). By default a session stays on the instance it started on.
- A **chain** puts stages one below the other: when a stage fails with an error its successor's condition names (say `quota_exhausted`), the request moves down to that stage before any byte was streamed.
- Pools and chains nest, and a graph can use another graph as a member or a stage.

The **default graph** pools every instance. Each harness can be bound to a graph of its own; a request can name an instance or graph explicitly (`/p/<instance>/...`, `/p/route:<id>/...`); and a single **session** can be moved to another instance or given its own tuned copy of its graph (topic `sessions`).

## The one rule: draft, then commit

Routing rules — graphs, the default graph, harness bindings, a session's own routing — change **only** when a **changeset** is committed:

1. open a changeset (`POST /api/changesets`),
2. apply edits to its draft (`POST /api/changesets/{id}/ops`) — as many batches as you need,
3. check it: `validate`, `simulate` (route an imagined request, with imagined failures), `diff`,
4. commit once (`POST /api/changesets/{id}/commit`).

Until step 4, every request — including the requests of the session you run in — is routed exactly as before. After it, running sessions take the change at their next user turn, so a tool loop never switches instance half way.

Instance configuration (`/api/telemetry/providers/*`), settings, clearing a cooldown and ending a session take effect at once.

## Where to go next

- `GET /api/guide`: every operation, with its MCP tool.
- `GET /api/guide/self-tuning`: changing the routing of the session you run in.
- `GET /api/sessions/self`: your own session (send `X-Liftgate-Launch: $LIFTGATE_LAUNCH_ID`).
- `GET /api/traces?session=<id>`: why your requests went where they went.

Authentication: when the gateway has a key, send `Authorization: Bearer $LIFTGATE_API_KEY`. Send `X-Liftgate-Client: agent` so commits name you as their author; when the person reviews agents' commits, yours wait for them (topic `changesets`). No operation ever returns a key.
